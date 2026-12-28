// Regenerate the browser site and fixed data tables after changing the Node UI.
// No JS code runs on the server. Keep all build-machine secrets out of the site.
const fs = require("node:fs");
const path = require("node:path");
for (const name of [
  "RELEASE_CHANNEL",
  "STREMIO_ADDONS_CONFIG_SIGNATURE",
  "STREMIO_ADDONS_CONFIG_ISSUER",
  "TMDB_API_KEY",
])
  delete process.env[name];
const write = (name, data) =>
  fs.writeFileSync(
    path.join(process.argv[2] || "rust/assets", name),
    typeof data === "string" ? data : JSON.stringify(data),
  );
const regions = require("../src/regions");
const web = require("../src/webApp");
const migrations = require("../src/storage/migrations").MIGRATIONS;
write("profiles.sql", migrations.find((m) => m.name === "profiles").up.sqlite.join(";\n") + ";\n");
write("app.webmanifest", web.webAppManifest());
write("sw.js", web.serviceWorkerSource());
const sf = require("../src/streamFormat");
const config = require("../src/config");
const manifest = require("../src/manifest");
const items = require("../src/items");
write("constants.json", {
  defaults: config.normalizeConfig(null),
  manifest: manifest.getUnconfiguredManifest(""),
  catalogs: require("../src/catalogs"),
  presets: sf.PRESETS,
  languages: regions.LANGUAGES,
  countries: regions.COUNTRIES,
  categories: items.CATEGORIES,
  acronyms: Object.fromEntries([...items.ACRONYMS].map((v) => [v, true])),
  generic: Object.fromEntries([...items.GENERIC_TAGS].map((v) => [v, true])),
});
const streamKeys = [
  "FORMATTER_LANGUAGES",
  "SERVICE_NAMES",
  "PLAYBACK_ICONS",
  "PLAYBACK_LABELS",
  "MAX_NAME",
  "MAX_DESCRIPTION",
  "PRESETS",
];
write("stream-constants.json", Object.fromEntries(streamKeys.map((k) => [k, sf[k]])));
const load = (file) => fs.readFileSync(path.join(__dirname, "../rust", file), "utf8");
// Preview age fields use a fixed sample clock so builds are reproducible.
const preview = sf.previewData;
sf.previewData = (name) => preview(name, Date.UTC(2026, 10, 14));
const { renderConfigurePage } = require("../src/configurePage");
const { renderTermsPage } = require("../src/termsPage");
function insert(source, token, value) {
  if (!source.includes(token)) throw Error("Browser template changed at " + token);
  return source.replaceAll(token, () => value);
}
const readSettings = `
    for (const [id,key] of [["cache-seconds","streamCacheSeconds"],["search-wait","searchSettleMs"]]) {
      const field=$(id);
      if (!field.validity.valid) return problem("Enter a whole number within the displayed range.",id);
      if (field.value!=="" && !(id==="cache-seconds" && field.valueAsNumber===300)) config[key]=field.valueAsNumber;
    }
    if (!$("cache-stale").checked) config.staleRefresh=false;
`;
let script = load("browser.js") + "\n" + web.configureScript().body;
const marker = '    if (!$("agree").checked && !forExport) {';
script = insert(script, marker, readSettings + marker);
script = insert(
  script,
  '"safeSearch", "catalogs", "catalogRefresh"',
  '"safeSearch", "catalogs", "catalogRefresh", "streamCacheSeconds","searchSettleMs","staleRefresh"',
);
write("configure.js", script);
const hash = require("node:crypto").createHash("sha256").update(script).digest("hex").slice(0, 16);
const credits = [{ href: "@LINK@", text: "@CREDIT@" }];
for (const mode of ["signin", "new", "profile"]) {
  const profile = { enabled: true };
  if (mode === "signin") profile.signInId = "@SIGNIN@";
  if (mode === "profile") profile.signedIn = { id: "@ID@", installUrl: "https://@INSTALL@" };
  let html = renderConfigurePage({ baseUrl: "@BASE@", existing: mode === "profile" ? {} : null, profile, credits });
  html = insert(html, '<a href="@LINK@" target="_blank" rel="noopener">@CREDIT@</a>', "@CREDITS@");
  html = insert(
    html,
    '<button type="button" class="ghost-btn" id="install-app"',
    '@NOTICE@<button type="button" class="ghost-btn" id="install-app"',
  );
  if (mode === "signin") {
    html = insert(html, '<details class="card" id="signin-card"', '@NOTICE@<details class="card" id="signin-card"');
    html = html.replace(/<p class="hint">Not your profile, or starting over\?.*?<\/p>/, "@SIGNUP@");
    html = insert(
      html,
      'If yours is lost, <a href="/configure">start a new setup</a> and install its link in place of the old one.',
      "Keep your password safe.",
    );
  }
  if (mode === "profile") html = insert(html, "https://@INSTALL@", "@URL@");
  if (mode === "profile") html = insert(html, "stremio://@INSTALL@", "@STREMIO@");
  const fine = '<div class="card">\n        <details id="fine-tuning">';
  html = insert(html, fine, load("cache-form.html") + fine);
  html = insert(
    html,
    '<script src="/configure.js?v=' + web.configureScript().version + '"',
    '<script type="application/json" id="instance-data">@DATA@</script>\n<script src="/configure.js?v=' +
      hash +
      '"',
  );
  write(mode + ".html", html.replace(/[ \t]+$/gm, ""));
}
const terms = renderTermsPage({
  credits,
  contact: "@CONTACT@",
  privateCache: true,
  profiles: { enabled: true, sessionDays: { remembered: 30, max: 90 } },
});
write(
  "terms.html",
  insert(
    insert(terms, 'href="@CONTACT@"', 'href="@CONTACT_LINK@"'),
    '<li><a href="@LINK@" target="_blank" rel="noopener">@CREDIT@</a></li>',
    "@LIST@",
  ),
);
