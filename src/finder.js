const { parseStreamId, contentKind } = require("./ids");
const { resolveTitle } = require("./metadata");
const { searchVideos } = require("./youtube");
const { searchMsFor } = require("./cache");
const { hostConfig } = require("./hostConfig");
const { durationWindow, searchDuration, evaluate, prepareExclusions, rankMatches } = require("./matching");
const { effectiveTmdbKey } = require("./config");
const { buildQuery } = require("./query");

/**
 * From a stream id to the YouTube videos that are that film or episode:
 *
 *   id -> what it is (title, year, runtime, episode)    metadata/
 *      -> one YouTube search, of the right length        youtube.js
 *      -> every result judged, the matches ranked        matching.js
 */

/**
 * Everything learned on the way, so the stream handler can answer and the
 * explain endpoint can show its working.
 *
 * @returns {Promise<{ status: string, parsed?, title?, window?, query?,
 *   cached?: boolean, stale?: string, evaluations?: object[],
 *   matches?: object[], error? }>}
 *   `stale` names the failure an out-of-date cached search stood in for.
 */
/**
 * A video the host has been asked not to offer (BLOCKED_VIDEOS,
 * BLOCKED_CHANNELS): never a match, whatever it is.
 */
function isBlocked(video, legal = hostConfig.legal) {
  return legal.blockedVideos.includes(video.id) || legal.blockedChannels.includes(video.channelId);
}

async function findVideos(rawId, settings) {
  const parsed = parseStreamId(rawId);
  if (!parsed) return { status: "unsupported id" };
  const kind = contentKind(parsed);
  if (kind === "anime" ? !settings.anime : !settings.types.includes(kind)) return { status: "type switched off", parsed };

  let title;
  try {
    title = await resolveTitle(parsed, { tmdbKey: effectiveTmdbKey(settings), region: settings.region, animeSource: settings.animeSource });
  } catch (err) {
    return { status: "title lookup failed", parsed, error: { kind: err.kind, message: err.message } };
  }
  if (!title) return { status: "unknown title", parsed };

  const window = durationWindow(title, settings);
  const query = buildQuery(title, settings);

  let search;
  try {
    search = await searchVideos({
      apiKey: settings.youtubeKey,
      q: query,
      regionCode: settings.region || undefined,
      relevanceLanguage: settings.audioLanguage || undefined,
      videoDuration: searchDuration(window),
      embeddableOnly: settings.embeddableOnly,
      freshMs: searchMsFor(title)
    });
  } catch (err) {
    return { status: "search failed", parsed, title, window, query, error: { kind: err.kind, message: err.message } };
  }

  const exclusions = prepareExclusions(title, settings);
  const evaluations = search.videos.map((video) =>
    isBlocked(video) ? { video, ok: false, reason: "blocked on this server" } : evaluate(video, title, window, settings, exclusions)
  );
  const matches = rankMatches(evaluations).slice(0, settings.maxResults);
  const result = { status: "ok", parsed, title, window, query, cached: search.cached, evaluations, matches };
  if (search.stale) result.stale = search.stale;
  return result;
}

module.exports = { findVideos, buildQuery, isBlocked };
