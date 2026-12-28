//! Value transformations for the YouStream/AIOStreams formatter.
use super::formatter::{present, stringify, unquote};
use super::{CONSTANTS, list, text};
use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::{Datelike, NaiveDate};
use rand::seq::SliceRandom;
use regex::Regex;
use serde_json::Value;
use std::{cmp::Ordering, collections::HashSet, sync::LazyLock};

pub(super) fn fixed(n: f64, digits: u32) -> f64 {
    let scale = 10f64.powi(digits as i32);
    let scaled = n * scale;
    // JS toFixed prefers the larger value for an exact decimal tie.
    if scaled.fract() == 0.5 && n.mul_add(scale, -scaled) >= 0.0 {
        return scaled.ceil() / scale;
    }
    format!("{:.*}", digits as usize, n).parse().unwrap_or(n)
}

fn units(n: f64, op: &str) -> String {
    let binary = op.ends_with('2');
    let bitrate = op.ends_with("bitrate");
    let k: f64 = if binary { 1024. } else { 1000. };
    let names = if bitrate {
        ["bps", "Kbps", "Mbps", "Gbps", "Tbps"]
    } else if binary {
        ["B", "KiB", "MiB", "GiB", "TiB"]
    } else {
        ["B", "KB", "MB", "GB", "TB"]
    };
    let i = (n.log(k).floor() as usize).min(4);
    let raw = n / k.powi(i as i32);
    let v = if op.starts_with('s') {
        if raw >= 100. {
            raw.round()
        } else {
            fixed(raw, if raw >= 10. { 1 } else { 2 })
        }
    } else if op.starts_with('r') {
        if bitrate {
            raw.round()
        } else {
            fixed(raw, 2).round()
        }
    } else {
        fixed(raw, 2)
    };
    format!("{} {}", if bitrate && n < 0. { 0. } else { v }, names[i])
}

#[derive(Default)]
struct Group {
    s: String,
    saw: bool,
    nonzero: bool,
}
impl Group {
    fn append(&mut self, child: Self) {
        if !child.saw || child.nonzero {
            self.s.push_str(&child.s);
            self.saw |= child.saw;
            self.nonzero |= child.nonzero;
        }
    }
}

fn pattern(p: &str, mut resolve: impl FnMut(char, bool) -> Option<(String, bool)>) -> String {
    let mut stack = vec![];
    let mut group = Group::default();
    let mut iter = p.chars();
    while let Some(c) = iter.next() {
        match c {
            '[' => {
                stack.push(group);
                group = Group::default();
            }

            ']' if !stack.is_empty() => {
                let child = group;
                group = stack.pop().unwrap();
                group.append(child);
            }
            '%' => {
                let Some(mut t) = iter.next() else {
                    group.s.push('%');
                    break;
                };
                if matches!(t, '%' | '[' | ']') {
                    group.s.push(t);
                    continue;
                }
                let short = t == '-';
                if short {
                    let Some(next) = iter.next() else {
                        group.s.push_str("%-");
                        break;
                    };
                    t = next;
                }
                if let Some((s, zero)) = resolve(t, short) {
                    group.s.push_str(&s);
                    group.saw = true;
                    group.nonzero |= !zero;
                } else {
                    group.s.push('%');
                    if short {
                        group.s.push('-');
                    }
                    group.s.push(t);
                }
            }
            _ => group.s.push(c),
        }
    }
    while let Some(mut parent) = stack.pop() {
        parent.append(group);
        group = parent;
    }
    group.s
}
fn duration(n: f64, p: Option<&str>) -> String {
    let total = if n < 1000. {
        n.max(0.) * 60.
    } else {
        n / 1000.
    } as u64;
    let (h, m, s) = (total / 3600, total / 60 % 60, total % 60);
    let Some(p) = p else {
        return if h > 0 {
            format!("{h}h:{m}m:{s}s")
        } else if s > 0 {
            format!("{m}m:{s}s")
        } else {
            format!("{m}m")
        };
    };
    let mut hours = false;
    let mut minutes = false;
    pattern(p, |t, _| {
        hours |= t == 'H';
        minutes |= t == 'M';
        None
    });
    pattern(p, |t, short| {
        let value = match t {
            'H' => h,
            'M' => {
                if hours {
                    m
                } else {
                    total / 60
                }
            }
            'S' => {
                if hours || minutes {
                    s
                } else {
                    total
                }
            }
            _ => return None,
        };
        Some((
            if short {
                value.to_string()
            } else {
                format!("{value:02}")
            },
            value == 0,
        ))
    })
}

fn date(s: &str, p: &str) -> String {
    let Some(d) = s
        .trim()
        .get(..10.min(s.trim().len()))
        .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
    else {
        return s.to_owned();
    };
    pattern(p, |t, short| {
        let f = match (t, short) {
            ('m', true) => "%-m",
            ('d', true) => "%-d",
            (_, true) => return None,
            ('o', _) => {
                let suffix = match d.day() {
                    1 | 21 | 31 => "st",
                    2 | 22 => "nd",
                    3 | 23 => "rd",
                    _ => "th",
                };
                return Some((format!("{}{suffix}", d.day()), false));
            }
            ('Y' | 'y' | 'm' | 'd' | 'B' | 'b' | 'A' | 'a', _) => {
                return Some((d.format(&format!("%{t}")).to_string(), false));
            }
            _ => return None,
        };
        Some((d.format(f).to_string(), false))
    })
}
pub(super) fn small_caps(s: &str) -> String {
    const CAPS: &str = "ᴀʙᴄᴅᴇғɢʜɪᴊᴋʟᴍɴᴏᴘǫʀꜱᴛᴜᴠᴡxʏᴢ";
    s.chars()
        .map(|c| {
            if c.is_ascii_alphabetic() {
                CAPS.chars()
                    .nth((c.to_ascii_uppercase() as u8 - b'A') as usize)
                    .unwrap()
            } else {
                c
            }
        })
        .collect()
}

fn translate(s: &str, a: &str, b: &str) -> String {
    let map: std::collections::HashMap<_, _> = a.chars().zip(b.chars()).collect();
    s.chars().map(|c| *map.get(&c).unwrap_or(&c)).collect()
}
fn convert_lang(s: &str, emoji: bool) -> String {
    let found = list(&CONSTANTS["FORMATTER_LANGUAGES"]).iter().find(|l| {
        text(l, "name").eq_ignore_ascii_case(s) || text(l, "code").eq_ignore_ascii_case(s)
    });
    if emoji {
        found.map(|l| text(l, "flag")).unwrap_or("").into()
    } else {
        found.map(|l| text(l, "code")).unwrap_or(s).to_uppercase()
    }
}

fn compare(v: &Value, op: &str, check: &str) -> bool {
    if !present(v) {
        return false;
    }
    let s = stringify(v).to_lowercase();
    let check = if s.contains(char::is_whitespace) {
        check.to_owned()
    } else {
        check.replace(char::is_whitespace, "")
    };
    if matches!(op, "$" | "^" | "~") {
        if let Some(a) = v.as_array() {
            let matches = |x: &Value| stringify(x).to_lowercase() == check;
            return match op {
                "$" => a.first().is_some_and(matches),
                "^" => a.last().is_some_and(matches),
                _ => a.iter().any(matches),
            };
        }
        return match op {
            "$" => s.starts_with(&check),
            "^" => s.ends_with(&check),
            _ => s.contains(&check),
        };
    }
    let num = |s: &str| {
        if s.trim().is_empty() {
            Some(0.)
        } else {
            s.replace(", ", "").trim().parse::<f64>().ok()
        }
    };
    let order = num(&s)
        .zip(num(&check))
        .and_then(|(a, b)| a.partial_cmp(&b))
        .unwrap_or_else(|| s.cmp(&check));
    match op {
        ">" => order.is_gt(),
        ">=" => order.is_ge(),
        "<" => order.is_lt(),
        "<=" => order.is_le(),
        _ => order.is_eq(),
    }
}

fn resolve<'a>(scope: &'a Value, path: &str) -> Option<&'a Value> {
    let (section, key) = path.trim().split_once('.')?;
    scope
        .get(section.to_ascii_lowercase())?
        .get(key.to_ascii_lowercase())
}

fn args(inner: &str, scope: &Value, refs: bool) -> Vec<String> {
    static ARG: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#""([^"]*)"|'([^']*)'|\{\s*([A-Za-z_]\w*\.[A-Za-z_]\w*)\s*\}"#).unwrap()
    });
    let mut result = Vec::new();
    for cap in ARG.captures_iter(inner) {
        if let Some(m) = cap.get(1).or_else(|| cap.get(2)) {
            result.push(m.as_str().to_string());
        } else if refs && let Some(v) = resolve(scope, &cap[3]) {
            if let Some(a) = v.as_array() {
                result.extend(a.iter().map(stringify));
            } else if present(v) {
                result.push(stringify(v));
            }
        }
    }
    result
}
fn replace_parts(inner: &str, scope: &Value) -> Option<(String, String)> {
    let s = inner.trim();
    let (key, replacement) = if s.starts_with('{') {
        let (key, value) = s.split_once(',')?;
        (key.trim(), unquote(value.trim())?)
    } else {
        static SPLIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"['"]\s*,\s*['"]"#).unwrap());
        if s.len() < 2 || !s.starts_with(['\'', '"']) || !s.ends_with(['\'', '"']) {
            return None;
        }
        let mut parts = SPLIT.split(&s[1..s.len() - 1]);
        let key = parts.next()?;
        let replacement = parts.next()?;
        if parts.next().is_some() {
            return None;
        }
        (key, replacement)
    };
    let search = if let Some(path) = key.strip_prefix('{').and_then(|k| k.strip_suffix('}')) {
        let v = resolve(scope, path)?;
        if !present(v) || v.is_array() {
            return None;
        }
        stringify(v)
    } else {
        key.to_owned()
    };
    (!search.is_empty()).then(|| (search, replacement.to_owned()))
}
fn call(name: &str, inner: &str, v: &Value, scope: &Value) -> Option<Value> {
    let quoted = unquote(inner.trim());
    match name {
        "default" => {
            let fallback = quoted?;
            Some(if present(v) {
                v.clone()
            } else {
                fallback.into()
            })
        }
        "time" => Some(duration(v.as_f64()?, Some(quoted?)).into()),
        "date" => Some(date(v.as_str()?, quoted?).into()),
        "join" => Some(
            v.as_array()?
                .iter()
                .map(stringify)
                .collect::<Vec<_>>()
                .join(&quoted?.replace("{tools.newLine}", "\u{11}"))
                .into(),
        ),
        "truncate" => {
            let limit = inner.trim().parse::<usize>().ok()?;
            let s = v.as_str()?;
            let value = if let Some((cut, _)) = s.char_indices().nth(limit) {
                format!("{}…", s[..cut].trim_end())
            } else {
                s.to_owned()
            };
            Some(value.into())
        }
        "trim" => {
            let chars = quoted?;
            Some(v.as_str()?.trim_matches(|c: char| chars.contains(c)).into())
        }
        "slice" => {
            let a = v.as_array()?;
            let mut parts = inner.split(',').map(|s| s.trim().parse::<isize>().ok());
            let norm = |n: isize| {
                if n < 0 {
                    a.len().saturating_add_signed(n)
                } else {
                    (n as usize).min(a.len())
                }
            };
            let start = norm(parts.next()??);
            let end = parts.next().flatten().map(norm).unwrap_or(a.len());
            Some(Value::Array(a[start..end.max(start)].to_vec()))
        }
        "translate" => {
            let parts = args(inner, scope, false);
            Some(translate(v.as_str()?, parts.first()?, parts.get(1)?).into())
        }
        "keep" | "remove" | "in" => {
            let values = args(inner, scope, true);
            if name == "in" && values.is_empty() {
                return None;
            }
            if name == "remove"
                && let Some(s) = v.as_str()
            {
                let mut out = s.to_string();
                for val in values {
                    if !val.is_empty() {
                        out = out.replace(&val, "");
                    }
                }
                return Some(out.into());
            }
            let set: HashSet<_> = values.iter().map(|s| s.to_lowercase()).collect();
            let matches = |s: &Value| set.contains(&stringify(s).to_lowercase());
            if name == "in" {
                return Some(Value::Bool(
                    v.as_array()
                        .map(|a| a.iter().any(matches))
                        .unwrap_or_else(|| !v.is_null() && matches(v)),
                ));
            }
            Some(Value::Array(
                v.as_array()?
                    .iter()
                    .filter(|x| matches(x) == (name == "keep"))
                    .cloned()
                    .collect(),
            ))
        }
        "replace" => {
            if !v.is_string() && !v.is_array() {
                return None;
            }
            let Some((key, replacement)) = replace_parts(inner, scope) else {
                return Some(v.clone());
            };
            if let Some(s) = v.as_str() {
                let mut out = String::new();
                for (i, piece) in s.split(&key).enumerate() {
                    if i > 0 {
                        out.push_str(&replacement);
                    }
                    out.push_str(piece);
                    if out.len() >= 32_000 {
                        break;
                    }
                }
                Some(out.into())
            } else {
                let target = key.to_lowercase();
                let mut a = v.as_array()?.clone();
                for x in &mut a {
                    if stringify(x).to_lowercase() == target {
                        *x = Value::String(replacement.clone());
                    }
                }
                Some(Value::Array(a))
            }
        }
        "where" | "each" | "pluck" if v.as_array()?.is_empty() => Some(v.clone()),
        _ => None,
    }
}

fn natural_order(a: &Value, b: &Value) -> Ordering {
    if let Some((x, y)) = a.as_f64().zip(b.as_f64()) {
        return x.total_cmp(&y);
    }
    let a = stringify(a).to_lowercase();
    let b = stringify(b).to_lowercase();
    let mut a = a.as_bytes();
    let mut b = b.as_bytes();
    while let (Some(x), Some(y)) = (a.first(), b.first()) {
        if x.is_ascii_digit() && y.is_ascii_digit() {
            let (n, m) = (
                a.iter().take_while(|c| c.is_ascii_digit()).count(),
                b.iter().take_while(|c| c.is_ascii_digit()).count(),
            );
            let cmp = n.cmp(&m).then_with(|| a[..n].cmp(&b[..m]));
            if !cmp.is_eq() {
                return cmp;
            }
            a = &a[n..];
            b = &b[m..];
        } else {
            if x != y {
                return x.cmp(y);
            }
            a = &a[1..];
            b = &b[1..];
        }
    }
    a.len().cmp(&b.len())
}

pub(super) fn apply(src: &str, op: &str, v: &Value, scope: &Value) -> Option<Value> {
    if let Some(prefix) = [">=", "<=", ">", "<", "=", "~", "$", "^"]
        .into_iter()
        .find(|p| op.starts_with(p))
    {
        return Some(compare(v, prefix, &op[prefix.len()..]).into());
    }
    match op {
        "istrue" => return Some((v == true).into()),
        "isfalse" => return Some((v == false).into()),
        "exists" => return Some(present(v).into()),
        "string" if !v.is_object() && !v.is_null() => return Some(stringify(v).into()),
        _ => (),
    }
    if let Some((name, rest)) = src.split_once('(')
        && let Some(inner) = rest.strip_suffix(')')
    {
        return call(&name.trim().to_ascii_lowercase(), inner, v, scope);
    }
    if let Some(s) = v.as_str() {
        let result = match op {
            "upper" => s.to_uppercase(),
            "lower" => s.to_lowercase(),
            "trim" => s.trim().to_owned(),
            "reverse" => s.chars().rev().collect(),
            "length" => s.encode_utf16().count().to_string(),
            "smallcaps" => small_caps(s),
            "base64" => STANDARD.encode(s),
            "subscript" => translate(s, "0123456789+-=()", "₀₁₂₃₄₅₆₇₈₉₊₋₌₍₎"),
            "superscript" => translate(s, "0123456789+-=()", "⁰¹²³⁴⁵⁶⁷⁸⁹⁺⁻⁼⁽⁾"),
            "title" => s
                .split(' ')
                .map(|word| {
                    let mut c = word.chars();
                    c.next()
                        .map(|x| x.to_uppercase().collect::<String>() + &c.as_str().to_lowercase())
                        .unwrap_or_default()
                })
                .collect::<Vec<_>>()
                .join(" "),
            "languagecode" | "languageemoji" => convert_lang(s, op == "languageemoji"),
            _ => return None,
        };
        return Some(result.into());
    }
    if let Some(n) = v.as_f64() {
        let result = match op {
            "hex" | "binary" | "octal" => {
                let raw = n.abs() as u64;
                let digits = match op {
                    "hex" => format!("{raw:x}"),
                    "binary" => format!("{raw:b}"),
                    _ => format!("{raw:o}"),
                };
                if n < 0. { format!("-{digits}") } else { digits }
            }
            "bytes" | "bytes10" | "bytes2" | "rbytes" | "rbytes10" | "rbytes2" | "sbytes"
            | "sbytes10" | "sbytes2" | "bitrate" | "rbitrate" | "sbitrate" => units(n, op),
            "time" => duration(n, None),
            "star" | "pstar" => {
                let full = ((n / 20.) as usize).min(5);
                let half = usize::from(full < 5 && n % 20. >= 10.);
                "★".repeat(full)
                    + &"⯪".repeat(half)
                    + &"☆".repeat(if op == "pstar" { 5 - full - half } else { 0 })
            }
            _ => return None,
        };
        return Some(result.into());
    }
    let a = v.as_array()?;
    match op {
        "join" => Some(
            a.iter()
                .map(stringify)
                .collect::<Vec<_>>()
                .join(", ")
                .into(),
        ),
        "length" => Some(a.len().to_string().into()),
        "first" | "last" | "random" => {
            let chosen = match op {
                "first" => a.first(),
                "last" => a.last(),
                _ => a.choose(&mut rand::thread_rng()),
            };
            Some(chosen.map(stringify).unwrap_or_default().into())
        }
        "sort" | "rsort" | "lsort" | "reverse" | "unique" | "languagecode" | "languageemoji" => {
            let mut out = a.clone();
            match op {
                "sort" => out.sort_by(natural_order),
                "rsort" => out.sort_by(|x, y| natural_order(y, x)),
                "lsort" => out.sort_by_key(stringify),
                "reverse" => out.reverse(),
                _ => {
                    let mut seen = HashSet::new();
                    if op != "unique" {
                        for item in &mut out {
                            *item = convert_lang(&stringify(item), op == "languageemoji").into();
                        }
                    }
                    out.retain(|x| {
                        (op == "unique" || x != "") && seen.insert(stringify(x).to_lowercase())
                    });
                }
            }
            Some(Value::Array(out))
        }
        _ => None,
    }
}
