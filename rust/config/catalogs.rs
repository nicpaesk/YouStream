//! Keep the same IDs and option names as the original catalog rows so
//! existing installations and items saved in a library keep working.
use super::{collapse, truncate};
use crate::{
    db::digest,
    http::{list, text},
    native::constants,
};
use chrono::{SecondsFormat, TimeZone, Utc};
use serde_json::{Value, json};
use std::collections::HashSet;
use unicode_normalization::UnicodeNormalization;

fn options(key: &str) -> &'static [Value] {
    list(&constants()["catalogs"][key])
}
fn option(key: &str, id: &str) -> &'static Value {
    let choices = options(key);
    choices
        .iter()
        .find(|it| it["id"] == id)
        .unwrap_or(&choices[0])
}
fn tidy(value: &str, max: usize, ellipsis: bool) -> String {
    let clean = collapse(&value.replace(|c: char| c.is_ascii_control(), " "));
    if clean.encode_utf16().count() <= max {
        return clean;
    }
    let mut result = truncate(&clean, max - usize::from(ellipsis))
        .trim_end()
        .to_owned();
    if ellipsis {
        result.push('…')
    }
    result
}
fn slug(value: &str) -> String {
    let mut out = String::new();
    for ch in value
        .nfkd()
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .flat_map(char::to_lowercase)
    {
        if ch.is_ascii_alphanumeric() {
            out.push(ch)
        } else if !out.ends_with('-') {
            out.push('-')
        }
        if out.len() == 32 {
            break;
        }
    }
    out.trim_matches('-').into()
}

#[derive(Default)]
pub(super) struct Length {
    pub id: String,
    ranges: Vec<(u64, Option<u64>)>,
    youtube: Option<&'static str>,
    trims: bool,
    name: String,
}
fn any() -> Length {
    Length {
        id: "any".into(),
        ..Length::default()
    }
}
fn youtube_length(min: u64, max: Option<u64>) -> Option<&'static str> {
    match (min, max.unwrap_or(u64::MAX)) {
        (_, 0..=240) => Some("short"),
        (240.., 0..=1201) => Some("medium"),
        (1200.., _) => Some("long"),
        _ => None,
    }
}
fn minutes(from: u64, to: Option<u64>) -> String {
    let say = |m: u64| {
        if m == 60 {
            "1 hr".to_string()
        } else {
            format!("{m} min")
        }
    };
    match (from, to) {
        (0, Some(n)) => format!("Under {}", say(n)),
        (m, None) => format!("Over {}", say(m)),
        (m, Some(n)) => format!("{m}–{n} min"),
    }
}
fn minute_range(raw: &str) -> Option<Length> {
    let (a, b) = raw.split_once('-')?;
    let parse = |s: &str| {
        s.parse::<u64>()
            .ok()
            .filter(|n| *n <= 1440 && s.len() <= 4 && s.bytes().all(|c| c.is_ascii_digit()))
    };
    let from = parse(a)?;
    let to = if b.is_empty() { None } else { Some(parse(b)?) };
    if (from == 0 && to.is_none()) || to.is_some_and(|end| end <= from) {
        return None;
    }
    let range = (from * 60, to.map(|n| n * 60));
    Some(Length {
        id: format!("{from}-{}", to.map(|n| n.to_string()).unwrap_or_default()),
        ranges: vec![range],
        youtube: youtube_length(range.0, range.1),
        trims: true,
        name: minutes(from, to),
    })
}
pub(super) fn length(raw: &str) -> Length {
    let raw = raw.trim().to_ascii_lowercase();
    let key = match raw.as_str() {
        "" | "any" => return any(),
        "short" => "under4",
        "medium" => "4to20",
        "long" => "20to60+over60",
        s if s.contains('-') => return minute_range(s).unwrap_or_else(any),
        other => other,
    };
    let choices = options("LENGTH_RANGES");
    if key
        .split('+')
        .any(|part| !choices.iter().any(|r| r["id"] == part))
    {
        return any();
    }
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut ids = Vec::new();
    let mut ranges = Vec::new();
    for (i, row) in choices.iter().enumerate() {
        if !key.split('+').any(|v| row["id"] == v) {
            continue;
        }
        ids.push(text(row, "id"));
        ranges.push((row["min"].as_u64().unwrap_or_default(), row["max"].as_u64()));
        if let Some((_, end)) = spans.last_mut()
            && *end + 1 == i
        {
            *end = i
        } else {
            spans.push((i, i))
        }
    }
    if ids.is_empty() || ids.len() == choices.len() {
        return any();
    }
    let names = spans
        .iter()
        .enumerate()
        .map(|(i, &(first, last))| {
            let name = minutes(
                choices[first]["from"].as_u64().unwrap_or_default(),
                choices[last]["to"].as_u64(),
            );
            if i == 0 { name } else { name.to_lowercase() }
        })
        .collect::<Vec<_>>();
    let key = ids.join("+");
    let (id, trims) = match key.as_str() {
        "under4" => ("short", false),
        "4to20" => ("medium", false),
        "20to60+over60" => ("long", false),
        other => (other, true),
    };
    Length {
        id: id.to_owned(),
        youtube: youtube_length(ranges[0].0, ranges.last().and_then(|r| r.1)),
        ranges,
        trims,
        name: names.join(" & "),
    }
}

fn words(v: &Value) -> Vec<&str> {
    if let Some(s) = v.as_str() {
        s.split(',').map(str::trim).collect()
    } else {
        list(v).iter().filter_map(Value::as_str).collect()
    }
}
fn filter(raw: &Value) -> Value {
    let nested = &raw["filter"];
    let normal = nested.is_object() || nested.is_array();
    let scope = if normal {
        &nested["scope"]
    } else {
        &raw["filterIn"]
    };
    let scope = if scope == "title" { "title" } else { "all" };
    for mode in ["exclude", "include"] {
        if normal && nested["mode"] != mode {
            continue;
        }
        let field = if normal { &nested["words"] } else { &raw[mode] };
        let mut seen = HashSet::new();
        let unique: Vec<_> = words(field)
            .into_iter()
            .map(|s| tidy(s, 60, false))
            .filter(|s| !s.is_empty() && seen.insert(s.to_lowercase()))
            .take(20)
            .collect();
        if !unique.is_empty() {
            return json!({"mode":mode,"words":unique,"scope":scope});
        }
    }
    Value::Null
}
const ALL: [&str; 3] = ["videos", "shorts", "live"];
fn types(raw: &Value, channel: bool) -> Vec<&'static str> {
    let inputs = if channel && raw.get("types").is_none() {
        match text(raw, "show") {
            "all" => return ALL.to_vec(),
            show => vec![show],
        }
    } else {
        words(&raw["types"])
    };
    let chosen: Vec<_> = ALL.into_iter().filter(|id| inputs.contains(id)).collect();
    if !chosen.is_empty() {
        chosen
    } else if channel {
        vec!["videos"]
    } else {
        ALL.to_vec()
    }
}
fn type_name(types: &[&str], channel: bool) -> String {
    match types {
        ["videos"] if channel => String::new(),
        _ if types == ALL => {
            if channel {
                "Everything".into()
            } else {
                String::new()
            }
        }
        _ => types
            .iter()
            .enumerate()
            .map(|(i, &id)| {
                text(
                    option("VIDEO_TYPES", id),
                    if i == 0 { "short" } else { "inner" },
                )
            })
            .collect::<Vec<_>>()
            .join(" & "),
    }
}
fn with_options(name: &str, options: &[&str]) -> String {
    let mut row = name.to_string();
    for &s in options.iter().filter(|v| !v.is_empty()) {
        row.push_str(" · ");
        row.push_str(s)
    }
    tidy(&row, 80, true)
}
fn search_id(q: &str, sort: &str, len: &str, within: &str, types: &str) -> String {
    // Match JSON.stringify of the original ordered array before hashing.
    let lower = q.to_lowercase();
    let mut parts = vec![lower.as_str(), sort, len, within];
    if types != "all" {
        parts.push(types)
    }
    let hash = digest(json!(parts).to_string());
    let prefix = slug(q);
    if prefix.is_empty() {
        format!("search.{}", &hash[..8])
    } else {
        format!("search.{prefix}.{}", &hash[..8])
    }
}
pub(super) fn entry(raw: &Value) -> Option<Value> {
    let kind = if raw.get("q").is_some() {
        "search"
    } else if raw.get("channel").is_some() {
        "channel"
    } else if raw.get("playlist").is_some() {
        "playlist"
    } else if raw.get("trending").is_some() {
        "trending"
    } else {
        return None;
    };
    let types = types(raw, kind == "channel");
    let types_key = if types == ALL {
        "all".to_owned()
    } else {
        types.join("-")
    };
    let types_name = type_name(&types, kind == "channel");
    let length = if types == ["shorts"] {
        any()
    } else {
        length(text(raw, "length"))
    };
    let len_suffix = if length.id == "any" {
        String::new()
    } else {
        format!(".{}", length.id)
    };
    let type_suffix = if types == ALL {
        String::new()
    } else {
        format!(".{types_key}")
    };
    let mut out = json!({"kind":kind,"types":types,"length":length.id,"home":raw["home"]!=false,"filter":filter(raw)});
    let (id, name) = match kind {
        "search" => {
            let q = tidy(text(raw, "q"), 100, false);
            if q.is_empty() {
                return None;
            }
            let sort = option("SORTS", text(raw, "sort"));
            let within = option("PERIODS", text(raw, "within"));
            let name = with_options(
                &q,
                &[
                    text(sort, "short"),
                    &length.name,
                    text(within, "short"),
                    &types_name,
                ],
            );
            let id = search_id(
                &q,
                text(sort, "id"),
                &length.id,
                text(within, "id"),
                &types_key,
            );
            out["q"] = json!(q);
            out["sort"] = sort["id"].clone();
            out["within"] = within["id"].clone();
            (id, name)
        }
        "channel" | "playlist" => {
            let value = text(raw, kind);
            if (kind == "channel" && !super::source::channel_id(value))
                || (kind == "playlist" && !super::source::playlist_id(value))
            {
                return None;
            }
            let mut title = tidy(
                text(
                    raw,
                    if raw.get("title").is_some() {
                        "title"
                    } else {
                        "name"
                    },
                ),
                80,
                true,
            );
            if title.is_empty() {
                title = format!("YouTube {kind}")
            }
            out["title"] = json!(title);
            out[kind] = json!(value);
            if kind == "channel" {
                let sort = option("CHANNEL_SORTS", text(raw, "sort"));
                out["sort"] = sort["id"].clone();
                let order = if sort["id"] == "date" {
                    ""
                } else {
                    ".viewCount"
                };
                (
                    format!("channel.{value}.{types_key}{order}{len_suffix}"),
                    with_options(&title, &[&types_name, text(sort, "short"), &length.name]),
                )
            } else {
                (
                    format!("playlist.{value}{type_suffix}{len_suffix}"),
                    with_options(&title, &[&types_name, &length.name]),
                )
            }
        }
        _ => {
            let key = text(raw, "trending");
            let chart = options("TRENDING").iter().find(|c| c["id"] == key)?;
            out["trending"] = json!(key);
            (
                format!("trending.{key}{type_suffix}{len_suffix}"),
                with_options(text(chart, "label"), &[&types_name, &length.name]),
            )
        }
    };
    out["id"] = Value::String(id);
    let label = tidy(text(raw, "label"), 80, true);
    if label.is_empty() {
        out["name"] = Value::String(name)
    } else {
        out["label"] = json!(label);
        out["name"] = Value::String(label)
    }
    Some(out)
}

pub(super) fn store(e: &Value) -> Value {
    let mut out = json!({});
    let kind = text(e, "kind");
    let key = if kind == "search" { "q" } else { kind };
    out[key] = e[key].clone();
    if matches!(kind, "channel" | "playlist") {
        out["name"] = e["title"].clone()
    }
    if (kind == "channel" && e["sort"] != "date") || (kind == "search" && e["sort"] != "relevance")
    {
        out["sort"] = e["sort"].clone()
    }
    if kind == "search" && e["within"] != "any" {
        out["within"] = e["within"].clone()
    }
    if e["length"] != "any" {
        out["length"] = e["length"].clone()
    }
    let base = if kind == "channel" {
        "CHANNEL_TYPES"
    } else {
        "ALL_TYPES"
    };
    if e["types"] != constants()["catalogs"][base] {
        out["types"] = e["types"].clone()
    }
    if e["label"].is_string() {
        out["label"] = e["label"].clone()
    }
    if e["home"] == false {
        out["home"] = json!(false)
    }
    let f = &e["filter"];
    if let Some(mode) = f["mode"].as_str() {
        out[mode] = f["words"].clone();
        if f["scope"] == "title" {
            out["filterIn"] = json!("title")
        }
    }
    out
}

fn refresh_seconds(refresh: &Value) -> u64 {
    let factor = match text(refresh, "unit") {
        "d" => 86400.,
        "m" => 60.,
        _ => 3600.,
    };
    (refresh["value"].as_f64().unwrap_or(2.) * factor).round() as u64
}
pub(super) fn plan(input: &Value) -> Value {
    let s = &input["settings"];
    let interactive = input["id"] == "search";
    let search;
    let e = if interactive {
        if s["search"] != true {
            return Value::Null;
        }
        search = json!({
            "kind": "search",
            "q": tidy(text(input, "search"), 100, false),
            "sort": s["searchSort"],
            "length": s["searchLength"],
            "within": "any"
        });
        &search
    } else {
        let Some(entry) = list(&s["catalogs"]).iter().find(|e| e["id"] == input["id"]) else {
            return Value::Null;
        };
        entry
    };
    let len = length(text(e, "length"));
    let kind = text(e, "kind");
    let types = list(&e["types"]);
    let (endpoint, params) = match kind {
        "search" => {
            let period = option("PERIODS", text(e, "within"))["ms"]
                .as_i64()
                .unwrap_or(0);
            let after = if period > 0 {
                let ms = (Utc::now().timestamp_millis() - period) / 3600000 * 3600000;
                Utc.timestamp_millis_opt(ms)
                    .single()
                    .map(|date| date.to_rfc3339_opts(SecondsFormat::Millis, true))
            } else {
                None
            };
            let duration = if types.len() == 1 && types[0] == "shorts" {
                Some("short")
            } else {
                len.youtube
            };
            (
                "search",
                json!({
                    "q": e["q"],
                    "order": e["sort"],
                    "type": "video",
                    "regionCode": s["region"],
                    "relevanceLanguage": s["audioLanguage"],
                    "safeSearch": s["safeSearch"],
                    "videoDuration": duration,
                    "videoEmbeddable": if s["embeddableOnly"]==true { Some("true") } else { None },
                    "publishedAfter": after
                }),
            )
        }
        "trending" => (
            "videos",
            json!({
                "chart": "mostPopular",
                "regionCode": s["region"],
                "videoCategoryId": option("TRENDING", text(e, "trending"))["category"]
            }),
        ),
        "playlist" => ("playlistItems", json!({"playlistId":e["playlist"]})),
        "channel" => {
            let show = option(
                "CHANNEL_SHOWS",
                if types.len() == 1 {
                    types[0].as_str().unwrap_or("all")
                } else {
                    "all"
                },
            );
            let prefix = text(
                show,
                if e["sort"] == "viewCount" {
                    "popular"
                } else {
                    "playlist"
                },
            );
            let Some(suffix) = text(e, "channel").strip_prefix("UC") else {
                return Value::Null;
            };
            (
                "playlistItems",
                json!({"playlistId":format!("{prefix}{suffix}")}),
            )
        }
        _ => return Value::Null,
    };
    let formats = if interactive || (kind == "channel" && types.len() == 1) {
        Value::Null
    } else {
        Value::Array(
            options("VIDEO_TYPES")
                .iter()
                .filter(|t| types.contains(&t["id"]))
                .map(|t| t["format"].clone())
                .collect(),
        )
    };
    let ranges = if len.trims || (kind != "search" && len.id != "any") {
        json!(len.ranges)
    } else {
        Value::Null
    };
    let refresh = if interactive {
        120
    } else {
        refresh_seconds(&s["catalogRefresh"])
    };
    let mut out = json!({
        "endpoint": endpoint,
        "params": params,
        "formats": formats,
        "ranges": ranges,
        "refresh": refresh
    });
    if !interactive {
        out["filter"] = e["filter"].clone()
    }
    out
}
