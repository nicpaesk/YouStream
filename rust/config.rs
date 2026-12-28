//! Native configuration and manifest. The build shares default values, selectable
//! options and preset text with the configuration page. Only the normalized
//! settings are used in a request, never arbitrary options from the URL.
mod catalogs;
mod source;
#[cfg(test)]
mod tests;

use crate::{
    http::{list, text},
    native::constants,
    settings::clean_key,
};
use anyhow::{Result, bail};
use regex::Regex;
use serde_json::{Value, json};
use std::{collections::HashSet, sync::LazyLock};

pub fn run(op: &str, input: &Value) -> Result<Value> {
    Ok(match op {
        "settings" => {
            let settings = normalize(&input["raw"]);
            let compact = compact(&settings);
            let manifest = manifest(
                &settings,
                text(input, "baseUrl"),
                input["serverTmdb"] == true,
            );
            let mut result = json!({});
            result["settings"] = settings;
            result["compact"] = compact;
            result["manifest"] = manifest;
            result
        }
        "parseSource" => source::parse(text(input, "input"), text(input, "kind")),
        "source" => catalogs::entry(input).unwrap_or_default(),
        "catalogPlan" => catalogs::plan(input),
        _ => bail!("unknown configuration operation"),
    })
}

// URL and profile limits are in JavaScript UTF-16 code units. Don't split
// supplementary characters at the boundary.
fn truncate(value: &str, limit: usize) -> &str {
    if value.len() <= limit {
        return value;
    }
    let mut budget = limit;
    for (pos, c) in value.char_indices() {
        let Some(left) = budget.checked_sub(c.len_utf16()) else {
            return &value[..pos];
        };
        budget = left;
    }
    value
}

fn collapse(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn number(v: &Value) -> Option<f64> {
    let n = if let Some(s) = v.as_str() {
        let s = s.trim();
        if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
            u64::from_str_radix(hex, 16).ok()? as f64
        } else {
            s.parse().ok()?
        }
    } else {
        v.as_f64()?
    };
    n.is_finite().then_some(n)
}

const INTERVALS: [&str; 5] = [
    "movieMargin",
    "partnerMovieMargin",
    "episodeMargin",
    "typicalMargin",
    "catalogRefresh",
];
fn interval(raw: &Value, refresh: bool) -> Option<Value> {
    static RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^([0-9]+(?:\.[0-9]+)?)\s*([smhd%])$").unwrap());
    let (value, unit) = if let Some(s) = raw.as_str() {
        let m = RE.captures(s.trim())?;
        (m[1].parse::<f64>().ok()?, m[2].to_ascii_lowercase())
    } else {
        (number(raw.get("value")?)?, text(raw, "unit").to_owned())
    };
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    let rounded = (value * 100.).round() / 100.;
    if !rounded.is_finite() {
        return None;
    }
    if refresh {
        if value == 0.0 {
            return None;
        }
        let minutes = match unit.as_str() {
            "m" => 1.,
            "h" => 60.,
            "d" => 1440.,
            _ => return None,
        };
        if rounded * minutes < 30. {
            return Some(json!({"value":30,"unit":"m"}));
        }
    } else {
        let max = match unit.as_str() {
            "s" => 7200.,
            "m" => 120.,
            "%" => 100.,
            _ => return None,
        };
        if value > max {
            return None;
        }
    }
    let val = if rounded.fract() == 0. && rounded < u64::MAX as f64 {
        json!(rounded as u64)
    } else {
        json!(rounded)
    };
    Some(json!({"value":val,"unit":unit}))
}

fn templates(raw: &Value, output: &mut Value) {
    let table = &constants()["presets"];
    let key = text(raw, "format");
    let preset = table.get(key).unwrap_or(&table["youstream"]);
    for (field, id, max) in [
        ("nameTemplate", "name", 300),
        ("descriptionTemplate", "description", 1500),
    ] {
        let value: String = text(raw, field)
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .chars()
            .filter(|&ch| matches!(ch, '\n' | '\t') || (ch >= ' ' && ch != '\x7f'))
            .collect();
        let value = value.trim();
        output[field] = if value.is_empty() || value.encode_utf16().count() > max {
            preset[id].clone()
        } else {
            json!(value)
        };
    }
    let id = table
        .as_object()
        .and_then(|map| {
            map.iter().find(|(_, v)| {
                v["name"] == output["nameTemplate"]
                    && v["description"] == output["descriptionTemplate"]
            })
        })
        .map(|(key, _)| key.as_str())
        .unwrap_or("custom");
    output["format"] = json!(id);
}

pub(crate) fn normalize(raw: &Value) -> Value {
    let c = constants();
    let mut out = c["defaults"].clone();
    if !raw.is_object() {
        return out;
    }
    for key in ["youtubeKey", "tmdbKey"] {
        out[key] = json!(clean_key(text(raw, key)))
    }
    for field in INTERVALS {
        if let Some(value) = interval(&raw[field], field == "catalogRefresh") {
            out[field] = value
        }
    }
    let mut modes = Vec::new();
    for mode in list(&raw["playback"]).iter().filter_map(Value::as_str) {
        if matches!(mode, "app" | "youtube" | "smarttube") && !modes.contains(&mode) {
            modes.push(mode)
        }
    }
    if !modes.is_empty() {
        out["playback"] = json!(modes)
    }
    if let Some(types) = raw["types"].as_array() {
        out["types"] = Value::Array(
            list(&c["defaults"]["types"])
                .iter()
                .filter(|v| types.contains(v))
                .cloned()
                .collect(),
        );
    }
    out["anime"] = json!(
        raw["anime"]
            .as_bool()
            .unwrap_or_else(|| !list(&out["types"]).is_empty())
    );
    if raw["animeSource"] == "kitsu" {
        out["animeSource"] = json!("kitsu")
    }
    for (key, min, max) in [("maxResults", 1., 20.), ("minViews", 0., 100_000_000.)] {
        if let Some(n) = number(&raw[key]).filter(|n| n.fract() == 0. && (min..=max).contains(n)) {
            out[key] = json!(n as u64)
        }
    }
    // A missing value inherits the server default. Preserve zero as an
    // explicit choice to disable reply caching or the typing delay.
    for (key, max) in [("streamCacheSeconds", 3600.), ("searchSettleMs", 5000.)] {
        if let Some(n) = number(&raw[key]).filter(|n| n.fract() == 0. && (0.0..=max).contains(n))
            && !(key == "streamCacheSeconds" && n == 300.)
        {
            out[key] = json!(n as u64)
        }
    }
    if raw["staleRefresh"] == false {
        out["staleRefresh"] = json!(false)
    }
    for (field, table) in [("region", "countries"), ("audioLanguage", "languages")] {
        if let Some(value) = raw[field].as_str()
            && list(&c[table]).iter().any(|v| v["code"] == value)
        {
            out[field] = json!(value)
        }
    }
    for field in ["embeddableOnly", "officialOnly", "search"] {
        if let Some(flag) = raw[field].as_bool() {
            out[field] = json!(flag)
        }
    }
    for field in ["exclude", "excludeDescription"] {
        if let Some(values) = raw[field].as_array() {
            let mut seen = HashSet::new();
            out[field] = Value::Array(
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|w| truncate(&collapse(w).to_lowercase(), 40).to_owned())
                    .filter(|s| !s.is_empty() && seen.insert(s.clone()))
                    .take(200)
                    .map(Value::String)
                    .collect(),
            );
        }
    }
    for key in ["movieQuery", "episodeQuery"] {
        let template = collapse(text(raw, key));
        let short = truncate(&template, 200);
        if short.contains("{title}") {
            out[key] = json!(short)
        }
    }
    if ["format", "nameTemplate", "descriptionTemplate"]
        .iter()
        .any(|k| raw[*k].is_string())
    {
        templates(raw, &mut out);
    }
    if matches!(text(raw, "safeSearch"), "none" | "strict") {
        out["safeSearch"] = raw["safeSearch"].clone()
    }
    if matches!(text(raw, "searchSort"), "date" | "viewCount" | "rating") {
        out["searchSort"] = raw["searchSort"].clone()
    }
    out["searchLength"] = json!(catalogs::length(text(raw, "searchLength")).id);
    let mut seen = HashSet::new();
    out["catalogs"] = Value::Array(
        list(&raw["catalogs"])
            .iter()
            .filter_map(catalogs::entry)
            .filter(|entry| seen.insert(text(entry, "id").to_owned()))
            .take(20)
            .collect(),
    );
    out
}

/// Only differences from the normal settings are stored. Both old and new
/// clients can reopen the same profile or inline configuration.
pub(crate) fn compact(settings: &Value) -> Value {
    let mut out = json!({
        "youtubeKey": settings["youtubeKey"],
        "playback": settings["playback"],
        "playbackVersion": 1
    });
    let defaults = &constants()["defaults"];
    if let Some(fields) = settings.as_object() {
        for (k, v) in fields {
            let key = k.as_str();
            match key {
                "youtubeKey" | "playback" | "format" | "nameTemplate" | "descriptionTemplate" => (),
                "anime" => {
                    let default_anime = !list(&settings["types"]).is_empty();
                    if *v != default_anime {
                        out[key] = v.clone()
                    }
                }
                _ if *v == defaults[key] => (),
                "catalogs" => {
                    out[key] = Value::Array(list(v).iter().map(catalogs::store).collect())
                }
                _ if INTERVALS.contains(&key) => {
                    out[key] = json!(format!("{}{}", v["value"], text(v, "unit")))
                }
                _ => out[key] = v.clone(),
            }
        }
    }
    if settings["format"] == "custom" {
        for key in ["nameTemplate", "descriptionTemplate"] {
            out[key] = settings[key].clone()
        }
    } else if settings["format"] != defaults["format"] {
        out["format"] = settings["format"].clone()
    }
    out
}

fn manifest(s: &Value, base: &str, server_tmdb: bool) -> Value {
    let c = constants();
    let mut out = c["manifest"].clone();
    for key in ["logo", "background"] {
        out[key] = json!(format!("{base}{}", text(&out, key)))
    }
    let mut types = list(&s["types"]).to_vec();
    let mut prefixes = Vec::new();
    if !types.is_empty() {
        prefixes.push("tt");
        if server_tmdb || !text(s, "tmdbKey").is_empty() {
            prefixes.push("tmdb:")
        }
    }
    if s["anime"] == true {
        types = list(&out["types"]).to_vec();
        prefixes.extend(["kitsu:", "mal:", "anilist:", "anidb:"]);
    }
    if text(s, "youtubeKey").is_empty() {
        out["types"] = Value::Array(types);
        return out;
    }
    let skip = json!({"name":"skip","options":c["catalogs"]["SKIP_OPTIONS"]});
    let mut rows = Vec::new();
    for item in list(&s["catalogs"]) {
        let mut extra = Vec::new();
        if item["home"] == false {
            extra.push(json!({"name":"genre","options":["All"],"isRequired":true}))
        }
        extra.push(skip.clone());
        rows.push(json!({"type":"youtube","id":item["id"],"name":item["name"],"extra":extra}));
    }
    if s["search"] == true {
        rows.push(json!({
            "type": "youtube",
            "id": "search",
            "name": out["name"],
            "extra": [{"name": "search", "isRequired": true}, skip]
        }));
    }
    let mut resources = Vec::new();
    if !rows.is_empty() {
        resources.push(json!("catalog"))
    }
    resources.push(
        json!({"name":"meta","types":["youtube","YouTube"],"idPrefixes":["yt_id:","youstream:"]}),
    );
    prefixes.extend(["yt_id:", "youstream:"]);
    types.push(json!("youtube"));
    out["types"] = json!(types);
    types.extend([json!("YouTube"), json!("channel")]);
    resources.push(json!({"name":"stream","types":types,"idPrefixes":prefixes}));
    out["resources"] = Value::Array(resources);
    out["catalogs"] = Value::Array(rows);
    out["idPrefixes"] = json!(prefixes);
    out["behaviorHints"]["configurationRequired"] = json!(false);
    out
}
