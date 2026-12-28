//! Native YouTube playback rows and the AIOStreams-compatible template scope.
//! Rendering happens once per playback option. The expensive fields (including
//! dates, scrubbed provider text and language lists) are shared by all options.
mod formatter;
mod modifiers;

use crate::http::{list, text};
use crate::matching::{format_duration, format_offset};
use chrono::{DateTime, NaiveDate, Utc};
use regex::Regex;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::LazyLock;

static CONSTANTS: LazyLock<Value> =
    LazyLock::new(|| serde_json::from_str(include_str!("assets/stream-constants.json")).unwrap());

fn language(code: &str) -> &'static Value {
    if code.is_empty() {
        return &Value::Null;
    }
    list(&CONSTANTS["FORMATTER_LANGUAGES"])
        .iter()
        .find(|l| l["code"] == code)
        .unwrap_or(&Value::Null)
}

fn named_resolution(name: &str) -> Option<&'static str> {
    static RES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i-u:\b(?:8k|4k|uhd|2160p|4320p|1440p|1080p|fhd|full[\s-]?hd|720p)\b)")
            .unwrap()
    });
    static MILESTONE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s*(?i-u:(?:subs?|subscribers?|views|followers|likes)\b)").unwrap()
    });
    let mut best = 0;
    for m in RES.find_iter(name) {
        let rank = match m.as_str().to_ascii_lowercase().as_str() {
            "720p" => 720,
            "1080p" | "fhd" => 1080,
            "1440p" => 1440,
            x if x.starts_with("full") => 1080,
            _ if MILESTONE.is_match(&name[m.end()..]) => continue,
            _ => return Some("2160p"),
        };
        best = best.max(rank);
    }
    match best {
        1440 => Some("1440p"),
        1080 => Some("1080p"),
        720 => Some("720p"),
        _ => None,
    }
}

fn recent(v: &Value, title: &Value) -> bool {
    let released = &title["released"];
    let year = if !text(title, "released").is_empty() {
        released
    } else if title["isEpisode"] == true {
        &title["releaseYear"]
    } else {
        &title["year"]
    };
    let date = if year.is_null() {
        &v["publishedAt"]
    } else {
        year
    };
    date.as_i64()
        .or_else(|| date.as_str()?.get(..4)?.parse().ok())
        .unwrap_or_default()
        >= 2019
}

fn resolution(v: &Value, title: &Value, counts: &Value) -> &'static str {
    let live = v["live"] == "live";
    if v["definition"] != "hd" && !live {
        return "480p";
    }
    if let Some(res) = named_resolution(text(v, "title")) {
        return res;
    }
    if !live
        && recent(v, title)
        && counts[text(v, "channelId")].as_u64().unwrap_or_default() >= 300_000
    {
        "2160p"
    } else {
        "1080p"
    }
}

pub fn channels(matches: &Value, title: &Value) -> Value {
    let ids: BTreeSet<_> = list(matches)
        .iter()
        .map(|m| &m["video"])
        .filter(|v| {
            v["definition"] == "hd"
                && v["live"] != "live"
                && recent(v, title)
                && named_resolution(text(v, "title")).is_none()
        })
        .map(|v| text(v, "channelId"))
        .filter(|id| !id.is_empty())
        .collect();
    json!(ids)
}

// Do not let untrusted titles, channel names or flags become parsed metadata.
fn plain(s: &str) -> String {
    static DATA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[🇦-🇿]{2}|[👥👤]").unwrap());
    static SIZE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)([0-9]\s?)([KMGT]B)").unwrap());
    let clean = DATA.replace_all(s, "");
    let clean = SIZE.replace_all(&clean, |c: &regex::Captures<'_>| {
        if clean[c.get(0).unwrap().end()..]
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphabetic)
        {
            c[0].to_owned()
        } else {
            format!("{}\u{2060}{}", &c[1], &c[2])
        }
    });
    clean.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn guard(s: &str) -> String {
    static SERVICES: LazyLock<Regex> = LazyLock::new(|| {
        let mut names: Vec<_> = list(&CONSTANTS["SERVICE_NAMES"])
            .iter()
            .filter_map(Value::as_str)
            .collect();
        names.sort_by_key(|s| std::cmp::Reverse(s.len()));
        let pattern = names
            .into_iter()
            .map(regex::escape)
            .collect::<Vec<_>>()
            .join("|");
        Regex::new(&format!("(?i-u:{pattern})")).unwrap()
    });
    let mut out = String::with_capacity(s.len());
    let mut start = 0;
    for m in SERVICES.find_iter(s) {
        let first = &s[..m.start()];
        let last = &s[m.end()..];
        if first
            .as_bytes()
            .last()
            .is_some_and(u8::is_ascii_alphanumeric)
            || last
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
        {
            continue;
        }
        if m.as_str().eq_ignore_ascii_case("dl")
            && first
                .strip_suffix('-')
                .unwrap_or(first)
                .to_ascii_lowercase()
                .ends_with("web")
        {
            continue;
        }
        let cut = m.start() + 1;
        out.push_str(&s[start..cut]);
        out.push('\u{2060}');
        start = cut;
    }
    out.push_str(&s[start..]);
    out
}

fn count(n: f64) -> String {
    for (size, suffix) in [(1e9, "B"), (1e6, "M"), (1e3, "K")] {
        if n >= size {
            let v = n / size;
            let num = if v >= 100.0 {
                v.round()
            } else {
                modifiers::fixed(v, 1)
            };
            return format!("{num}{suffix}");
        }
    }
    n.to_string()
}

fn date_ms(s: &str) -> Option<i64> {
    if s.len() == 10 {
        return Some(
            NaiveDate::parse_from_str(s, "%Y-%m-%d")
                .ok()?
                .and_hms_opt(0, 0, 0)?
                .and_utc()
                .timestamp_millis(),
        );
    }
    DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|d| d.timestamp_millis())
}

fn scope(m: &Value, title: &Value, settings: &Value, counts: &Value, now: i64) -> Value {
    let v = &m["video"];
    let ep = title["isEpisode"] == true;
    let item = title.is_null();
    let anime = list(&title["sources"]).iter().any(|s| s == "kitsu");
    let typ = if item {
        "youtube"
    } else if ep {
        "series"
    } else {
        "movie"
    };
    let query_type = if anime {
        format!("anime.{typ}")
    } else {
        typ.to_owned()
    };
    let raw_code = m
        .get("language")
        .unwrap_or(&v["language"])
        .as_str()
        .unwrap_or_default();
    let lang = language(raw_code);
    let spoken = lang["name"].as_str();
    let code = lang["code"].as_str().map(str::to_ascii_uppercase);
    let flag = lang["flag"].as_str().filter(|s| !s.is_empty());
    let preferred = language(text(settings, "audioLanguage"))["name"].as_str();
    let user = spoken == preferred;
    let languages: Vec<_> = spoken.into_iter().collect();
    let flags: Vec<_> = flag.into_iter().collect();
    let codes: Vec<_> = code.iter().collect();
    let small: Vec<_> = code.iter().map(|s| modifiers::small_caps(s)).collect();
    let empty = json!([]);
    let preferred: Vec<_> = preferred.into_iter().collect();
    let res = resolution(v, title, counts);
    let uploaded = text(v, "publishedAt");
    let age = date_ms(uploaded).map(|d| (now - d).max(0) as f64 / 3_600_000.);
    let days = date_ms(text(title, "released")).map(|d| (now - d).div_euclid(86_400_000));
    let offset = m["offsetSeconds"].as_f64().map(format_offset);
    let dur = v["durationSeconds"].as_f64().filter(|s| *s > 0.);
    let minutes = title["runtimeSeconds"]
        .as_f64()
        .filter(|s| *s > 0.)
        .map(|s| (s / 60.).round() as u64);
    let video = plain(text(v, "title"));
    let channel = plain(text(v, "channelTitle"));
    let name = if item {
        video.clone()
    } else {
        plain(text(title, "title"))
    };
    let mut titles = vec![];
    if !item {
        titles.push(name.clone());
        for alias in list(&title["aliases"]).iter().filter_map(Value::as_str) {
            let a = plain(alias);
            if !titles.contains(&a) {
                titles.push(a);
            }
        }
    }
    let episode_title = title["episodeTitle"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(plain);
    let episode_titles: Vec<_> = episode_title.iter().collect();
    let year = title["year"].as_i64().map(|n| n.to_string());
    let mut filename = name.clone();
    if let Some(y) = &year {
        filename += &format!(" ({y})");
    }
    let mut season_episode = Vec::new();
    if ep {
        let s = format!("S{:02}", title["season"].as_i64().unwrap_or_default());
        let e = format!("E{:02}", title["episode"].as_i64().unwrap_or_default());
        filename += &format!(" {s}{e}");
        season_episode.extend([s, e]);
    }
    filename += &format!(" {} WEB-DL", if res == "480p" { "SD" } else { res });
    if let Some(l) = spoken {
        filename.push(' ');
        filename += l;
    }
    let message = (v["ageRestricted"] == true)
        .then_some("Age-restricted: opens in YouTube, where you are signed in");
    let mut stream = json!({
       "proxied":false,"library":false,"idmatched":false,"indexer":"YouTube","message":message,"filename":filename,
       "duration":dur.map(|s|(s*1000.) as u64),"quality":"WEB-DL","resolution":res,
       "languages":languages,"languageemojis":flags,"languagecodes":codes,"smalllanguagecodes":small,
       "ulanguages":if user{json!(languages)}else{empty.clone()},
       "ulanguageemojis":if user{json!(flags)}else{empty.clone()},
       "ulanguagecodes":if user{json!(codes)}else{empty.clone()},
       "usmalllanguagecodes":if user{json!(small)}else{empty.clone()},
       "title":name,"year":year,
       "seasons":if ep{json!([title["season"]])}else{empty.clone()},
       "episodes":if ep{json!([title["episode"]])}else{empty.clone()},
       "formattedseasons":season_episode.first(),"formattedepisodes":season_episode.get(1),"seasonepisode":season_episode,
       "age":age.map(|h|if h<24.{format!("{}h",h as u64)}else{format!("{}d",(h/24.) as u64)}),
       "agehours":age.map(|h|(h*10.).round()/10.)
    });
    // Preserve unavailable-but-known fields as null, false or empty lists.
    const NULL_FIELDS: &str =
        "infohash foldername size foldersize bitrate container extension encode
        network mediainfoquality country date releasegroup site formattedfolderseasons
        formattedfolderepisodes episodetitle seeders regexmatched regexscore nregexscore sescore
        nsescore sematched";
    const LIST_FIELDS: &str = "visualtags audiotags audiochannels audiotracks subtitles subtitleemojis
        subtitlecodes smallsubtitlecodes usubtitles usubtitleemojis usubtitlecodes usmallsubtitlecodes
        subtitletracks editions folderseasons folderepisodes rankedregexmatched rsematched";
    const FLAGS: &str = "haschapters dubbed subbed repack proper regraded uncensored unrated
        upscaled seasonpack private freeleech seadex seadexbest preloading";
    for field in NULL_FIELDS.split_whitespace() {
        stream[field] = Value::Null;
    }
    for field in LIST_FIELDS.split_whitespace() {
        stream[field] = empty.clone();
    }
    for field in FLAGS.split_whitespace() {
        stream[field] = Value::Bool(false);
    }
    let mut result = json!({
      "config":{"addonname":"YouStream"},
      "addon":{"name":"YouStream","presetid":"youstream","manifesturl":null},
      "service":{"id":null,"shortname":null,"name":null,"cached":null},
      "video":{
        "id":v["id"],"url":format!("https://www.youtube.com/watch?v={}",text(v,"id")),
        "title":video,"channel":if channel.is_empty(){"YouTube"}else{&channel},
        "official":v["licensed"]==true,"agerestricted":v["ageRestricted"]==true,
        "definition":if v["definition"]=="hd"{"HD"}else{"SD"},"resolution":if res=="2160p"{"4K"}else{res},
        "views":v["views"].as_f64().map(count),"viewcount":v["views"],"uploaded":uploaded.get(..10),
        "length":dur.map(format_duration),"offset":offset,"offsetseconds":m["offsetSeconds"],"language":spoken,"live":v["live"]=="live"
      },
      "metadata":{
        "querytype":query_type,"type":typ,"isanime":anime,
        "title":(!item).then_some(&name),"titles":titles,"year":title["year"],"yearend":null,
        "runtime":if ep{None}else{minutes},"episoderuntime":if ep{minutes}else{None},"genres":[],
        "originallanguage":null,"country":null,"season":title["season"],"episode":title["episode"],
        "absoluteepisode":title["absoluteEpisode"],"relativeabsoluteepisode":null,"episodetitle":episode_title,"episodetitles":episode_titles,
        "latestseason":title["seasonCount"],"dayssincerelease":days,"dayssincefirstaired":null,"dayssincelastaired":null,"hasnextepisode":null,
        "daysuntilnextepisode":null,"anilistid":null,"malid":null,"hasseadex":false
      },
      "user":{"languages":preferred,"subtitles":preferred,"resolutions":[],"qualities":[],"visualtags":[],"audiotags":[],"audiochannels":[],"encodes":[],"streamtypes":[],"releasegroups":[],"keywords":[]}
    });
    result["stream"] = stream;
    result
}

struct Templates {
    name: formatter::Template,
    description: formatter::Template,
}

impl Templates {
    fn new(name: &str, description: &str) -> Self {
        Self {
            name: formatter::Template::parse(name),
            description: formatter::Template::parse(description),
        }
    }

    fn preset(settings: &Value) -> Option<&'static Self> {
        static PRESETS: LazyLock<std::collections::BTreeMap<&str, Templates>> =
            LazyLock::new(|| {
                CONSTANTS["PRESETS"]
                    .as_object()
                    .unwrap()
                    .iter()
                    .map(|(key, p)| {
                        (
                            key.as_str(),
                            Templates::new(text(p, "name"), text(p, "description")),
                        )
                    })
                    .collect()
            });
        let key = text(settings, "format");
        let p = &CONSTANTS["PRESETS"][key];
        if p["name"] != settings["nameTemplate"]
            || p["description"] != settings["descriptionTemplate"]
        {
            return None;
        }
        PRESETS.get(key)
    }
}

pub fn render(matches: &Value, title: &Value, settings: &Value, counts: &Value) -> Value {
    let playback = list(&settings["playback"]);
    let mut rows = Vec::with_capacity(list(matches).len() * playback.len());
    let custom;
    let templates = if let Some(t) = Templates::preset(settings) {
        t
    } else {
        custom = Templates::new(
            text(settings, "nameTemplate"),
            text(settings, "descriptionTemplate"),
        );
        &custom
    };
    let now = Utc::now().timestamp_millis();
    for m in list(matches) {
        let v = &m["video"];
        let mut scope = scope(m, title, settings, counts, now);
        let mut opts: Vec<_> = playback
            .iter()
            .filter_map(Value::as_str)
            .filter(|opt| *opt != "app" || v["ageRestricted"] != true)
            .collect();
        if opts.is_empty() {
            opts.push("youtube");
        }
        for option in opts {
            scope["play"] = json!({"id":option,"icon":CONSTANTS["PLAYBACK_ICONS"][option],"label":CONSTANTS["PLAYBACK_LABELS"][option]});
            scope["stream"]["type"] = Value::from(if option == "app" {
                "youtube"
            } else {
                "external"
            });
            let mut display = templates.name.render(
                &scope,
                true,
                CONSTANTS["MAX_NAME"].as_u64().unwrap() as usize,
            );
            let mut description = templates.description.render(
                &scope,
                false,
                CONSTANTS["MAX_DESCRIPTION"].as_u64().unwrap() as usize,
            );
            if display.is_empty() {
                display = "YouStream".to_string();
            }
            if description.is_empty() {
                description = text(&scope["video"], "title").to_string();
            }
            let channel = text(v, "channelId");
            let mut group = format!("youstream-{option}");
            if !channel.is_empty() {
                group.push('-');
                group.push_str(channel);
            }
            let mut row = json!({
                "name":display,"title":description,"description":description,
                "behaviorHints":{"bingeGroup":group,"filename":scope["stream"]["filename"],"indexer":"YouTube"}
            });
            if !scope["stream"]["duration"].is_null() {
                row["behaviorHints"]["duration"] = v["durationSeconds"].clone();
            }
            if !title.is_null() && !text(v, "publishedAt").is_empty() {
                row["behaviorHints"]["publishDate"] = v["publishedAt"].clone();
            }
            match option {
                "youtube" => row["externalUrl"] = scope["video"]["url"].clone(),
                "smarttube" => row["externalUrl"] = format!("vnd.youtube:{}", text(v, "id")).into(),
                _ => row["ytId"] = v["id"].clone(),
            }
            rows.push(row);
        }
    }
    Value::Array(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use formatter::Template;

    #[test]
    fn native_formatter_expressions() {
        let scope = json!({
            "stream":{"duration":5025000,"languages":["English","Japanese"],"quality":"WEB-DL","live":false},
            "video":{"uploaded":"2023-07-04","title":"A\u{11}B\u{12}","missing":null}
        });
        for (src, want) in [
            (
                "{stream.duration::time('[%-Hh ]%-Mm[ %-Ss]')}",
                "1h 23m 45s",
            ),
            (
                "{video.uploaded::date('%A, %B %o, %Y')}",
                "Tuesday, July 4th, 2023",
            ),
            ("{STREAM.languages::languageCode::join(' / ')}", "EN / JA"),
            ("{?{video.title}{? {video.missing}?}?}", "AB"),
            ("{stream.languages::keep('English')::languageEmoji}", "🇬🇧"),
            (
                "{stream.languages::remove('Japanese')::join(' ')}",
                "English",
            ),
            (
                "{stream.languages::join('{tools.newLine}')}",
                "English\nJapanese",
            ),
            (
                "{stream.quality::replace('WEB','web')::smallcaps}",
                "ᴡᴇʙ-ᴅʟ",
            ),
            (
                r#"{stream.live::istrue::or::stream.duration::>0["{video.title}"||"no"]}"#,
                "AB",
            ),
            (
                r#"{stream.live::isfalse::or::unknown.field::istrue["ok"||""]}"#,
                "ok",
            ),
            ("{video.missing::default('unknown')}", "unknown"),
            (
                "{stream.quality::default(x)}",
                "{unknown_string_modifier(default(x))}",
            ),
            ("{stream.none}", "{unknown_propertyName(stream.none)}"),
            ("{stream.languages::nope}", "{unknown_array_modifier(nope)}"),
            ("gone{tools.removeLine}\nkept", "kept"),
            ("{stream.unclosed", "{stream.unclosed"),
        ] {
            assert_eq!(
                Template::parse(src).render(&scope, false, 2000),
                want,
                "{src}"
            );
        }
        let src = "{?".repeat(350) + "{stream.quality}" + &"?}".repeat(350);
        assert!(Template::parse(&src).render(&scope, false, 200).len() <= 200);
    }

    #[test]
    fn service_and_size_guards() {
        assert_eq!(
            guard("EN DR Films WEB-DL"),
            "E\u{2060}N D\u{2060}R Films WEB-DL"
        );
        assert_eq!(plain("🇩🇪 Film 👤 8.5 GB"), "Film 8.5 \u{2060}GB");
        assert_eq!(
            named_resolution("4K subscribers | 720p Full-HD"),
            Some("1080p")
        );
        assert_eq!(named_resolution("8K views"), None);
        assert_eq!(count(1250.), "1.3K");
    }

    #[test]
    fn episode_and_playback_fallback() {
        let mut matched = json!([{"video":{
            "id":"aaaaaaaaaaa","channelId":"chan","title":"Rain Clouds",
            "definition":"hd","language":"en","views":1250,"durationSeconds":1310,
            "publishedAt":"2021-08-03T00:00:00Z"
        },"offsetSeconds":-10}]);
        let title = json!({"title":"Planet Earth","year":2020,"released":"2021-07-01","isEpisode":true,"season":1,"episode":3,"episodeTitle":"Rain Clouds"});
        assert_eq!(channels(&matched, &title), json!(["chan"]));
        assert_eq!(channels(&matched, &json!({"year":2009})), json!([]));
        let p = &CONSTANTS["PRESETS"]["youstream"];
        let settings = json!({"format":"youstream","playback":["app"],"nameTemplate":p["name"],"descriptionTemplate":p["description"]});
        let row = &render(&matched, &title, &settings, &json!({"chan":300000}))[0];
        assert_eq!(row["ytId"], "aaaaaaaaaaa");
        assert_eq!(row["name"], "▶️ YouStream 4K");
        assert_eq!(
            row["behaviorHints"]["filename"],
            "Planet Earth (2020) S01E03 2160p WEB-DL English"
        );
        assert_eq!(row["behaviorHints"]["duration"], 1310);
        assert!(text(row, "description").contains("📅 3 Aug 2021"));
        matched[0]["video"]["ageRestricted"] = json!(true);
        let restricted = &render(&matched, &Value::Null, &settings, &Value::Null)[0];
        assert!(restricted["ytId"].is_null());
        assert_eq!(
            restricted["externalUrl"],
            "https://www.youtube.com/watch?v=aaaaaaaaaaa"
        );
        assert!(restricted["behaviorHints"]["publishDate"].is_null());
    }
}
