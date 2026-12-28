// Local fixtures shared by the differential tests and the latency benchmark.
// Only synthetic credentials and temporary databases are used.
import { once } from "node:events";
import { createServer } from "node:http";
import { spawn } from "node:child_process";
import { randomBytes } from "node:crypto";
import { readFileSync, mkdtempSync, rmSync, mkdirSync } from "node:fs";
import { resolve, join } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import assert from "node:assert/strict";

export const channel = "UC" + "z".repeat(22);
export const video = "youtube0001";
export const settings = {
  youtubeKey: "fixture_yt_private",
  playback: ["app", "youtube", "smarttube"],
  catalogs: [
    { q: "museum" },
    { trending: "all" },
    { channel, name: "Film Archives" },
    { playlist: "PLabcdefghijklmnop", name: "History" },
  ],
};
export const inline = (cfg = settings) => "/" + encodeURIComponent(JSON.stringify(cfg));
const idOf = (n) => "youtube" + String(n).padStart(4, "0");

function detail(id) {
  const i = Number(id.slice(-4));
  let title = "Moon Station (1998) Full Movie";
  if (i === 2) title += " | Trailer";
  if (i === 3) title = "Moon Station II 1998";
  if (i === 4) title = "Moon Station 2005";
  if (i === 5) title = "Moon Station (1998) | Review";
  if (i === 6) title = "Moon Station (1998) Hindi Dubbed";
  if (i >= 7 && i < 50) title = "Moon Station (1998) | Behind the Scenes";
  if (i === 50) title = "Moon Station (1998) 1080p";
  if (i === 51) title = "Planet Earth S01E03 | Rain Clouds";
  if (i === 52) title = "Planet Earth S02E03 | Rain Clouds";
  if (i === 53) title = "Space Gardens S01E03 | Night Train";
  if (i === 54) title = "Moon Station (1998) Full Movie";
  return {
    id,
    snippet: {
      title,
      channelId: channel,
      channelTitle: "Film Archives",
      description: "A restored classic from our collection.",
      tags: ["NASA", "astronomy"],
      categoryId: "1",
      defaultAudioLanguage: "en-US",
      publishedAt: "2022-01-03T08:00:00Z",
    },
    status: { embeddable: true },
    statistics: { viewCount: String(150000 - i), likeCount: "4500" },
    contentDetails: {
      duration: i >= 51 && i <= 53 ? "PT22M" : "PT1H30M",
      licensedContent: true,
      definition: "hd",
      ...(i === 54 ? { contentRating: { ytRating: "ytAgeRestricted" } } : {}),
    },
  };
}
function provider(u) {
  const p = u.pathname,
    args = u.searchParams;
  if (p.includes("/meta/movie/"))
    return {
      meta: { name: "Moon Station", year: 1998, cast: ["Space Explorer"], runtime: "90 min", moviedb_id: 98 },
    };
  if (p.includes("/meta/series/"))
    return {
      meta: {
        name: "Planet Earth",
        year: 2001,
        runtime: "25m",
        moviedb_id: 200,
        videos: [{ season: 1, episode: 3, name: "Rain Clouds", released: "2001-02-01T00:00:00.000Z" }],
      },
    };
  if (p.includes("/lookup/shows")) return { id: 112 };
  if (p.endsWith("/112/episodes"))
    return [
      { season: 1, number: 3, runtime: 22 },
      { season: 1, number: 2, runtime: 23 },
    ];
  if (p.endsWith("/3/movie/98"))
    return {
      title: "Moon Station",
      release_date: "1998-06-02",
      runtime: 90,
      external_ids: { imdb_id: "tt1234567" },
    };
  if (p.endsWith("/3/tv/200"))
    return {
      name: "Planet Earth",
      first_air_date: "2001-01-01",
      external_ids: { imdb_id: "tt7654321" },
      seasons: [{ season_number: 1, episode_count: 3 }],
    };
  if (p.endsWith("/season/1"))
    return {
      episodes: [
        { episode_number: 2, runtime: 23 },
        { episode_number: 3, name: "Rain Clouds", air_date: "2001-02-01", runtime: 22 },
      ],
    };
  if (p.endsWith("/configuration")) return { images: {} };
  if (p.endsWith("/anime/7"))
    return {
      data: { attributes: { titles: { en: "Space Gardens" }, episodeLength: 22, startDate: "2008-05-01" } },
    };
  if (p.endsWith("/anime/7/episodes"))
    return {
      data: [{ attributes: { canonicalTitle: "Night Train", number: 3, length: 22, airdate: "2008-05-10" } }],
    };
  if (p.includes("graphql.anilist.co"))
    return { data: { Media: { title: { english: "Space Gardens" }, duration: 22, startDate: { year: 2008 } } } };
  if (p.endsWith("/search")) {
    const query = args.get("q");
    const numbers = query.includes("Planet Earth")
      ? [51, 52]
      : query.includes("Space Gardens")
        ? [53]
        : args.has("pageToken")
          ? [50, 54]
          : Array.from({ length: 50 }, (_, i) => i + 1);
    return {
      items: numbers.map((i) => ({ id: { videoId: idOf(i) } })),
      nextPageToken: args.has("pageToken") ? null : "second",
    };
  }
  if (p.endsWith("/videos")) return { items: (args.get("id") || video).split(",").map(detail).reverse() };
  if (p.endsWith("/channels"))
    return {
      items: [{ id: channel, snippet: { title: "Film Archives" }, statistics: { subscriberCount: "500000" } }],
    };
  if (p.endsWith("/playlists")) return { items: [{ id: "PLabcdefghijklmnop", snippet: { title: "History" } }] };
  if (p.endsWith("/playlistItems")) return { items: [{ contentDetails: { videoId: video } }] };
  if (p.endsWith("/votes")) return { dislikes: 42 };
  return null;
}
async function listen(server) {
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  return server.address().port;
}
export async function setup(delay = 0) {
  mkdirSync("target", { recursive: true });
  const cwd = mkdtempSync(resolve("target/integration-"));
  const calls = [];
  const flags = {};
  let processHandle,
    logs = "";
  const mock = createServer(async (req, res) => {
    const u = new URL(req.url, "http://127.0.0.1");
    calls.push(u);
    if (flags.beforeReply) await flags.beforeReply(u);
    if (delay) await sleep(delay);
    let response = provider(u);
    if (flags.transform) response = flags.transform(u, response);
    if (flags.alternateRuntime && u.pathname.endsWith("/3/movie/98")) response.runtime = 15;
    if (flags.quota && u.pathname.endsWith("/search")) {
      res.statusCode = 403;
      response = { error: { errors: [{ reason: "quotaExceeded" }] } };
    } else if (flags.outage) {
      res.statusCode = 503;
      response = { error: {} };
    } else if (!response) {
      res.statusCode = 404;
      response = {};
    }
    res.setHeader("content-type", "application/json");
    res.end(JSON.stringify(response));
  });
  const fixtures = await listen(mock);
  const temp = createServer();
  const port = await listen(temp);
  await new Promise((resolve) => temp.close(resolve));
  const base = "http://127.0.0.1:" + port;
  const env = {
    PATH: process.env.PATH,
    HOME: cwd,
    PORT: String(port),
    HOST: "127.0.0.1",
    PUBLIC_BASE_URL: base,
    FIXTURE_PORT: String(fixtures),
    SECRET_KEY: randomBytes(32).toString("hex"),
    DATABASE_URL: "sqlite://./data/store.db",
    CACHE_ADMIN_TOKEN: "private-admin",
    IMDB_DATASETS: "off",
    ANIME_DATASET: "off",
    SEARCH_SETTLE_MS: "0",
  };
  const request = async (path, { method = "GET", body, cookie, admin, ...opts } = {}) => {
    const headers = {
      ...(body ? { "Content-Type": "application/json" } : {}),
      ...(cookie ? { cookie } : {}),
      ...(admin ? { authorization: "Bearer " + env.CACHE_ADMIN_TOKEN } : {}),
      ...opts.headers,
    };
    const r = await fetch(base + path, {
      method,
      headers,
      body: body ? JSON.stringify(body) : undefined,
      signal: AbortSignal.timeout(10000),
    });
    const content = await r.text();
    return {
      status: r.status,
      headers: r.headers,
      cookie: r.headers.get("set-cookie")?.split(";")[0],
      body: content && r.headers.get("content-type")?.includes("json") ? JSON.parse(content) : content,
    };
  };
  async function stop() {
    if (processHandle && processHandle.exitCode == null && processHandle.signalCode == null) {
      processHandle.kill("SIGTERM");
      await once(processHandle, "exit");
    }
    processHandle = null;
  }
  async function start(mode = "rust", extra = {}) {
    await stop();
    const opts = { cwd, env: { ...env, ...extra }, stdio: ["ignore", "pipe", "pipe"] };
    const nodeRoot = resolve(process.env.NODE_ROOT || ".");
    processHandle =
      mode === "rust"
        ? spawn(resolve(process.env.RUST_FIXTURE_BIN || "target/release/youstream-fixtures"), [], opts)
        : spawn(
            process.execPath,
            [
              "-e",
              [
                "const real=fetch;",
                "global.fetch=(url,options)=>real('http://127.0.0.1:'+process.env.FIXTURE_PORT+'/'+String(url).replace(/^https:\\/\\//,''),options);",
                "require(" + JSON.stringify(join(nodeRoot, "start.js")) + ");",
              ].join("\n"),
            ],
            opts,
          );
    logs = "";
    processHandle.on("error", (err) => {
      logs += err.message;
    });
    for (const pipe of [processHandle.stdout, processHandle.stderr])
      pipe.on("data", (b) => {
        logs = (logs + b).slice(-4096);
      });
    for (let i = 0; i < 120; i++) {
      if (processHandle.exitCode !== null) break;
      try {
        const r = await request("/health");
        if (r.body.ok && r.body.profiles === "ready") return;
      } catch {}
      await sleep(30);
    }
    throw Error("startup failed " + logs);
  }
  async function get(path, opts) {
    const r = await request(path, opts);
    assert.equal(r.status, 200, JSON.stringify(r.body).slice(0, 200));
    return r.body;
  }
  async function close() {
    await stop();
    mock.closeAllConnections();
    await new Promise((resolve) => mock.close(resolve));
    rmSync(cwd, { recursive: true, force: true });
  }
  function rss() {
    if (process.platform !== "linux") return null;
    const kb = readFileSync("/proc/" + processHandle.pid + "/status", "utf8").match(/VmRSS:\s+(\d+)/);
    return kb ? Math.round((Number(kb[1]) / 1024) * 10) / 10 : null;
  }
  return { base, calls, flags, request, get, start, stop, close, cwd, rss, logs: () => logs };
}
