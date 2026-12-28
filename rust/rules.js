// Pure transformations shared with the Node add-on. Rust supplies data as
// JSON arguments to dispatch. User templates never become executable code.
const config = require("./config");
const manifest = require("./manifest");
const catalogs = require("./catalogs");
const items = require("./items");
const { formatDuration, formatOffset, fold, hasPhrase } = require("./text");
const { dependsOnChannel, cameOutFor } = require("./resolution");
const match = require("./matching");

function describe(e) {
  const v = e.video;
  return {
    id: v.id, url: "https://www.youtube.com/watch?v=" + v.id, title: v.title, channel: v.channelTitle,
    duration: v.durationSeconds ? formatDuration(v.durationSeconds) : null,
    durationSeconds: v.durationSeconds, views: v.views, language: v.language,
    ...(e.ok ? { offset: e.offsetSeconds === null ? null : formatOffset(e.offsetSeconds), score: e.score, matchedBy: e.how }
             : { reason: e.reason })
  };
}

function catalogPlan({settings, id, search}) {
  const interactive = id === manifest.SEARCH_CATALOG_ID;
  const entry = interactive ? {
    kind: "search", q: catalogs.tidy(search, catalogs.MAX_QUERY_LENGTH, {ellipsis:false}),
    sort: settings.searchSort, length: settings.searchLength, within: "any"
  } : settings.catalogs.find(c => c.id === id);
  if (!entry || (interactive && !settings.search)) return null;
  const {kind, types, filter} = entry;
  const length = catalogs.lengthOf(entry.length);
  const params = {};
  let endpoint;
  if (kind === "search") {
    endpoint = "search";
    const period = catalogs.PERIODS.find(p => p.id === entry.within)?.ms;
    Object.assign(params, {
      q: entry.q, order: entry.sort, type: "video", regionCode: settings.region,
      relevanceLanguage: settings.audioLanguage, safeSearch: settings.safeSearch,
      videoDuration: types && catalogs.onlyShorts(types) ? "short" : length.youtube,
      videoEmbeddable: settings.embeddableOnly ? "true" : null,
      publishedAfter: period ? new Date(Math.floor((Date.now() - period) / 3600000) * 3600000).toISOString() : null
    });
  } else if (kind === "trending") {
    endpoint = "videos";
    params.chart = "mostPopular";
    params.regionCode = settings.region;
    params.videoCategoryId = catalogs.TRENDING.find(t => t.id === entry.trending).category;
  } else {
    endpoint = "playlistItems";
    if (kind === "playlist") params.playlistId = entry.playlist;
    else {
      const show = catalogs.CHANNEL_SHOWS.find(t => t.id === (types.length === 1 ? types[0] : "all"));
      params.playlistId = (entry.sort === "viewCount" ? show.popular : show.playlist) + entry.channel.slice(2);
    }
  }
  return {
    endpoint, params, filter,
    formats: types && !(kind === "channel" && types.length === 1)
      ? catalogs.VIDEO_TYPES.filter(t => types.includes(t.id)).map(t => t.format) : null,
    ranges: length.trims || (kind !== "search" && length.id !== "any") ? length.ranges : null,
    refresh: interactive ? 120 : Math.round(config.refreshMs(settings.catalogRefresh) / 1000)
  };
}

function previews({videos, plan, settings, type}) {
  return videos.filter(v => {
    if (v.live === "upcoming" || match.regionBlocked(v, settings.region) || (settings.embeddableOnly && !v.embeddable)) return false;
    if (plan.formats && !plan.formats.includes(v.format)) return false;
    if (plan.ranges && v.durationSeconds && !plan.ranges.some(([lo, hi]) =>
      v.durationSeconds >= lo && (hi == null || v.durationSeconds <= hi))) return false;
    if (!plan.filter) return true;
    const {scope, mode, words} = plan.filter;
    const text = fold([v.title, v.channelTitle, scope === "title" ? "" : v.description].join("\n"));
    const found = words.some(word => {
      const w = fold(word);
      return [w, w + "s", w.replace(/ /g, "")].some(form => hasPhrase(text, form));
    });
    return found === (mode === "include");
  }).map(v => items.toMetaPreview(items.toPreview(v), type === items.LEGACY_TYPE ? {type, id: items.LEGACY_PREFIX + v.id} : {}));
}

const operations = {
  configure: input => require("./configurePage").renderConfigurePage(input),
  terms: input => require("./termsPage").renderTermsPage(input),
  settings: ({raw, baseUrl, serverTmdb}) => {
    // Only the presence of the host key is needed to advertise the prefix.
    process.env.TMDB_API_KEY = serverTmdb ? "available" : "";
    const settings = config.normalizeConfig(raw);
    return {settings, compact: config.compactConfig(settings), manifest: manifest.buildManifest(settings, baseUrl)};
  },
  parseSource: ({input,kind}) => catalogs.parseSourceLink(input,kind),
  source: entry => catalogs.normalizeEntry(entry),
  catalogPlan, previews,
  videos: ({details}) => details.map(items.toItem),
  meta: ({item, dislikes, id, type}) => items.toFullMeta(item, dislikes, {id,type}),
  plan: ({title, settings}) => {
    const w = match.durationWindow(title, settings);
    const duration = match.searchDuration(w);
    const length = {
      basis: w.basis, runtime: w.target ? formatDuration(w.target) : null,
      margin: w.margin ? config.formatMargin(w.margin) : null,
      from: formatDuration(w.min), to: formatDuration(w.max),
      youtubeLengthFilter: duration || "any"
    };
    if (w.spans.length > 1) length.spans = w.spans.map(([a,b]) => formatDuration(a) + " to " + formatDuration(b));
    return {query: require("./query").buildQuery(title, settings), window:w, length, duration};
  },
  evaluate: ({title, settings, window, videos, explain}) => {
    const checks = match.prepareExclusions(title, settings);
    const all = videos.map(v => v.blocked ? {video:v, ok:false, reason:"blocked on this server"}
      : match.evaluate(v, title, window, settings, checks));
    const matches = match.rankMatches(all).slice(0, settings.maxResults);
    if (explain) return {matches:matches.map(describe), rejected:all.filter(e => !e.ok).map(describe)};
    return {matches, channels:channels(matches, title)};
  },
  item: v => ({matches:[{video:v}], channels:channels([{video:v}], null)}),
  streams: ({matches, title, settings, counts}) => {
    for (const {video} of matches) video.subscribers = counts[video.channelId];
    return require("./streams").toStreams(matches, settings, title);
  }
};
function channels(matches, title) {
  return [...new Set(matches.filter(m => dependsOnChannel(m.video, cameOutFor(title))).map(m => m.video.channelId).filter(Boolean))].sort();
}
function dispatch(op, arg) {
  return JSON.stringify(operations[op](JSON.parse(arg)));
}
