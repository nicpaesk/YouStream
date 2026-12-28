use super::*;

fn settings() -> Value {
    json!({
        "movieMargin":{"value":10,"unit":"m"},
        "partnerMovieMargin":{"value":20,"unit":"%"},
        "episodeMargin":{"value":90,"unit":"s"},
        "typicalMargin":{"value":30,"unit":"%"},
        "movieQuery":"{title} {year} full movie {language}",
        "episodeQuery":"{title} {s00e00} {absolute} {episodeTitle} {language}",
        "exclude":["trailer","review"],"excludeDescription":["fan film"],
        "maxResults":5,"minViews":1000
    })
}
fn film() -> Value {
    json!({"title":"Moon Station","year":1998,"runtimeSeconds":5400,
       "people":["Sam Director","Chris Smith Jr."],"aliases":["Moon Base"],"imdbId":"tt1234567"})
}
fn show() -> Value {
    json!({"title":"Planet Earth","year":2001,"runtimeSeconds":1320,"runtimeKind":"exact",
        "isEpisode":true,"season":2,"episode":3,"episodeTitle":"Rain Clouds",
        "absoluteEpisode":13,"seasonCount":2,"released":"2002-03-04"})
}
fn video(title: &str, seconds: u64) -> Value {
    json!({"id":"youtube0001","title":title,"channelTitle":"Film Archives",
       "licensed":true,"views":100000,"durationSeconds":seconds,"definition":"hd","embeddable":true})
}
fn verdict(title: &Value, settings: &Value, v: &Value) -> Result<Value, String> {
    let computed = plan(title, settings);
    judge(
        v,
        title,
        settings,
        &computed["window"],
        &Names::new(title, settings),
    )
    .map(|m| m.into_json(false))
}

#[test]
fn plans_preserve_gaps_alternate_cuts_and_partner_windows() {
    let mut t = film();
    t["runtimeSeconds"] = json!(9720);
    t["otherRuntimes"] = json!([12480, 9720]);
    let computed = plan(&t, &settings());
    assert_eq!(computed["query"], "Moon Station 1998 full movie");
    assert_eq!(computed["duration"], "long");
    let w = &computed["window"];
    assert_eq!(list(&w["spans"]).len(), 2);
    assert!(!length::within(11100., w, false));
    assert!(length::within(11100., w, true));
    assert_eq!(length::offset(12300., w), Some(-180.));
    assert_eq!(format_offset(-180.), "−3m 00s");
    t["runtimeSeconds"] = Value::Null;
    let unknown = plan(&t, &settings());
    assert_eq!(unknown["length"]["basis"], "unknown");
    assert_eq!(unknown["length"]["from"], "40m 00s");
}

#[test]
fn query_placeholders_and_filter_boundaries() {
    let mut t = show();
    let mut s = settings();
    s["audioLanguage"] = json!("hi");
    assert_eq!(
        plan(&t, &s)["query"],
        "Planet Earth S02E03 13 Rain Clouds Hindi"
    );
    for (duration, expected) in [
        (149, "short"),
        (150, "any"),
        (330, "medium"),
        (1110, "medium"),
        (1290, "any"),
        (1291, "long"),
    ] {
        t["runtimeSeconds"] = json!(duration);
        let computed = plan(&t, &s);
        assert_eq!(computed["length"]["youtubeLengthFilter"], expected);
        assert_eq!(computed["duration"].is_null(), expected == "any");
    }
}
#[test]
fn episode_markers_and_ranges() {
    let (t, s) = (show(), settings());
    for name in [
        "S02E03",
        "2x03",
        "Temporada 2 Capítulo 3",
        "सीज़न 2 एपिसोड 3",
        "Series 2, Episode No. 3",
        "Season 2Episode 3 - 2002",
    ] {
        let v = video(&format!("Planet Earth | {name}"), 1320);
        let m = verdict(&t, &s, &v).unwrap();
        assert_eq!(m["how"], "season and episode");
        assert_eq!(m["evidence"], json!(["official numbering"]));
    }
    let abs = video("Planet Earth | Ep. 13 | Rain Clouds", 1320);
    assert_eq!(verdict(&t, &s, &abs).unwrap()["how"], "absolute episode");
    for (label, reason) in [
        ("S02E03–E04", "covers several episodes"),
        ("Episode 3", "episode number without a season"),
        ("S01E03", "season 1"),
        ("S02E04", "episode 4"),
    ] {
        let v = video(&format!("Planet Earth | {label}"), 1320);
        assert_eq!(verdict(&t, &s, &v).unwrap_err(), reason);
    }
}
#[test]
fn own_channel_needs_numbering_or_air_date() {
    let (t, s) = (show(), settings());
    let mut v = video("Rain Clouds", 1320);
    v["channelTitle"] = json!("Planet Earth Official");
    assert_eq!(
        verdict(&t, &s, &v).unwrap_err(),
        "not uploaded when the episode aired"
    );
    v["publishedAt"] = json!("2002-03-05T05:30:45Z");
    assert_eq!(
        verdict(&t, &s, &v).unwrap()["evidence"],
        json!(["episode title", "air date"])
    );
    v["title"] = json!("Junior Planet Earth | Rain Clouds");
    assert_eq!(verdict(&t, &s, &v).unwrap_err(), "does not name the title");
    v["title"] = json!("Planet Earth | Rain Clouds");
    v["publishedAt"] = json!("2002-01-03");
    assert_eq!(
        verdict(&t, &s, &v).unwrap_err(),
        "uploaded before the episode aired"
    );
}
#[test]
fn corroboration_and_near_misses() {
    let (t, s) = (film(), settings());
    let raw = "Moon Station | Full Movie";
    let mut v = video(raw, 5400);
    for (desc, reason) in [
        ("Smith", "no year, credits or episode title"),
        ("imdb.com/title/tt9999999", "links another title on IMDb"),
        ("Fan films", "description says \"fan film\""),
    ] {
        v["description"] = json!(desc);
        assert_eq!(verdict(&t, &s, &v).unwrap_err(), reason);
    }
    v["description"] = json!("Chris Smith. imdb.com/title/tt1234567");
    assert_eq!(
        verdict(&t, &s, &v).unwrap()["evidence"],
        json!(["credits", "imdb link"])
    );
    for (suffix, reason) in [
        (" (2018)", "names another year"),
        (" 2", "a sequel"),
        (": Next Level", "does not name the title"),
        (" | Reviews", "says \"review\""),
    ] {
        let v = video(&format!("Moon Station{suffix}"), 5400);
        assert_eq!(verdict(&t, &s, &v).unwrap_err(), reason);
    }
    assert!(verdict(&t, &s, &video("Moon Base 1998", 5400)).is_ok());
    assert!(episodes::names_episode(
        "swami and friends",
        "swamy and friends ii"
    ));
    assert!(!episodes::names_episode("episode 3", "episode 3"));
}

#[test]
fn language_overrides_and_excluded_words_in_names() {
    let (mut t, mut s) = (film(), settings());
    s["audioLanguage"] = json!("hi");
    t["title"] = json!("Trailer Park");
    let mut v = video("Trailer Park | Hindi Dub | 1998", 5400);
    v["language"] = json!("en");
    assert_eq!(verdict(&t, &s, &v).unwrap()["language"], "hi");
    v["title"] = json!("Trailer Park | Hindi Subtitles | 1998");
    assert_eq!(verdict(&t, &s, &v).unwrap_err(), "en audio");
    v["regionAllowed"] = json!([]);
    assert!(region_blocked(&v, "IN"));
    assert!(!region_blocked(&v, ""));
    assert_eq!(
        fold("SPY×FAMILY • O’Dea & Élodie"),
        "spy x family odea and elodie"
    );
    assert_eq!(fold("सीज़न"), "सीज़न");
}
#[test]
fn ranking_is_stable_and_explain_keeps_order() {
    let (t, mut s) = (film(), settings());
    s["maxResults"] = json!(2);
    let videos: Vec<_> = (0..6)
        .map(|id| {
            let mut v = video("Moon Station (1998)", if id == 1 { 60 } else { 5400 });
            v["id"] = json!(format!("youtube{id:04}"));
            if id == 0 {
                v["definition"] = json!("sd")
            }
            v
        })
        .collect();
    let w = &plan(&t, &s)["window"];
    let result = evaluate(&t, &s, w, &videos, true, |v| v["id"] == "youtube0002");
    assert_eq!(list(&result["matches"]).len(), 2);
    assert_eq!(result["matches"][0]["id"], "youtube0003");
    assert_eq!(result["matches"][1]["id"], "youtube0004");
    assert_eq!(result["matches"][0]["score"], 140.0);
    assert_eq!(result["rejected"][0]["reason"], "wrong length");
    assert_eq!(result["rejected"][1]["reason"], "blocked on this server");
}
