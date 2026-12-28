// Build-time only, with Node's standard library. No npm install required.
// The embedded interpreter has no network, OS, file or module access.
const fs = require("node:fs");
const path = require("node:path");
const write = (name, content) => fs.writeFileSync(path.join(process.argv[2], name), content);
delete process.env.RELEASE_CHANNEL;
const regions = require("../src/regions");
const web = require("../src/webApp");
const migrations = require("../src/storage/migrations").MIGRATIONS;
write("profiles.sql", migrations.find(m => m.name === "profiles").up.sqlite.join(";\n") + ";\n");
write("app.webmanifest", JSON.stringify(web.webAppManifest()));
write("sw.js", web.serviceWorkerSource());
write("configure.js", web.configureScript().body);
const modules = [
  "text", "ids", "resolution", "playback", "video", "items", "formatter", "streamFormat",
  "catalogs", "config", "manifest", "streams", "query", "matching", "configurePage", "termsPage"
];
const constants = {
  "./profiles/api": { passwordMin: 8 },
  "./webApp": { BACKGROUND: web.BACKGROUND, version: web.configureScript().version },
  "./regions": { COUNTRIES: regions.COUNTRIES, LANGUAGES: regions.LANGUAGES, names: [...regions.LANGUAGE_BY_NAME] }
};
let bundle = "const defs = " + JSON.stringify(constants) + ";\n" + String.raw`
const require = id => {
  if (!Object.hasOwn(defs, id)) throw new Error("Missing module " + id);
  return defs[id];
};
const process = { env: {} };
const region = require("./regions");
region.LANGUAGE_BY_NAME = new Map(region.names);
region.COUNTRY_SET = new Set(region.COUNTRIES.map(r => r.code));
region.LANGUAGE_SET = new Set(region.LANGUAGES.map(r => r.code));
region.languageName = code => region.LANGUAGES.find(r => r.code === code)?.label || "";
defs["./profiles/api"].PASSWORD_MIN = defs["./profiles/api"].passwordMin;
defs["./webApp"].configureScript = () => defs["./webApp"];
defs.crypto = { createHash: () => ({ update: value => ({ digest: () => sha256(value) }) }) };
class URL {
  constructor(input) {
    Object.assign(this, JSON.parse(parseUrl(input)));
    this.searchParams = { get: key => this.query[key] };
  }
}
`;
for (const name of modules) {
  const file = fs.readFileSync(path.join(__dirname, "../src", name + ".js"), "utf8");
  bundle += 'defs["./' + name + '"] = (function(module) {\n' + file + '\nreturn module.exports;\n})({exports:{}});\n';
}
write("rules.js", bundle + fs.readFileSync(path.join(__dirname, "../rust/rules.js"), "utf8"));
