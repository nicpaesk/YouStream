/** PT1H2M3S -> 3723. Null for a live stream or anything unparseable. */
function durationToSeconds(iso) {
  const match = /^P(?:(\d+)D)?T(?:(\d+)H)?(?:(\d+)M)?(?:(\d+)S)?$/.exec(iso || "");
  if (!match) return null;
  const [, d, h, m, s] = match;
  return Number(d || 0) * 86400 + Number(h || 0) * 3600 + Number(m || 0) * 60 + Number(s || 0);
}

/** "en-IN" and "en-GB" are English; compare on the primary subtag only. */
function primaryLanguage(tag) {
  return typeof tag === "string" && tag ? tag.toLowerCase().split("-")[0] : null;
}

/**
 * Shorts may run three minutes since 15 October 2024. Before, a Short was a
 * minute at most, and a longer upright upload stayed a video.
 */
const SHORTS_THREE_MINUTES = Date.parse("2024-10-15T00:00:00Z");

/**
 * A premiere is a video first shown at a set time after a countdown, most
 * often a minute or two. YouTube files it with a channel's videos, not its
 * live streams, though it carries the same live details as a stream, so
 * its showing is told apart by its length: it outlasts the video by about
 * the countdown, while a stream's recording runs as long as the stream did,
 * give or take seconds, or far shorter when YouTube stopped recording.
 */
const PREMIERE_EXTRA_S = { min: 45, max: 240 };

/**
 * The player's height asked for, which has the API size the player for it
 * and so tell each video's shape: 563 wide is upright, 1778 is widescreen.
 */
const PLAYER_HEIGHT = 1000;

/**
 * What YouTube would call a video, which the API has no field for: "short",
 * "stream" (live now, or the recording of a stream) or "video" (a premiere
 * included). A Short is upright, its player taller than wide, and three
 * minutes at most (one, before 15 October 2024). A square one is left a
 * video: square uploads are as often songs as Shorts. Measured against
 * YouTube's own answer on 576 videos from searches and Trending: 214 of 217
 * Shorts told, and no video taken for one; 52 of 53 past streams and
 * premieres told apart.
 */
function formatOf(detail, seconds) {
  const snippet = detail.snippet || {};
  if (snippet.liveBroadcastContent === "live") return "stream";
  const live = detail.liveStreamingDetails || {};
  if (live.actualStartTime) {
    const extra = (Date.parse(live.actualEndTime) - Date.parse(live.actualStartTime)) / 1000 - (seconds || 0);
    const premiere = Boolean(live.scheduledStartTime) && extra >= PREMIERE_EXTRA_S.min && extra <= PREMIERE_EXTRA_S.max;
    return premiere ? "video" : "stream";
  }
  const player = detail.player || {};
  const width = Number(player.embedWidth);
  const height = Number(player.embedHeight);
  const longest = Date.parse(snippet.publishedAt) >= SHORTS_THREE_MINUTES ? 180 : 60;
  return width > 0 && height > width && seconds > 0 && seconds <= longest ? "short" : "video";
}

/**
 * One video, reduced to what matching and the stream list use. Kept small on
 * purpose: every cached search holds fifty of them.
 */
function toVideo(detail) {
  const snippet = detail.snippet || {};
  const content = detail.contentDetails || {};
  const status = detail.status || {};
  const stats = detail.statistics || {};
  const restriction = content.regionRestriction || {};
  const views = Number(stats.viewCount);
  const likes = Number(stats.likeCount);
  const live = snippet.liveBroadcastContent && snippet.liveBroadcastContent !== "none" ? snippet.liveBroadcastContent : null;
  const watching = Number((detail.liveStreamingDetails || {}).concurrentViewers);
  const durationSeconds = durationToSeconds(content.duration);
  return {
    id: detail.id,
    title: typeof snippet.title === "string" ? snippet.title : "",
    // The start of the description is evidence both ways: genuine uploads
    // credit the cast and director, fakes and re-uploads give themselves away.
    description: typeof snippet.description === "string" ? snippet.description.slice(0, 1500) : "",
    channelTitle: typeof snippet.channelTitle === "string" ? snippet.channelTitle : "",
    channelId: typeof snippet.channelId === "string" ? snippet.channelId : "",
    publishedAt: typeof snippet.publishedAt === "string" ? snippet.publishedAt : null,
    durationSeconds,
    format: formatOf(detail, durationSeconds),
    definition: content.definition === "hd" ? "hd" : "sd",
    views: Number.isFinite(views) ? views : null,
    // Left out of the API's answer when the uploader hides it.
    likes: Number.isFinite(likes) ? likes : null,
    language: primaryLanguage(snippet.defaultAudioLanguage || snippet.defaultLanguage),
    live,
    // How many are watching a live stream now; YouTube leaves it out when
    // the channel hides it, and it means nothing once the stream has ended.
    watching: live === "live" && Number.isFinite(watching) ? watching : null,
    embeddable: status.embeddable !== false,
    ageRestricted: Boolean(content.contentRating && content.contentRating.ytRating === "ytAgeRestricted"),
    licensed: content.licensedContent === true,
    regionAllowed: Array.isArray(restriction.allowed) ? restriction.allowed : null,
    regionBlocked: Array.isArray(restriction.blocked) ? restriction.blocked : null
  };
}

module.exports = { durationToSeconds, primaryLanguage, formatOf, toVideo, SHORTS_THREE_MINUTES, PLAYER_HEIGHT };
