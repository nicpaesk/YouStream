// Compare expired responses with and without background refresh on the same
// native build. Separate profile keys give each policy its own search cache.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { resolve } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { settings, setup } from "./fixtures.mjs";

const binary = resolve(process.env.RUST_FIXTURE_BIN || "target/release/youstream-fixtures");
assert.match(execFileSync(binary, ["--version"], { encoding: "utf8" }), /\(fixtures\)\s*$/);
const delayMs = 40;
const trials = 15;
const app = await setup(delayMs);

async function profile(staleRefresh) {
  const config = { ...settings, youtubeKey: settings.youtubeKey + String(staleRefresh), staleRefresh };
  const created = await app.request("/api/profile", { method: "POST", body: { config, password: "benchmark" } });
  assert.equal(created.status, 201);
  return new URL(created.body.installUrl).pathname.split("/manifest")[0] + "/stream/movie/tt1234567.json";
}

function summary(values) {
  values.sort((a, b) => a - b);
  const pct = (p) => Number(values[Math.ceil(values.length * p) - 1].toFixed(3));
  return { n: values.length, median: pct(0.5), p95: pct(0.95) };
}

try {
  await app.start("rust", { CACHE_SEARCH_TTL: "1s", CACHE_SWR_TTL: "1m" });
  const paths = { wait: await profile(false), background: await profile(true) };
  const baseline = await app.get(paths.wait);
  assert.equal(baseline.streams.length, 9);
  assert.deepEqual(await app.get(paths.background), baseline);
  const elapsed = { wait: [], background: [] };
  for (let i = 0; i <= trials; i++) {
    await sleep(1100);
    app.calls.length = 0;
    const order = Object.keys(paths);
    if (i % 2) order.reverse();
    for (const mode of order) {
      const start = performance.now();
      const reply = await app.request(paths[mode]);
      const ms = performance.now() - start;
      assert.equal(reply.status, 200);
      assert.equal(reply.headers.get("x-youstream-cache"), mode === "wait" ? "miss" : "stale");
      assert.deepEqual(reply.body.streams, baseline.streams);
      assert.equal(reply.body.cacheMaxAge, mode === "wait" ? baseline.cacheMaxAge : 0);
      if (i > 0) elapsed[mode].push(ms);
    }
    // Confirm refresh and count searches outside the timed interval.
    await sleep(200);
    const fresh = await app.request(paths.background);
    assert.equal(fresh.headers.get("x-youstream-cache"), "hit");
    assert.deepEqual(fresh.body, baseline);
    const searches = app.calls.filter((u) => u.pathname.endsWith("/search"));
    assert.equal(searches.length, 2);
    assert.equal(new Set(searches.map((u) => u.searchParams.get("key"))).size, 2);
  }
  console.log(
    JSON.stringify(
      {
        delayMs,
        searchTtlSeconds: 1,
        searchesPerProfilePerTrial: 1,
        latencyMs: { wait: summary(elapsed.wait), background: summary(elapsed.background) },
      },
      null,
      2,
    ),
  );
} finally {
  await app.close();
}
