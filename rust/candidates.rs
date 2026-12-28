//! The search pipeline needs a small subset of videos.list. Keep compact
//! candidates in the provider cache, independent of the viewer's filters.
//! Direct YouTube items still use the full catalog representation.
use crate::http::{number, text};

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
    fn unicode_excerpt() {
        assert_eq!(excerpt(&("😄".repeat(900))).chars().count(), 750);
    }
}
