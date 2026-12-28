// Load the server's normalized settings before the original form initializes.
// Assign DOM properties only. A title, template or key is always plain data.
(() => {
  const el = (id) => document.getElementById(id);
  const load = (id) => JSON.parse(el(id).textContent);
  const { settings: s, editing, imported, hostSettle, serverTmdb } = load("instance-data");
  const page = load("page-data");
  page.isReconfigure = editing;
  page.profile.imported = imported;
  el("page-data").textContent = JSON.stringify(page);
  el("youtube-data").textContent = JSON.stringify({ ...load("youtube-data"), catalogs: s.catalogs });
  if (serverTmdb) el("host-tmdb").hidden = false;
  el("agree").checked = editing;
  const fields = {
    "youtube-key": "youtubeKey",
    "tmdb-key": "tmdbKey",
    "anime-source": "animeSource",
    "max-results": "maxResults",
    region: "region",
    "audio-language": "audioLanguage",
    "min-views": "minViews",
    "movie-query": "movieQuery",
    "episode-query": "episodeQuery",
    "format-preset": "format",
    "name-template": "nameTemplate",
    "description-template": "descriptionTemplate",
    "search-sort": "searchSort",
    "safe-search": "safeSearch",
  };
  for (const [id, key] of Object.entries(fields)) el(id).value = s[key];
  if (el("tmdb-fold")) el("tmdb-fold").open = !!s.tmdbKey;
  if (s.youtubeKey) el("keys-card").querySelector("details").open = false;
  el("exclude").value = s.exclude.join(", ");
  el("exclude-description").value = s.excludeDescription.join(", ");
  for (const type of ["movie", "series"]) el("type-" + type).checked = s.types.includes(type);
  el("type-anime").checked = s.anime;
  el("anime-source-field").hidden = !s.anime;
  el("official-only").checked = s.officialOnly;
  el("embeddable-only").checked = s.embeddableOnly;
  el("yt-search").checked = s.search;
  el("search-length").dataset.length = s.searchLength;
  el("refresh-unit").value = s.catalogRefresh.unit;
  el("refresh-value").value = s.catalogRefresh.value;
  for (const row of document.querySelectorAll("[data-margin]")) {
    const m = s[row.dataset.margin];
    row.querySelector(".margin-value").value = m.value;
    row.querySelector(".margin-unit").value = m.unit;
  }
  const rows = [...el("pb-options").querySelectorAll("[data-option]")];
  const rank = (r) => (s.playback.includes(r.dataset.option) ? s.playback.indexOf(r.dataset.option) : rows.length);
  rows
    .sort((a, b) => rank(a) - rank(b))
    .forEach((row) => {
      row.querySelector(".pb-on").checked = s.playback.includes(row.dataset.option);
      el("pb-options").append(row);
    });
  el("cache-seconds").value = s.streamCacheSeconds ?? 300;
  el("cache-stale").checked = s.staleRefresh !== false;
  el("search-wait").placeholder = String(hostSettle);
  el("search-wait").value = s.searchSettleMs ?? "";
})();
