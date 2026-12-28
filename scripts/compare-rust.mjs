// Run from the repository root with Node 24 and release builds that use
// loopback-fixtures. Set NODE_ROOT to an unmodified checkout with npm ci,
// PRIOR_FIXTURE_BIN to the earlier Rust build and RUST_FIXTURE_BIN to the
// native build. Omit PRIOR_FIXTURE_BIN for a two-way comparison in CI.
// Output is JSON. No production API requests or profile data are involved.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { resolve } from "node:path";
import { settings, setup } from "./fixtures.mjs";

function option(name, fallback, min) {
  const value = Number(process.env[name] ?? fallback);
  assert.ok(Number.isSafeInteger(value) && value >= min, "Invalid " + name);
  return value;
}

const trials = option("TRIALS", 11, 1);
const delay = option("DELAY_MS", 40, 0);
const requests = option("REQUESTS", 80, 1);
const group = 8;
const variants = [{ name: "node" }];
if (process.env.PRIOR_FIXTURE_BIN) variants.push({ name: "prior", binary: process.env.PRIOR_FIXTURE_BIN });
if (!process.argv.includes("--baseline-only")) {
  variants.push({ name: "native", binary: process.env.RUST_FIXTURE_BIN || "target/release/youstream-fixtures" });
}
assert.ok(variants.length >= 2, "A comparison requires a fixture binary");
for (const { binary } of variants) {
  if (binary) assert.match(execFileSync(resolve(binary), ["--version"], { encoding: "utf8" }), /\(fixtures\)\s*$/);
}

function stats(samples) {
  const sorted = samples.toSorted((a, b) => a - b);
  const pct = (p) => Number(sorted[Math.ceil(sorted.length * p) - 1].toFixed(3));
  return { n: sorted.length, median: pct(0.5), p95: pct(0.95) };
}

// Timings include HTTP and decoding the response, but no validation, cache
// resets, password creation or process startup. A burst finishes only when
// all eight clients have received their stream lists.
async function measure(t, expected, scenario, resource, count, record) {
  const { app, paths } = t;
  const start = performance.now();
  const replies = await Promise.all(Array.from({ length: count }, () => app.request(paths[resource])));
  const elapsed = performance.now() - start;
  for (const { status, body } of replies) {
    assert.equal(status, 200);
    assert.equal(body.streams.length, t.rows[resource]);
    if (scenario === "providerOnlyMovie") {
      assert.equal(body.cacheMaxAge, 0);
      assert.deepEqual(body.streams, expected[resource].streams);
    } else {
      expected[resource] ??= body;
      assert.deepEqual(body, expected[resource]);
    }
  }
  if (record) (t.samples[scenario] ??= []).push(elapsed);
}

async function start(t, extra = {}) {
  // setup() reads this variable when spawning a Rust server. Each child
  // has an isolated database and mock, and starts sequentially.
  if (t.binary) process.env.RUST_FIXTURE_BIN = t.binary;
  await t.app.start(t.binary ? "rust" : "node", { CACHE_STORE: "database", ...extra });
}

async function compare(tmdb) {
  // Preserve the published benchmark's three playback choices when TMDB
  // is enabled. The YouTube-only profile uses the two default choices.
  const config = tmdb ? { ...settings, tmdbKey: "benchmark" } : { youtubeKey: settings.youtubeKey };
  const rows = tmdb ? { movie: 9, episode: 3 } : { movie: 6, episode: 2 };
  const expected = {};
  const tests = [];
  try {
    for (const variant of variants) {
      const t = { ...variant, app: await setup(delay), samples: {}, calls: {}, searches: {}, rows };
      tests.push(t);
      await start(t);
      const profile = await t.app.request("/api/profile", {
        method: "POST",
        body: { password: "benchmark", config },
      });
      assert.equal(profile.status, 201);
      const prefix = new URL(profile.body.installUrl).pathname.split("/manifest")[0];
      t.paths = {
        movie: prefix + "/stream/movie/tt1234567.json",
        episode: prefix + "/stream/series/tt7654321:1:3.json",
      };
    }

    // One excluded warmup per case. Rotate execution order across trials
    // without overlapping any two servers' workloads.
    for (let i = 0; i <= trials; i++) {
      for (let j = 0; j < tests.length; j++) {
        const t = tests[(i + j) % tests.length];
        for (const [scenario, resource, count] of [
          ["coldMovie", "movie", 1],
          ["coldEpisode", "episode", 1],
          ["coldBurst", "movie", group],
        ]) {
          await t.app.get("/admin/cache/all", { method: "DELETE", admin: true });
          const { calls } = t.app;
          calls.length = 0;
          await measure(t, expected, scenario, resource, count, i > 0);
          const searches = calls.filter((u) => u.pathname.endsWith("/search")).length;
          assert.ok(searches > 0, "The cold lookup unexpectedly hit a cache");
          if (i > 0) {
            (t.calls[scenario] ??= []).push(calls.length);
            (t.searches[scenario] ??= []).push(searches);
          }
        }
      }
    }

    const results = {};
    for (const t of tests) {
      const { app } = t;
      app.calls.length = 0;
      for (let i = 0; i < requests; i++) await measure(t, expected, "warmMovie", "movie", 1, true);
      for (let i = 0; i < Math.ceil(requests / group); i++)
        await measure(t, expected, "warmBurst", "movie", group, true);
      assert.equal(app.calls.length, 0);
      const rssMiB = app.rss();
      await start(t);
      await measure(t, expected, "restartMovie", "movie", 1, true);
      const restartCalls = app.calls.length;
      assert.equal(restartCalls, 0, "The disk cache did not survive a graceful restart");
      // Make sure this measures rebuilding streams from cached provider
      // data even on a server with persistent final responses.
      await start(t, { STREAM_CACHE_MAX_AGE: "0s" });
      await app.get("/admin/cache/all", { method: "DELETE", admin: true });
      await measure(t, expected, "providerOnlyMovie", "movie", 1, false);
      app.calls.length = 0;
      for (let i = 0; i < requests; i++) await measure(t, expected, "providerOnlyMovie", "movie", 1, true);
      assert.equal(app.calls.length, 0, "Unexpected provider call when rendering cached candidates");
      const summary = (table) => Object.fromEntries(Object.entries(table).map(([k, v]) => [k, stats(v)]));
      results[t.name] = {
        latencyMs: summary(t.samples),
        providerCalls: summary(t.calls),
        youTubeSearchCalls: summary(t.searches),
        restartCalls,
        rssMiB,
      };
    }
    return results;
  } finally {
    await Promise.all(tests.map((t) => t.app.close()));
  }
}

console.log(
  JSON.stringify(
    {
      trials,
      delayMs: delay,
      requests,
      group,
      defaultProfile: await compare(false),
      tmdbProfile: await compare(true),
    },
    null,
    2,
  ),
);
