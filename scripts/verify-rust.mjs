import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync, writeFileSync, mkdirSync } from "node:fs";
import { join } from "node:path";
import { gzipSync } from "node:zlib";
import { setTimeout as sleep } from "node:timers/promises";
import { settings, inline, setup, video, channel } from "./fixtures.mjs";

const movie = "/stream/movie/tt1234567.json";
const explain = "/explain/movie/tt1234567.json";
const post = (body, cookie) => ({ method: "POST", body, cookie });
const password = "offline-passwörd";
async function fixture(t, delay = 0) {
  const app = await setup(delay);
  t.after(app.close);
  return app;
}

test("Node and Rust agree on manifests, matching, templates, discovery, playback and explanations", async (t) => {
  const app = await fixture(t);
  const cfg = inline({ ...settings, tmdbKey: "test.tmdb", region: "US", audioLanguage: "en" });
  const compare = async (mode) => {
    await app.start(mode);
    const manifest = await app.get(cfg + "/manifest.json");
    const paths = [
      "/manifest.json",
      cfg + "/manifest.json",
      cfg + movie,
      cfg + explain,
      cfg + "/stream/series/tt7654321%3A1%3A3.json",
      cfg + "/explain/series/tt7654321:1:3.json",
      cfg + "/stream/series/tmdb:200:1:3.json",
      cfg + "/stream/movie/tmdb:98.json",
      cfg + "/stream/series/kitsu:7:3.json",
      cfg + "/stream/anime/mal:7:3.json",
      cfg + "/stream/anime/anilist:7:3.json",
      cfg + "/stream/channel/yt_id:channel:" + video + ".json",
      cfg + "/stream/youtube/yt_id:youtube0054.json",
      cfg + "/meta/youtube/yt_id:" + video + ".json",
      cfg + "/meta/YouTube/youstream:" + video + ".json",
      inline({
        ...settings,
        maxResults: 1,
        nameTemplate: "Custom {stream.resolution}",
        descriptionTemplate: "Watch {stream.title}",
      }) + movie,
      ...manifest.catalogs.filter((c) => c.id !== "search").map((c) => cfg + "/catalog/youtube/" + c.id + ".json"),
      cfg + "/catalog/youtube/search/search=museum%20of%20art.json",
      cfg + "/catalog/youtube/search/search=museum%20of%20art&skip=50.json",
    ];
    const results = [];
    for (const path of paths) results.push(await app.get(path));
    assert.equal(results[2].streams.length, 6);
    assert.equal(results[3].rejected.length, 48);
    assert.equal(results[4].streams[0].ytId, "youtube0051");
    assert.equal(results[8].streams[0].ytId, "youtube0053");
    assert.equal(results[12].streams.length, 2);
    assert.equal(results.at(-1).metas[0].id, "yt_id:youtube0054");
    return results;
  };
  const expected = await compare("node");
  const actual = await compare("rust");
  for (let i = 0; i < actual.length; i++) assert.deepEqual(actual[i], expected[i]);
});

test("profile links, sessions and passwords work in both directions and revoke immediately", async (t) => {
  const a = await fixture(t);
  await a.start();
  const created = await a.request("/api/profile", post({ password, config: settings }));
  assert.equal(created.status, 201);
  const { id, installUrl } = created.body;
  const prefix = new URL(installUrl).pathname.split("/manifest")[0];
  const cookie = created.cookie;
  assert.match(cookie, /^youstream_session=/);
  assert.doesNotMatch(installUrl, /fixture_/);
  assert.equal(
    (
      await a.request("/api/profile", {
        headers: { origin: "https://other.invalid" },
        ...post({ password, config: settings }),
      })
    ).status,
    403,
  );
  const page = await a.request(prefix + "/configure");
  assert.doesNotMatch(page.body, /fixture_yt_private/);
  assert.equal(page.headers.get("cache-control"), "no-store");
  assert.match(page.body, /signin-view/);
  assert.match(await a.get(prefix + "/configure", { cookie }), /fixture_yt_private/);
  assert.equal((await a.get(prefix + movie)).streams.length, 9);
  assert.equal((await a.request("/api/profile")).status, 401);
  assert.equal((await a.request("/api/profile/session", post({ id, password: "incorrect" }))).status, 401);
  assert.ok(!a.logs().includes(settings.youtubeKey));
  await a.stop();
  const db = readFileSync(join(a.cwd, "data/store.db"));
  for (const secret of [settings.youtubeKey, "Moon Station", prefix.split(".")[1], password, cookie.split("=")[1]]) {
    assert.ok(!db.includes(secret));
  }
  await a.start("node");
  assert.equal((await a.get("/api/profile", { cookie })).installUrl, installUrl);
  const nodeSignedIn = await a.request("/api/profile/session", post({ id, password }));
  assert.equal(nodeSignedIn.status, 200);
  assert.equal((await a.get(prefix + movie)).streams.length, 9);
  const second = await a.request("/api/profile", post({ config: settings, password }));
  assert.equal(second.status, 201);
  await a.start("rust", { ALLOW_REGISTRATION: "false" });
  assert.equal((await a.request("/api/profile", post({ config: settings, password }))).status, 403);
  assert.equal((await a.request(inline() + movie)).status, 404);
  assert.equal((await a.get("/api/profile", { cookie: second.cookie })).id, second.body.id);
  assert.equal((await a.get("/api/profile", { cookie: nodeSignedIn.cookie })).id, id);
  const login = await a.request("/api/profile/session", post({ id, password }));
  assert.equal(login.status, 200);
  const updated = await a.get("/api/profile", {
    method: "PUT",
    cookie: login.cookie,
    body: { config: { ...settings, types: [], anime: false } },
  });
  assert.equal(updated.manifestChanged, true);
  assert.deepEqual((await a.get(prefix + movie)).streams, []);
  const rotated = await a.get("/api/profile/link", post({ password }, login.cookie));
  assert.notEqual(rotated.installUrl, installUrl);
  assert.equal((await a.request(prefix + movie)).status, 404);
  const next = await a.request(
    "/api/profile/password",
    post({ currentPassword: password, newPassword: "entirely-new" }, login.cookie),
  );
  assert.equal(next.status, 200);
  assert.equal((await a.request("/api/profile", { cookie: login.cookie })).status, 401);
  assert.equal((await a.get("/api/profile", { cookie: next.cookie })).installUrl, rotated.installUrl);
  assert.equal(
    (await a.request("/api/profile", { method: "DELETE", cookie: next.cookie, body: { password: "entirely-new" } }))
      .status,
    204,
  );
  assert.equal((await a.request(new URL(rotated.installUrl).pathname)).status, 404);
});

test("merge concurrent misses, batch ids, reuse SQLite, isolate credentials, restrict admin and honour blocks", async (t) => {
  const a = await fixture(t, 15);
  await a.start();
  const many = await Promise.all(Array.from({ length: 16 }, () => a.get(inline() + movie)));
  for (const r of many) assert.deepEqual(r, many[0]);
  assert.equal(a.calls.length, 3);
  assert.equal(a.calls[1].searchParams.get("q"), "Moon Station 1998 full movie");
  assert.equal(a.calls[2].searchParams.get("id").split(",").length, 50);
  assert.equal((await a.request(inline() + movie)).headers.get("x-youstream-cache"), "hit");
  await a.start();
  assert.deepEqual(await a.get(inline() + movie), many[0]);
  assert.equal(a.calls.length, 3);
  await a.get(inline({ ...settings, youtubeKey: "another-private-key" }) + movie);
  assert.equal(a.calls.length, 5);
  assert.equal((await a.request("/admin/cache")).status, 401);
  assert.equal((await a.get("/admin/cache", { admin: true })).entries.search, 2);
  assert.equal((await a.get("/admin/cache/search", { method: "DELETE", admin: true })).removed, 2);
  await a.get(inline() + movie);
  assert.equal(a.calls.length, 7);
  await a.start("rust", { BLOCKED_CHANNELS: channel });
  assert.deepEqual((await a.get(inline() + movie)).streams, []);
  assert.equal((await a.request(inline() + "/meta/youtube/yt_id:" + video + ".json")).status, 404);
  assert.deepEqual((await a.get(inline() + "/catalog/youtube/trending.all.json")).metas, []);
});

test("key checks, source parser, CORS, import and artwork", async (t) => {
  const a = await fixture(t);
  await a.start();
  assert.deepEqual(await a.get("/api/check-keys", post({ ...settings, tmdbKey: "tmdb" })), {
    youtube: "ok",
    tmdb: "ok",
  });
  const lookup = await a.get(
    "/api/youtube-source",
    post({ ...settings, kind: "channel", input: "https://www.youtube.com/@mytest/videos" }),
  );
  assert.equal(lookup.entry.channel, channel);
  const pl = await a.get(
    "/api/youtube-source",
    post({ ...settings, kind: "playlist", input: "https://youtube.com/playlist?list=PLabcdefghijklmnop" }),
  );
  assert.equal(pl.entry.kind, "playlist");
  for (const suffix of [movie, explain, "/manifest.json"]) {
    const pre = await a.request(inline() + suffix, { method: "OPTIONS" });
    assert.equal(pre.status, 204);
    assert.equal(pre.headers.get("access-control-allow-origin"), "*");
  }
  assert.equal((await a.request("/api/profile")).headers.get("access-control-allow-origin"), null);
  const html = await a.get("/configure");
  assert.match(html, /configure.js\?v=/);
  for (const path of ["/terms", "/logo.png", "/configure.js", "/sw.js", "/app.webmanifest"]) {
    assert.equal((await a.request(path)).status, 200);
  }
  const imp = await fetch(a.base + "/configure", {
    method: "POST",
    body: new URLSearchParams({ config: JSON.stringify(settings), file: "my.json" }),
  });
  assert.match(await imp.text(), /fixture_yt_private/);
  assert.equal((await a.request("/invalid/manifest.json")).status, 400);
  const before = a.calls.length;
  assert.deepEqual((await a.get(inline() + "/catalog/youtube/search/search=ab.json")).metas, []);
  assert.deepEqual((await a.get(inline() + "/catalog/youtube/foreign.json")).metas, []);
  assert.equal(a.calls.length, before);
});

test("parallel film lookup uses one search and keeps alternate runtimes for matching", async (t) => {
  const a = await fixture(t);
  a.flags.alternateRuntime = true;
  const prefix = inline({ ...settings, tmdbKey: "benchmark" });
  await a.start();
  const result = await a.get(prefix + explain);
  assert.equal(result.length.youtubeLengthFilter, "long");
  assert.deepEqual(result.title.otherRuntimes, [900]);
  const searches = () => a.calls.filter((u) => u.pathname.endsWith("/search"));
  assert.equal(searches().length, 1);
  assert.equal(searches()[0].searchParams.get("videoDuration"), "long");
  await a.start("rust", { PARALLEL_MOVIE_SEARCH: "false" });
  const full = await a.get(prefix + explain);
  assert.equal(full.length.youtubeLengthFilter, "any");
  assert.deepEqual(full.matches, result.matches);
  assert.equal(searches().length, 2);
  assert.equal(searches()[1].searchParams.has("videoDuration"), false);
});

test("a newer search cancels a typing pause before it spends quota", async (t) => {
  const a = await fixture(t);
  await a.start("rust", { SEARCH_SETTLE_MS: "350" });
  const search = inline() + "/catalog/youtube/search/search=";
  const first = a.get(search + "moon.json");
  await sleep(70);
  const last = a.get(search + "moon%20station.json");
  const [discarded, result] = await Promise.all([first, last]);
  assert.deepEqual(discarded.metas, []);
  assert.ok(result.metas.length > 0);
  const searches = a.calls.filter((u) => u.pathname.endsWith("/search"));
  assert.deepEqual(
    searches.map((u) => u.searchParams.get("q")),
    ["moon station"],
  );
});

test("expired searches fall back on quota failure and respect cooldown", async (t) => {
  const a = await fixture(t);
  await a.start("rust", { CACHE_SEARCH_TTL: "1s" });
  const prefix = inline();
  assert.equal((await a.get(prefix + explain)).matches.length, 3);
  await sleep(1100);
  a.flags.quota = true;
  const old = await a.get(prefix + explain);
  assert.equal(old.stale, "quota");
  assert.equal(old.matches.length, 3);
  const before = a.calls.length;
  const different = await a.get(inline({ ...settings, movieQuery: "{title} new query" }) + explain);
  assert.equal(different.error.kind, "quota");
  assert.equal(a.calls.length, before);
  a.flags.quota = false;
  await a.get(inline({ ...settings, youtubeKey: "other" }) + movie);
  assert.equal(a.calls.length, before + 2);
});

test("optional indexes use local data, including AniDB to Kitsu mapping", async (t) => {
  const a = await fixture(t);
  mkdirSync(join(a.cwd, "data"));
  writeFileSync(join(a.cwd, "data/title.basics.tsv.gz"), gzipSync("tt1234567\tmovie\tx\tx\t0\t1998\t\\N\t92\tDrama\n"));
  writeFileSync(
    join(a.cwd, "data/anime-offline-database.jsonl"),
    JSON.stringify({ title: "Space Gardens", sources: ["https://anidb.net/anime/8", "https://kitsu.app/anime/7"] }),
  );
  await a.start("rust", { ANIME_DATASET: "on", IMDB_DATASETS: "on" });
  for (let i = 0; i < 50; i++) {
    const health = await a.get("/health");
    if (health.imdb.entries && health.anime.entries) break;
    await sleep(20);
  }
  assert.equal((await a.get(inline() + explain)).title.runtimeSeconds, 5520);
  assert.equal((await a.get(inline() + "/explain/anime/anidb:8:3.json")).matches[0].id, "youtube0053");
});

test("encrypted stream lists survive restart, refresh once, and never leak across saved settings", async (t) => {
  const a = await fixture(t);
  const options = { CACHE_SEARCH_TTL: "1s", CACHE_SWR_TTL: "1m" };
  await a.start("rust", options);
  const created = await a.request("/api/profile", post({ password, config: settings }));
  const prefix = new URL(created.body.installUrl).pathname.split("/manifest")[0];
  const path = prefix + movie;
  const first = await a.get(path);
  assert.equal(first.streams.length, 9);
  const admin = await a.get("/admin/cache", { admin: true });
  assert.equal(admin.entries.responses, 1);
  assert.equal(admin.skippedWrites, 0);
  await a.start("rust", options);
  const restored = await a.request(path);
  assert.equal(restored.headers.get("x-youstream-cache"), "disk");
  assert.deepEqual(restored.body, first);
  await sleep(1100);
  a.calls.length = 0;
  let release;
  const hold = new Promise((r) => {
    release = r;
  });
  a.flags.beforeReply = async (u) => {
    if (u.pathname.endsWith("/search")) await hold;
  };
  a.flags.transform = (u, row) => (u.pathname.endsWith("/search") ? { items: [{ id: { videoId: video } }] } : row);
  try {
    const stale = await Promise.all(Array.from({ length: 8 }, () => a.request(path)));
    for (const result of stale) {
      assert.equal(result.headers.get("x-youstream-cache"), "stale");
      assert.equal(result.body.cacheMaxAge, 0);
      assert.deepEqual(result.body.streams, first.streams);
    }
  } finally {
    release();
  }
  let refreshed;
  for (let i = 0; i < 80; i++) {
    await sleep(20);
    refreshed = await a.get(path);
    if (refreshed.streams.length === 3) break;
  }
  assert.equal(refreshed.streams.length, 3);
  assert.equal(a.calls.filter((u) => u.pathname.endsWith("/search")).length, 1);
  await a.get("/api/profile", {
    method: "PUT",
    cookie: created.cookie,
    body: { config: { ...settings, types: [], anime: false } },
  });
  assert.deepEqual((await a.get(path)).streams, []);
  await a.start("rust", options);
  assert.deepEqual((await a.get(path)).streams, []);
});

test("profile controls disable stale refresh or response storage independently", async (t) => {
  const a = await fixture(t);
  await a.start("rust", { CACHE_SEARCH_TTL: "1s" });
  const strict = inline({ ...settings, staleRefresh: false }) + movie;
  const uncached = inline({ ...settings, streamCacheSeconds: 0 }) + movie;
  await a.get(strict);
  await a.get(uncached);
  assert.equal((await a.request(uncached)).headers.get("x-youstream-cache"), "miss");
  assert.equal((await a.get("/admin/cache", { admin: true })).entries.responses, 1);
  await sleep(1100);
  a.flags.transform = (u, row) => (u.pathname.endsWith("/search") ? { items: [] } : row);
  assert.deepEqual((await a.get(strict)).streams, []);
  assert.equal(a.calls.filter((u) => u.pathname.endsWith("/search")).length, 2);
});

test("an older episode starts one search while secondary metadata is pending", async (t) => {
  const a = await fixture(t);
  await a.start();
  let unblock,
    early = false,
    waiting = true;
  const pending = new Promise((r) => {
    unblock = r;
  });
  a.flags.beforeReply = async (u) => {
    if (u.pathname.endsWith("/search")) {
      early = waiting;
      unblock();
    }
    if (u.pathname.endsWith("/112/episodes")) {
      await Promise.race([pending, sleep(750)]);
      waiting = false;
    }
  };
  const path = "/explain/series/tt7654321:1:3.json";
  const result = await a.get(inline() + path);
  assert.equal(early, true);
  assert.equal(result.title.runtimeSeconds, 22 * 60);
  assert.equal(a.calls.filter((u) => u.pathname.endsWith("/search")).length, 1);
  await a.start("rust", { PARALLEL_EPISODE_SEARCH: "false" });
  await a.get("/admin/cache/all", { method: "DELETE", admin: true });
  a.calls.length = 0;
  waiting = true;
  a.flags.beforeReply = async (u) => {
    if (u.pathname.endsWith("/112/episodes")) {
      await sleep(60);
      waiting = false;
    }
    if (u.pathname.endsWith("/search")) early = waiting;
  };
  assert.deepEqual(await a.get(inline() + path), result);
  assert.equal(early, false);
});

test("optional metadata respects its timeout and an incomplete answer can be retried", async (t) => {
  const a = await fixture(t);
  await a.start("rust", { METADATA_TIMEOUT_MS: "100" });
  const path = inline() + "/explain/series/tt7654321:1:3.json";
  a.flags.beforeReply = async (u) => {
    if (u.pathname.endsWith("/112/episodes")) await sleep(500);
  };
  assert.equal((await a.get(path)).title.runtimeSeconds, 25 * 60);
  delete a.flags.beforeReply;
  assert.equal((await a.get(path)).title.runtimeSeconds, 22 * 60);
});

test("overlapping groups of channels only fetch missing subscriber counts", async (t) => {
  const a = await fixture(t);
  const other = "UC" + "x".repeat(22);
  a.flags.transform = (u, row) => {
    if (u.pathname.includes("/meta/movie/")) row.meta.year = 2022;
    if (u.pathname.endsWith("/videos")) {
      for (const item of row.items) {
        item.snippet.title = item.snippet.title.replaceAll("1998", "2022");
        if (item.id === "youtube0006") item.snippet.channelId = other;
      }
    }
    if (u.pathname.endsWith("/channels"))
      return {
        items: u.searchParams
          .get("id")
          .split(",")
          .map((id) => ({ id, statistics: { subscriberCount: "500000" } })),
      };
    return row;
  };
  await a.start();
  await a.get(inline({ ...settings, maxResults: 1 }) + movie);
  await a.get(inline() + movie);
  const ids = a.calls.filter((u) => u.pathname.endsWith("/channels")).map((u) => u.searchParams.get("id"));
  assert.deepEqual(ids, [channel, other]);
});

test("clearing the cache fences off an in-flight search in memory and on disk", async (t) => {
  const a = await fixture(t);
  await a.start();
  const path = inline() + movie;
  const started = Promise.withResolvers();
  const held = Promise.withResolvers();
  a.flags.beforeReply = async (u) => {
    if (u.pathname.endsWith("/search")) {
      started.resolve();
      await held.promise;
    }
  };
  const old = a.get(path);
  try {
    await Promise.race([started.promise, old.then(() => assert.fail("missing provider search"))]);
    await a.get("/admin/cache/all", { method: "DELETE", admin: true });
  } finally {
    held.resolve();
  }
  assert.equal((await old).streams.length, 9);
  const admin = await a.get("/admin/cache", { admin: true });
  assert.equal(admin.entries.search, 0);
  assert.equal(admin.entries.responses, 0);
  a.flags.transform = (u, row) => (u.pathname.endsWith("/search") ? { items: [] } : row);
  assert.deepEqual((await a.get(path)).streams, []);
  assert.equal(a.calls.filter((u) => u.pathname.endsWith("/search")).length, 2);
});

test("disabling stale fallback also applies to encrypted provider data from a previous run", async (t) => {
  const a = await fixture(t);
  const path = inline() + explain;
  await a.start("rust", { CACHE_SEARCH_TTL: "1s" });
  assert.equal((await a.get(path)).matches.length, 3);
  await a.start("rust", { CACHE_SEARCH_TTL: "1s", CACHE_STALE_TTL: "0" });
  await sleep(1100);
  a.flags.quota = true;
  const expired = await a.get(path);
  assert.equal(expired.error.kind, "quota");
  assert.equal(expired.stale, undefined);
});

test("zero empty-list lifetime cannot prolong a positive list after the result disappears", async (t) => {
  const a = await fixture(t);
  await a.start("rust", { CACHE_SEARCH_TTL: "1s", STREAM_CACHE_MAX_AGE_EMPTY: "0" });
  const path = inline() + movie;
  assert.equal((await a.get(path)).streams.length, 9);
  await sleep(1100);
  a.flags.transform = (u, row) => (u.pathname.endsWith("/search") ? { items: [] } : row);
  assert.deepEqual((await a.get(path)).streams, []);
  assert.deepEqual((await a.get(path)).streams, []);
});
