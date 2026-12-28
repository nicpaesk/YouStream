// Collect the distribution notices directly from the locked source crates.
const fs = require("node:fs");
const path = require("node:path");
const deps = JSON.parse(fs.readFileSync(process.argv[2], "utf8"));
const read = (file) => fs.readFileSync(file, "utf8");
const texts = new Map();
for (const dep of deps.packages.filter((d) => d.source)) {
  const name = dep.name + " " + dep.version;
  const dir = path.dirname(dep.manifest_path);
  const files = fs.readdirSync(dir).filter((f) => /^(license|copyright|notice)/i.test(f));
  if (dep.name === "rquickjs-sys") files.push("quickjs/LICENSE");
  if (dep.name === "libmimalloc-sys") files.push("c_src/mimalloc/v3/LICENSE");
  console.log(name, dep.license || "", dep.repository || "");
  for (const file of files) {
    const source = path.join(dir, file);
    if (!fs.statSync(source).isFile()) continue;
    const text = read(source).trim();
    if (!texts.has(text)) texts.set(text, []);
    texts.get(text).push(name);
  }
}
for (const [license, names] of texts) console.log("\n" + names.join(", ") + "\n\n" + license);
