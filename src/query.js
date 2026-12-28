const { languageName } = require("./regions");

const pad = (n) => String(n).padStart(2, "0");

/**
 * The search text, from the reader's template. Placeholders:
 *
 *   {title} {year} {season} {episode} {s00e00} {episodeTitle} {absolute}
 *   {language}  the reader's audio language by name ("Hindi"), or nothing
 *
 * A placeholder with nothing to fill it is dropped, along with the space it
 * leaves.
 */
function buildQuery(title, settings) {
  const template = title.isEpisode ? settings.episodeQuery : settings.movieQuery;
  const values = {
    title: title.title,
    year: title.year,
    season: title.season,
    episode: title.episode,
    s00e00: title.isEpisode ? `S${pad(title.season)}E${pad(title.episode)}` : null,
    episodeTitle: title.episodeTitle,
    absolute: title.absoluteEpisode,
    language: languageName(settings.audioLanguage)
  };
  const query = template
    .replace(/\{(\w+)\}/g, (whole, name) =>
      Object.hasOwn(values, name) ? (values[name] === null || values[name] === undefined ? "" : String(values[name])) : whole
    )
    .replace(/\s+/g, " ")
    .trim();
  return query || title.title;
}

module.exports = { buildQuery };
