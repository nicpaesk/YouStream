use super::*;

#[test]
fn profiles_round_trip_custom_options_and_keep_secrets_out_of_manifest() {
    let v=run("settings",&json!({
        "baseUrl":"https://profiles.example.net",
        "serverTmdb":true,
        "raw":{
            "youtubeKey":" fake_profile_key ",
            "playback":["app","invalid","smarttube","app"],
            "types":["series","invalid"], "anime":false,
            "movieMargin":"7.125 M", "episodeMargin":{"value":92.52,"unit":"s"},
            "catalogRefresh":"0.2h", "exclude":["  A    B", "a b", "Trailer",23],
            "nameTemplate":"{stream.resolution}", "descriptionTemplate":"\r\n{video.title}\rline 2",
            "search":false
        }
    })).unwrap();
    let compact = &v["compact"];
    assert_eq!(compact["playback"], json!(["app", "smarttube"]));
    assert_eq!(compact["movieMargin"], "7.13m");
    assert_eq!(compact["episodeMargin"], "92.52s");
    assert_eq!(compact["catalogRefresh"], "30m");
    assert_eq!(compact["exclude"], json!(["a b", "trailer"]));
    assert_eq!(compact["descriptionTemplate"], "{video.title}\nline 2");
    assert_eq!(normalize(compact), v["settings"]);
    let manifest = &v["manifest"];
    assert_eq!(manifest["types"], json!(["series", "youtube"]));
    assert_eq!(
        manifest["idPrefixes"],
        json!(["tt", "tmdb:", "yt_id:", "youstream:"])
    );
    assert_eq!(manifest["catalogs"], json!([]));
    assert!(!manifest.to_string().contains("fake_profile_key"));
    assert!(text(manifest, "logo").starts_with("https://profiles.example.net/"));
}

#[test]
fn tuning_is_optional_bounded_and_preserves_zero() {
    let base = compact(&normalize(&json!({"youtubeKey":"abc"})));
    for fields in [
        json!({"streamCacheSeconds":300,"staleRefresh":true}),
        json!({"streamCacheSeconds":3601,"staleRefresh":"false","searchSettleMs":5001}),
        json!({"streamCacheSeconds":-1,"searchSettleMs":0.1}),
    ] {
        let mut raw = fields;
        raw["youtubeKey"] = json!("abc");
        assert_eq!(compact(&normalize(&raw)), base);
    }
    for (age, settle) in [(0, 0), (3600, 5000)] {
        let raw = json!({"streamCacheSeconds":age,"searchSettleMs":settle,"staleRefresh":false});
        let stored = compact(&normalize(&raw));
        assert_eq!(stored["streamCacheSeconds"], age);
        assert_eq!(stored["searchSettleMs"], settle);
        assert_eq!(stored["staleRefresh"], false);
        assert_eq!(normalize(&stored), normalize(&raw));
    }
}

#[test]
fn existing_catalog_ids_names_and_filters_survive_migration() {
    let raw = json!({"youtubeKey":"abc","catalogs":[
        {"q":"lofi hip hop","sort":"date","length":"under4+over60","within":"week","home":false,
         "types":["live","videos"],"filterIn":"title","exclude":"test,Repeat,repeat"},
        {"q":"कोई चैनल"},{"q":"कोई चैनल"},
        {"channel":"UCxxxxxxxxxxxxxxxxxxxxxx","show":"all","sort":"viewCount","length":"short"},
        {"trending":"music","types":"shorts","length":"long"}
    ]});
    let settings = normalize(&raw);
    assert_eq!(normalize(&compact(&settings)), settings);
    let list = &settings["catalogs"];
    assert_eq!(list[0]["id"], "search.lofi-hip-hop.3cf5fe92");
    assert_eq!(
        list[0]["name"],
        "lofi hip hop · Newest · Under 4 min & over 1 hr · This week · Videos & live"
    );
    assert_eq!(list[0]["filter"]["words"], json!(["test", "Repeat"]));
    assert_eq!(list[1]["id"], "search.77ce0a8f");
    assert_eq!(list[3]["id"], "trending.music.shorts");
    let plan = |i: usize| catalogs::plan(&json!({"settings":settings,"id":list[i]["id"]}));
    assert_eq!(plan(0)["ranges"], json!([[0, 239], [3601, null]]));
    assert_eq!(plan(2)["params"]["playlistId"], "PUxxxxxxxxxxxxxxxxxxxxxx");
    assert_eq!(plan(3)["params"]["videoCategoryId"], "10");
    let manifest = manifest(&settings, "", false);
    assert_eq!(manifest["catalogs"][0]["extra"][0]["name"], "genre");
    assert_eq!(manifest["catalogs"][4]["id"], "search");
}

#[test]
fn validates_youtube_sources_without_following_urls() {
    assert_eq!(
        source::parse("youtube.com/%40test/videos", "channel"),
        json!({"handle":"@test"})
    );
    assert_eq!(
        source::parse("कोई_चैनल", "channel"),
        json!({"handle":"@कोई_चैनल"})
    );
    assert_eq!(
        source::parse("https://youtu.be/abcd?list=PLabcdefghijklmnop", "playlist"),
        json!({"playlistId":"PLabcdefghijklmnop"})
    );
    assert!(source::parse("https://youtube.com.example.org/@name", "channel")["error"].is_string());
    assert!(source::parse("youtube.com/watch?list=RDabc", "playlist")["error"].is_string());
}
