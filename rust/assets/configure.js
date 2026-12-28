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

(function (module) {
/**
 * Stream names and descriptions from templates, in the syntax of
 * AIOStreams' custom formatter: the language PenguPlay and others use too,
 * so a template means the same thing in each of them.
 *
 *   {stream.title}                      a field: section.property
 *   {stream.title::upper::truncate(20)} modifiers, applied left to right
 *   {video.official::istrue["✓"||""]}   a check picks a branch
 *   {a::exists::and::b::>5["x"||"y"]}   checks join with and, or, xor
 *   {? 📅 {video.uploaded} ?}           shown only when every field in it has
 *                                       a value
 *   {tools.newLine} {tools.removeLine}  layout
 *
 * Its behaviour follows AIOStreams' documentation (Custom Formatter
 * reference): what a missing value renders, how lists print, which checks
 * compare without case, the inline errors such as
 * `{unknown_propertyName(stream.foo)}`, and the blank lines dropped at the
 * end. The object-list modifiers (`::where`, `::pluck`, `::each`) have
 * nothing to work on here, so they are not implemented.
 *
 * `createFormatter` refers to nothing outside itself on purpose: the
 * configure page runs this very function, from its source text, so its
 * preview is the real thing.
 */
function createFormatter(options) {
  const opts = options || {};
  const languages = opts.languages || [];
  const MAX_DEPTH = 5;
  const MAX_LENGTH = 8000;
  const NEW_LINE = "\u0011";
  const REMOVE_LINE = "\u0012";
  const JOINERS = ["and", "or", "xor", "neq", "equal", "left", "right"];
  const PREFIXES = [">=", "<=", ">", "<", "=", "~", "$", "^"];
  const SMALL_CAPS = {
    A: "ᴀ", B: "ʙ", C: "ᴄ", D: "ᴅ", E: "ᴇ", F: "ғ", G: "ɢ", H: "ʜ", I: "ɪ", J: "ᴊ", K: "ᴋ", L: "ʟ", M: "ᴍ",
    N: "ɴ", O: "ᴏ", P: "ᴘ", Q: "ǫ", R: "ʀ", S: "ꜱ", T: "ᴛ", U: "ᴜ", V: "ᴠ", W: "ᴡ", X: "x", Y: "ʏ", Z: "ᴢ"
  };
  const DIGITS = "0123456789+-=()";
  const SUBSCRIPT = "₀₁₂₃₄₅₆₇₈₉₊₋₌₍₎";
  const SUPERSCRIPT = "⁰¹²³⁴⁵⁶⁷⁸⁹⁺⁻⁼⁽⁾";
  const MONTHS = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October",
    "November", "December"];
  const DAYS = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

  // ------------------------------------------------------------------ values

  function isPresent(value) {
    if (value === undefined || value === null) return false;
    if (typeof value === "string") return /\S/.test(value);
    if (Array.isArray(value)) return value.length > 0;
    return true;
  }

  function typeName(value) {
    return Array.isArray(value) ? "array" : typeof value;
  }

  /** Stream data can never forge a layout directive. */
  function scrub(text) {
    return text.split(NEW_LINE).join("").split(REMOVE_LINE).join("");
  }

  function capped(text) {
    return text.length > MAX_LENGTH ? text.slice(0, MAX_LENGTH) : text;
  }

  function mapChars(value, from, to) {
    const source = Array.from(from);
    const target = Array.from(to);
    const table = {};
    for (let i = 0; i < source.length && i < target.length; i++) table[source[i]] = target[i];
    return Array.from(value)
      .map((ch) => (Object.prototype.hasOwnProperty.call(table, ch) ? table[ch] : ch))
      .join("");
  }

  function findLanguage(value) {
    const lower = String(value).toLowerCase();
    for (let i = 0; i < languages.length; i++) {
      const l = languages[i];
      if (l.name.toLowerCase() === lower || l.code.toLowerCase() === lower) return l;
    }
    return null;
  }

  const languageCode = (value) => {
    const found = findLanguage(value);
    return found ? found.code.toUpperCase() : String(value).toUpperCase();
  };
  const languageEmoji = (value) => {
    const found = findLanguage(value);
    return (found && found.flag) || "";
  };
  const mapLanguages = (list, convert) => {
    const out = [];
    list.forEach((item) => {
      const converted = convert(String(item));
      if (converted && out.indexOf(converted) === -1) out.push(converted);
    });
    return out;
  };

  function base64(text) {
    const alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    const bytes = [];
    Array.from(text).forEach((ch) => {
      const cp = ch.codePointAt(0);
      if (cp < 0x80) bytes.push(cp);
      else if (cp < 0x800) bytes.push(0xc0 | (cp >> 6), 0x80 | (cp & 63));
      else if (cp < 0x10000) bytes.push(0xe0 | (cp >> 12), 0x80 | ((cp >> 6) & 63), 0x80 | (cp & 63));
      else bytes.push(0xf0 | (cp >> 18), 0x80 | ((cp >> 12) & 63), 0x80 | ((cp >> 6) & 63), 0x80 | (cp & 63));
    });
    let out = "";
    for (let i = 0; i < bytes.length; i += 3) {
      const n = (bytes[i] << 16) | ((bytes[i + 1] || 0) << 8) | (bytes[i + 2] || 0);
      out += alphabet[(n >> 18) & 63] + alphabet[(n >> 12) & 63];
      out += i + 1 < bytes.length ? alphabet[(n >> 6) & 63] : "=";
      out += i + 2 < bytes.length ? alphabet[n & 63] : "=";
    }
    return out;
  }

  function formatBytes(bytes, k, mode) {
    if (bytes === 0) return "0 B";
    const sizes = k === 1024 ? ["B", "KiB", "MiB", "GiB", "TiB"] : ["B", "KB", "MB", "GB", "TB"];
    const i = Math.min(sizes.length - 1, Math.max(0, Math.floor(Math.log(bytes) / Math.log(k))));
    const raw = bytes / Math.pow(k, i);
    if (mode === "smart") return smartNumber(raw) + " " + sizes[i];
    const value = parseFloat(raw.toFixed(2));
    return (mode === "round" ? Math.round(value) : value) + " " + sizes[i];
  }

  function smartNumber(raw) {
    const whole = Math.floor(raw);
    if (whole >= 100) return String(Math.round(raw));
    if (whole >= 10) {
      const value = parseFloat(raw.toFixed(1));
      return value % 1 === 0 ? value.toFixed(0) : value.toFixed(1);
    }
    return String(parseFloat(raw.toFixed(2)));
  }

  function formatBitrate(bitrate, mode) {
    if (!(bitrate > 0) || !isFinite(bitrate)) return "0 bps";
    const sizes = ["bps", "Kbps", "Mbps", "Gbps", "Tbps"];
    const i = Math.min(sizes.length - 1, Math.max(0, Math.floor(Math.log(bitrate) / Math.log(1000))));
    const raw = bitrate / Math.pow(1000, i);
    if (mode === "smart") return smartNumber(raw) + " " + sizes[i];
    return (mode === "round" ? Math.round(raw) : parseFloat(raw.toFixed(2))) + " " + sizes[i];
  }

  /** Minutes below 1000 (a runtime) and milliseconds above it (a duration). */
  function toMs(value) {
    if (value < 0) return 0;
    return value < 1000 ? value * 60000 : value;
  }

  function formatDuration(ms) {
    const seconds = Math.floor(ms / 1000);
    const minutes = Math.floor(seconds / 60);
    const hours = Math.floor(minutes / 60);
    if (hours > 0) return hours + "h:" + (minutes % 60) + "m:" + (seconds % 60) + "s";
    if (seconds % 60 > 0) return (minutes % 60) + "m:" + (seconds % 60) + "s";
    return (minutes % 60) + "m";
  }

  /**
   * A %-token pattern. `[...]` is dropped when every token in it came out
   * zero; `%%`, `%[` and `%]` are literals; an unknown token stays as typed.
   */
  function renderPattern(pattern, resolve) {
    const stack = [{ text: "", zero: true, saw: false }];
    const close = () => {
      const group = stack.pop();
      const parent = stack[stack.length - 1];
      if (!group.saw || !group.zero) {
        parent.text += group.text;
        parent.saw = parent.saw || group.saw;
        if (!group.zero) parent.zero = false;
      }
    };
    for (let i = 0; i < pattern.length; i++) {
      const ch = pattern[i];
      const top = stack[stack.length - 1];
      if (ch === "%") {
        const next = pattern[i + 1];
        if (next === undefined) {
          top.text += "%";
          break;
        }
        if (next === "%" || next === "[" || next === "]") {
          top.text += next;
          i += 1;
          continue;
        }
        const token = next === "-" ? pattern.slice(i + 1, i + 3) : next;
        const resolved = resolve(token);
        if (resolved === undefined) top.text += "%" + token;
        else {
          top.text += resolved.text;
          top.saw = true;
          if (!resolved.zero) top.zero = false;
        }
        i += token.length;
      } else if (ch === "[") {
        stack.push({ text: "", zero: true, saw: false });
      } else if (ch === "]" && stack.length > 1) {
        close();
      } else {
        top.text += ch;
      }
    }
    while (stack.length > 1) close();
    return stack[0].text;
  }

  function durationPattern(ms, pattern) {
    const units = {};
    renderPattern(pattern, (token) => {
      const unit = token.charAt(0) === "-" ? token.slice(1) : token;
      if (unit !== "H" && unit !== "M" && unit !== "S") return undefined;
      units[unit] = true;
      return { text: "" };
    });
    const total = Math.max(0, Math.floor(ms / 1000));
    const values = {
      H: Math.floor(total / 3600),
      M: units.H ? Math.floor(total / 60) % 60 : Math.floor(total / 60),
      S: units.H || units.M ? total % 60 : total
    };
    return renderPattern(pattern, (token) => {
      const padded = token.charAt(0) !== "-";
      const value = values[padded ? token : token.slice(1)];
      if (value === undefined) return undefined;
      return { text: padded ? String(value).padStart(2, "0") : String(value), zero: value === 0 };
    });
  }

  function ordinal(day) {
    const teens = day % 100;
    if (teens >= 11 && teens <= 13) return day + "th";
    return day + (["th", "st", "nd", "rd"][day % 10] || "th");
  }

  function datePattern(value, pattern) {
    const parts = /^(\d{4})-(\d{1,2})-(\d{1,2})/.exec(value.trim());
    if (!parts) return value;
    const year = Number(parts[1]);
    const month = Number(parts[2]) - 1;
    const day = Number(parts[3]);
    const date = new Date(Date.UTC(year, month, day));
    if (date.getUTCFullYear() !== year || date.getUTCMonth() !== month || date.getUTCDate() !== day) return value;
    const tokens = {
      Y: String(year),
      y: String(year % 100).padStart(2, "0"),
      m: String(month + 1).padStart(2, "0"),
      "-m": String(month + 1),
      d: String(day).padStart(2, "0"),
      "-d": String(day),
      o: ordinal(day),
      B: MONTHS[month],
      b: MONTHS[month].slice(0, 3),
      A: DAYS[date.getUTCDay()],
      a: DAYS[date.getUTCDay()].slice(0, 3)
    };
    return renderPattern(pattern, (token) => (tokens[token] !== undefined ? { text: tokens[token] } : undefined));
  }

  function stars(value, pad) {
    const full = Math.max(0, Math.min(5, Math.floor(value / 20)));
    const half = full < 5 && value % 20 >= 10 ? 1 : 0;
    return "★".repeat(full) + "⯪".repeat(half) + (pad ? "☆".repeat(5 - full - half) : "");
  }

  // --------------------------------------------------------------- modifiers

  const STRING_MODIFIERS = {
    upper: (v) => v.toUpperCase(),
    lower: (v) => v.toLowerCase(),
    trim: (v) => v.trim(),
    title: (v) =>
      v
        .split(" ")
        .map((w) => w.toLowerCase())
        .map((w) => w.charAt(0).toUpperCase() + w.slice(1))
        .join(" "),
    length: (v) => String(v.length),
    reverse: (v) => Array.from(v).reverse().join(""),
    base64: base64,
    string: (v) => v,
    smallcaps: (v) =>
      Array.from(v)
        .map((ch) => SMALL_CAPS[ch.toUpperCase()] || ch)
        .join(""),
    subscript: (v) => mapChars(v, DIGITS, SUBSCRIPT),
    superscript: (v) => mapChars(v, DIGITS, SUPERSCRIPT),
    languagecode: languageCode,
    languageemoji: languageEmoji
  };

  const sortWith = (ascending) => (list) =>
    list.slice().sort((a, b) => {
      const result =
        typeof a === "number" && typeof b === "number"
          ? a - b
          : String(a).localeCompare(String(b), undefined, { numeric: true });
      return ascending ? result : -result;
    });

  const ARRAY_MODIFIERS = {
    join: (v) => v.join(", "),
    length: (v) => String(v.length),
    first: (v) => (v.length ? String(v[0]) : ""),
    last: (v) => (v.length ? String(v[v.length - 1]) : ""),
    random: (v) => (v.length ? String(v[Math.floor(Math.random() * v.length)]) : ""),
    sort: sortWith(true),
    rsort: sortWith(false),
    lsort: (v) => v.slice().sort(),
    reverse: (v) => v.slice().reverse(),
    unique: (v) => {
      const seen = {};
      return v.filter((item) => {
        const key = String(item).toLowerCase();
        if (seen[key]) return false;
        seen[key] = true;
        return true;
      });
    },
    string: (v) => v.toString(),
    languagecode: (v) => mapLanguages(v, languageCode),
    languageemoji: (v) => mapLanguages(v, languageEmoji)
  };

  const NUMBER_MODIFIERS = {
    hex: (v) => v.toString(16),
    octal: (v) => v.toString(8),
    binary: (v) => v.toString(2),
    bytes: (v) => formatBytes(v, 1000),
    bytes10: (v) => formatBytes(v, 1000),
    sbytes: (v) => formatBytes(v, 1000, "smart"),
    sbytes10: (v) => formatBytes(v, 1000, "smart"),
    bytes2: (v) => formatBytes(v, 1024),
    sbytes2: (v) => formatBytes(v, 1024, "smart"),
    rbytes: (v) => formatBytes(v, 1000, "round"),
    rbytes10: (v) => formatBytes(v, 1000, "round"),
    rbytes2: (v) => formatBytes(v, 1024, "round"),
    bitrate: (v) => formatBitrate(v),
    rbitrate: (v) => formatBitrate(v, "round"),
    sbitrate: (v) => formatBitrate(v, "smart"),
    string: (v) => v.toString(),
    time: (v) => formatDuration(toMs(v)),
    star: (v) => stars(v, false),
    pstar: (v) => stars(v, true)
  };

  /** Quoted arguments, in order: `('a', "b")` gives a and b. */
  function quoted(inner) {
    const args = [];
    const pattern = /"([^"]*)"|'([^']*)'/g;
    let m;
    while ((m = pattern.exec(inner)) !== null) args.push(m[1] !== undefined ? m[1] : m[2]);
    return args;
  }

  /** `{section.property}` references outside quotes. */
  function references(inner) {
    const bare = inner.replace(/"[^"]*"|'[^']*'/g, "");
    const found = [];
    const pattern = /\{\s*([A-Za-z_]\w*\.[A-Za-z_]\w*)\s*\}/g;
    let m;
    while ((m = pattern.exec(bare)) !== null) if (found.indexOf(m[1]) === -1) found.push(m[1]);
    return found;
  }

  function unquote(arg) {
    const q = arg.charAt(0);
    return arg.length >= 2 && (q === "'" || q === '"') && arg.charAt(arg.length - 1) === q ? arg.slice(1, -1) : undefined;
  }

  function listArgument(literals, refs, scope, lower) {
    const out = literals.slice();
    refs.forEach((ref) => {
      const value = lookup(scope, ref);
      const list = Array.isArray(value) ? value : isPresent(value) ? [value] : [];
      list.forEach((item) => out.push(lower ? String(item).toLowerCase() : String(item)));
    });
    return out;
  }

  function replaceIn(value, search, replacement) {
    if (typeof value === "string") return capped(value.split(search).join(replacement));
    const target = search.toLowerCase();
    return value.map((item) => (String(item).toLowerCase() === target ? replacement : item));
  }

  const replaceable = (v) => typeof v === "string" || Array.isArray(v);

  function compileCheck(lower) {
    const exact = lower === "istrue" || lower === "isfalse" || lower === "exists";
    let operator = null;
    for (let i = 0; i < PREFIXES.length && !exact && !operator; i++) {
      if (lower.indexOf(PREFIXES[i]) === 0) operator = PREFIXES[i];
    }
    if (!exact && !operator) return null;
    const rawCheck = operator ? lower.slice(operator.length) : "";
    return (value) => {
      if (!isPresent(value)) return false;
      if (lower === "istrue") return value === true;
      if (lower === "isfalse") return value === false;
      if (exact) return true;
      const list = Array.isArray(value) ? value.map((item) => String(item).toLowerCase()) : null;
      const text = String(value).toLowerCase();
      const check = /\s/.test(text) ? rawCheck : rawCheck.replace(/\s/g, "");
      const numericValue = Number(text.replace(/,\s/g, ""));
      const numericCheck = Number(check.replace(/,\s/g, ""));
      const numeric = ["<", "<=", ">", ">=", "="].indexOf(operator) !== -1 && !isNaN(numericValue) && !isNaN(numericCheck);
      if (numeric) {
        if (operator === "=") return numericValue === numericCheck;
        if (operator === ">=") return numericValue >= numericCheck;
        if (operator === "<=") return numericValue <= numericCheck;
        if (operator === ">") return numericValue > numericCheck;
        return numericValue < numericCheck;
      }
      if (operator === "$") return list ? list[0] === check : text.indexOf(check) === 0;
      if (operator === "^") return list ? list[list.length - 1] === check : text.slice(text.length - check.length) === check;
      if (operator === "~") return list ? list.indexOf(check) !== -1 : text.indexOf(check) !== -1;
      if (operator === "=") return text === check;
      if (operator === ">=") return text >= check;
      if (operator === "<=") return text <= check;
      if (operator === ">") return text > check;
      return text < check;
    };
  }

  function compileCall(source, lower) {
    const open = source.indexOf("(");
    if (open === -1 || source.charAt(source.length - 1) !== ")") return null;
    const name = lower.slice(0, open).trim();
    const inner = source.slice(open + 1, -1);
    if (name === "replace") {
      // The two arguments are split at the separator between them, not
      // paired up by quotes, so a quote inside one stays literal.
      const body = inner.trim();
      const bare = /^\{([^}]+)\}\s*,\s*(['"])([\s\S]*)\2$/.exec(body);
      const open = body.charAt(0);
      const close = body.charAt(body.length - 1);
      const parts =
        !bare && body.length >= 2 && (open === "'" || open === '"') && (close === "'" || close === '"')
          ? body.slice(1, -1).split(new RegExp(open + "\\s*,\\s*" + close))
          : [];
      const search = parts.length === 2 && parts[0] ? parts[0] : undefined;
      const replacement = bare ? bare[3] : parts[1];
      const ref = /^\{\s*([A-Za-z_]\w*\.[A-Za-z_]\w*)\s*\}$/.exec(search || "");
      const field = bare ? bare[1].trim() : ref && ref[1];
      if (field) {
        // The search key is a field: replace whatever it holds.
        return (value, scope) => {
          if (!replaceable(value)) return undefined;
          const found = lookup(scope, field);
          return isPresent(found) && !Array.isArray(found) ? replaceIn(value, String(found), replacement) : value;
        };
      }
      if (search === undefined) return (value) => (replaceable(value) ? value : undefined);
      return (value) => (replaceable(value) ? replaceIn(value, search, replacement) : undefined);
    }
    if (name === "remove" || name === "keep") {
      const args = quoted(inner).filter(Boolean);
      const refs = references(inner);
      const keeping = name === "keep";
      return (value, scope) => {
        if (typeof value === "string") {
          if (keeping) return undefined;
          return listArgument(args, refs, scope, false).reduce((text, target) => text.split(target).join(""), value);
        }
        if (Array.isArray(value)) {
          const set = listArgument(args.map((a) => a.toLowerCase()), refs, scope, true);
          return value.filter((item) => (set.indexOf(String(item).toLowerCase()) !== -1) === keeping);
        }
        return undefined;
      };
    }
    if (name === "join") {
      const separator = unquote(inner.trim());
      if (separator === undefined) return null;
      const sep = separator.split("{tools.newLine}").join(NEW_LINE);
      return (value) => (Array.isArray(value) ? value.join(sep) : undefined);
    }
    if (name === "truncate") {
      const limit = parseInt(inner, 10);
      if (isNaN(limit) || limit < 0) return null;
      return (value) => {
        if (typeof value !== "string") return undefined;
        const chars = Array.from(value);
        return chars.length <= limit ? value : chars.slice(0, limit).join("").replace(/\s+$/, "") + "…";
      };
    }
    if (name === "slice") {
      const parts = inner.split(",").map((p) => parseInt(p.trim(), 10));
      if (isNaN(parts[0])) return null;
      const end = parts.length > 1 && !isNaN(parts[1]) ? parts[1] : undefined;
      return (value) => (Array.isArray(value) ? value.slice(parts[0], end) : undefined);
    }
    if (name === "default") {
      const fallback = unquote(inner.trim());
      if (fallback === undefined) return null;
      return (value) => (isPresent(value) ? value : fallback);
    }
    if (name === "trim") {
      const chars = unquote(inner.trim());
      if (chars === undefined) return null;
      return (value) => {
        if (typeof value !== "string") return undefined;
        const points = Array.from(value);
        let start = 0;
        let end = points.length;
        while (start < end && chars.indexOf(points[start]) !== -1) start++;
        while (end > start && chars.indexOf(points[end - 1]) !== -1) end--;
        return points.slice(start, end).join("");
      };
    }
    if (name === "translate") {
      const args = quoted(inner);
      if (args.length < 2) return null;
      return (value) => (typeof value === "string" ? mapChars(value, args[0], args[1]) : undefined);
    }
    if (name === "in") {
      const args = quoted(inner).map((a) => a.toLowerCase());
      const refs = references(inner);
      if (!args.length && !refs.length) return null;
      return (value, scope) => {
        if (value === null || value === undefined) return false;
        const set = listArgument(args, refs, scope, true);
        if (Array.isArray(value)) return value.some((item) => set.indexOf(String(item).toLowerCase()) !== -1);
        return set.indexOf(String(value).toLowerCase()) !== -1;
      };
    }
    if (name === "time") {
      const pattern = unquote(inner.trim());
      if (pattern === undefined) return null;
      return (value) => (typeof value === "number" ? durationPattern(toMs(value), pattern) : undefined);
    }
    if (name === "date") {
      const pattern = unquote(inner.trim());
      if (pattern === undefined) return null;
      return (value) => (typeof value === "string" ? datePattern(value, pattern) : undefined);
    }
    if (name === "where" || name === "pluck" || name === "each") {
      // Track lists: a YouTube video has no probed tracks, so the lists these
      // work on are always empty, and each gives an empty list back.
      return (value) => (Array.isArray(value) && value.length === 0 ? [] : undefined);
    }
    return null;
  }

  function compilePlain(lower) {
    return (value) => {
      let table = null;
      if (typeof value === "string") table = STRING_MODIFIERS;
      else if (Array.isArray(value)) table = ARRAY_MODIFIERS;
      else if (typeof value === "number") table = NUMBER_MODIFIERS;
      else if (typeof value === "boolean") table = { string: (v) => String(v) };
      return table && Object.prototype.hasOwnProperty.call(table, lower) ? table[lower](value) : undefined;
    };
  }

  function compileModifier(source) {
    const lower = source.toLowerCase();
    return compileCheck(lower) || compileCall(source, lower) || compilePlain(lower);
  }

  // ------------------------------------------------------------------ parser

  const IDENT = /^[A-Za-z_]\w*\.[A-Za-z_]\w*$/;

  /**
   * The index just past the quoted string starting at `start`, skipping any
   * `{...}` inside it whole, so a nested expression's quotes never end it.
   */
  function skipQuoted(text, start) {
    const quote = text[start];
    let i = start + 1;
    while (i < text.length) {
      const ch = text[i];
      if (ch === "\\") i += 2;
      else if (ch === quote) return i + 1;
      else if (ch === "{") {
        const end = skipBlock(text, i);
        i = end === -1 ? i + 1 : end;
      } else i++;
    }
    return -1;
  }

  /** The index just past the `{...}` or `{?...?}` starting at `start`, or -1. */
  function skipBlock(text, start) {
    if (text[start + 1] === "?") {
      let i = start + 2;
      while (i < text.length) {
        if (text[i] === "?" && text[i + 1] === "}") return i + 2;
        if (text[i] === "{") {
          const end = skipBlock(text, i);
          i = end === -1 ? i + 1 : end;
        } else i++;
      }
      return -1;
    }
    let i = start + 1;
    let parens = 0;
    // The last two characters other than spaces: a quote opens a string only
    // in an argument list or as a branch, after `[` or `||`. Elsewhere it is
    // an apostrophe in a check such as `::~don't`.
    let prev = "";
    let prev2 = "";
    while (i < text.length) {
      const ch = text[i];
      if ((ch === '"' || ch === "'") && (parens > 0 || prev === "[" || (prev === "|" && prev2 === "|"))) {
        const end = skipQuoted(text, i);
        if (end === -1) return -1;
        i = end;
        prev2 = prev;
        prev = ch;
        continue;
      }
      if (ch === "(") parens++;
      else if (ch === ")") parens = Math.max(0, parens - 1);
      else if (ch === "{") {
        const end = skipBlock(text, i);
        if (end === -1) return -1;
        i = end;
        prev2 = prev;
        prev = "}";
        continue;
      } else if (ch === "}" && parens === 0) return i + 1;
      if (!/\s/.test(ch)) {
        prev2 = prev;
        prev = ch;
      }
      i++;
    }
    return -1;
  }

  /** Splits on `::` outside quotes, parentheses and braces. */
  function splitChain(body) {
    const parts = [];
    let depth = 0;
    let quote = null;
    let from = 0;
    for (let i = 0; i < body.length; i++) {
      const ch = body[i];
      if (quote) {
        if (ch === "\\") i++;
        else if (ch === quote) quote = null;
      } else if ((ch === '"' || ch === "'") && depth > 0) quote = ch;
      else if (ch === "(" || ch === "{") depth++;
      else if (ch === ")" || ch === "}") depth--;
      else if (ch === ":" && body[i + 1] === ":" && depth === 0) {
        parts.push(body.slice(from, i));
        from = i + 2;
        i++;
      }
    }
    parts.push(body.slice(from));
    return parts.map((p) => p.trim());
  }

  /** The branch texts of `["a"||"b"||"c"]`, or null. */
  function parseBranches(block) {
    const branches = [];
    let i = 1;
    for (;;) {
      while (/\s/.test(block[i] || "")) i++;
      const end = block[i] === '"' ? skipQuoted(block, i) : -1;
      if (end === -1) return null;
      branches.push(block.slice(i + 1, end - 1).replace(/\\"/g, '"'));
      i = end;
      while (/\s/.test(block[i] || "")) i++;
      if (block.slice(i, i + 2) === "||") {
        i += 2;
        continue;
      }
      if (block[i] === "]" && i === block.length - 1 && branches.length >= 2 && branches.length <= 3) return branches;
      return null;
    }
  }

  /** The start of a trailing `["..."||...]` block in an expression body, or -1. */
  function branchStart(body) {
    let depth = 0;
    let quote = null;
    for (let i = 0; i < body.length; i++) {
      const ch = body[i];
      if (quote) {
        if (ch === "\\") i++;
        else if (ch === quote) quote = null;
      } else if ((ch === '"' || ch === "'") && depth > 0) quote = ch;
      else if (ch === "(" || ch === "{") depth++;
      else if (ch === ")" || ch === "}") depth--;
      else if (ch === "[" && depth === 0 && /^\[\s*"/.test(body.slice(i))) return i;
    }
    return -1;
  }

  function parseOperand(token) {
    const literal = unquote(token);
    if (literal !== undefined) return { literal: literal };
    if (!IDENT.test(token)) return null;
    const dot = token.indexOf(".");
    return { section: token.slice(0, dot).toLowerCase(), property: token.slice(dot + 1).toLowerCase(), source: token };
  }

  /** An expression node, or null when the braces hold no expression. */
  function parseExpression(body, depth) {
    let chain = body.trim();
    let check = null;
    const at = branchStart(chain);
    if (at !== -1) {
      const branches = parseBranches(chain.slice(at));
      if (!branches) return null;
      check = branches.map((b) => (depth >= MAX_DEPTH ? [{ kind: "text", text: b }] : parse(b, depth + 1)));
      chain = chain.slice(0, at).trim();
    }
    const tokens = splitChain(chain);
    const first = parseOperand(tokens[0]);
    if (!first) return null;
    if (first.section === "tools" && tokens.length === 1 && !check) {
      if (first.property === "newline") return { kind: "tool", text: NEW_LINE };
      if (first.property === "removeline") return { kind: "tool", text: REMOVE_LINE };
    }
    const operands = [{ node: first, modifiers: [] }];
    const joins = [];
    for (let i = 1; i < tokens.length; i++) {
      const lower = tokens[i].toLowerCase();
      if (JOINERS.indexOf(lower) !== -1 && i + 1 < tokens.length) {
        const next = parseOperand(tokens[i + 1]);
        if (!next) return null;
        joins.push(lower);
        operands.push({ node: next, modifiers: [] });
        i++;
      } else {
        operands[operands.length - 1].modifiers.push({ source: tokens[i], apply: compileModifier(tokens[i]) });
      }
    }
    return { kind: "expression", operands: operands, joins: joins, check: check };
  }

  /** A template's nodes: text, tools, groups and expressions. */
  function parse(text, depth) {
    const nodes = [];
    let buffer = "";
    let i = 0;
    const flush = () => {
      if (buffer) nodes.push({ kind: "text", text: buffer.replace(/\\n/g, "\n") });
      buffer = "";
    };
    while (i < text.length) {
      if (text[i] !== "{") {
        buffer += text[i++];
        continue;
      }
      const end = skipBlock(text, i);
      if (end === -1) {
        buffer += text[i++];
        continue;
      }
      if (text[i + 1] === "?") {
        flush();
        nodes.push({ kind: "group", nodes: parse(text.slice(i + 2, end - 2), depth) });
      } else {
        const node = parseExpression(text.slice(i + 1, end - 1), depth);
        if (!node) {
          buffer += text.slice(i, end);
          i = end;
          continue;
        }
        flush();
        nodes.push(node);
      }
      i = end;
    }
    flush();
    return nodes;
  }

  // -------------------------------------------------------------- rendering

  function lookup(scope, path) {
    const dot = path.indexOf(".");
    const section = scope[path.slice(0, dot).toLowerCase()];
    if (!section) return undefined;
    return section[path.slice(dot + 1).toLowerCase()];
  }

  /** `{ result, present }`, or `{ error }`. */
  function resolveOperand(operand, scope) {
    const node = operand.node;
    let value;
    let present = true;
    if (node.literal !== undefined) value = node.literal;
    else {
      const section = scope[node.section];
      if (!section) return { error: "{unknown_variableType(" + node.source.split(".")[0] + ")}" };
      if (!Object.prototype.hasOwnProperty.call(section, node.property)) {
        return { error: "{unknown_propertyName(" + node.source + ")}" };
      }
      value = section[node.property];
      if (typeof value === "string") value = scrub(value);
      else if (Array.isArray(value)) value = value.map((item) => (typeof item === "string" ? scrub(item) : item));
      present =
        isPresent(value) || operand.modifiers.some((m) => m.source.toLowerCase().indexOf("default(") === 0);
    }
    for (let i = 0; i < operand.modifiers.length; i++) {
      const input = value;
      const output = operand.modifiers[i].apply(input, scope);
      if (output === undefined) {
        if (input === null || input === undefined) return { result: "", present: present };
        return { error: "{unknown_" + typeName(input) + "_modifier(" + operand.modifiers[i].source + ")}" };
      }
      value = typeof output === "string" ? capped(output) : output;
    }
    return { result: value, present: present };
  }

  function presence(operand, scope) {
    if (operand.node.literal !== undefined) return true;
    if (operand.modifiers.some((m) => m.source.toLowerCase().indexOf("default(") === 0)) return true;
    const section = scope[operand.node.section];
    return section ? isPresent(section[operand.node.property]) : false;
  }

  function combine(join, a, b) {
    if (join === "and") return a && b;
    if (join === "or") return a || b;
    if (join === "xor") return (a || b) && !(a && b);
    if (join === "neq") return a !== b;
    if (join === "equal") return a === b;
    if (join === "left") return a;
    return b;
  }

  function resolveExpression(node, scope) {
    let result = resolveOperand(node.operands[0], scope);
    if (node.operands.length === 1) return result;
    let present = presence(node.operands[0], scope);
    for (let i = 1; i < node.operands.length; i++) {
      const next = presence(node.operands[i], scope);
      present = node.joins[i - 1] === "or" ? present || next : present && next;
    }
    const uniform = node.joins.every((j) => j === node.joins[0]) && (node.joins[0] === "and" || node.joins[0] === "or");
    for (let i = 1; i < node.operands.length; i++) {
      if (result.error !== undefined) return result;
      const join = node.joins[i - 1];
      if (uniform && join === "and" && result.result === false) return { result: false, present: present };
      if (uniform && join === "or" && result.result === true) return { result: true, present: present };
      const next = resolveOperand(node.operands[i], scope);
      if (next.error !== undefined) return next;
      result = { result: combine(join, result.result, next.result) };
    }
    return { result: result.result, present: present };
  }

  function renderNodes(nodes, scope, guard) {
    let out = "";
    nodes.forEach((node) => {
      out += renderNode(node, scope, guard);
    });
    return out;
  }

  function renderNode(node, scope, guard) {
    if (node.kind === "text" || node.kind === "tool") return node.text;
    if (node.kind === "group") {
      for (let i = 0; i < node.nodes.length; i++) {
        const child = node.nodes[i];
        if (child.kind === "expression" && !child.check) {
          const resolved = resolveExpression(child, scope);
          if (resolved.error === undefined && resolved.present === false) return "";
        }
      }
      return renderNodes(node.nodes, scope, guard);
    }
    const resolved = resolveExpression(node, scope);
    if (resolved.error !== undefined) return resolved.error;
    if (!node.check) {
      const value = resolved.result;
      const text = value === null || value === undefined ? "" : String(value);
      return guard ? guard(text) : text;
    }
    if (!isPresent(resolved.result)) return node.check[2] ? renderNodes(node.check[2], scope, guard) : "";
    if (resolved.result !== true && resolved.result !== false) {
      return "{cannot_coerce_boolean_for_check_from(" + resolved.result + ")}";
    }
    return renderNodes(resolved.result ? node.check[0] : node.check[1], scope, guard);
  }

  // Parsed templates, kept for reuse; readers' own templates are many, so
  // the cache starts over rather than grow without end.
  let cache = {};
  let cached = 0;

  /**
   * Renders a template against a scope: `{ section: { property: value } }`,
   * with every property the template may name present, null when missing.
   * `guard` sees each value's text on its way out.
   */
  function render(template, scope, guard) {
    const source = String(template === null || template === undefined ? "" : template);
    if (!Object.prototype.hasOwnProperty.call(cache, source)) {
      if (++cached > 200) {
        cache = {};
        cached = 1;
      }
      cache[source] = parse(source, 0);
    }
    const lowered = {};
    Object.keys(scope).forEach((section) => {
      const fields = {};
      Object.keys(scope[section]).forEach((key) => {
        fields[key.toLowerCase()] = scope[section][key];
      });
      lowered[section.toLowerCase()] = fields;
    });
    return renderNodes(cache[source], lowered, guard)
      .split("\n")
      .filter((line) => line.trim() !== "" && line.indexOf(REMOVE_LINE) === -1)
      .join("\n")
      .split(NEW_LINE)
      .join("\n");
  }

  return { render: render };
}

module.exports = { createFormatter };

window.createFormatter = module.exports.createFormatter;
})({ exports: {} });
(function (module) {
/**
 * What AIOStreams would misread in a reader's templates, as advice for the
 * configure page. Only the text typed into a template is looked at: values
 * are guarded when they go in (streamFormat.js: guardName, plainText), but
 * text the reader wrote is theirs to keep.
 *
 * This file is the function and nothing else: the configure page runs it
 * from its source text, as it does formatter.js.
 */
function templateWarnings(nameTemplate, descriptionTemplate) {
  const CODES = ["RD", "AD", "PM", "DL", "TB", "TRB", "SN", "ND", "AIO", "NZB", "AM", "OC", "PO", "EN", "ED", "DBD", "DR",
    "DER", "DB", "PP", "PKP", "SR", "SDR", "ST", "TR", "TI", "TRN", "TorBox", "Premiumize", "Easynews", "Offcloud",
    "PikPak", "Seedr", "Torrin", "Debrider", "EasyDebrid", "RealDebrid", "AllDebrid", "DebridLink"];
  // The typed text alone: every {...} and {?...?} taken out, innermost first.
  const typed = (template) => {
    let text = String(template || "");
    for (let previous = ""; previous !== text; ) {
      previous = text;
      text = text.replace(/\{[^{}]*\}/g, " ");
    }
    return text.replace(/\?\}/g, " ");
  };
  const warnings = [];
  const name = typed(nameTemplate).replace(/web-?dl/gi, " ");
  const words = name.split(/[^A-Za-z0-9]+/).filter((w) => CODES.some((c) => c.toLowerCase() === w.toLowerCase()));
  if (words.length) {
    warnings.push(
      `AIOStreams reads “${words[0]}” in a stream's name as a debrid service, and would take these YouTube rows for debrid streams.`
    );
  }
  const description = typed(descriptionTemplate);
  if (/[👤👥]/u.test(description)) {
    warnings.push("AIOStreams reads a number after 👤 or 👥 in the description as torrent seeders.");
  }
  if (/\d\s?(KB|MB|GB|TB)(?![A-Za-z])/i.test(description)) {
    warnings.push("AIOStreams reads a size such as “1.5 GB” in the description as the file's size.");
  }
  if (/[\u{1F1E6}-\u{1F1FF}]{2}/u.test(description)) {
    warnings.push("AIOStreams reads a flag in the description as a language every stream is in.");
  }
  return warnings;
}

module.exports = { templateWarnings };

window.templateWarnings = module.exports.templateWarnings;
})({ exports: {} });
(function (module) {
/**
 * The configure page, in the browser: its tabs, every control, the live
 * preview of a stream's text, the catalogs editor, and profiles -- creating
 * one, saving it, signing in and out, its password, its link, its backups.
 *
 * The server renders the page with every setting filled in, and what this
 * needs to know in JSON blocks (configurePage.js); this makes it work.
 * Everything it builds is made with createElement and textContent, so
 * nothing a reader typed, or YouTube named, is ever read as markup.
 *
 * A module, so that the tests run this very file in a browser-like window
 * and coverage measures it; webApp.js hands it to browsers wrapped to start
 * at once with their own window.
 *
 * @param {Window} window
 * @param {object} [hooks]
 * @param {function} [hooks.navigate]  leaves the page for a URL; the tests
 *                                     record it, as jsdom cannot follow
 */
module.exports = function start(window, hooks = {}) {
  const { document, navigator } = window;
  const $ = (id) => document.getElementById(id);
  const json = (id) => JSON.parse($(id).textContent);
  const PAGE = json("page-data");
  const FORMAT = json("format-data");
  const YT = json("youtube-data");
  const PROFILE = PAGE.profile;
  const navigate =
    hooks.navigate ||
    ((url) => {
      window.location.href = url;
    });

  const KEY_PROBLEMS = {
    missing: "Enter your YouTube API key.",
    invalid: "YouTube says this key is not valid. Copy it again from the Google Cloud console.",
    disabled: "This key's Google Cloud project does not have the YouTube Data API v3 enabled. Enable it, wait a minute, and try again.",
    restricted:
      "This key is restricted to certain websites, apps or IP addresses, so this server cannot use it. In the Google Cloud console set Application restrictions to None. Limiting it to the YouTube Data API v3 is fine."
  };
  const TMDB_INVALID = "TMDB says this key is not valid. Paste the API key or the Read Access Token from your TMDB settings, or leave it blank.";
  const QUOTA_WARNING =
    "Your key works, but its YouTube quota for today is already spent. It refills at midnight Pacific time; until then nothing new can be searched.";
  const DEFAULTS = {
    "movie-query": PAGE.defaultMovieQuery,
    "episode-query": PAGE.defaultEpisodeQuery,
    exclude: PAGE.defaultExclude.join(", "),
    "exclude-description": PAGE.defaultExcludeDescription.join(", ")
  };

  const form = $("config-form");
  const errorEl = $("error");
  const warningEl = $("warning");
  const resultEl = $("result");
  const submitBtn = $("submit-btn");
  const saveStatus = $("save-status");

  // Unsaved changes (see "Unsaved changes" below): the profile's settings as
  // saved, whether the page holds others, and whether the two are compared
  // yet -- not until the page shows the saved settings in full.
  let savedSettings;
  let unsaved = false;
  let comparing = false;

  function node(tag, className, text) {
    const el = document.createElement(tag);
    if (className) el.className = className;
    if (text !== undefined) el.textContent = text;
    return el;
  }

  // A note under a control: good, bad, or gone when there is no text.
  function say(el, text, kind) {
    el.textContent = text || "";
    el.className = "msg" + (kind ? " " + kind : "");
    el.hidden = !text;
  }

  // A button at work: disabled, saying what it is doing; then as it was.
  function busy(button, text) {
    if (!button.getAttribute("data-label")) button.setAttribute("data-label", button.textContent);
    button.disabled = true;
    button.textContent = text;
  }

  function idle(button) {
    button.disabled = false;
    button.textContent = button.getAttribute("data-label");
  }

  // What a select shows, as the reader sees it.
  const shown = (select) => select.options[select.selectedIndex].textContent;

  // Letters, digits, dot, dash and underscore: all a key ever has.
  const isKeyText = (text) => /^[A-Za-z0-9._-]*$/.test(text);
  const isWholeNumber = (text) => /^\d+$/.test(text);
  const isDecimal = (text) => /^\d+(\.\d+)?$/.test(text);

  // A comma-separated list as the server stores it: lower case, trimmed,
  // without blanks or repeats.
  function readList(id) {
    const out = [];
    $(id)
      .value.split(",")
      .forEach((word) => {
        const w = word.trim().toLowerCase();
        if (w && !out.includes(w)) out.push(w);
      });
    return out;
  }

  // --- Tabs ----------------------------------------------------------------
  // Each part of the page is a panel, and the address's #fragment says which
  // is open: the back button goes back a tab, and a link can open one.
  const panels = Array.from(document.querySelectorAll(".panel"));
  const tabLinks = Array.from(document.querySelectorAll(".tab"));
  const tabIds = panels.map((panel) => panel.getAttribute("data-tab"));
  const finishBar = $("finish-bar");

  function askedTab() {
    const id = window.location.hash.slice(1);
    return tabIds.includes(id) ? id : tabIds[0];
  }

  function showTab(id) {
    panels.forEach((panel) => {
      panel.hidden = panel.getAttribute("data-tab") !== id;
    });
    tabLinks.forEach((link) => {
      if (link.getAttribute("data-tab") === id) link.setAttribute("aria-current", "page");
      else link.removeAttribute("aria-current");
    });
    // A new setup is finished on the summary; elsewhere a bar leads there.
    if (finishBar) finishBar.hidden = id === "summary";
  }

  function openTab(id) {
    window.location.hash = id;
    showTab(id);
  }

  window.addEventListener("hashchange", () => {
    showTab(askedTab());
    document.documentElement.scrollTop = 0;
  });
  showTab(askedTab());

  // A field the reader has to fix: its tab opened, any fold it is in opened,
  // and the cursor put in it.
  function reveal(fieldId) {
    const field = $(fieldId);
    openTab(field.closest(".panel").getAttribute("data-tab"));
    const fold = field.closest("details");
    if (fold) fold.open = true;
    field.focus();
  }

  function showError(message, fieldId) {
    errorEl.textContent = message;
    errorEl.style.display = "block";
    resultEl.classList.remove("show");
    if (fieldId) reveal(fieldId);
  }

  function hideError() {
    errorEl.style.display = "none";
  }

  // The notes over the page go when tapped.
  errorEl.addEventListener("click", hideError);
  saveStatus.addEventListener("click", () => say(saveStatus, ""));

  // Show or hide a key so it can be read back when reconfiguring.
  document.querySelectorAll(".key-toggle").forEach((btn) => {
    btn.addEventListener("click", () => {
      const input = $(btn.getAttribute("data-for"));
      const showing = input.type === "password";
      input.type = showing ? "text" : "password";
      btn.setAttribute("aria-pressed", showing ? "true" : "false");
      btn.setAttribute("title", (showing ? "Hide " : "Show ") + (btn.getAttribute("data-what") || "key"));
    });
  });

  // --- The ways to watch: each on or off, and movable. Their order is the
  // order the app lists them.
  const pbList = $("pb-options");
  const pbRows = () => Array.from(pbList.querySelectorAll(".pb-option"));
  const pbOn = () => pbRows().filter((row) => row.querySelector(".pb-on").checked);

  function refreshPbArrows() {
    const rows = pbRows();
    rows.forEach((row, i) => {
      row.querySelector(".pb-up").disabled = i === 0;
      row.querySelector(".pb-down").disabled = i === rows.length - 1;
    });
  }

  function movePb(row, delta) {
    const rows = pbRows();
    const target = rows.indexOf(row) + delta;
    if (target < 0 || target >= rows.length) return;
    changeSettings(() => {
      if (delta < 0) pbList.insertBefore(row, rows[target]);
      else pbList.insertBefore(rows[target], row);
    });
    refreshPbArrows();
    renderPreview();
  }

  pbRows().forEach((row) => {
    row.querySelector(".pb-up").addEventListener("click", () => movePb(row, -1));
    row.querySelector(".pb-down").addEventListener("click", () => movePb(row, 1));
  });
  refreshPbArrows();

  document.querySelectorAll(".reset").forEach((btn) => {
    btn.addEventListener("click", (e) => {
      e.preventDefault();
      const id = btn.getAttribute("data-reset");
      changeSettings(() => {
        $(id).value = DEFAULTS[id];
      });
    });
  });

  // --- The stream name and description: a preset or the reader's own
  // templates, previewed live with the very formatter the server uses
  // (formatter.js), for each way of watching turned on.
  const formatter = window.createFormatter({ languages: FORMAT.languages });
  const presetSelect = $("format-preset");
  const nameInput = $("name-template");
  const descriptionInput = $("description-template");
  const previewList = $("format-preview");
  const formatWarnings = $("format-warnings");
  let previewSample = "film";

  function matchingPreset(name, description) {
    return Object.keys(FORMAT.presets).find((id) => FORMAT.presets[id].name === name && FORMAT.presets[id].description === description) || "";
  }

  // What the server will use: a blank template is the default preset's.
  function templatesInUse() {
    const fallback = FORMAT.presets[FORMAT.defaultFormat];
    return {
      name: nameInput.value.trim() || fallback.name,
      description: descriptionInput.value.trim() || fallback.description
    };
  }

  function previewScope(optionId) {
    const base = FORMAT.samples[previewSample];
    return {
      ...base,
      stream: { ...base.stream, type: optionId === "app" ? "youtube" : "external" },
      play: FORMAT.play[optionId]
    };
  }

  function addLine(list, text) {
    const item = node("li", "", text);
    list.appendChild(item);
    return item;
  }

  function renderPreview() {
    const templates = templatesInUse();
    let options = pbOn().map((row) => row.getAttribute("data-option"));
    if (!options.length) options = ["app"];
    let broken = false;
    previewList.textContent = "";
    options.forEach((optionId) => {
      const scope = previewScope(optionId);
      const name = formatter.render(templates.name, scope) || scope.addon.name;
      const description = formatter.render(templates.description, scope) || scope.video.title;
      if (/\{(unknown|cannot)_/.test(name + description)) broken = true;
      const row = addLine(previewList, "");
      row.appendChild(node("div", "p-name", name));
      row.appendChild(node("div", "p-desc", description));
    });
    formatWarnings.textContent = "";
    const warnings = window.templateWarnings(nameInput.value, descriptionInput.value);
    if (broken) warnings.unshift("A field or modifier in these templates is unknown: the preview shows it in braces, as your app would.");
    warnings.forEach((text) => addLine(formatWarnings, text));
  }

  function syncPreset() {
    const templates = templatesInUse();
    presetSelect.value = matchingPreset(templates.name, templates.description) || "custom";
  }

  presetSelect.addEventListener("change", () => {
    const preset = FORMAT.presets[presetSelect.value];
    if (preset) {
      changeSettings(() => {
        nameInput.value = preset.name;
        descriptionInput.value = preset.description;
      });
    }
    renderPreview();
  });
  [nameInput, descriptionInput].forEach((input) => {
    input.addEventListener("input", () => {
      syncPreset();
      renderPreview();
    });
  });
  const previewTabs = Array.from(document.querySelectorAll(".preview-tab"));
  previewTabs.forEach((tab) => {
    tab.addEventListener("click", () => {
      previewSample = tab.getAttribute("data-sample");
      previewTabs.forEach((other) => other.setAttribute("aria-pressed", other === tab ? "true" : "false"));
      renderPreview();
    });
  });
  pbRows().forEach((row) => row.querySelector(".pb-on").addEventListener("change", renderPreview));
  syncPreset();
  renderPreview();

  // A new setup starts in the reader's own country, read from the browser's
  // language tag ("en-IN" is India). Reconfiguring keeps what was saved.
  const regionSelect = $("region");
  if (!PAGE.isReconfigure && !regionSelect.value) {
    const tag = (navigator.language || "").split("-");
    const guess = tag.length > 1 ? tag[tag.length - 1].toUpperCase() : "";
    if (guess && Array.from(regionSelect.options).some((option) => option.value === guess)) regionSelect.value = guess;
  }

  // --- Catalogs: the reader's rows, in their order. CATALOGS is the source
  // of truth for the list on screen and for what is saved.
  const CATALOGS = YT.catalogs;
  const catalogList = $("catalog-list");
  const catalogInput = $("catalog-input");
  const catalogSource = $("catalog-source");
  const catalogAdd = $("catalog-add");
  const catalogNote = $("catalog-note");
  const trendingChips = $("trending-chips");
  const ytSearch = $("yt-search");
  const searchSort = $("search-sort");
  const searchLengthBox = $("search-length");
  const refreshValue = $("refresh-value");
  const refreshUnit = $("refresh-unit");
  const quotaNote = $("quota-note");

  // The server hands over every catalog normalized, so its choices are always in their lists.
  const choice = (list, id) => list.find((item) => item.id === id);

  // The kinds of video a row can keep to: every kind, unless it is a
  // channel's row, whose usual is its videos.
  const ALL_TYPES = YT.types.map((type) => type.id);
  const usualTypes = (entry) => (entry.kind === "channel" ? YT.channelTypes : ALL_TYPES);
  const sameTypes = (a, b) => a.length === b.length && a.every((id, i) => id === b[i]);
  const onlyShorts = (types) => types.length === 1 && types[0] === "shorts";

  // The kinds in a row's name, as the server says them: nothing when they
  // are the row's usual, "Everything" for a channel's every kind.
  function typesName(entry) {
    if (sameTypes(entry.types, usualTypes(entry))) return "";
    if (entry.types.length === ALL_TYPES.length) return "Everything";
    return YT.types
      .filter((type) => entry.types.indexOf(type.id) !== -1)
      .map((type, i) => (i ? type.inner : type.short))
      .join(" & ");
  }

  // Lengths, as catalogs.js reads them: any of four ranges, or minutes of
  // the reader's own, kept as one word. JSON has no Infinity: an open end
  // comes as null.
  const LENGTH_RANGES = YT.lengthRanges.map((range) => ({ ...range, max: range.max === null ? Infinity : range.max }));
  const ANY_LENGTH = { id: "any", ranges: [], minutes: null, youtube: null, trims: false, short: "" };

  function youtubeLengthHolding(min, max) {
    if (max <= 240) return "short";
    if (min >= 240 && max <= 1201) return "medium";
    if (min >= 1200) return "long";
    return null;
  }

  function minutesName(from, to) {
    const say = (m) => (m === 60 ? "1 hr" : m + " min");
    if (!from) return "Under " + say(to);
    if (to === null) return "Over " + say(from);
    return from + "–" + to + " min";
  }

  function rangesLength(ids) {
    const chosen = LENGTH_RANGES.filter((range) => ids.indexOf(range.id) !== -1);
    if (!chosen.length || chosen.length === LENGTH_RANGES.length) return ANY_LENGTH;
    const key = chosen.map((range) => range.id).join("+");
    const youtube = YT.youtubeLengths.find((length) => length.ranges.join("+") === key);
    const spans = [];
    chosen.forEach((range) => {
      const last = spans[spans.length - 1];
      if (last && LENGTH_RANGES.indexOf(last[1]) === LENGTH_RANGES.indexOf(range) - 1) last[1] = range;
      else spans.push([range, range]);
    });
    const names = spans.map((span, i) => {
      const name = minutesName(span[0].from, span[1].to);
      return i ? name.charAt(0).toLowerCase() + name.slice(1) : name;
    });
    return {
      id: youtube ? youtube.id : key,
      ranges: chosen.map((range) => range.id),
      minutes: null,
      youtube: youtubeLengthHolding(chosen[0].min, chosen[chosen.length - 1].max),
      trims: !youtube,
      short: names.join(" & ")
    };
  }

  function minutesLength(from, to) {
    if (from === 0 && to === null) return ANY_LENGTH;
    return {
      id: from + "-" + (to === null ? "" : to),
      ranges: [],
      minutes: [from, to],
      youtube: youtubeLengthHolding(from * 60, to === null ? Infinity : to * 60),
      trims: true,
      short: minutesName(from, to)
    };
  }

  function lengthOf(word) {
    const text = String(word || "").trim().toLowerCase();
    const youtube = YT.youtubeLengths.find((length) => length.id === text);
    if (youtube) return rangesLength(youtube.ranges);
    const ids = text.split("+");
    if (ids.every((id) => LENGTH_RANGES.some((range) => range.id === id))) return rangesLength(ids);
    // Minutes come checked: the server hands over lengths it has read, and
    // the picker's boxes check what is typed into them.
    const minutes = /^(\d{1,4})-(\d{1,4})?$/.exec(text);
    return minutes ? minutesLength(Number(minutes[1]), minutes[2] === undefined ? null : Number(minutes[2])) : ANY_LENGTH;
  }

  // What a row is called: the names the server gives catalogs.
  function catalogName(entry) {
    let parts;
    const length = lengthOf(entry.length).short;
    if (entry.kind === "search") {
      parts = [entry.q, choice(YT.sorts, entry.sort).short, length, choice(YT.periods, entry.within).short, typesName(entry)];
    } else if (entry.kind === "channel") {
      parts = [entry.title, typesName(entry), choice(YT.channelSorts, entry.sort).short, length];
    } else if (entry.kind === "playlist") {
      parts = [entry.title, typesName(entry), length];
    } else {
      parts = [choice(YT.trending, entry.trending).label, typesName(entry), length];
    }
    return parts.filter(Boolean).join(" · ");
  }

  // What apps show: the reader's own name for the row, or the one made from what it lists.
  const shownName = (entry) => entry.label || catalogName(entry);

  // Two rows that would list the same videos.
  function sameCatalog(a, b) {
    if (a.kind !== b.kind || !sameTypes(a.types, b.types)) return false;
    if (a.kind === "search") {
      return a.q.toLowerCase() === b.q.toLowerCase() && a.sort === b.sort && a.length === b.length && a.within === b.within;
    }
    if (a.length !== b.length) return false;
    if (a.kind === "channel") return a.channel === b.channel && a.sort === b.sort;
    if (a.kind === "playlist") return a.playlist === b.playlist;
    return a.trending === b.trending;
  }

  function storedSource(entry) {
    let stored;
    if (entry.kind === "search") {
      stored = { q: entry.q };
      if (entry.sort !== "relevance") stored.sort = entry.sort;
      if (entry.length !== "any") stored.length = entry.length;
      if (entry.within !== "any") stored.within = entry.within;
    } else if (entry.kind === "channel") {
      stored = { channel: entry.channel, name: entry.title };
    } else if (entry.kind === "playlist") {
      stored = { playlist: entry.playlist, name: entry.title };
    } else {
      stored = { trending: entry.trending };
    }
    if (!sameTypes(entry.types, usualTypes(entry))) stored.types = entry.types;
    if (entry.kind === "channel" && entry.sort !== "date") stored.sort = entry.sort;
    if (entry.kind !== "search" && entry.length !== "any") stored.length = entry.length;
    return stored;
  }

  // The compact form the install link carries, defaults left out, and the
  // keyword filter when it has words.
  function storedCatalog(entry) {
    const stored = storedSource(entry);
    if (entry.label) stored.label = entry.label;
    if (entry.home === false) stored.home = false;
    if (entry.filter && entry.filter.words.length) {
      stored[entry.filter.mode] = entry.filter.words;
      if (entry.filter.scope === "title") stored.filterIn = "title";
    }
    return stored;
  }

  function note(text, warn) {
    catalogNote.textContent = text;
    catalogNote.className = warn ? "hint note-warn" : "hint";
  }

  function smallButton(text, className, title, onClick) {
    const b = node("button", className, text);
    b.type = "button";
    b.title = title;
    b.setAttribute("aria-label", title);
    b.addEventListener("click", onClick);
    return b;
  }

  function optionSelect(list, value, label, onChange) {
    const select = node("select");
    select.setAttribute("aria-label", label);
    list.forEach((item) => {
      const option = node("option", "", item.label);
      option.value = item.id;
      if (item.id === value) option.selected = true;
      select.appendChild(option);
    });
    select.addEventListener("change", () => onChange(select));
    return select;
  }

  function moveCatalog(from, to) {
    if (to < 0 || to >= CATALOGS.length) return;
    changeSettings(() => {
      CATALOGS.splice(to, 0, CATALOGS.splice(from, 1)[0]);
      renderCatalogs();
    });
  }

  // A row's option changed: kept, unless the row would then repeat another.
  function changeCatalog(index, field, select, paint) {
    const entry = CATALOGS[index];
    const changed = { ...entry, [field]: select.value };
    if (CATALOGS.some((other, i) => i !== index && sameCatalog(other, changed))) {
      select.value = entry[field];
      note("You already have that catalog.", true);
      return;
    }
    changeSettings(() => {
      CATALOGS[index] = changed;
    });
    paint();
    note("");
    renderQuota();
  }

  // YouTube's own lengths, as its search is asked for them.
  const YOUTUBE_LENGTH_NAMES = { short: "under 4 minutes", medium: "4 to 20 minutes", long: "over 20 minutes" };

  // A length to keep to: any of four ranges, or minutes of the reader's own
  // ("Custom"). Tells onChange each new length's word, which answers false
  // to have it put back. `searched` says the videos come from a YouTube
  // search, which a hint then says how the length is searched for.
  function lengthPicker({ value, label, searched, onChange }) {
    const box = node("div", "cat-lengths");
    box.setAttribute("role", "group");
    box.setAttribute("aria-label", label);
    box.appendChild(node("span", "cat-lengths-name", "Minutes"));
    const toggle = (text, id, name) => {
      const wrap = node("label", "type-toggle");
      const check = node("input");
      check.type = "checkbox";
      check.value = id;
      check.setAttribute("aria-label", name);
      wrap.appendChild(check);
      wrap.appendChild(node("span", "", text));
      box.appendChild(wrap);
      return check;
    };
    const checks = LENGTH_RANGES.map((range) => toggle(range.label, range.id, range.label + " minutes"));
    const custom = toggle("Custom", "custom", "Custom minutes");
    const minutes = node("span", "cat-minutes");
    const number = (name) => {
      const input = node("input");
      input.type = "number";
      input.min = "0";
      input.max = String(YT.maxLengthMinutes);
      input.step = "1";
      input.inputMode = "numeric";
      input.setAttribute("aria-label", name);
      return input;
    };
    const from = number("From minutes");
    const to = number("To minutes");
    minutes.appendChild(from);
    minutes.appendChild(node("span", "", "to"));
    minutes.appendChild(to);
    minutes.appendChild(node("span", "", "min"));
    box.appendChild(minutes);
    const hint = node("div", "cat-hint");
    box.appendChild(hint);
    let word = lengthOf(value).id;
    // Custom stays chosen while its minutes are still being typed.
    let ownMinutes = Boolean(lengthOf(word).minutes);

    function show() {
      const length = lengthOf(word);
      checks.forEach((check) => (check.checked = length.ranges.indexOf(check.value) !== -1));
      custom.checked = ownMinutes;
      minutes.hidden = !ownMinutes;
      if (length.minutes) {
        from.value = String(length.minutes[0]);
        to.value = length.minutes[1] === null ? "" : String(length.minutes[1]);
      }
      hint.className = "cat-hint";
      hint.hidden = !(searched && length.trims);
      hint.textContent = length.youtube
        ? "YouTube is asked for videos " + YOUTUBE_LENGTH_NAMES[length.youtube] + " and the rest is left out here, so a page may hold fewer videos."
        : "YouTube cannot search for these lengths together: every length is searched for and the rest left out here, so a page may hold fewer videos.";
    }

    // The word the boxes say now, or null for minutes that are no range.
    function read() {
      if (!ownMinutes) return lengthOf(checks.filter((check) => check.checked).map((check) => check.value).join("+")).id;
      const low = from.value.trim() === "" ? 0 : Number(from.value);
      const high = to.value.trim() === "" ? null : Number(to.value);
      const whole = (n) => Number.isInteger(n) && n >= 0 && n <= YT.maxLengthMinutes;
      if (!whole(low) || (high !== null && (!whole(high) || high <= low))) return null;
      return lengthOf(low + "-" + (high === null ? "" : high)).id;
    }

    function changed() {
      const next = read();
      if (next === null) {
        hint.className = "cat-hint note-warn";
        hint.hidden = false;
        hint.textContent = "Minutes are whole numbers, the first less than the second, up to " + YT.maxLengthMinutes + ".";
        return;
      }
      if (next !== word && onChange(next) === false) return show();
      changeSettings(() => {
        word = next;
      });
      show();
    }
    checks.forEach((check) =>
      check.addEventListener("change", () => {
        ownMinutes = false;
        changed();
      })
    );
    custom.addEventListener("change", () => {
      ownMinutes = custom.checked;
      if (ownMinutes) checks.forEach((check) => (check.checked = false));
      changed();
      // Nothing typed yet: any length until there is.
      if (ownMinutes && !from.value && !to.value) from.focus();
    });
    [from, to].forEach((input) => input.addEventListener("change", changed));
    show();
    return {
      box,
      value: () => word,
      set(next) {
        word = lengthOf(next).id;
        ownMinutes = Boolean(lengthOf(word).minutes);
        show();
      },
      disable(off) {
        [...checks, custom, from, to].forEach((input) => (input.disabled = off));
      }
    };
  }

  // A filter's words as the server keeps them: comma separated, trimmed,
  // without blanks or repeats in any case.
  function filterWords(text) {
    const seen = {};
    const words = [];
    text.split(",").forEach((part) => {
      const word = part.replace(/\s+/g, " ").trim().slice(0, YT.maxFilterWord).trim();
      const key = word.toLowerCase();
      if (!word || seen[key] || words.length >= YT.maxFilterWords) return;
      seen[key] = true;
      words.push(word);
    });
    return words;
  }

  // The kinds of video a row lists, any of them but at least one. Shorts
  // alone are searched for as videos under four minutes, so a search row of
  // them has no length to choose. The row is read and written in CATALOGS
  // by its index, as its other options replace its object there.
  function typeControls(index, title, paint, lengths) {
    const box = node("div", "cat-types");
    box.setAttribute("role", "group");
    box.setAttribute("aria-label", "Kinds of video in " + title);
    function sync(entry) {
      lengths.box.hidden = onlyShorts(entry.types);
    }
    YT.types.forEach((type) => {
      const toggle = node("label", "type-toggle");
      const check = node("input");
      check.type = "checkbox";
      check.value = type.id;
      check.checked = CATALOGS[index].types.indexOf(type.id) !== -1;
      check.addEventListener("change", () => {
        const entry = CATALOGS[index];
        const types = ALL_TYPES.filter((id) => (id === type.id ? check.checked : entry.types.indexOf(id) !== -1));
        if (!types.length) {
          check.checked = true;
          return note("A row lists at least one kind of video.", true);
        }
        const changed = { ...entry, types };
        if (onlyShorts(types)) changed.length = "any";
        if (CATALOGS.some((other, i) => i !== index && sameCatalog(other, changed))) {
          check.checked = !check.checked;
          return note("You already have that catalog.", true);
        }
        changeSettings(() => {
          CATALOGS[index] = changed;
          lengths.set(changed.length);
        });
        paint();
        sync(changed);
        note("");
        renderQuota();
      });
      // Named as YouTube's own tabs name them: Videos, Shorts, Live.
      check.setAttribute("aria-label", type.label);
      toggle.appendChild(check);
      toggle.appendChild(node("span", "", type.short));
      box.appendChild(toggle);
    });
    sync(CATALOGS[index]);
    return box;
  }

  // Under a catalog: keep only, or leave out, the videos that mention words
  // in their title and channel name, and in their description unless asked
  // not to look there. Changing a catalog's other options replaces its
  // object in CATALOGS, so the filter is always read and written there, by
  // the row's index.
  function filterControls(index, title) {
    const entry = CATALOGS[index];
    const box = node("div", "cat-filter");
    const modes = [{ id: "", label: "No keyword filter" }].concat(YT.filterModes);
    const words = node("input", "cat-words");
    words.type = "text";
    words.setAttribute("aria-label", "Words to filter " + title + " by, comma separated");
    words.placeholder = "Words or names, comma separated";
    words.value = entry.filter ? entry.filter.words.join(", ") : "";
    const scope = optionSelect(YT.filterScopes, entry.filter ? entry.filter.scope : "all", "Where to look for the words in " + title, () => update());
    const hint = node("div", "cat-fixed", "Whole words, in any case.");
    const select = optionSelect(modes, entry.filter ? entry.filter.mode : "", "Keyword filter for " + title, () => update());
    function show(on) {
      words.hidden = !on;
      scope.hidden = !on;
      hint.hidden = !on;
    }
    function update() {
      const mode = select.value;
      show(Boolean(mode));
      changeSettings(() => {
        CATALOGS[index].filter = mode ? { mode, words: filterWords(words.value), scope: scope.value } : null;
      });
    }
    words.addEventListener("input", update);
    [select, words, scope, hint].forEach((el) => box.appendChild(el));
    show(Boolean(entry.filter));
    return box;
  }

  // Show in Home: on, the catalog is on the apps' home screens as well as in
  // Discover; off, in Discover alone. On unless the reader turns it off.
  function homeControls(index, title) {
    const box = node("div", "cat-home");
    const toggle = node("label", "home-toggle");
    const check = node("input");
    check.type = "checkbox";
    check.setAttribute("role", "switch");
    check.setAttribute("aria-label", "Show " + title + " in Home");
    check.checked = CATALOGS[index].home !== false;
    const where = node("span", "home-where");
    const paint = () => {
      where.textContent = check.checked ? "Home and Discover" : "Discover only";
    };
    check.addEventListener("change", () => {
      const next = { ...CATALOGS[index] };
      if (check.checked) delete next.home;
      else next.home = false;
      changeSettings(() => {
        CATALOGS[index] = next;
      });
      paint();
    });
    toggle.appendChild(check);
    toggle.appendChild(node("span", "home-switch"));
    toggle.appendChild(node("span", "", "Show in Home"));
    box.appendChild(toggle);
    box.appendChild(where);
    paint();
    return box;
  }

  // A drawn pencil, for renaming a row.
  const PENCIL =
    '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" focusable="false"><path d="M17 3a2.85 2.85 0 1 1 4 4L7.5 20.5 2 22l1.5-5.5Z"/><path d="m15 5 4 4"/></svg>';

  // A row's name of the reader's own, typed in place of the one shown:
  // Enter or leaving the box keeps it, Escape leaves the name as it was, and
  // an empty box goes back to the name made from what the row lists.
  function renameButton(index, nameEl, paint) {
    const button = node("button", "cat-rename");
    button.type = "button";
    button.innerHTML = PENCIL;
    button.title = "Rename";
    button.setAttribute("aria-label", "Rename " + shownName(CATALOGS[index]));
    button.addEventListener("click", () => {
      const entry = CATALOGS[index];
      const input = node("input", "cat-name-input");
      input.type = "text";
      input.maxLength = YT.maxName;
      input.value = entry.label || "";
      input.placeholder = catalogName(entry);
      input.setAttribute("aria-label", "Name in your app, or empty for " + catalogName(entry));
      // A name being typed is no edit yet; the one kept is.
      ["input", "change"].forEach((type) => input.addEventListener(type, (e) => e.stopPropagation()));
      nameEl.hidden = true;
      button.hidden = true;
      nameEl.parentNode.insertBefore(input, nameEl);
      input.focus();
      let done = false;
      function finish(keep, byKey) {
        if (done) return;
        done = true;
        const label = input.value.replace(/\s+/g, " ").trim();
        input.remove();
        nameEl.hidden = false;
        button.hidden = false;
        if (keep && label !== (CATALOGS[index].label || "")) {
          const next = { ...CATALOGS[index] };
          if (label) next.label = label;
          else delete next.label;
          changeSettings(() => {
            CATALOGS[index] = next;
          });
          paint();
        }
        if (byKey) button.focus();
      }
      input.addEventListener("keydown", (e) => {
        if (e.key !== "Enter" && e.key !== "Escape") return;
        e.preventDefault();
        finish(e.key === "Enter", true);
      });
      input.addEventListener("blur", () => finish(true, false));
    });
    return button;
  }

  function renderCatalogs() {
    catalogList.textContent = "";
    if (!CATALOGS.length) {
      catalogList.appendChild(node("div", "cat-empty", "No catalogs yet. Add a search, a channel, a playlist or a Trending row below."));
    }
    CATALOGS.forEach((entry, index) => {
      const title = shownName(entry);
      const row = node("div", "cat-row");
      row.setAttribute("data-kind", entry.kind);
      row.appendChild(node("div", "cat-rank", String(index + 1)));
      const main = node("div", "cat-main");
      const label = node("div", "cat-label");
      const name = node("span", "cat-name", title);
      // With a name of the reader's own, the one made from what the row lists, beneath.
      const made = node("span", "cat-made");
      const paint = () => {
        const current = CATALOGS[index];
        name.textContent = shownName(current);
        made.textContent = catalogName(current);
        made.hidden = !current.label;
        rename.setAttribute("aria-label", "Rename " + shownName(current));
      };
      const rename = renameButton(index, name, () => paint());
      label.appendChild(name);
      label.appendChild(rename);
      label.appendChild(node("span", "chip", entry.kind));
      label.appendChild(made);
      main.appendChild(label);
      const opts = node("div", "cat-opts");
      const addOption = (list, field, what) => {
        const select = optionSelect(list, entry[field], what, (changed) => changeCatalog(index, field, changed, paint));
        opts.appendChild(select);
        return select;
      };
      if (entry.kind === "search") {
        addOption(YT.sorts, "sort", "Order of " + title);
        addOption(YT.periods, "within", "Upload date of videos in " + title);
      } else if (entry.kind === "channel") {
        addOption(YT.channelSorts, "sort", "Order of " + title);
      }
      if (opts.childNodes.length) main.appendChild(opts);
      // The rest have one order, which YouTube keeps.
      if (entry.kind === "playlist") main.appendChild(node("div", "cat-fixed", "In the playlist's own order"));
      if (entry.kind === "trending") main.appendChild(node("div", "cat-fixed", "Ranked by YouTube, for your country"));
      row.appendChild(main);
      const btns = node("div", "btns");
      const up = smallButton("▲", "cat-up", "Move " + title + " up", () => moveCatalog(index, index - 1));
      const down = smallButton("▼", "cat-down", "Move " + title + " down", () => moveCatalog(index, index + 1));
      up.disabled = index === 0;
      down.disabled = index === CATALOGS.length - 1;
      btns.appendChild(up);
      btns.appendChild(down);
      btns.appendChild(
        smallButton("×", "remove", "Remove " + title, () =>
          changeSettings(() => {
            CATALOGS.splice(index, 1);
            renderCatalogs();
          })
        )
      );
      row.appendChild(btns);
      const lengths = lengthPicker({
        value: entry.length,
        label: "Lengths of video in " + title,
        searched: entry.kind === "search",
        onChange(word) {
          const changed = { ...CATALOGS[index], length: word };
          if (CATALOGS.some((other, i) => i !== index && sameCatalog(other, changed))) {
            note("You already have that catalog.", true);
            return false;
          }
          changeSettings(() => {
            CATALOGS[index] = changed;
          });
          paint();
          note("");
          renderQuota();
          return true;
        }
      });
      row.appendChild(typeControls(index, title, paint, lengths));
      row.appendChild(lengths.box);
      row.appendChild(filterControls(index, title));
      row.appendChild(homeControls(index, title));
      paint();
      catalogList.appendChild(row);
    });
    renderTrendingChips();
    renderQuota();
  }

  // Only the Trending rows not added yet.
  function renderTrendingChips() {
    trendingChips.textContent = "";
    YT.trending.forEach((chart) => {
      if (CATALOGS.some((entry) => entry.kind === "trending" && entry.trending === chart.id)) return;
      trendingChips.appendChild(smallButton("+ " + chart.chip, "", "Add " + chart.label, () => addCatalog({ kind: "trending", trending: chart.id, types: ALL_TYPES })));
    });
    if (!trendingChips.childNodes.length) trendingChips.appendChild(node("div", "cat-empty", "Every Trending row is added."));
  }

  function addCatalog(entry) {
    if (CATALOGS.length >= YT.maxCatalogs) return note("You can have at most " + YT.maxCatalogs + " catalogs.", true);
    if (CATALOGS.some((other) => sameCatalog(other, entry))) return note("You already have that catalog.", true);
    changeSettings(() => {
      CATALOGS.push(entry);
      renderCatalogs();
    });
    catalogInput.value = "";
    note("");
  }

  function addSearch(q) {
    if (q.length > YT.maxQuery) return note("A search can be at most " + YT.maxQuery + " characters long.", true);
    addCatalog({ kind: "search", q, sort: "relevance", length: "any", within: "any", types: ALL_TYPES });
  }

  // The add row asks for what the chosen source needs.
  catalogSource.addEventListener("change", () => {
    const source = choice(YT.sources, catalogSource.value);
    catalogInput.placeholder = source.placeholder;
    catalogInput.setAttribute("aria-label", source.prompt);
    note("");
  });

  // A link added as a search is a slip: YouTube would be searched for it.
  const isYoutubeLink = (text) => text.includes("youtube.com/") || text.includes("youtu.be/");

  function addFromInput() {
    const text = catalogInput.value.replace(/\s+/g, " ").trim();
    if (!text) return;
    const kind = catalogSource.value;
    if (kind === "search") {
      if (isYoutubeLink(text)) return note("That is a YouTube link. To add it, choose YouTube playlist or YouTube channel.", true);
      return addSearch(text);
    }
    const key = $("youtube-key").value.trim();
    if (!key) return note("Enter your YouTube API key above first: it is used to look the link up.", true);
    if (typeof window.fetch !== "function") return note("This browser cannot look links up.", true);
    catalogAdd.disabled = true;
    note("Looking it up...");
    window
      .fetch("/api/youtube-source", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ youtubeKey: key, input: text, kind })
      })
      .then((res) => res.json())
      .then(
        (answer) => {
          catalogAdd.disabled = false;
          if (answer.entry) return addCatalog(answer.entry);
          note(answer.error || "That could not be looked up.", true);
        },
        () => {
          catalogAdd.disabled = false;
          note("The link could not be looked up. Check your connection and try again.", true);
        }
      );
  }
  catalogAdd.addEventListener("click", addFromInput);
  // Enter in the box adds what was typed rather than submitting the form.
  catalogInput.addEventListener("keydown", (e) => {
    if (e.key !== "Enter") return;
    e.preventDefault();
    addFromInput();
  });

  // Minutes between refreshes as typed, or NaN.
  function refreshMinutes() {
    const text = refreshValue.value.trim();
    if (!isDecimal(text)) return NaN;
    return (parseFloat(text) * YT.refreshUnits[refreshUnit.value].ms) / 60000;
  }

  // What the search catalogs could cost a day at this interval, shown all day.
  function renderQuota() {
    const searches = CATALOGS.filter((c) => c.kind === "search").length;
    const minutes = refreshMinutes();
    quotaNote.className = "";
    quotaNote.textContent = "";
    if (!searches || !(minutes >= 30)) return;
    const most = Math.ceil(1440 / minutes) * searches;
    if (most >= 100) {
      quotaNote.className = "note-warn";
      quotaNote.textContent =
        "Shown all day, your search catalogs could spend all 100 of your daily searches, leaving none for films and episodes: refresh them less often, or use channels and playlists.";
    } else {
      quotaNote.textContent = "Shown all day, your search catalogs would spend at most " + most + " of your 100 daily searches.";
    }
  }
  refreshValue.addEventListener("input", renderQuota);
  refreshUnit.addEventListener("change", renderQuota);

  // The app's search keeps to a length the way a row does.
  const searchLength = lengthPicker({
    value: searchLengthBox.getAttribute("data-length"),
    label: "Lengths of video in your app's search",
    searched: true,
    onChange: () => true
  });
  searchLengthBox.appendChild(searchLength.box);

  function syncSearch() {
    searchSort.disabled = !ytSearch.checked;
    searchLength.disable(!ytSearch.checked);
  }
  ytSearch.addEventListener("change", syncSearch);
  syncSearch();

  // Where anime names come from matters only with anime on.
  const animeBox = $("type-anime");
  animeBox.addEventListener("change", () => {
    $("anime-source-field").hidden = !animeBox.checked;
  });

  // --- The summary: the setup at a glance, each line a way to its tab.
  const summaryList = $("summary-list");

  // "Movies, series and anime", "Series and anime", "Movies"...
  function lookingFor() {
    const kinds = [
      ["type-movie", "movies"],
      ["type-series", "series"],
      ["type-anime", "anime"]
    ]
      .filter(([id]) => $(id).checked)
      .map(([, name]) => name);
    if (!kinds.length) return "Nothing: YouTube only";
    const text = kinds.length === 1 ? kinds[0] : kinds.slice(0, -1).join(", ") + " and " + kinds[kinds.length - 1];
    return text.charAt(0).toUpperCase() + text.slice(1);
  }

  function renderSummary() {
    const playing = pbOn().map((row) => row.querySelector("strong").textContent);
    // In the order of the tabs: Streams, Playback, Catalogs.
    const rows = [
      ["Looks for", lookingFor(), "streams"],
      ["Country and language", shown(regionSelect) + " · " + shown($("audio-language")), "streams"],
      ["When you press play", playing.length ? playing.join(", then ") : "Nothing chosen yet", "playback"],
      ["Stream format", shown(presetSelect), "playback"],
      ["YouTube search in your app", ytSearch.checked ? ["On", shown(searchSort), lengthOf(searchLength.value()).short || "Any length"].join(" · ") : "Off", "catalogs"],
      [
        "Catalogs",
        CATALOGS.length
          ? CATALOGS.length +
            (CATALOGS.length === 1 ? " row: " : " rows: ") +
            CATALOGS.map((entry) => shownName(entry) + (entry.home === false ? " (Discover only)" : "")).join(", ")
          : "None yet",
        "catalogs"
      ]
    ];
    summaryList.textContent = "";
    rows.forEach(([name, value, tab]) => {
      const link = node("a", "summary-row");
      link.href = "#" + tab;
      link.appendChild(node("span", "s-name", name));
      link.appendChild(node("span", "s-value", value));
      const item = node("li");
      item.appendChild(link);
      summaryList.appendChild(item);
    });
  }

  renderCatalogs();
  renderSummary();

  // --- Reading the form ---------------------------------------------------
  // A config, or { problem, field }: what is wrong, and the field to fix.
  // For an export, a missing key and the unticked terms box are no problem.
  const problem = (text, field) => ({ problem: text, field });

  function readConfig(forExport) {
    const youtubeKey = $("youtube-key").value.trim();
    const tmdbKey = $("tmdb-key").value.trim();
    if (!youtubeKey && !forExport) return problem("Enter your YouTube API key.", "youtube-key");
    if (!isKeyText(youtubeKey)) return problem("That YouTube key has characters a key never has. Copy it again, without spaces.", "youtube-key");
    if (!isKeyText(tmdbKey)) return problem("That TMDB key has characters a key never has. Copy it again, without spaces.", "tmdb-key");

    const types = ["movie", "series"].filter((type) => $("type-" + type).checked);
    const anime = animeBox.checked;
    if (!types.length && !anime && !ytSearch.checked && !CATALOGS.length) {
      return problem("Choose something for YouStream to do: movies, series, anime, YouTube search, or a catalog.", "type-movie");
    }

    const config = {};
    if (youtubeKey) config.youtubeKey = youtubeKey;
    if (tmdbKey) config.tmdbKey = tmdbKey;

    for (const row of document.querySelectorAll(".margin-row")) {
      const name = row.getAttribute("data-margin");
      const input = row.querySelector(".margin-value");
      const text = input.value.trim();
      const unit = row.querySelector(".margin-unit").value;
      const label = row.querySelector("strong").textContent;
      if (!isDecimal(text)) return problem(label + ": enter the margin as a number, 0 or more.", input.id);
      const value = parseFloat(text);
      const limit = PAGE.marginUnits[unit];
      if (value > limit.max) return problem(label + ": at most " + limit.max + " " + limit.label + ".", input.id);
      const usual = PAGE.defaultMargins[name];
      if (value !== usual.value || unit !== usual.unit) config[name] = value + unit;
    }

    const playback = pbOn().map((row) => row.getAttribute("data-option"));
    if (!playback.length) return problem("Turn on at least one way to watch.", pbRows()[0].querySelector(".pb-on").id);
    config.playback = playback;
    config.playbackVersion = PAGE.playbackVersion;

    if (types.length < 2) config.types = types;
    // Anime comes with films and series unless switched off (config.js).
    if (anime !== types.length > 0) config.anime = anime;
    const animeSource = $("anime-source");
    if (anime && animeSource.value !== animeSource.options[0].value) config.animeSource = animeSource.value;

    const maxText = $("max-results").value.trim();
    const maxResults = parseInt(maxText, 10);
    if (!isWholeNumber(maxText) || maxResults < 1 || maxResults > PAGE.maxResultsLimit) {
      return problem("Videos to list: a whole number from 1 to " + PAGE.maxResultsLimit + ".", "max-results");
    }
    if (maxResults !== PAGE.defaultMaxResults) config.maxResults = maxResults;

    const minViewsText = $("min-views").value.trim();
    const minViews = parseInt(minViewsText, 10);
    if (!isWholeNumber(minViewsText) || minViews > PAGE.maxMinViews) return problem("Minimum views: a whole number, 0 or more.", "min-views");
    if (minViews !== PAGE.defaultMinViews) config.minViews = minViews;

    if (regionSelect.value) config.region = regionSelect.value;
    const audioLanguage = $("audio-language").value;
    if (audioLanguage) config.audioLanguage = audioLanguage;
    if ($("embeddable-only").checked) config.embeddableOnly = true;
    if ($("official-only").checked) config.officialOnly = true;

    for (const id of ["movie-query", "episode-query"]) {
      if (!$(id).value.includes("{title}")) return problem("Both searches need {title} in them.", id);
    }
    const movieQuery = $("movie-query").value.trim();
    const episodeQuery = $("episode-query").value.trim();
    if (movieQuery !== PAGE.defaultMovieQuery) config.movieQuery = movieQuery;
    if (episodeQuery !== PAGE.defaultEpisodeQuery) config.episodeQuery = episodeQuery;

    const templates = templatesInUse();
    if (templates.name.length > FORMAT.maxName || templates.description.length > FORMAT.maxDescription) {
      return problem("The stream name can be " + FORMAT.maxName + " characters long and the description " + FORMAT.maxDescription + ".", "name-template");
    }
    const preset = matchingPreset(templates.name, templates.description);
    if (!preset) {
      config.nameTemplate = templates.name;
      config.descriptionTemplate = templates.description;
    } else if (preset !== FORMAT.defaultFormat) {
      config.format = preset;
    }

    const exclude = readList("exclude");
    if (exclude.join(",") !== PAGE.defaultExclude.join(",")) config.exclude = exclude;
    const excludeDescription = readList("exclude-description");
    if (excludeDescription.join(",") !== PAGE.defaultExcludeDescription.join(",")) config.excludeDescription = excludeDescription;

    if (!ytSearch.checked) config.search = false;
    if (searchSort.value !== "relevance") config.searchSort = searchSort.value;
    if (searchLength.value() !== "any") config.searchLength = searchLength.value();
    const safeSearch = $("safe-search").value;
    if (safeSearch !== "moderate") config.safeSearch = safeSearch;
    if (CATALOGS.length) config.catalogs = CATALOGS.map(storedCatalog);
    const minutes = refreshMinutes();
    if (!(minutes > 0)) return problem("Refresh catalogs every: enter a number.", "refresh-value");
    if (minutes < 30) return problem("Refresh catalogs every: at least 30 minutes.", "refresh-value");
    const refresh = parseFloat(refreshValue.value.trim()) + refreshUnit.value;
    if (refresh !== YT.defaultRefresh.value + YT.defaultRefresh.unit) config.catalogRefresh = refresh;


    for (const [id,key] of [["cache-seconds","streamCacheSeconds"],["search-wait","searchSettleMs"]]) {
      const field=$(id);
      if (!field.validity.valid) return problem("Enter a whole number within the displayed range.",id);
      if (field.value!=="" && !(id==="cache-seconds" && field.valueAsNumber===300)) config[key]=field.valueAsNumber;
    }
    if (!$("cache-stale").checked) config.staleRefresh=false;
    if (!$("agree").checked && !forExport) {
      return problem("To install YouStream, agree to the YouTube Terms of Service and YouStream's terms of use and privacy policy.", "agree");
    }
    return config;
  }

  // The link that carries the settings, ready to install.
  function showResult(config, warning) {
    // One path segment of encodeURIComponent(JSON.stringify(config)): the
    // stremio-addon-sdk convention.
    const httpUrl = PAGE.baseUrl.replace(/\/+$/, "") + "/" + encodeURIComponent(JSON.stringify(config)) + "/manifest.json";
    $("install-link").href = httpUrl.replace(/^https?:\/\//, "stremio://");
    $("manifest-url").value = httpUrl;
    warningEl.textContent = warning;
    warningEl.style.display = warning ? "block" : "none";
    resultEl.classList.add("show");
    openTab("summary");
    if (resultEl.scrollIntoView) resultEl.scrollIntoView({ behavior: "smooth", block: "start" });
  }

  // Asks the server to try the keys, so a bad one is caught here rather
  // than discovered later as an empty stream list, then hands the config on
  // with a warning, if any. If the check itself cannot run, it is handed on
  // anyway: the keys may well be fine.
  function checkKeys(config, then) {
    if (typeof window.fetch !== "function") return then(config, "");
    busy(submitBtn, "Checking your keys...");
    window
      .fetch("/api/check-keys", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ youtubeKey: config.youtubeKey, tmdbKey: config.tmdbKey || "" })
      })
      .then((res) => res.json())
      .then(
        (status) => {
          idle(submitBtn);
          if (KEY_PROBLEMS[status.youtube]) return showError(KEY_PROBLEMS[status.youtube], "youtube-key");
          if (status.tmdb === "invalid") return showError(TMDB_INVALID, "tmdb-key");
          then(config, status.youtube === "quota" ? QUOTA_WARNING : "");
        },
        () => {
          idle(submitBtn);
          then(config, "");
        }
      );
  }

  // --- The keys, checked as soon as they are typed or pasted, so a bad one
  // is caught at once rather than at saving. A check costs the key 1 unit of
  // quota, not a search. A signed-in profile's key is checked as the page
  // opens, and the summary says so only when it needs the reader.
  const keyStatus = $("key-status");
  const keyWarning = $("key-warning");
  let checking = 0;

  function keyProblem(status) {
    if (KEY_PROBLEMS[status.youtube]) return KEY_PROBLEMS[status.youtube];
    if (status.youtube === "quota") return QUOTA_WARNING;
    if (status.tmdb === "invalid") return TMDB_INVALID;
    return "";
  }

  function checkKeysNow() {
    const youtubeKey = $("youtube-key").value.trim();
    if (!youtubeKey || typeof window.fetch !== "function") return say(keyStatus, "");
    const mine = ++checking;
    say(keyStatus, "Checking...");
    window
      .fetch("/api/check-keys", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ youtubeKey, tmdbKey: $("tmdb-key").value.trim() })
      })
      .then((res) => res.json())
      .then(
        (status) => {
          // A later check answers for the keys as they are now.
          if (mine !== checking) return;
          const wrong = keyProblem(status);
          say(keyStatus, wrong || (status.tmdb === "ok" ? "Both keys work." : "Your key works."), wrong ? "bad" : "good");
          if (keyWarning) {
            keyWarning.hidden = !wrong;
            $("key-warning-text").textContent = wrong;
          }
        },
        () => {
          if (mine === checking) say(keyStatus, "The keys could not be checked just now; they will be when you save.");
        }
      );
  }
  ["youtube-key", "tmdb-key"].forEach((id) => $(id).addEventListener("change", checkKeysNow));
  if (PROFILE.mode === "profile") checkKeysNow();

  // --- Profiles -------------------------------------------------------------
  // PROFILE.mode: "profile" (signed in, editing it), "signin" (opened from a
  // profile's install link, not signed in to it) or "new".
  let noProfile = !PROFILE.usable;
  let leaving = false;
  const saveBar = $("save-bar");

  // Leaves the page without the unsaved-changes question.
  function go(url) {
    leaving = true;
    navigate(url);
  }

  // Calls the profile API: the answer's data, or an Error with its message.
  function api(method, path, body) {
    return window
      .fetch(path, {
        method,
        credentials: "same-origin",
        headers: { "content-type": "application/json" },
        body: JSON.stringify(body || {})
      })
      .then(
        (res) => {
          if (res.status === 204) return {};
          return res
            .json()
            .then(null, () => ({}))
            .then((data) => {
              if (!res.ok) throw new Error(data.error || "YouStream answered with an error (" + res.status + "). Try again.");
              return data;
            });
        },
        () => {
          throw new Error("YouStream could not be reached. Check your connection and try again.");
        }
      );
  }

  // Offers the profile ID and password to the browser's password manager,
  // where it can take them (Chrome, Android); waits at most a few seconds.
  function rememberLogin(id, password) {
    let stored = null;
    try {
      if (window.PasswordCredential && navigator.credentials && navigator.credentials.store) {
        stored = navigator.credentials.store(new window.PasswordCredential({ id, password, name: "YouStream profile" }));
      }
    } catch {
      // A browser that will not take it: the profile is made all the same.
    }
    return Promise.race([Promise.resolve(stored).then(null, () => {}), new Promise((done) => window.setTimeout(done, 2500))]);
  }

  // The profile ID in what was typed or pasted: the ID, or a whole install link.
  function profileIdFrom(text) {
    const match = /[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/.exec(String(text).trim().toLowerCase());
    return match ? match[0] : "";
  }

  // --- Unsaved changes ------------------------------------------------------
  // The save bar shows whenever the page holds settings other than the
  // profile's saved ones, and goes once they are the same again, however
  // that came about: a box ticked, a catalog added, removed, moved or
  // renamed, a key typed in Account, or a change undone by hand.
  //
  // "Settings" are what saving would store: readConfig's reading of the
  // page, the very object the save sends. So nothing counts as a change
  // unless saving would store something else. A page that cannot be read
  // as it stands -- a margin half typed -- holds something other than the
  // saved settings, which could always be read.
  //
  // The settings live in two places, and each kind of change ends in the
  // comparison:
  //
  //   the settings form's own boxes and menus, which the reader changes,
  //     and the browser then reports as an input or change event, always;
  //   the page's own state -- the catalogs, the order of the ways to watch,
  //     a length picker's choice -- and any box the page fills in itself,
  //     which only the page changes, every time through changeSettings.
  function settingsNow() {
    const config = readConfig();
    return config.problem ? null : JSON.stringify(config);
  }

  function compareSettings() {
    if (!comparing) return;
    const now = settingsNow() !== savedSettings;
    if (now === unsaved) return;
    unsaved = now;
    saveBar.hidden = !now;
    document.body.classList.toggle("has-save-bar", now);
    // A "Saved." from before no longer holds.
    if (now) say(saveStatus, "");
  }

  // A setting changed: the summary follows, and the settings are compared.
  function settingsChanged() {
    renderSummary();
    compareSettings();
  }

  // The one way the page changes a setting itself: the change, then, last,
  // what follows from it -- whatever event, timer or answer set it off,
  // and with no event at all, as when a looked-up channel arrives.
  function changeSettings(change) {
    change();
    settingsChanged();
  }

  ["input", "change"].forEach((type) =>
    document.addEventListener(type, (e) => {
      if (e.target.form === form) settingsChanged();
    })
  );
  window.addEventListener("beforeunload", (e) => {
    if (!unsaved || leaving) return;
    e.preventDefault();
    e.returnValue = "";
  });
  if (PROFILE.mode === "profile") {
    // Settings just imported from a file are not the saved ones, whatever
    // they hold, until they are saved: nothing read from the page matches.
    if (!PROFILE.imported) savedSettings = settingsNow();
    comparing = true;
    compareSettings();
  }
  if (PROFILE.imported) {
    // Reloading should not post the file again: the page reads as /configure.
    window.history.replaceState(null, "", "/configure");
  }
  if (saveBar) {
    $("save-bar-btn").addEventListener("click", () => submitBtn.click());
    // Back to the profile as saved.
    $("save-bar-discard").addEventListener("click", () => go("/configure"));
  }
  if (finishBar) $("finish-go").addEventListener("click", () => reveal("submit-btn"));

  // Saves the signed-in profile's settings.
  function saveProfile(config, warning) {
    busy(submitBtn, "Saving...");
    api("PUT", "/api/profile", { config }).then(
      (data) => {
        idle(submitBtn);
        // What was sent is saved; a change made while it was on its way
        // still counts.
        savedSettings = JSON.stringify(config);
        compareSettings();
        say(
          saveStatus,
          "Saved. " +
            (data.manifestChanged
              ? "What YouStream offers changed (its rows, or what it finds streams for): Stremio keeps the old list until you reinstall YouStream there; Nuvio picks it up the next time it starts, and AIOStreams within 6 hours."
              : "No need to reinstall: your apps use the new settings from their next request.") +
            (warning ? " " + warning : ""),
          "good"
        );
      },
      (err) => {
        idle(submitBtn);
        showError(err.message);
      }
    );
  }

  // What is wrong with the new profile's passwords, if anything.
  function passwordProblem() {
    const pw = $("create-password").value;
    if (pw.length < PROFILE.passwordMin) return problem("Choose a password of at least " + PROFILE.passwordMin + " characters for your profile.", "create-password");
    if (pw !== $("create-password2").value) return problem("The two passwords are not the same.", "create-password2");
    return null;
  }

  // Creates the profile, signs this browser in, and opens it.
  function createProfile(config) {
    const pw = $("create-password").value;
    busy(submitBtn, "Creating your profile...");
    api("POST", "/api/profile", { config, password: pw, remember: $("create-remember").checked }).then(
      (data) => {
        $("create-id").value = data.id;
        return rememberLogin(data.id, pw).then(() => go("/configure?done=created"));
      },
      (err) => {
        idle(submitBtn);
        showError(err.message);
      }
    );
  }

  const noProfileBtn = $("no-profile-btn");
  if (noProfileBtn) {
    noProfileBtn.addEventListener("click", () => {
      noProfile = !noProfile;
      $("create-card").hidden = noProfile;
      submitBtn.textContent = noProfile ? "Generate install link" : "Create profile and get install link";
      submitBtn.removeAttribute("data-label");
      noProfileBtn.textContent = noProfile
        ? "Create a profile instead: one link that never changes"
        : "Or make an install link that carries your settings, without a profile";
      hideError();
    });
  }

  form.addEventListener("submit", (e) => {
    e.preventDefault();
    hideError();
    say(saveStatus, "");
    const config = readConfig();
    if (config.problem) return showError(config.problem, config.field);
    if (PROFILE.mode === "profile") return checkKeys(config, saveProfile);
    if (!noProfile) {
      const wrong = passwordProblem();
      if (wrong) return showError(wrong.problem, wrong.field);
      return checkKeys(config, createProfile);
    }
    checkKeys(config, showResult);
  });

  // Signing in.
  const signinForm = $("signin-form");
  if (signinForm) {
    signinForm.addEventListener("submit", (e) => {
      e.preventDefault();
      const msg = $("signin-msg");
      const btn = $("signin-btn");
      const id = profileIdFrom($("signin-id").value);
      const password = $("signin-password").value;
      if (!id) return say(msg, "Enter your profile ID. It is in your install link, before the dot.", "bad");
      if (!password) return say(msg, "Enter your password.", "bad");
      say(msg, "");
      busy(btn, "Signing in...");
      api("POST", "/api/profile/session", { id, password, remember: $("signin-remember").checked }).then(
        () => rememberLogin(id, password).then(() => go("/configure")),
        (err) => {
          idle(btn);
          say(msg, err.message, "bad");
        }
      );
    });
  }

  // Signing out: this device, or every one.
  const signoutBtn = $("signout-btn");
  if (signoutBtn) {
    const signoutPanel = $("signout-panel");
    const toggle = (open) => {
      signoutPanel.hidden = !open;
      signoutBtn.setAttribute("aria-expanded", open ? "true" : "false");
    };
    signoutBtn.addEventListener("click", () => toggle(signoutPanel.hidden));
    $("signout-cancel").addEventListener("click", () => toggle(false));
    $("signout-confirm").addEventListener("click", () => {
      const btn = $("signout-confirm");
      busy(btn, "Signing out...");
      api("DELETE", $("signout-all").checked ? "/api/profile/sessions" : "/api/profile/session").then(
        () => go("/configure"),
        (err) => {
          idle(btn);
          say($("signout-msg"), err.message, "bad");
        }
      );
    });
  }

  // Copies text, or, where the browser will not, selects it for the reader to copy.
  function copyText(text, button, select) {
    const clipboard = navigator.clipboard;
    if (!clipboard) return select();
    clipboard.writeText(text).then(
      () => {
        button.textContent = "Copied!";
        window.setTimeout(() => {
          button.textContent = "Copy";
        }, 1500);
      },
      () => select()
    );
  }
  const copyBox = (boxId, buttonId) => {
    const button = $(buttonId);
    if (button) button.addEventListener("click", () => copyText($(boxId).value, button, () => $(boxId).select()));
  };
  copyBox("manifest-url", "copy-btn");
  copyBox("profile-url", "profile-copy");
  const idCopy = $("profile-id-copy");
  if (idCopy) {
    const idText = $("profile-id");
    idCopy.addEventListener("click", () =>
      copyText(idText.textContent, idCopy, () => {
        const range = document.createRange();
        range.selectNodeContents(idText);
        const selection = window.getSelection();
        selection.removeAllRanges();
        selection.addRange(range);
      })
    );
  }

  // The profile's password, link and existence, each confirmed with the password.
  const value = (id) => $(id).value;

  function secured(buttonId, msgId, run) {
    const btn = $(buttonId);
    if (!btn) return;
    btn.addEventListener("click", () => {
      const msg = $(msgId);
      const wrong = run.check();
      if (wrong) return say(msg, wrong, "bad");
      say(msg, "");
      busy(btn, run.busy);
      run.call().then(
        (data) => {
          idle(btn);
          run.done(data, msg);
        },
        (err) => {
          idle(btn);
          say(msg, err.message, "bad");
        }
      );
    });
  }

  secured("pw-btn", "pw-msg", {
    busy: "Changing...",
    check() {
      if (!value("pw-current")) return "Enter your current password.";
      if (value("pw-new").length < PROFILE.passwordMin) return "Choose a new password of at least " + PROFILE.passwordMin + " characters.";
      if (value("pw-new") !== value("pw-new2")) return "The two new passwords are not the same.";
      return "";
    },
    call: () => api("POST", "/api/profile/password", { currentPassword: value("pw-current"), newPassword: value("pw-new") }),
    done(data, msg) {
      rememberLogin(PROFILE.id, value("pw-new"));
      ["pw-current", "pw-new", "pw-new2"].forEach((id) => {
        $(id).value = "";
      });
      say(msg, "Password changed. Every other device was signed out; this one stays signed in. Your install link is the same.", "good");
    }
  });

  secured("link-btn", "link-msg", {
    busy: "Replacing...",
    check: () => (value("link-password") ? "" : "Enter your password."),
    call: () => api("POST", "/api/profile/link", { password: value("link-password") }),
    done(data, msg) {
      $("link-password").value = "";
      $("profile-url").value = data.installUrl;
      $("profile-install").href = data.installUrl.replace(/^https?:\/\//, "stremio://");
      say(msg, "Replaced: the old link no longer works. Install YouStream again with the new link on the Summary tab, wherever you use it.", "good");
    }
  });

  secured("delete-btn", "delete-msg", {
    busy: "Deleting...",
    check() {
      if (!value("delete-password")) return "Enter your password.";
      return $("delete-sure").checked ? "" : "Tick the box to confirm.";
    },
    call: () => api("DELETE", "/api/profile", { password: value("delete-password") }),
    done: () => go("/configure?done=deleted")
  });

  // --- Backups: the form to a file, and a file to the form.
  const SETTINGS_KEYS = [
    "youtubeKey", "tmdbKey", "movieMargin", "partnerMovieMargin", "episodeMargin", "typicalMargin", "playback", "playbackVersion",
    "types", "maxResults", "minViews", "region", "audioLanguage", "embeddableOnly", "officialOnly", "exclude", "excludeDescription",
    "movieQuery", "episodeQuery", "format", "nameTemplate", "descriptionTemplate", "search", "searchSort", "searchLength",
    "safeSearch", "catalogs", "catalogRefresh", "streamCacheSeconds","searchSettleMs","staleRefresh"
  ];
  const backupMsg = $("backup-msg");
  const pad = (n) => String(n).padStart(2, "0");
  const stamp = (d) =>
    d.getFullYear() + "-" + pad(d.getMonth() + 1) + "-" + pad(d.getDate()) + "." + pad(d.getHours()) + "-" + pad(d.getMinutes()) + "-" + pad(d.getSeconds());

  $("export-btn").addEventListener("click", () => {
    const config = readConfig(true);
    if (config.problem) return say(backupMsg, config.problem, "bad");
    const withoutKeys = $("export-no-keys").checked;
    if (withoutKeys) {
      delete config.youtubeKey;
      delete config.tmdbKey;
    }
    const file = { youstream: "settings", version: 1, exportedAt: new Date().toISOString(), keysIncluded: !withoutKeys, config };
    const link = document.createElement("a");
    link.href = window.URL.createObjectURL(new window.Blob([JSON.stringify(file, null, 2)], { type: "application/json" }));
    link.download = "youstream-settings-" + stamp(new Date()) + ".json";
    document.body.appendChild(link);
    link.click();
    link.remove();
    window.setTimeout(() => window.URL.revokeObjectURL(link.href), 1000);
    say(backupMsg, withoutKeys ? "Exported, without your keys." : "Exported, with your keys in it: keep the file private.", "good");
  });

  // The settings a file holds: an export's, or a bare settings object.
  function settingsIn(parsed) {
    const isObject = (thing) => Boolean(thing) && typeof thing === "object" && !Array.isArray(thing);
    if (!isObject(parsed)) return null;
    const exported = parsed.youstream === "settings";
    const config = exported ? parsed.config : parsed;
    if (!isObject(config)) return null;
    return exported || SETTINGS_KEYS.some((key) => Object.prototype.hasOwnProperty.call(config, key)) ? config : null;
  }

  // Sends the settings to be shown in the form, for the reader to look over
  // and save: a form post, so the keys stay out of any URL.
  function showImported(config, fileName) {
    const post = document.createElement("form");
    post.method = "post";
    post.action = "/configure";
    post.hidden = true;
    [
      ["config", JSON.stringify(config)],
      ["file", fileName]
    ].forEach(([name, text]) => {
      const input = document.createElement("input");
      input.type = "hidden";
      input.name = name;
      input.value = text;
      post.appendChild(input);
    });
    document.body.appendChild(post);
    leaving = true;
    post.submit();
  }

  const importFile = $("import-file");
  $("import-btn").addEventListener("click", () => importFile.click());
  importFile.addEventListener("change", () => {
    const file = importFile.files[0];
    if (!file) return;
    const reader = new window.FileReader();
    reader.onload = () => {
      let config = null;
      try {
        config = settingsIn(JSON.parse(reader.result));
      } catch (e) {
        config = null;
      }
      importFile.value = "";
      if (!config) return say(backupMsg, "That file holds no YouStream settings. Choose a file exported here.", "bad");
      // Keys the file leaves out stay as they are.
      const current = readConfig(true);
      const merged = { ...config };
      if (!merged.youtubeKey && current.youtubeKey) merged.youtubeKey = current.youtubeKey;
      if (!merged.tmdbKey && current.tmdbKey) merged.tmdbKey = current.tmdbKey;
      showImported(merged, file.name);
    };
    reader.readAsText(file);
  });

  // --- The page as an app: offline note and icons (sw.js), and an install
  // button where the browser offers to install it.
  if (navigator.serviceWorker) navigator.serviceWorker.register("/sw.js").then(null, () => {});
  const installApp = $("install-app");
  let installPrompt = null;
  window.addEventListener("beforeinstallprompt", (e) => {
    e.preventDefault();
    installPrompt = e;
    installApp.hidden = false;
  });
  installApp.addEventListener("click", () => {
    if (!installPrompt) return;
    const prompt = installPrompt;
    installPrompt = null;
    installApp.hidden = true;
    prompt.prompt();
  });
  window.addEventListener("appinstalled", () => {
    installApp.hidden = true;
  });
};

module.exports(window);
})({ exports: {} });
