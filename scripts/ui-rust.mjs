// Exercise the packaged HTML and browser JavaScript against the Rust HTTP
// server. Use the same isolated fixture binary as scripts/verify-rust.mjs.
import test from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { resolve } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { JSDOM, VirtualConsole } from "jsdom";
import { setup, settings } from "./fixtures.mjs";

async function openPage(t, app, path, cookie) {
  const page = await app.request(path, { cookie });
  assert.equal(page.status, 200);
  assert.equal(page.headers.get("cache-control"), "no-store");
  const errors = [];
  const log = new VirtualConsole();
  log.on("jsdomError", (e) => errors.push(e.message));
  const { window } = new JSDOM(page.body, {
    url: app.base + path,
    runScripts: "outside-only",
    virtualConsole: log,
  });
  t.after(() => {
    window.close();
    assert.deepEqual(errors, []);
  });
  const doc = window.document;
  const el = (id) => doc.getElementById(id);
  const calls = [];
  window.fetch = async (target, init) => {
    assert.ok(["/api/check-keys", "/api/profile"].includes(target));
    calls.push(target);
    const reply = await app.request(target, {
      method: init.method,
      headers: { origin: app.base },
      cookie,
      body: JSON.parse(init.body),
    });
    return { ok: reply.status === 200, status: reply.status, json: async () => reply.body };
  };
  // Only run the script shipped by the server, never markup from a profile.
  const source = doc.querySelector("script[src]").getAttribute("src");
  assert.match(source, /^\/configure\.js\?v=/);
  window.eval(await app.get(source));
  function edit(id, value) {
    const field = el(id);
    if (field.type === "checkbox") field.checked = value;
    else field.value = String(value);
    field.dispatchEvent(new window.Event("input", { bubbles: true }));
    field.dispatchEvent(new window.Event("change", { bubbles: true }));
  }
  return { el, edit, doc, calls, html: page.body };
}

test("native profile form loads settings, saves cache options and keeps sign-in private", async (t) => {
  const binary = resolve(process.env.RUST_FIXTURE_BIN || "target/release/youstream-fixtures");
  assert.match(execFileSync(binary, ["--version"], { encoding: "utf8" }), /\(fixtures\)\s*$/);
  const app = await setup();
  t.after(app.close);
  const hostKey = "fixture_host_private";
  const host = { TMDB_API_KEY: hostKey, SEARCH_SETTLE_MS: "175" };
  await app.start("rust", host);
  const fresh = await openPage(t, app, "/configure");
  assert.equal(fresh.el("cache-seconds").value, "300");
  assert.equal(fresh.el("search-wait").placeholder, "175");
  assert.equal(fresh.el("search-wait").value, "");
  assert.equal(fresh.el("cache-stale").checked, true);
  assert.equal(fresh.el("host-tmdb").hidden, false);
  assert.equal(fresh.html.includes(hostKey), false);

  // The text contains both an HTML boundary and a server template marker.
  const label = '</script><b id="catalog-markup">Films & TV</b> @ID@';
  const config = {
    youtubeKey: settings.youtubeKey,
    tmdbKey: "fixture_private_tmdb",
    region: "US",
    audioLanguage: "en",
    maxResults: 3,
    searchLength: "4to20+over60",
    playback: ["youtube", "app"],
    catalogs: [{ q: "museum", label }],
    streamCacheSeconds: 60,
    searchSettleMs: 100,
  };
  const created = await app.request("/api/profile", {
    method: "POST",
    body: { password: "offline-test-only", config },
  });
  assert.equal(created.status, 201);
  const { cookie } = created;
  const { id, installUrl } = created.body;
  const profilePath = new URL(installUrl).pathname.replace("/manifest.json", "/configure");
  const profile = await openPage(t, app, profilePath, cookie);
  const { el, edit } = profile;
  assert.equal(el("youtube-key").value, config.youtubeKey);
  assert.equal(el("tmdb-key").value, config.tmdbKey);
  assert.equal(el("region").value, "US");
  assert.equal(el("max-results").value, "3");
  assert.equal(el("cache-seconds").value, "60");
  assert.equal(el("search-wait").value, "100");
  assert.equal(el("agree").checked, true);
  assert.equal(el("save-bar").hidden, true);
  assert.equal(profile.html.includes(label), false);
  assert.equal(el("catalog-markup"), null);
  assert.equal(JSON.parse(el("youtube-data").textContent).catalogs[0].label, label);
  assert.equal(profile.doc.querySelector("#pb-options [data-option]").dataset.option, "youtube");

  edit("cache-seconds", 900);
  assert.equal(el("save-bar").hidden, false);
  edit("search-wait", 0);
  edit("cache-stale", false);
  edit("max-results", 4);
  el("save-bar-btn").click();
  for (let i = 0; i < 200 && !el("save-status").textContent.startsWith("Saved."); i++) await sleep(20);
  assert.match(el("save-status").textContent, /^Saved\./, el("error").textContent);
  assert.equal(el("save-bar").hidden, true);
  const stored = await app.get("/api/profile", { cookie });
  assert.deepEqual(stored.config, {
    ...config,
    playbackVersion: 1,
    maxResults: 4,
    streamCacheSeconds: 900,
    searchSettleMs: 0,
    staleRefresh: false,
  });

  // Reopen after a process restart and turn off new registrations.
  await app.start("rust", { ...host, ALLOW_REGISTRATION: "false" });
  for (const path of [profilePath, "/configure"]) {
    const view = await openPage(t, app, path);
    if (path === profilePath) assert.equal(view.el("signin-id").value, id);
    for (const secret of [
      config.youtubeKey,
      config.tmdbKey,
      hostKey,
      installUrl.split(id + ".")[1].split("/")[0],
    ]) {
      assert.equal(view.html.includes(secret), false);
    }
    assert.equal(view.el("youtube-key").value, "");
    assert.deepEqual(view.calls, []);
  }
  const reloaded = await openPage(t, app, "/configure", cookie);
  assert.equal(reloaded.el("search-wait").value, "0");
  assert.equal(reloaded.el("cache-seconds").value, "900");
  assert.equal(reloaded.el("cache-stale").checked, false);
  assert.equal(reloaded.el("max-results").value, "4");
  for (let i = 0; i < 200 && reloaded.el("key-status").textContent === "Checking..."; i++) await sleep(20);
  assert.match(reloaded.el("key-status").textContent, /keys work/i);
});
