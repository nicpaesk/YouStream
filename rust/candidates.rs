//! The search pipeline needs a small subset of videos.list. Keep compact
//! candidates in the provider cache, independent of the viewer's filters.
//! Direct YouTube items still use the full catalog representation.
use crate::http::{list, number, text};
use crate::settings::Settings;
use regex::Regex;
use serde_json::{Value, json};
use std::sync::LazyLock;

pub const PARTS: &str = "snippet,contentDetails,statistics,status";
pub const FIELDS: &str = "items(id,snippet(title,description,channelTitle,channelId,publishedAt,defaultAudioLanguage,defaultLanguage,liveBroadcastContent),contentDetails(duration,definition,licensedContent,contentRating/ytRating,regionRestriction),statistics/viewCount,status/embeddable)";

fn duration(iso: &str) -> Option<u64> {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^P(?:([0-9]+)D)?T(?:([0-9]+)H)?(?:([0-9]+)M)?(?:([0-9]+)S)?$").unwrap()
    });
    let captures = RE.captures(iso)?;
    [86400, 3600, 60, 1]
        .into_iter()
        .enumerate()
        .try_fold(0u64, |acc, (i, scale)| {
            let x = captures
                .get(i + 1)
                .map_or(Some(0u64), |v| v.as_str().parse().ok())?;
            acc.checked_add(x.checked_mul(scale)?)
        })
}
fn excerpt(s: &str) -> &str {
    if s.len() <= 1500 {
        return s;
    }
    let mut left = 1500;
    for (i, c) in s.char_indices() {
        if c.len_utf16() > left {
            return &s[..i];
        }
        left -= c.len_utf16();
    }
    s
}
pub fn parse(detail: &Value) -> Value {
    let sn = &detail["snippet"];
    let cd = &detail["contentDetails"];
    let audio = text(sn, "defaultAudioLanguage");
    let audio = if audio.is_empty() {
        text(sn, "defaultLanguage")
    } else {
        audio
    };
    let language = audio
        .split('-')
        .next()
        .filter(|v| !v.is_empty())
        .map(str::to_lowercase);
    let status = text(sn, "liveBroadcastContent");
    let live = (!matches!(status, "none" | "")).then_some(status);
    json!({
        "id":detail["id"],"title":text(sn,"title"),"description":excerpt(text(sn,"description")),
        "channelTitle":text(sn,"channelTitle"),"channelId":text(sn,"channelId"),"publishedAt":sn["publishedAt"].as_str(),
        "durationSeconds":duration(text(cd,"duration")),"definition":if cd["definition"]=="hd"{"hd"}else{"sd"},
        "views":number(&detail["statistics"]["viewCount"]),"language":language,"live":live,
        "embeddable":detail["status"]["embeddable"]!=false,
        "ageRestricted":cd["contentRating"]["ytRating"]=="ytAgeRestricted","licensed":cd["licensedContent"]==true,
        "regionAllowed":cd["regionRestriction"]["allowed"].as_array(),
        "regionBlocked":cd["regionRestriction"]["blocked"].as_array()
    })
}

// A conservative fast rejection step for stream requests. The shared matcher
// makes every acceptance decision, and handles all non-ASCII text and every
// explanation, where even the order of the rejection reasons matters.
fn ascii_words(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push(' ');
    for c in s.bytes() {
        match c {
            b'\'' | b'`' => (),
            b'&' => {
                if !out.ends_with(' ') {
                    out.push(' ')
                }
                out.push_str("and ")
            }
            _ if c.is_ascii_alphanumeric() => out.push(c.to_ascii_lowercase() as char),
            _ => {
                if !out.ends_with(' ') {
                    out.push(' ')
                }
            }
        }
    }
    if !out.ends_with(' ') {
        out.push(' ')
    }
    out
}
fn exclusions(terms: &Value, title: &Value) -> Vec<String> {
    let names = std::iter::once(&title["title"])
        .chain(list(&title["aliases"]))
        .chain([&title["episodeTitle"]]);
    let mut reserved = vec![];
    for name in names.filter_map(Value::as_str) {
        if !name.is_ascii() {
            return vec![];
        }
        reserved.push(ascii_words(name));
    }
    let mut terms_out = vec![];
    for word in list(terms)
        .iter()
        .filter_map(Value::as_str)
        .filter(|s| s.is_ascii())
    {
        let singular = ascii_words(word);
        if singular.len() <= 1 {
            continue;
        }
        let plural = format!("{}s ", singular.trim_end());
        if !reserved
            .iter()
            .any(|n| n.contains(&singular) || n.contains(&plural))
        {
            terms_out.extend([singular, plural])
        }
    }
    terms_out
}
fn inside(seconds: f64, spans: &Value) -> bool {
    list(spans).iter().any(|span| {
        span[0].as_f64().is_some_and(|min| seconds >= min)
            && span[1].as_f64().is_some_and(|max| seconds <= max)
    })
}
pub fn select(
    cfg: &Settings,
    all: &Value,
    title: &Value,
    window: &Value,
    settings: &Value,
    explain: bool,
) -> Vec<Value> {
    let mut words = None;
    let mut result = vec![];
    for v in list(all) {
        if cfg.blocked(v) {
            if explain {
                let mut blocked = v.clone();
                blocked["blocked"] = json!(true);
                result.push(blocked);
            }
            continue;
        }
        if !explain {
            let d = v["durationSeconds"].as_f64().unwrap_or_default();
            if !v["live"].is_null()
                || d <= 0.0
                || !(inside(d, &window["spans"])
                    || (v["licensed"] == true && inside(d, &window["partnerSpans"])))
                || (settings["embeddableOnly"] == true && v["embeddable"] == false)
                || (settings["officialOnly"] == true && v["licensed"] != true)
                || v["views"]
                    .as_u64()
                    .is_some_and(|n| n < settings["minViews"].as_u64().unwrap_or(0))
            {
                continue;
            }
            let name = text(v, "title");
            if name.is_ascii() {
                let tests = words.get_or_insert_with(|| exclusions(&settings["exclude"], title));
                let check = ascii_words(name);
                if tests.iter().any(|w| check.contains(w)) {
                    continue;
                }
            }
        }
        result.push(v.clone());
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn durations() {
        assert_eq!(duration("P1DT2H3M4S"), Some(93784));
        assert_eq!(duration("PT4S"), Some(4));
        assert_eq!(duration("P0D"), None);
        assert_eq!(duration("PT1S1M"), None);
    }
    #[test]
    fn exclusions_preserve_names_and_whole_words() {
        let words = exclusions(
            &json!(["trailer", "review", "r&f"]),
            &json!({"title":"Trailer Park Boys"}),
        );
        let drop = |s: &str| words.iter().any(|w| ascii_words(s).contains(w));
        assert!(!drop("Trailer Park Boys: Preview"));
        assert!(drop("Reviews"));
        assert!(drop("R&F"));
        assert!(exclusions(&json!(["test"]), &json!({"title":"Tést"})).is_empty());
        assert_eq!(excerpt(&("😄".repeat(900))).chars().count(), 750);
    }
}
