//! A title can have several cuts. Keep the gaps between their windows.
use super::{Value, json, list, text};
use crate::native::language_name;
use regex::Regex;
use std::sync::LazyLock;

pub fn format_duration(seconds: f64) -> String {
    let s = seconds.round().max(0.) as u64;
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 {
        format!("{h}h {m:02}m {s:02}s")
    } else if m > 0 {
        format!("{m}m {s:02}s")
    } else {
        format!("{s}s")
    }
}
pub fn format_offset(seconds: f64) -> String {
    let n = (seconds + 0.5).floor();
    if n == 0. {
        "exact".into()
    } else {
        format!(
            "{}{}",
            if n > 0. { "+" } else { "−" },
            format_duration(n.abs())
        )
    }
}
fn query(title: &Value, s: &Value) -> String {
    static PH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{([A-Za-z0-9_]+)\}").unwrap());
    let episode = title["isEpisode"] == true;
    let template = text(
        s,
        if episode {
            "episodeQuery"
        } else {
            "movieQuery"
        },
    );
    let q = PH.replace_all(template, |cap: &regex::Captures<'_>| {
        let key = match &cap[1] {
            "title" | "year" | "season" | "episode" | "episodeTitle" => &cap[1],
            "absolute" => "absoluteEpisode",
            "language" => return language_name(text(s, "audioLanguage")).to_owned(),
            "s00e00" if episode => {
                return format!(
                    "S{:02}E{:02}",
                    title["season"].as_u64().unwrap_or_default(),
                    title["episode"].as_u64().unwrap_or_default()
                );
            }
            "s00e00" => return String::new(),
            _ => return cap[0].to_owned(),
        };
        match &title[key] {
            Value::Null => String::new(),
            Value::String(v) => v.clone(),
            v => v.to_string(),
        }
    });
    let q = q.split_whitespace().collect::<Vec<_>>().join(" ");
    if q.is_empty() {
        text(title, "title").to_owned()
    } else {
        q
    }
}
fn tolerance(margin: &Value, r: f64) -> f64 {
    let n = margin["value"].as_f64().unwrap_or(0.);
    match text(margin, "unit") {
        "%" => r * n / 100.,
        "m" => n * 60.,
        _ => n,
    }
}
fn spans(runtimes: &[f64], margin: &Value, extra: &Value) -> Vec<[f64; 2]> {
    let mut ranges: Vec<_> = runtimes
        .iter()
        .map(|&r| {
            let delta = tolerance(margin, r).max(tolerance(extra, r));
            [(r - delta).max(0.), r + delta]
        })
        .collect();
    ranges.sort_unstable_by(|a, b| a[0].total_cmp(&b[0]));
    let mut result: Vec<[f64; 2]> = Vec::with_capacity(ranges.len());
    for r in ranges {
        if let Some(last) = result.last_mut()
            && r[0] <= last[1]
        {
            last[1] = last[1].max(r[1]);
        } else {
            result.push(r)
        }
    }
    result
}
fn duration_window(title: &Value, s: &Value) -> Value {
    let episode = title["isEpisode"] == true;
    let Some(target) = title["runtimeSeconds"].as_f64().filter(|n| *n > 0.) else {
        let (lo, hi) = if episode { (240, 10800) } else { (2400, 21600) };
        return json!({"min":lo,"max":hi,"spans":[[lo,hi]],"runtimes":[],"target":null,"tolerance":null,"margin":null,"basis":"unknown"});
    };
    let mut runtimes = vec![target];
    for n in list(&title["otherRuntimes"])
        .iter()
        .filter_map(Value::as_f64)
    {
        if !runtimes.contains(&n) {
            runtimes.push(n)
        }
    }
    let basis = if episode {
        text(title, "runtimeKind")
    } else {
        "exact"
    };
    let margin = &s[if !episode {
        "movieMargin"
    } else if basis == "exact" {
        "episodeMargin"
    } else {
        "typicalMargin"
    }];
    let regular = spans(&runtimes, margin, &Value::Null);
    let mut w = json!({"min":regular[0][0],"max":regular.last().unwrap()[1],"spans":regular,
        "runtimes":runtimes,"target":target,"tolerance":tolerance(margin,target),"margin":margin,"basis":basis});
    if !episode {
        let partners = spans(&runtimes, margin, &s["partnerMovieMargin"]);
        w["partnerMin"] = json!(partners[0][0]);
        w["partnerMax"] = json!(partners.last().unwrap()[1]);
        w["partnerSpans"] = json!(partners);
    }
    w
}
pub fn plan(title: &Value, settings: &Value) -> Value {
    let w = duration_window(title, settings);
    let lo = w["min"].as_f64().unwrap_or_default();
    let hi = w["max"].as_f64().unwrap_or_default();
    let duration = if lo > 1200. {
        "long"
    } else if lo >= 240. && hi <= 1200. {
        "medium"
    } else if hi < 240. {
        "short"
    } else {
        "any"
    };
    let margin = &w["margin"];
    let mut length = json!({
        "basis":w["basis"],"runtime":w["target"].as_f64().map(format_duration),
        "margin":margin["value"].as_f64().map(|n|format!("{n}{}",text(margin,"unit"))),
        "from":format_duration(lo),"to":format_duration(hi),"youtubeLengthFilter":duration
    });
    if list(&w["spans"]).len() > 1 {
        length["spans"] = Value::Array(
            list(&w["spans"])
                .iter()
                .map(|r| {
                    json!(format!(
                        "{} to {}",
                        format_duration(r[0].as_f64().unwrap()),
                        format_duration(r[1].as_f64().unwrap())
                    ))
                })
                .collect(),
        );
    }
    let mut result = json!({"query":query(title,settings),"length":length});
    result["window"] = w;
    if duration != "any" {
        result["duration"] = json!(duration)
    }
    result
}
pub(super) fn within(d: f64, window: &Value, licensed: bool) -> bool {
    let inside = |key: &str| {
        list(&window[key]).iter().any(|r| {
            r[0].as_f64().is_some_and(|min| d >= min) && r[1].as_f64().is_some_and(|max| d <= max)
        })
    };
    inside("spans") || (licensed && inside("partnerSpans"))
}
pub(super) fn offset(d: f64, window: &Value) -> Option<f64> {
    list(&window["runtimes"])
        .iter()
        .filter_map(Value::as_f64)
        .map(|r| d - r)
        .min_by(|a, b| a.abs().total_cmp(&b.abs()))
}
