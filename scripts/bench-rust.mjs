// Compare end-to-end loopback requests against the same delayed providers.
// Both versions get an encrypted profile and a persistent SQLite cache.
import { setup, settings } from "./fixtures.mjs";
import assert from "node:assert/strict";
const trials = Number(process.env.TRIALS || 11);
const delay = Number(process.env.DELAY_MS || 40);
const repeats = Number(process.env.REQUESTS || 150);
const group = 8;
const stats = (values) => {
  const sorted = values.toSorted((a, b) => a - b);
  const pct = (p) => Number(sorted[Math.ceil(sorted.length * p) - 1].toFixed(3));
  return { median: pct(0.5), p95: pct(0.95) };
};
for (const mode of ["node", "rust"]) {
  const app = await setup(delay);
  try {
    await app.start(mode, { CACHE_STORE: "database" });
    const created = await app.request("/api/profile", {
      method: "POST",
      body: { password: "benchmark", config: { ...settings, tmdbKey: "benchmark" } },
    });
    assert.equal(created.status, 201);
    const prefix = new URL(created.body.installUrl).pathname.split("/manifest")[0];
    const movie = prefix + "/stream/movie/tt1234567.json";
    const episode = prefix + "/stream/series/tt7654321:1:3.json";
    const measure = async (path, count = 1) => {
      const start = performance.now();
      const responses = await Promise.all(Array.from({ length: count }, () => app.get(path)));
      const elapsed = performance.now() - start;
      for (const row of responses) assert.equal(row.streams.length, path === movie ? 9 : 3);
      return elapsed;
    };
    const reset = async () => {
      await app.get("/admin/cache/all", { method: "DELETE", admin: true });
      app.calls.length = 0;
    };
    const cold = [],
      series = [],
      burst = [],
      warm = [],
      parallel = [];
    for (let i = 0; i < trials; i++) {
      await reset();
      cold.push(await measure(movie));
      assert.equal(app.calls.length, 4);
      await reset();
      series.push(await measure(episode));
      assert.equal(app.calls.length, 7);
      await reset();
      burst.push(await measure(movie, group));
    }
    const burstCalls = app.calls.length;
    app.calls.length = 0;
    for (let i = 0; i < repeats; i++) warm.push(await measure(movie));
    for (let i = 0; i < Math.max(3, Math.floor(repeats / group)); i++) parallel.push(await measure(movie, group));
    assert.equal(app.calls.length, 0);
    const memory = app.rss();
    await app.start(mode, { CACHE_STORE: "database" });
    const restart = await measure(movie);
    console.log(
      JSON.stringify({
        mode,
        trials,
        delay,
        repeats,
        group,
        movie: stats(cold),
        episode: stats(series),
        coldBurst: stats(burst),
        burstCalls,
        warm: stats(warm),
        warmBurst: stats(parallel),
        restartMs: +restart.toFixed(3),
        restartCalls: app.calls.length,
        sampleRssMiB: memory,
      }),
    );
  } finally {
    await app.close();
  }
}
