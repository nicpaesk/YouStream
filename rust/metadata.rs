//! Resolve independent sources concurrently. The provider cache stores whole
//! shows/seasons so the next episode can reuse the same provider responses.
use crate::{
    App,
    cache::Upstream,
    db::digest,
    http::{list, number, text},
};
use regex::Regex;
use reqwest::RequestBuilder;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    sync::{
        Arc, LazyLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use unicode_normalization::UnicodeNormalization;

#[derive(Debug)]
pub struct Id<'a> {
    pub source: &'a str,
    pub id: &'a str,
    pub season: u64,
    pub episode: Option<u64>,
}
fn digits(s: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit())
}
impl<'a> Id<'a> {
    pub fn parse(raw: &'a str) -> Option<Self> {
        let mut parts = raw.trim().split(':');
        let first = parts.next()?;
        let (source, id) = if first.strip_prefix("tt").is_some_and(|s| digits(s, 5, 10)) {
            ("imdb", first)
        } else if matches!(first, "tmdb" | "kitsu" | "mal" | "anilist" | "anidb") {
            let n = parts.next()?;
            if !digits(n, 1, 10) {
                return None;
            }
            (first, n)
        } else {
            return None;
        };
        let rest: Vec<u64> = parts
            .take(3)
            .map(|s| digits(s, 1, 5).then(|| s.parse().ok()).flatten())
            .collect::<Option<_>>()?;
        let anime = !matches!(source, "imdb" | "tmdb");
        let (season, episode) = match rest.as_slice() {
            [] => (0, None),
            [e] | [_, e] if anime => (1, Some(*e)),
            [s, e] => (*s, Some(*e)),
            _ => return None,
        };
        Some(Self {
            source,
            id,
            season,
            episode,
        })
    }
    pub fn kind(&self) -> &'static str {
        if !matches!(self.source, "imdb" | "tmdb") {
            "anime"
        } else if self.episode.is_some() {
            "series"
        } else {
            "movie"
        }
    }
}
fn runtime(v: &Value) -> Option<u64> {
    static HM: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)(\d+(?:\.\d+)?)\s*([hm])").unwrap());
    let mins = if let Some(n) = v.as_f64() {
        n
    } else {
        let text = v.as_str()?.trim();
        text.parse().unwrap_or_else(|_| {
            HM.captures_iter(text)
                .map(|c| {
                    c[1].parse::<f64>().unwrap_or_default()
                        * if c[2].eq_ignore_ascii_case("h") {
                            60.
                        } else {
                            1.
                        }
                })
                .sum()
        })
    };
    (mins > 0. && mins.is_finite()).then(|| (mins * 60.).round() as u64)
}
fn year(v: &Value) -> Option<u64> {
    static YEAR: LazyLock<Regex> = LazyLock::new(|| Regex::new("[0-9]{4}").unwrap());
    YEAR.find(&v.to_string())?.as_str().parse().ok()
}
fn date(v: &Value) -> Option<&str> {
    let d = v.as_str()?.get(..10)?;
    chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d")
        .ok()
        .map(|_| d)
}
fn name(v: &Value) -> Option<&str> {
    v.as_str().map(str::trim).filter(|n| !n.is_empty())
}
fn first<'a>(values: impl IntoIterator<Item = &'a Value>) -> Option<&'a str> {
    values.into_iter().find_map(name)
}
fn word_count(s: &str) -> (usize, usize) {
    let text = s
        .nfkd()
        .filter(|c| !matches!(c, '\u{300}'..='\u{36f}' | '\'' | '’'))
        .collect::<String>()
        .replace('&', " and ");
    let mut count = 0;
    let mut letters = 0;
    for word in text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|v| !v.is_empty())
    {
        count += 1;
        letters += word.encode_utf16().count();
    }
    (count, letters)
}
fn aliases(title: &str, names: Vec<&str>) -> Vec<String> {
    static HOST: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\s+with\s+\S+(?:\s+\S+){0,2}\s*$").unwrap());
    static THE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^\s*the\s+").unwrap());
    let mut seen = HashSet::from([title.to_lowercase()]);
    let mut out = vec![];
    let mut add = |s: &str| {
        if !s.trim().is_empty() && seen.insert(s.trim().to_lowercase()) {
            out.push(s.trim().to_owned())
        }
    };
    for n in std::iter::once(title).chain(names) {
        add(n);
        let short = HOST.replace(n, "");
        for candidate in [THE.replace(n, ""), short.clone(), THE.replace(&short, "")] {
            if candidate != n && word_count(&candidate).0 >= 3 {
                add(&candidate)
            }
        }
        if let Some((main, _)) = n.split_once(':')
            && word_count(main).1 >= 4
        {
            add(main)
        }
    }
    out
}
fn varies<'a>(episodes: impl Iterator<Item = &'a Value>) -> bool {
    episodes
        .filter_map(|v| v["runtime"].as_u64())
        .filter(|v| *v > 0)
        .collect::<HashSet<_>>()
        .len()
        > 1
}
fn sources(pairs: &[(&str, bool)]) -> Value {
    json!(
        pairs
            .iter()
            .filter(|(_, ok)| *ok)
            .map(|(k, _)| *k)
            .collect::<Vec<_>>()
    )
}
fn durations(result: &mut Value, exact: Option<u64>, typical: Option<u64>, other: &[Option<u64>]) {
    let main = exact.or(typical);
    result["runtimeSeconds"] = json!(main);
    result["runtimeKind"] = json!(main.map(|_| if exact.is_some() { "exact" } else { "typical" }));
    let mut seen = HashSet::new();
    result["otherRuntimes"] = json!(
        other
            .iter()
            .flatten()
            .copied()
            .filter(|v| Some(*v) != main && seen.insert(*v))
            .collect::<Vec<_>>()
    );
    if result["isEpisode"] == true {
        result["releaseYear"] = json!(year(&result["released"]))
    }
}
pub type TvToken = tokio::sync::Mutex<Option<(Instant, String)>>;
impl App {
    pub fn tm_request(&self, key: &str, path: &str) -> RequestBuilder {
        let req = self
            .client
            .get(self.endpoint(&format!("https://api.themoviedb.org/3/{path}")));
        if key.starts_with("eyJ") {
            req.bearer_auth(key)
        } else {
            req.query(&[("api_key", key)])
        }
    }
    pub fn lookup<'a>(&'a self, settings: &'a Value) -> Lookup<'a> {
        Lookup {
            app: self,
            key: name(&settings["tmdbKey"]).unwrap_or(&self.cfg.tmdb),
            failed: AtomicBool::new(false),
            valid_until: std::sync::atomic::AtomicI64::new(i64::MAX),
            secondary_tmdb: AtomicBool::new(false),
        }
    }
}

fn cinema_year(c: &Value) -> Option<u64> {
    year(&c["year"])
        .or_else(|| year(&c["releaseInfo"]))
        .or_else(|| year(&c["released"]))
}

/// Rolling time budget for optional providers. Keep essential ID resolution
/// on the normal network deadline. A missed budget backs off for the next call.
#[derive(Default)]
pub struct Timings([std::sync::atomic::AtomicU64; 3]);
impl App {
    async fn auxiliary(
        &self,
        slot: usize,
        req: RequestBuilder,
    ) -> Upstream<(reqwest::StatusCode, Value)> {
        let timing = &self.timings.0[slot];
        let avg = timing.load(Ordering::Relaxed);
        let budget = if avg == 0 {
            1200
        } else {
            (avg * 3 + 100).max(350)
        };
        let deadline = budget.min(self.cfg.metadata_timeout);
        let start = Instant::now();
        let response =
            tokio::time::timeout(Duration::from_millis(deadline), self.request(req)).await;
        let sample = if response.is_err() {
            deadline
        } else {
            start.elapsed().as_millis() as u64
        };
        timing.store(
            if avg == 0 || response.is_err() {
                sample.max(1)
            } else {
                (avg * 7 + sample) / 8
            },
            Ordering::Relaxed,
        );
        response.map_err(|_| "unavailable")?
    }
}
type Seed = tokio::sync::oneshot::Sender<Value>;

pub struct Lookup<'a> {
    app: &'a App,
    key: &'a str,
    failed: AtomicBool,
    valid_until: std::sync::atomic::AtomicI64,
    secondary_tmdb: AtomicBool,
}
impl Lookup<'_> {
    pub fn valid_until(&self) -> i64 {
        self.valid_until.load(Ordering::Relaxed)
    }
    pub fn incomplete(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }
    // When Cinemeta determines the query unambiguously, reuse that very
    // response to finish resolution while the one YouTube search runs.
    fn seed(&self, id: &Id<'_>, c: &Value) -> Option<Value> {
        let title = name(&c["name"])?;
        let cr = runtime(&c["runtime"])?;
        if let Some(episode) = id.episode {
            if !self.app.cfg.parallel_episodes || cr < 24 * 60 {
                return None;
            }
            let ep = cine_episode(c, id);
            let released = date(&ep["released"]).or_else(|| date(&ep["firstAired"]))?;
            let mut seed = json!({"title":title,"year":cinema_year(c),"isEpisode":true,"season":id.season,"episode":episode,"released":released});
            // This estimate chooses only the YouTube length category. Final
            // matching always uses the fully resolved episode and margins.
            durations(&mut seed, Some(cr), None, &[]);
            return Some(seed);
        }
        if !self.app.cfg.parallel_movies || self.key.is_empty() {
            return None;
        }
        let year = cinema_year(c)?;
        let ir = self.app.datasets.film(Some(id.id));
        let mut seed =
            json!({"title":title,"year":year,"released":date(&c["released"]),"isEpisode":false});
        durations(&mut seed, ir.or(Some(cr)), None, &[Some(cr)]);
        Some(seed)
    }
    pub async fn resolve(&self, id: &Id<'_>, settings: &Value, seed: Seed) -> Upstream<Value> {
        let title = if id.kind() == "anime" {
            self.anime(id, text(settings, "animeSource") == "kitsu")
                .await
        } else if id.source == "tmdb" && self.key.is_empty() {
            Value::Null
        } else {
            self.title(id, text(settings, "region"), seed).await
        };
        if title.is_null() && self.failed.load(Ordering::Relaxed) {
            Err("unavailable")
        } else {
            Ok(title)
        }
    }
    async fn fetch(&self, cache_id: &str, request: RequestBuilder) -> Arc<Value> {
        let result = self
            .app
            .store
            .get("metadata", cache_id, self.app.cfg.metadata, async {
                let (s, body) = if cache_id.starts_with("https://api.tvmaze.com/") {
                    self.app.auxiliary(0, request).await?
                } else if cache_id.starts_with("tvdb:") {
                    self.app.auxiliary(1, request).await?
                } else if cache_id.starts_with("tmdb:")
                    && self.secondary_tmdb.load(Ordering::Relaxed)
                {
                    self.app.auxiliary(2, request).await?
                } else {
                    self.app.request(request).await?
                };
                match s.as_u16() {
                    404 => Ok(Value::Null),
                    401 => Err("unauthorized"),
                    200..=299 if body["errors"].is_null() => Ok(body),
                    _ => Err("unavailable"),
                }
            })
            .await;
        match result {
            Ok((entry, _)) => {
                self.valid_until.fetch_min(entry.until, Ordering::Relaxed);
                if entry.stale.is_some() {
                    self.failed.store(true, Ordering::Relaxed);
                }
                entry.data
            }
            Err(e) => {
                self.failed.store(true, Ordering::Relaxed);
                if e == "unauthorized" && cache_id.starts_with("tvdb:") {
                    *self.app.tv_token.lock().await = None
                }
                Arc::default()
            }
        }
    }
    async fn get(&self, url: &str) -> Arc<Value> {
        self.fetch(url, self.app.client.get(self.app.endpoint(url)))
            .await
    }
    async fn tm(&self, path: &str) -> Arc<Value> {
        self.fetch(
            &format!("tmdb:{}:{path}", digest(self.key)),
            self.app.tm_request(self.key, path),
        )
        .await
    }
    async fn cine(&self, imdb: &str, kind: &str) -> Arc<Value> {
        if !imdb.strip_prefix("tt").is_some_and(|s| digits(s, 5, 10)) {
            return Arc::default();
        }
        self.get(&format!(
            "https://v3-cinemeta.strem.io/meta/{kind}/{imdb}.json"
        ))
        .await
    }
    async fn maze(&self, imdb: &str, season: u64, episode: u64) -> Option<u64> {
        let data = self
            .get(&format!("https://api.tvmaze.com/lookup/shows?imdb={imdb}"))
            .await;
        let id = data["id"].as_u64()?;
        let all = self
            .get(&format!("https://api.tvmaze.com/shows/{id}/episodes"))
            .await;
        let mut in_season = list(&all).iter().filter(|v| v["season"] == season);
        if !varies(in_season.clone()) {
            return None;
        }
        runtime(&in_season.find(|v| v["number"] == episode)?["runtime"])
    }
    async fn tm_parts(&self, id: &Id<'_>, cine: &Value) -> (Arc<Value>, Arc<Value>) {
        if self.key.is_empty() {
            return Default::default();
        }
        let show = id.episode.is_some();
        let number = if id.source == "tmdb" {
            id.id.to_string()
        } else if let Some(tm) = number(&cine["moviedb_id"]) {
            tm.to_string()
        } else {
            let found = self
                .tm(&format!("find/{}?external_source=imdb_id", id.id))
                .await;
            let Some(tm) =
                found[if show { "tv_results" } else { "movie_results" }][0]["id"].as_u64()
            else {
                return Default::default();
            };
            tm.to_string()
        };
        let resource = if show { "tv" } else { "movie" };
        let path = format!(
            "{resource}/{number}?append_to_response=alternative_titles,external_ids,credits"
        );
        tokio::join!(self.tm(&path), async {
            if show {
                self.tm(&format!("tv/{number}/season/{}", id.season)).await
            } else {
                Arc::default()
            }
        })
    }
    async fn tvdb(&self, path: &str) -> Arc<Value> {
        let base = "https://api4.thetvdb.com/v4";
        let cfg = &self.app.cfg;
        let token = {
            let mut session = self.app.tv_token.lock().await;
            if session
                .as_ref()
                .is_none_or(|(t, _)| t.elapsed() > Duration::from_secs(25 * 86400))
            {
                let mut payload = json!({"apikey":cfg.tvdb});
                if !cfg.pin.is_empty() {
                    payload["pin"] = json!(cfg.pin)
                }
                let req = self
                    .app
                    .client
                    .post(self.app.endpoint(&format!("{base}/login")))
                    .json(&payload);
                let Ok((_, body)) = self.app.auxiliary(1, req).await else {
                    return Arc::default();
                };
                let Some(t) = name(&body["data"]["token"]) else {
                    return Arc::default();
                };
                *session = Some((Instant::now(), t.into()))
            }
            session.as_ref().unwrap().1.clone()
        };
        let req = self
            .app
            .client
            .get(self.app.endpoint(&format!("{base}/{path}")))
            .bearer_auth(token);
        self.fetch(&format!("tvdb:{path}"), req).await
    }
    async fn tv_parts(&self, id: &Id<'_>, cine: &Value, ep: &Value) -> (Value, bool) {
        if self.app.cfg.tvdb.is_empty() || id.episode.is_none() || id.source != "imdb" {
            return Default::default();
        }
        let eid = number(&ep["tvdb_id"]);
        if let Some(show) = number(&cine["tvdb_id"]) {
            let data = self
                .tvdb(&format!(
                    "series/{show}/episodes/default?page=0&season={}",
                    id.season
                ))
                .await;
            let eps = list(&data["data"]["episodes"]);
            let found = eid
                .and_then(|e| eps.iter().find(|v| number(&v["id"]) == Some(e)))
                .or_else(|| {
                    eps.iter().find(|v| {
                        v["seasonNumber"] == id.season && number(&v["number"]) == id.episode
                    })
                });
            if let Some(v) = found {
                return (v.clone(), varies(eps.iter()));
            }
        }
        if let Some(e) = eid {
            return (
                self.tvdb(&format!("episodes/{e}")).await["data"].clone(),
                false,
            );
        }
        Default::default()
    }
    async fn title(&self, id: &Id<'_>, region: &str, seed: Seed) -> Value {
        let is_ep = id.episode.is_some();
        let by_imdb = id.source == "imdb";
        // Start TVmaze immediately. TMDB and TVDB depend on Cinemeta, but
        // neither waits for TVmaze's two network round trips.
        let (cine, tm, season, tv, exact_tv, maze) = if by_imdb {
            let (parts, maze) = tokio::join!(
                async {
                    let data = self.cine(id.id, id.kind()).await;
                    let cine = &data["meta"];
                    self.secondary_tmdb.store(
                        name(&cine["name"]).is_some() && runtime(&cine["runtime"]).is_some(),
                        Ordering::Relaxed,
                    );
                    if let Some(value) = self.seed(id, cine) {
                        let _ = seed.send(value);
                    } else {
                        drop(seed);
                    }
                    let ((tm, season), (tv, exact)) = tokio::join!(
                        self.tm_parts(id, cine),
                        self.tv_parts(id, cine, cine_episode(cine, id))
                    );
                    (data, tm, season, tv, exact)
                },
                async {
                    match id.episode {
                        Some(e) => self.maze(id.id, id.season, e).await,
                        None => None,
                    }
                }
            );
            (parts.0, parts.1, parts.2, parts.3, parts.4, maze)
        } else {
            let (tm, season) = self.tm_parts(id, &Value::Null).await;
            let imdb = text(&tm["external_ids"], "imdb_id");
            let mut cine = Arc::default();
            let mut maze = None;
            if imdb.strip_prefix("tt").is_some_and(|s| digits(s, 5, 10)) {
                if let Some(e) = id.episode {
                    maze = self.maze(imdb, id.season, e).await
                } else {
                    cine = self.cine(imdb, "movie").await
                }
            }
            (cine, tm, season, Value::Null, false, maze)
        };
        let c = &cine["meta"];
        let ct = name(&c["name"]);
        let tt = name(&tm[if is_ep { "name" } else { "title" }]);
        let Some(title) = (if by_imdb { ct.or(tt) } else { tt }) else {
            return Value::Null;
        };
        let imdb = if by_imdb {
            Some(id.id)
        } else {
            name(&tm["external_ids"]["imdb_id"])
        };
        let mut names = vec![];
        if let Some(n) = tt {
            names.push(n)
        }
        if let Some(n) = name(
            &tm[if is_ep {
                "original_name"
            } else {
                "original_title"
            }],
        ) {
            names.push(n)
        }
        let alts = list(&tm["alternative_titles"][if is_ep { "results" } else { "titles" }]);
        let mut seen = HashSet::new();
        for r in [region, "US", "GB"].into_iter().filter(|r| !r.is_empty()) {
            for n in alts
                .iter()
                .filter(|v| v["iso_3166_1"] == r)
                .filter_map(|v| name(&v["title"]))
            {
                if seen.len() < 8 && seen.insert(n) {
                    names.push(n)
                }
            }
        }
        let cc = list(&c["cast"])
            .iter()
            .chain(list(&c["director"]))
            .filter_map(name);
        let credits = &tm["credits"];
        let tc = list(&credits["cast"])
            .iter()
            .take(8)
            .chain(
                list(&credits["crew"])
                    .iter()
                    .filter(|v| v["job"] == "Director"),
            )
            .filter_map(|v| name(&v["name"]));
        let mut people = vec![];
        let mut add = |n| {
            if !people.contains(&n) {
                people.push(n)
            }
        };
        if by_imdb {
            cc.for_each(&mut add);
            tc.for_each(add)
        } else {
            tc.for_each(&mut add);
            cc.for_each(add)
        }
        let cy = cinema_year(c);
        let ty = year(
            &tm[if is_ep {
                "first_air_date"
            } else {
                "release_date"
            }],
        );
        let mut result = json!({"isEpisode":is_ep,"title":title,"year":if by_imdb{cy.or(ty)}else{ty},
            "imdbId":imdb,"aliases":aliases(title,names),"people":people});
        if let Some(e) = id.episode {
            let ce = cine_episode(c, id);
            let eps = list(&season["episodes"]);
            let te = eps
                .iter()
                .find(|v| v["episode_number"] == e)
                .unwrap_or(&Value::Null);
            let tr = if varies(eps.iter()) {
                runtime(&te["runtime"])
            } else {
                None
            };
            let vr = runtime(&tv["runtime"]);
            let exact = vr.filter(|_| exact_tv).or(tr).or(maze);
            let typical = runtime(&c["runtime"])
                .or(vr)
                .or_else(|| runtime(&tm["episode_run_time"][0]));
            let videos = list(&c["videos"]);
            let seasons = list(&tm["seasons"]);
            let count = videos
                .iter()
                .filter_map(|v| number(&v["season"]))
                .filter(|n| *n > 0)
                .collect::<HashSet<_>>()
                .len();
            let count = if count > 0 {
                count
            } else {
                seasons
                    .iter()
                    .filter(|v| number(&v["season_number"]).unwrap_or_default() > 0)
                    .count()
            };
            let earlier = |n: &u64| *n >= 1 && *n < id.season;
            let absolute = if id.season < 1 || (ct.is_none() && by_imdb && seasons.is_empty()) {
                None
            } else if ct.is_some() {
                Some(
                    e + videos
                        .iter()
                        .filter_map(|v| number(&v["season"]))
                        .filter(earlier)
                        .count() as u64,
                )
            } else {
                Some(
                    seasons
                        .iter()
                        .filter(|v| number(&v["season_number"]).is_some_and(|n| earlier(&n)))
                        .filter_map(|v| number(&v["episode_count"]))
                        .fold(e, u64::saturating_add),
                )
            };
            result["season"] = json!(id.season);
            result["episode"] = json!(e);
            result["absoluteEpisode"] = json!(absolute);
            result["episodeTitle"] =
                json!(first([&ce["name"], &ce["title"], &te["name"], &tv["name"]]));
            result["seasonCount"] = json!((count > 0).then_some(count));
            result["released"] = json!(
                [
                    &ce["released"],
                    &ce["firstAired"],
                    &tv["aired"],
                    &te["air_date"]
                ]
                .into_iter()
                .find_map(date)
            );
            result["sources"] = sources(&[
                ("cinemeta", ct.is_some()),
                ("tvdb", !tv.is_null()),
                ("tmdb", tt.is_some() || !te.is_null()),
                ("tvmaze", maze.is_some()),
            ]);
            durations(&mut result, exact, typical, &[vr.filter(|_| exact_tv), tr]);
        } else {
            let cr = runtime(&c["runtime"]);
            let tr = runtime(&tm["runtime"]);
            let ir = self.app.datasets.film(imdb);
            let cd = date(&c["released"]);
            let td = date(&tm["release_date"]);
            result["released"] = json!(if by_imdb { cd.or(td) } else { td.or(cd) });
            result["sources"] = if by_imdb {
                sources(&[
                    ("imdb", ir.is_some()),
                    ("cinemeta", ct.is_some()),
                    ("tmdb", tt.is_some()),
                ])
            } else {
                sources(&[
                    ("tmdb", true),
                    ("imdb", ir.is_some()),
                    ("cinemeta", ct.is_some()),
                ])
            };
            durations(
                &mut result,
                ir.or(if by_imdb { cr.or(tr) } else { tr.or(cr) }),
                None,
                &[cr, tr],
            );
        }
        result
    }
    async fn anime(&self, id: &Id<'_>, kitsu_only: bool) -> Value {
        let db = self.app.datasets.anime(id.source, id.id);
        let lookup = |key: &str| {
            if id.source == key {
                id.id.parse().ok()
            } else {
                number(&db["ids"][key])
            }
        };
        let kitsu = lookup("kitsu");
        let (info, eps) = if let Some(k) = kitsu {
            let url = format!("https://kitsu.io/api/edge/anime/{k}");
            tokio::join!(self.get(&url), async {
                if let Some(e) = id.episode {
                    self.get(&format!("{url}/episodes?filter%5Bnumber%5D={e}"))
                        .await
                } else {
                    Arc::default()
                }
            })
        } else {
            Default::default()
        };
        let attrs = &info["data"]["attributes"];
        let t = &attrs["titles"];
        let en = name(&t["en"]);
        let mut names: Vec<_> = [
            &attrs["canonicalTitle"],
            &t["en"],
            &t["en_us"],
            &t["en_jp"],
            &t["ja_jp"],
        ]
        .into_iter()
        .chain(list(&attrs["abbreviatedTitles"]))
        .filter_map(name)
        .collect();
        let kt = en.or_else(|| names.first().copied());
        let anilist = lookup("anilist");
        let mal = lookup("mal");
        let al = if !kitsu_only && en.is_none() && (anilist.is_some() || mal.is_some()) {
            let variables = if let Some(n) = anilist {
                json!({"id":n})
            } else {
                json!({"idMal":mal})
            };
            let req = self.app.client.post(self.app.endpoint("https://graphql.anilist.co")).json(&json!({
                "query":"query ($id:Int,$idMal:Int){ Media(id:$id,idMal:$idMal,type:ANIME){duration title{english romaji native} synonyms startDate{year month day}}}",
                "variables":variables}));
            self.fetch(&format!("anilist:{variables}"), req).await
        } else {
            Arc::default()
        };
        let media = &al["data"]["Media"];
        let at = &media["title"];
        let alt = first([&at["english"], &at["romaji"], &at["native"]]);
        let Some(chosen) = (if kitsu_only {
            kt
        } else {
            en.or(name(&at["english"]))
                .or(name(&db["title"]))
                .or(kt)
                .or(alt)
        }) else {
            return Value::Null;
        };
        let title = if kitsu_only {
            chosen
        } else {
            names.extend(
                [&at["english"], &at["romaji"], &at["native"], &db["title"]]
                    .into_iter()
                    .chain(list(&media["synonyms"]))
                    .chain(list(&db["names"]))
                    .filter_map(name)
                    .filter(|s| word_count(s).1 >= 4),
            );
            names.push(chosen);
            chosen
                .split_once(':')
                .map(|v| v.0.trim())
                .filter(|s| word_count(s).1 >= 4)
                .unwrap_or(chosen)
        };
        let start = &media["startDate"];
        let anime_year = year(&attrs["startDate"])
            .or_else(|| number(&start["year"]))
            .or_else(|| {
                if kitsu_only {
                    None
                } else {
                    number(&db["year"])
                }
            });
        let typical = runtime(&attrs["episodeLength"])
            .or_else(|| runtime(&media["duration"]))
            .or_else(|| {
                if kitsu_only {
                    None
                } else {
                    number(&db["seconds"])
                }
            });
        let mut result = json!({"isEpisode":id.episode.is_some(),"title":title,"year":anime_year,"aliases":aliases(title,names),
            "imdbId":null,"people":[],"sources":sources(&[("kitsu",kt.is_some()),("anilist",alt.is_some()),("anime database",!kitsu_only&&!db.is_null())])});
        if let Some(e) = id.episode {
            let ep = list(&eps["data"])
                .iter()
                .map(|v| &v["attributes"])
                .find(|v| number(&v["number"]) == Some(e))
                .unwrap_or(&Value::Null);
            result["season"] = json!(1);
            result["episode"] = json!(e);
            result["absoluteEpisode"] = json!(e);
            result["seasonCount"] = json!(1);
            result["episodeTitle"] = json!(name(&ep["canonicalTitle"]));
            result["released"] = json!(date(&ep["airdate"]));
            durations(&mut result, runtime(&ep["length"]), typical, &[]);
        } else {
            result["released"] =
                json!(
                    date(&attrs["startDate"])
                        .map(String::from)
                        .or_else(|| Some(format!(
                            "{:04}-{:02}-{:02}",
                            number(&start["year"])?,
                            number(&start["month"])?,
                            number(&start["day"])?
                        )))
                );
            durations(&mut result, typical, None, &[]);
        }
        result
    }
}
fn cine_episode<'a>(c: &'a Value, id: &Id<'_>) -> &'a Value {
    list(&c["videos"])
        .iter()
        .find(|v| {
            number(&v["season"]) == Some(id.season)
                && number(v.get("episode").unwrap_or(&v["number"])) == id.episode
        })
        .unwrap_or(&Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ids() {
        for id in [
            "tt1234",
            "tt123456:1",
            "tmdb:-1",
            "mal:2:1:3:4",
            "tt123456:1:2/abc",
        ] {
            assert!(Id::parse(id).is_none())
        }
        assert_eq!(Id::parse("mal:2:3:5").unwrap().season, 1);
        assert_eq!(Id::parse("tt123456:2:3").unwrap().episode, Some(3));
        assert_eq!(Id::parse("tmdb:123").unwrap().kind(), "movie");
    }
    #[test]
    fn runtimes_and_aliases() {
        assert_eq!(runtime(&json!("1h 34m")), Some(5640));
        assert_eq!(runtime(&json!(21.5)), Some(1290));
        assert_eq!(runtime(&json!("unknown")), None);
        assert!(
            aliases("The Evening Show with John Smith", vec![])
                .contains(&"The Evening Show".to_string())
        );
        assert!(aliases("The Office", vec![]).is_empty());
    }
}
