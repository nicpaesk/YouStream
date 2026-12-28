//! Native YouTube catalog cards and detail pages.
use crate::{
    http::{list, number, text},
    matching::{fold, has_phrase, region_blocked},
    native::constants,
};
use chrono::DateTime;
use regex::Regex;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::LazyLock;

fn clip(s: &str, n: usize) -> &str {
    let mut left = n;
    for (i, c) in s.char_indices() {
        if c.len_utf16() > left {
            return &s[..i];
        }
        left -= c.len_utf16();
    }
    s
}
fn timestamp(v: &Value) -> Option<i64> {
    Some(DateTime::parse_from_rfc3339(v.as_str()?).ok()?.timestamp())
}
pub fn parse(detail: &Value) -> Value {
    let mut item = crate::candidates::parse(detail);
    let sn = &detail["snippet"];
    let t = &sn["thumbnails"];
    let fallback = format!(
        "https://i.ytimg.com/vi/{}/mqdefault.jpg",
        text(detail, "id")
    );
    let thumbnail = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| t[*k]["url"].as_str())
            .unwrap_or(&fallback)
    };
    item["poster"] = json!(thumbnail(&["maxres", "medium"]));
    item["background"] = json!(thumbnail(&["maxres", "high", "medium"]));
    item["description"] = json!(clip(text(sn, "description"), 5000));
    item["tags"] = json!(
        list(&sn["tags"])
            .iter()
            .filter_map(Value::as_str)
            .take(40)
            .collect::<Vec<_>>()
    );
    item["category"] = constants()["categories"][text(sn, "categoryId")].clone();
    item["likes"] = json!(number(&detail["statistics"]["likeCount"]));
    let live = &detail["liveStreamingDetails"];
    let streaming = item["live"] == "live";
    item["watching"] = json!(if streaming {
        number(&live["concurrentViewers"])
    } else {
        None
    });
    let seconds = item["durationSeconds"].as_i64().unwrap_or_default();
    let w = number(&detail["player"]["embedWidth"]).unwrap_or_default();
    let h = number(&detail["player"]["embedHeight"]).unwrap_or_default();
    let max = if text(sn, "publishedAt") >= "2024-10-15" {
        180
    } else {
        60
    };
    let format = if streaming {
        "stream"
    } else if let Some(start) = timestamp(&live["actualStartTime"]) {
        if live["scheduledStartTime"].is_string()
            && timestamp(&live["actualEndTime"])
                .is_some_and(|end| (45..=240).contains(&(end - start - seconds)))
        {
            "video"
        } else {
            "stream"
        }
    } else if w > 0 && h > w && (1..=max).contains(&seconds) {
        "short"
    } else {
        "video"
    };
    item["format"] = json!(format);
    item
}
fn count(n: u64) -> String {
    for (scale, suffix) in [(1_000_000_000, "B"), (1_000_000, "M"), (1_000, "K")] {
        if n >= scale {
            let x = n as f64 / scale as f64;
            let value = if x >= 100. {
                x.round()
            } else {
                (x * 10.).round() / 10.
            };
            return format!("{value}{suffix}");
        }
    }
    n.to_string()
}
fn key(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}
fn title_case(s: &str) -> String {
    if s != s.to_uppercase() && s != s.to_lowercase() {
        return s.into();
    }
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\s-]+").unwrap());
    RE.replace_all(&s.to_lowercase(), |c: &regex::Captures<'_>| {
        if constants()["acronyms"].get(&c[0]).is_some() {
            c[0].to_uppercase()
        } else {
            let mut chars = c[0].chars();
            format!("{}{}", chars.next().unwrap().to_uppercase(), chars.as_str())
        }
    })
    .into_owned()
}
fn genres(v: &Value) -> Vec<String> {
    let channel = key(text(v, "channelTitle"));
    let raw: Vec<_> = list(&v["tags"])
        .iter()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let mut parts = HashSet::new();
    let mut slugs = HashSet::new();
    for tag in raw.iter().filter(|s| s.contains('-')) {
        let name = tag.to_lowercase();
        for p in name
            .split('-')
            .filter(|v| v.encode_utf16().count() > 2)
            .collect::<HashSet<_>>()
        {
            if !parts.insert(p.to_string()) {
                slugs.insert(p.to_string());
            }
        }
    }
    let tags = raw
        .into_iter()
        .filter(|tag| {
            let lower = tag.to_lowercase();
            let k = key(tag);
            !(tag.encode_utf16().count() > 28
                || constants()["generic"].get(&lower).is_some()
                || tag.contains('_')
                || tag.starts_with(['#', '@'])
                || tag.bytes().all(|c| c.is_ascii_digit())
                || (!channel.is_empty()
                    && (channel.contains(&k) || (channel.len() >= 4 && k.contains(&channel))))
                || lower.split('-').any(|p| slugs.contains(p)))
        })
        .map(title_case);
    let mut seen = HashSet::new();
    let mut families: Vec<HashSet<String>> = vec![];
    let mut out = vec![];
    for tag in v["category"]
        .as_str()
        .map(str::to_owned)
        .into_iter()
        .chain(tags)
    {
        let s = tag.to_lowercase();
        if !seen.insert(s.clone()) {
            continue;
        }
        let words: HashSet<_> = s
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.encode_utf16().count() > 1)
            .map(str::to_owned)
            .collect();
        if words.len() >= 2
            && families.iter().any(|f| {
                f.len() >= 2 && words.intersection(f).count() * 5 >= 3 * words.len().min(f.len())
            })
        {
            continue;
        }
        families.push(words);
        out.push(tag);
        if out.len() == 6 {
            break;
        }
    }
    out
}
pub fn meta(v: &Value, typ: &str, id: &str, dislikes: Option<&Value>) -> Value {
    let live = v["live"] == "live";
    let name = v["title"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or("Untitled");
    let name = if live && !name.starts_with('🔴') {
        format!("🔴 {name}")
    } else {
        name.to_string()
    };
    let mut out = json!({"name":name,"id":id,"type":typ,"poster":v["poster"],"posterShape":"landscape","background":v["background"],"behaviorHints":{"defaultVideoId":id}});
    let channel = text(v, "channelTitle");
    let mut counts = vec![];
    if live {
        counts.push("🔴 Live".into());
        if let Some(n) = number(&v["watching"]) {
            counts.push(format!("{} watching", count(n)))
        }
    } else if let Some(n) = number(&v["views"]) {
        counts.push(format!("{} views", count(n)))
    }
    if let Some(n) = number(&v["likes"]) {
        counts.push(format!("👍🏻 {}", count(n)))
    }
    if let Some(n) = dislikes.and_then(number) {
        counts.push(format!("👎🏻 ~{}", count(n)))
    }
    let line = counts.join(" · ");
    let head = [channel, &line]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    let note = if v["ageRestricted"] == true {
        "🔞 Age-restricted: it plays in the YouTube app, where you are signed in."
    } else {
        ""
    };
    let description = clip(
        text(v, "description"),
        if dislikes.is_some() { 5000 } else { 300 },
    );
    let body = [head.as_str(), note, description]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    if !body.is_empty() {
        out["description"] = json!(body)
    }
    if let Some(ts) = v["publishedAt"].as_str().filter(|v| !v.is_empty()) {
        out["releaseInfo"] = json!(clip(ts, 10));
        if dislikes.is_some() {
            out["released"] = json!(ts)
        }
    }
    if let Some(n) = number(&v["durationSeconds"]).filter(|n| *n > 0) {
        let mins = (n + 30) / 60;
        out["runtime"] = json!(if n < 60 {
            format!("{n} sec")
        } else if mins < 60 {
            format!("{mins} min")
        } else {
            format!("{}h {}m", mins / 60, mins % 60)
        })
    }
    if dislikes.is_some() {
        let tags = genres(v);
        if !tags.is_empty() {
            out["genres"] = json!(tags)
        }
        out["website"] = json!(format!("https://www.youtube.com/watch?v={}", text(v, "id")));
        let cid = text(v, "channelId");
        out["links"] = if cid.is_empty() {
            json!([])
        } else {
            json!([{"name":if channel.is_empty(){"YouTube"}else{channel},"category":"Channel","url":format!("https://www.youtube.com/channel/{cid}")}])
        }
    }
    out
}
pub fn preview(v: &Value, plan: &Value, settings: &Value, typ: &str) -> Option<Value> {
    if v["live"] == "upcoming"
        || region_blocked(v, text(settings, "region"))
        || (settings["embeddableOnly"] == true && v["embeddable"] != true)
    {
        return None;
    }
    if plan["formats"]
        .as_array()
        .is_some_and(|a| !a.contains(&v["format"]))
    {
        return None;
    }
    if let Some(ranges) = plan["ranges"].as_array()
        && let Some(n) = number(&v["durationSeconds"]).filter(|n| *n > 0)
        && !ranges.iter().any(|r| {
            n >= r[0].as_u64().unwrap_or_default() && n <= r[1].as_u64().unwrap_or(u64::MAX)
        })
    {
        return None;
    }
    let filter = &plan["filter"];
    if filter.is_object() {
        let line = fold(
            &[
                text(v, "title"),
                text(v, "channelTitle"),
                if filter["scope"] == "title" {
                    ""
                } else {
                    text(v, "description")
                },
            ]
            .join("\n"),
        );
        let hit = list(&filter["words"])
            .iter()
            .filter_map(Value::as_str)
            .any(|word| {
                let w = fold(word);
                has_phrase(&line, &w)
                    || has_phrase(&line, &format!("{w}s"))
                    || has_phrase(&line, &w.replace(' ', ""))
            });
        if hit != (filter["mode"] == "include") {
            return None;
        }
    }
    let (kind, prefix) = if typ == "YouTube" {
        (typ, "youstream:")
    } else {
        ("youtube", "yt_id:")
    };
    Some(meta(v, kind, &format!("{prefix}{}", text(v, "id")), None))
}
