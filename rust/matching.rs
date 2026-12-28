//! Native query planning and evidence-based matching. Prepare the viewer's
//! exclusions, credits and names once, then score borrowed provider entries.
//! Only the best matches need owning copies of the original video details.
mod episodes;
mod length;
mod names;
mod words;

pub use length::{format_duration, format_offset, plan};
pub use names::{fold, has_phrase};

use crate::http::{list, text};
use chrono::{DateTime, Datelike, NaiveDate, Utc};
use names::{Names, audio_languages, excluded};
use regex::Regex;
use serde_json::{Value, json};
use std::sync::LazyLock;

pub fn region_blocked(v: &Value, region: &str) -> bool {
    !region.is_empty()
        && (list(&v["regionBlocked"]).iter().any(|r| r == region)
            || v["regionAllowed"]
                .as_array()
                .is_some_and(|allowed| !allowed.iter().any(|r| r == region)))
}

fn timestamp(s: &str) -> Option<DateTime<Utc>> {
    if s.is_empty() {
        return None;
    }
    if let Ok(d) = DateTime::parse_from_rfc3339(s) {
        return Some(d.with_timezone(&Utc));
    }
    Some(
        NaiveDate::parse_from_str(s, "%Y-%m-%d")
            .ok()?
            .and_hms_opt(0, 0, 0)?
            .and_utc(),
    )
}

/// Some channels release an episode before its listed air date. Only
/// explicit season and episode numbering can override a gap of over 3 days.
fn days_after_airing(v: &Value, t: &Value) -> Option<f64> {
    let aired = timestamp(text(t, "released"))?;
    let uploaded = timestamp(text(v, "publishedAt"))?;
    Some((uploaded - aired).num_milliseconds() as f64 / 86_400_000.)
}
fn recent(t: &Value) -> bool {
    let year = t["releaseYear"].as_i64().or_else(|| {
        if t["isEpisode"] == true {
            None
        } else {
            t["year"].as_i64()
        }
    });
    year.is_some_and(|y| y > i64::from(Utc::now().year()) - 5)
}

struct Match<'v> {
    video: &'v Value,
    score: f64,
    offset: Option<f64>,
    how: Option<&'static str>,
    evidence: Vec<&'static str>,
    language: Option<&'v str>,
}
impl Match<'_> {
    fn into_json(self, explain: bool) -> Value {
        if explain {
            let mut item = describe(self.video);
            item["offset"] = json!(self.offset.map(format_offset));
            item["score"] = json!(self.score);
            item["matchedBy"] = json!(self.how);
            item
        } else {
            json!({"video":self.video,"ok":true,"score":self.score,"offsetSeconds":self.offset.map(|d|d as i64),
                   "how":self.how,"evidence":self.evidence,"language":self.language})
        }
    }
}
fn describe(video: &Value) -> Value {
    json!({"id":video["id"],"url":format!("https://www.youtube.com/watch?v={}",text(video,"id")),
        "title":video["title"],"channel":video["channelTitle"],
        "duration":video["durationSeconds"].as_f64().filter(|n|*n>0.).map(format_duration),
        "durationSeconds":video["durationSeconds"],"views":video["views"],"language":video["language"]})
}

fn imdb_link(raw: &str, id: &str) -> Result<bool, String> {
    static LINK: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)imdb\.com/title/(tt[0-9]{5,10})").unwrap());
    if id.is_empty() {
        return Ok(false);
    }
    let mut linked = false;
    for cap in LINK.captures_iter(raw) {
        if cap[1].eq_ignore_ascii_case(id) {
            return Ok(true);
        }
        linked = true;
    }
    if linked {
        return Err("links another title on IMDb".into());
    }
    Ok(false)
}

fn judge<'v>(
    v: &'v Value,
    t: &Value,
    s: &Value,
    w: &Value,
    names: &Names<'_>,
) -> Result<Match<'v>, String> {
    let licensed = v["licensed"] == true;
    let episode = t["isEpisode"] == true;
    match text(v, "live") {
        "" => (),
        "upcoming" => return Err("not aired yet".into()),
        _ => return Err("live stream".into()),
    }
    let duration = v["durationSeconds"].as_f64().unwrap_or_default();
    if duration == 0. {
        return Err("no length".into());
    }
    if !length::within(duration, w, licensed) {
        return Err("wrong length".into());
    }
    let region = text(s, "region");
    if region_blocked(v, region) {
        return Err(format!("blocked in {region}"));
    }
    let raw = text(v, "title");
    let title = fold(raw);
    let languages = audio_languages(v, &title);
    let requested = text(s, "audioLanguage");
    if !requested.is_empty() && !languages.is_empty() && !languages.contains(&requested) {
        return Err(format!("{} audio", languages.join("/")));
    }
    if s["embeddableOnly"] == true && v["embeddable"] != true {
        return Err("not embeddable".into());
    }
    let views = v["views"].as_u64();
    if views.is_some_and(|n| n < s["minViews"].as_u64().unwrap_or_default()) {
        return Err("too few views".into());
    }
    if let Some(word) = excluded(&names.exclude, &title) {
        return Err(format!("says \"{word}\""));
    }
    let description = text(v, "description");
    let desc = fold(description);
    if let Some(word) = excluded(&names.exclude_description, &desc) {
        return Err(format!("description says \"{word}\""));
    }
    let named = names.anchored(raw);
    if !(named || episode && names.own_channel(v, &title)) {
        return Err("does not name the title".into());
    }
    let linked = imdb_link(description, text(t, "imdbId"))?;

    let mut score = 100.;
    let mut how = None;
    let mut official_numbering = false;
    let mut air_date = false;
    if episode {
        let (kind, names_episode) = episodes::verdict(v, t, &title, names)?;
        how = Some(kind);
        let days = days_after_airing(v, t);
        let on_date = days.is_some_and(|n| n.abs() <= 2.);
        let numbered = kind == "season and episode" || (kind == "episode" && t["seasonCount"] == 1);
        if !(named || numbered || names_episode && on_date) {
            return Err(if names_episode {
                "not uploaded when the episode aired"
            } else {
                "numbers the episode without its season"
            }
            .into());
        }
        if kind != "season and episode" && days.is_some_and(|n| n < -3.) {
            return Err("uploaded before the episode aired".into());
        }
        score += match kind {
            "season and episode" => 15.,
            "episode title" => 8.,
            _ => 10.,
        };
        if names_episode && kind != "episode title" {
            score += 5.
        }
        air_date = licensed && on_date;
        official_numbering = licensed && numbered && w["basis"] == "exact";
    } else {
        let uploaded = timestamp(text(v, "publishedAt")).map(|d| i64::from(d.year()));
        if names.check_year(&title, t["year"].as_i64(), uploaded)? {
            score += 10.
        }
        if matches!(names.after_name(&title), Some(2..=99)) {
            return Err("a sequel".into());
        }
    }

    // A name alone is insufficient. Independent evidence must corroborate it.
    let mut evidence = vec![];
    let body = format!("{title} {desc}");
    if !episode
        && t["year"].as_i64().is_some_and(|y| {
            body.split_ascii_whitespace().any(|word| {
                word.len() == 4 && word.parse::<i64>().is_ok_and(|n| n.abs_diff(y) <= 1)
            })
        })
    {
        evidence.push("year")
    }
    if names.credited(&body) {
        evidence.push("credits");
        score += 10.
    }
    if episode && episodes::names_episode(&body, &names.episode) {
        evidence.push("episode title")
    }
    if linked {
        evidence.push("imdb link")
    }
    if official_numbering {
        evidence.push("official numbering")
    }
    if air_date {
        evidence.push("air date");
        score += 5.
    }
    if evidence.is_empty() {
        return Err("no year, credits or episode title".into());
    }
    if licensed {
        score += 10.
    } else if s["officialOnly"] == true {
        return Err("not an official channel".into());
    } else if recent(t) {
        return Err("recent release, not an official channel".into());
    }
    let offset = length::offset(duration, w);
    if let Some(delta) = offset {
        score -= (delta.abs() / w["tolerance"].as_f64().unwrap_or(1.).max(1.) * 15.).min(15.);
    }
    if !requested.is_empty() && languages.contains(&requested) {
        score += 10.
    }
    if v["definition"] == "hd" {
        score += 5.
    }
    if let Some(n) = views {
        score += ((n as f64 + 1.).log10() * 3.).min(25.)
    }
    Ok(Match {
        video: v,
        score: (score * 10.).round() / 10.,
        offset,
        how,
        evidence,
        language: languages.first().copied(),
    })
}

pub fn evaluate(
    title: &Value,
    settings: &Value,
    window: &Value,
    videos: &[Value],
    explain: bool,
    blocked: impl Fn(&Value) -> bool,
) -> Value {
    let names = Names::new(title, settings);
    let mut matches = vec![];
    let mut rejected = vec![];
    for v in videos {
        let result = if blocked(v) {
            Err("blocked on this server".into())
        } else {
            judge(v, title, settings, window, &names)
        };
        match result {
            Ok(m) => matches.push(m),
            Err(reason) if explain => {
                let mut item = describe(v);
                item["reason"] = Value::String(reason);
                rejected.push(item);
            }
            Err(_) => (),
        }
    }
    matches.sort_by(|a, b| b.score.total_cmp(&a.score));
    let limit = settings["maxResults"].as_u64().unwrap_or(5) as usize;
    let winners = Value::Array(
        matches
            .into_iter()
            .take(limit)
            .map(|m| m.into_json(explain))
            .collect(),
    );
    let mut out = json!({});
    if explain {
        out["rejected"] = Value::Array(rejected);
    } else {
        out["channels"] = crate::native::channels(&winners, title);
    }
    out["matches"] = winners;
    out
}

#[cfg(test)]
mod tests;
