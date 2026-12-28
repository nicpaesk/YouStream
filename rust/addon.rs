//! Stremio resource pipeline. A hot response is already serialized. Concurrent
//! clients share one load, even if a player asks for the same episode in a burst.
use crate::{
    ApiError, ApiResult, App,
    cache::{DAY, Entry, Timed, Upstream},
    db::{digest, now},
    http::{list, text, valid_id},
    metadata::Id,
    profiles::parse_link,
};
use axum::{
    body::Bytes,
    extract::{OriginalUri, State},
    http::header,
    response::{IntoResponse, Response},
};
use chrono::{Datelike, Utc};
use percent_encoding::percent_decode_str;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

const NOT_FOUND: ApiError = ApiError(404, "Not found");
const BAD: ApiError = ApiError(400, "Invalid or corrupted addon configuration.");

#[derive(Clone)]
pub struct Answer {
    body: Bytes,
    age: u64,
    until: i64,
    disk: bool,
    refresh: bool,
}
impl Timed for Answer {
    fn until(&self) -> i64 {
        self.until
    }
}
impl Answer {
    pub fn size(&self) -> u32 {
        self.body.len() as u32 + 192
    }
    fn new(body: Value, age: u64, ttl: u64) -> Self {
        Self {
            body: Bytes::from(body.to_string()),
            age,
            disk: false,
            refresh: false,
            until: now() + age.min(ttl).min(300) as i64 * 1000,
        }
    }
    fn resource(field: &str, value: Value, age: u64, ttl: u64) -> Self {
        Self::new(json!({(field):value,"cacheMaxAge":age}), age, ttl)
    }
    fn empty(field: &str, age: u64) -> Self {
        Self::resource(field, json!([]), age, 0)
    }
    fn render(&self, hit: bool) -> Response {
        (
            [
                (
                    header::CONTENT_TYPE,
                    "application/json; charset=utf-8".to_string(),
                ),
                (
                    header::CACHE_CONTROL,
                    format!("private, max-age={}", self.age),
                ),
                (
                    header::HeaderName::from_static("x-youstream-cache"),
                    if self.refresh {
                        "stale"
                    } else if hit {
                        "hit"
                    } else if self.disk {
                        "disk"
                    } else {
                        "miss"
                    }
                    .into(),
                ),
            ],
            self.body.clone(),
        )
            .into_response()
    }
}
pub fn decode(segment: &str) -> ApiResult<String> {
    percent_decode_str(segment)
        .decode_utf8()
        .map(|s| s.into_owned())
        .map_err(|_| BAD)
}
fn video_id(id: &str) -> Option<&str> {
    id.strip_prefix("yt_id:")
        .or_else(|| id.strip_prefix("youstream:"))?
        .rsplit(':')
        .next()
        .filter(|v| valid_id(v))
}
fn searchable(q: &str) -> bool {
    q.chars().count() >= 3 || q.chars().any(|c| matches!(c,'\u{3040}'..='\u{30ff}'|'\u{3400}'..='\u{9fff}'|'\u{ac00}'..='\u{d7a3}'|'\u{20000}'..='\u{2ffff}'))
}
fn recent(title: &Value, days: u64) -> bool {
    if let Ok(d) = chrono::NaiveDate::parse_from_str(text(title, "released"), "%Y-%m-%d") {
        return (Utc::now().naive_utc() - d.and_hms_opt(0, 0, 0).unwrap()).num_seconds()
            < (days * DAY) as i64;
    }
    title["releaseYear"]
        .as_i64()
        .or_else(|| title["year"].as_i64())
        .unwrap_or_default()
        >= Utc::now().year() as i64
}
fn remaining(until: i64) -> u64 {
    (until - now()).max(0) as u64 / 1000
}

impl App {
    fn start_refresh(&self, key: &str) -> bool {
        let mut jobs = self.refreshes.lock();
        jobs.len() < 16 && jobs.insert(key.to_owned())
    }
    pub async fn config(&self, segment: &str) -> ApiResult<Arc<Value>> {
        let key = format!(
            "{}:{}",
            self.revision.load(Ordering::Acquire),
            digest(segment)
        );
        self.configs
            .try_get_with(key, async {
                let raw = if let Some((id, tok)) = parse_link(segment) {
                    self.resolve_link(id, tok).await?.ok_or(NOT_FOUND)?
                } else {
                    if !self.cfg.registration {
                        return Err(NOT_FOUND);
                    }
                    let json = decode(segment)?;
                    let raw: Value = serde_json::from_str(&json).map_err(|_| BAD)?;
                    if !raw.is_object() {
                        return Err(BAD);
                    }
                    raw
                };
                let mut config = self.normalize(raw).await?;
                config["responseKey"] = json!(digest(format!(
                    "{}:{}:{}",
                    digest(segment),
                    self.policy,
                    config["settings"]
                )));
                Ok(Arc::new(config))
            })
            .await
            .map_err(|e| *e)
    }
    async fn render_streams(
        &self,
        result: &Value,
        title: &Value,
        settings: &Value,
    ) -> ApiResult<Value> {
        if list(&result["matches"]).is_empty() {
            return Ok(json!([]));
        }
        let counts = self
            .subscribers(text(settings, "youtubeKey"), &result["channels"])
            .await;
        Ok(crate::streams::render(
            &result["matches"],
            title,
            settings,
            &counts,
        ))
    }
    async fn search_title(
        &self,
        settings: &Value,
        title: &Value,
        plan: &Value,
    ) -> (u64, Upstream<(Entry, bool)>) {
        let key = text(settings, "youtubeKey");
        let params = json!({"type":"video","q":plan["query"],"regionCode":settings["region"],
            "relevanceLanguage":settings["audioLanguage"],"videoDuration":plan["duration"],
            "videoEmbeddable":if settings["embeddableOnly"]==true{"true"}else{""}});
        let ttl = if recent(title, self.cfg.recent_days) {
            self.cfg.recent.min(self.cfg.search)
        } else {
            self.cfg.search
        };
        let cache_id = format!("{}:{ttl}:{params}", digest(key));
        let result = self
            .store
            .get(
                "search",
                &cache_id,
                ttl,
                self.page(key, "search", params, false),
            )
            .await;
        (ttl, result)
    }
    async fn find(&self, raw: &str, settings: &Value, explain: bool) -> ApiResult<Answer> {
        let miss = |status: &str| {
            let failed = status.ends_with("failed");
            if explain {
                let mut out = json!({"id":raw,"status":status});
                if failed {
                    out["error"] = json!({"kind":"unavailable","message":"Metadata lookup failed"})
                }
                Answer::new(out, 0, 0)
            } else {
                Answer::empty("streams", if failed { 60 } else { self.cfg.empty_age })
            }
        };
        let Some(id) = Id::parse(raw) else {
            return Ok(miss("unsupported id"));
        };
        let enabled = if id.kind() == "anime" {
            settings["anime"] == true
        } else {
            list(&settings["types"]).iter().any(|v| v == id.kind())
        };
        if !enabled {
            return Ok(miss("type switched off"));
        }
        let lookup = self.lookup(settings);
        let (sender, seed) = tokio::sync::oneshot::channel();
        let (resolved, early) = tokio::join!(lookup.resolve(&id, settings, sender), async {
            let seed = seed.await.ok()?;
            if seed["isEpisode"] == true {
                let template = text(settings, "episodeQuery");
                if ["{absolute}", "{episodeTitle}", "{year}"]
                    .iter()
                    .any(|k| template.contains(k))
                {
                    return None;
                }
            }
            if recent(&seed, self.cfg.recent_days) {
                return None;
            }
            let plan = crate::matching::plan(&seed, settings);
            if plan["duration"] != "long" {
                return None;
            }
            Some(self.search_title(settings, &seed, &plan).await)
        });
        let Ok(title) = resolved else {
            return Ok(miss("title lookup failed"));
        };
        if title.is_null() {
            return Ok(miss("unknown title"));
        }
        let mut plan = crate::matching::plan(&title, settings);
        let (ttl, result) = match early {
            Some(result) => {
                // Keep the actual YouTube filter visible in explain, even if a
                // conflicting alternate cut widened the final acceptance window.
                plan["length"]["youtubeLengthFilter"] = json!("long");
                result
            }
            None => self.search_title(settings, &title, &plan).await,
        };
        let mut out = if explain {
            json!({"id":raw,"status":"ok","title":title,"length":plan["length"],"query":plan["query"]})
        } else {
            Value::Null
        };
        let (entry, hit) = match result {
            Ok(data) => data,
            Err(kind) => {
                if !explain {
                    return Ok(miss("search failed"));
                }
                out["status"] = json!("search failed");
                out["error"] =
                    json!({"kind":kind,"message":format!("YouTube search failed ({kind})")});
                return Ok(Answer::new(out, 0, 0));
            }
        };
        let eval = crate::matching::evaluate(
            &title,
            settings,
            &plan["window"],
            list(&entry.data["videos"]),
            explain,
            |v| self.cfg.blocked(v),
        );
        if explain {
            out["cached"] = json!(hit);
            out["matches"] = eval["matches"].clone();
            out["rejected"] = eval["rejected"].clone();
            if let Some(kind) = entry.stale {
                out["stale"] = json!(kind)
            }
            return Ok(Answer::new(out, 0, 0));
        }
        let streams = self.render_streams(&eval, &title, settings).await?;
        let age = if lookup.incomplete() || entry.stale.is_some() {
            60.min(self.cfg.max_age)
        } else if !list(&streams).is_empty() {
            self.cfg.max_age
        } else {
            self.cfg.empty_age.min(ttl)
        };
        let mut answer = Answer::resource("streams", streams, age, 0);
        let limit = settings["streamCacheSeconds"].as_u64().unwrap_or(300);
        let ttl = age.min(limit).min(self.cfg.metadata);
        if entry.stale.is_none() && !lookup.incomplete() {
            answer.until = entry
                .until
                .min(lookup.valid_until())
                .min(now() + ttl as i64 * 1000);
        }
        Ok(answer)
    }
    // Only called after resolving a valid profile or permitted inline config.
    // The persistent key binds that link to its normalized settings and host policy.
    async fn stored_stream(&self, config: &Value, id: &str, refresh: bool) -> ApiResult<Answer> {
        let settings = &config["settings"];
        if self.cfg.disk == 0 || settings["streamCacheSeconds"] == 0 || self.cfg.max_age == 0 {
            return self.find(id, settings, false).await;
        }
        let key = format!(
            "{}:{}:{}:{}",
            text(config, "responseKey"),
            id,
            self.datasets.ready(true),
            self.datasets.ready(false)
        );
        let generation = self.store.generation.load(Ordering::Acquire);
        // A zero empty-list lifetime leaves no tombstone to replace an old
        // positive response. Wait for fresh results under that policy.
        let swr = if settings["staleRefresh"] == false || self.cfg.empty_age == 0 {
            0
        } else {
            // A response cannot extend any provider data past its 30-day limit.
            self.cfg
                .swr
                .min((30 * DAY).saturating_sub(self.cfg.search.max(self.cfg.metadata)))
        };
        if !refresh && let Some((entry, expires)) = self.store.response(&key).await {
            let time = now();
            let stale = entry.until <= time;
            if entry.until > time || (swr > 0 && expires > time) {
                let mut body = entry.data.as_ref().clone();
                if stale {
                    body["cacheMaxAge"] = json!(0);
                }
                return Ok(Answer {
                    age: body["cacheMaxAge"].as_u64().unwrap_or(0),
                    body: Bytes::from(body.to_string()),
                    until: if stale {
                        expires.min(time + 3000)
                    } else {
                        entry.until
                    },
                    disk: true,
                    refresh: stale,
                });
            }
        }
        let reply = self.find(id, settings, false).await?;
        if reply.until > now()
            && generation == self.store.generation.load(Ordering::Acquire)
            && let Ok(data) = serde_json::from_slice::<Value>(&reply.body)
        {
            let grace = if list(&data["streams"]).is_empty() {
                0
            } else {
                swr
            };
            self.store
                .save_response(generation, &key, data, reply.until, grace);
        }
        Ok(reply)
    }
    async fn item(
        &self,
        video: &str,
        settings: &Value,
        meta: Option<(&str, &str)>,
    ) -> ApiResult<Answer> {
        let key = text(settings, "youtubeKey");
        let video_key = format!("{}:{video}", digest(key));
        let lookup = self.store.get("video", &video_key, self.cfg.search, async {
            let items = self.videos(key, &[video], true).await?;
            Ok(items[0].clone())
        });
        let (result, dislikes) = tokio::join!(lookup, async {
            if meta.is_some() {
                self.dislikes(video).await
            } else {
                Value::Null
            }
        });
        let entry = match result {
            Ok((e, _)) => e,
            Err(_) if meta.is_some() => return Err(ApiError(502, "YouTube could not be reached.")),
            Err(_) => return Ok(Answer::empty("streams", 60)),
        };
        let item = entry.data.as_ref();
        if item.is_null() || self.cfg.blocked(item) {
            if meta.is_some() {
                return Err(NOT_FOUND);
            }
            return Ok(Answer::empty("streams", self.cfg.empty_age));
        }
        let ttl = remaining(entry.until);
        if let Some((id, typ)) = meta {
            let value = crate::items::meta(item, typ, id, Some(&dislikes));
            return Ok(Answer::resource(
                "meta",
                value,
                if item["live"] == "live" { 120 } else { 21600 },
                ttl,
            ));
        }
        let matches = json!([{"video":item}]);
        let eval =
            json!({"matches":matches,"channels":crate::native::channels(&matches,&Value::Null)});
        let streams = self.render_streams(&eval, &Value::Null, settings).await?;
        let mut response = Answer::resource("streams", streams, self.cfg.max_age, ttl);
        response.until = response
            .until
            .min(now() + settings["streamCacheSeconds"].as_i64().unwrap_or(300) * 1000);
        Ok(response)
    }
    async fn catalog(
        &self,
        typ: &str,
        id: &str,
        extra: &str,
        settings: &Value,
    ) -> ApiResult<Answer> {
        let args: HashMap<_, _> = url::form_urlencoded::parse(extra.as_bytes()).collect();
        let skip = args
            .get("skip")
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or_default();
        if skip >= 250 || !typ.eq_ignore_ascii_case("youtube") {
            return Ok(Answer::empty("metas", 0));
        }
        let settle = settings["searchSettleMs"]
            .as_u64()
            .unwrap_or(self.cfg.settle);
        let plan = crate::config::run(
            "catalogPlan",
            &json!({"settings":settings,"id":id,"search":args.get("search")}),
        )?;
        if plan.is_null() {
            return Ok(Answer::empty("metas", 0));
        }
        let refresh = plan["refresh"].as_u64().unwrap_or(120).min(30 * DAY);
        let interactive = id == "search";
        let key = text(settings, "youtubeKey");
        let user = digest(key);
        let mut params = plan["params"].clone();
        let path = text(&plan, "endpoint");
        let age = if interactive { 60 } else { refresh.min(3600) };
        let mut before = 0;
        let mut seen = HashSet::new();
        let mut ttl = refresh;
        let generation = self.store.generation.load(Ordering::Acquire);
        for index in 0..5 {
            let page_id = format!("{user}:{path}:{refresh}:{params}");
            if interactive && index == 0 && skip == 0 {
                let q = text(&params, "q");
                if !searchable(q) {
                    self.typing.insert(user.clone(), q.into());
                    return Ok(Answer::empty("metas", 0));
                }
                if settle > 0 && self.store.peek("browse", &page_id).await.is_none() {
                    self.typing.insert(user.clone(), q.into());
                    tokio::time::sleep(Duration::from_millis(settle)).await;
                    if self.typing.get(&user).as_deref() != Some(q) {
                        return Ok(Answer::empty("metas", 0));
                    }
                }
            }
            let Ok((entry, _)) = self
                .store
                .get(
                    "browse",
                    &page_id,
                    refresh,
                    self.page(key, path, params.clone(), true),
                )
                .await
            else {
                return Ok(Answer::empty("metas", 60));
            };
            ttl = ttl.min(remaining(entry.until));
            let videos: Vec<_> = list(&entry.data["videos"])
                .iter()
                .filter(|v| !self.cfg.blocked(v))
                .collect();
            for v in &videos {
                let video_id = format!("{user}:{}", text(v, "id"));
                let life = if v["live"] == "live" {
                    120
                } else {
                    self.cfg.search
                };
                self.store
                    .remember(
                        generation,
                        "video",
                        &video_id,
                        v,
                        life.min(remaining(entry.until)),
                    )
                    .await;
            }
            let items: Vec<_> = videos
                .into_iter()
                .filter_map(|v| crate::items::preview(v, &plan, settings, typ))
                .filter(|v| seen.insert(text(v, "id").to_owned()))
                .collect();
            if skip < before + items.len() {
                return Ok(Answer::resource(
                    "metas",
                    json!(&items[skip - before..]),
                    age,
                    ttl,
                ));
            }
            before += items.len();
            if text(&entry.data, "next").is_empty() {
                break;
            }
            params["pageToken"] = entry.data["next"].clone();
        }
        Ok(Answer::resource("metas", json!([]), age, ttl))
    }
    async fn resource(&self, path: &str, refresh: bool) -> ApiResult<Answer> {
        let mut segments = path.trim_start_matches('/').split('/');
        let segment = segments.next().ok_or(NOT_FOUND)?;
        let kind = segments.next().ok_or(NOT_FOUND)?;
        let config = self.config(segment).await?;
        let settings = &config["settings"];
        if kind == "manifest.json" && segments.next().is_none() {
            return Ok(Answer::new(config["manifest"].clone(), 60, 60));
        }
        let typ = decode(segments.next().ok_or(NOT_FOUND)?)?;
        let name = segments.next().ok_or(NOT_FOUND)?;
        let (name, extra) = if let Some(extra) = segments.next() {
            if segments.next().is_some() {
                return Err(NOT_FOUND);
            }
            (name, extra.strip_suffix(".json").ok_or(NOT_FOUND)?)
        } else {
            (name.strip_suffix(".json").ok_or(NOT_FOUND)?, "")
        };
        let id = decode(name)?;
        if text(settings, "youtubeKey").is_empty() {
            return match kind {
                "stream" => Ok(Answer::empty("streams", 0)),
                "catalog" => Ok(Answer::empty("metas", 0)),
                _ => Err(BAD),
            };
        }
        match kind {
            "stream" => match video_id(&id) {
                Some(v) => self.item(v, settings, None).await,
                None => self.stored_stream(&config, &id, refresh).await,
            },
            "explain" => self.find(&id, settings, true).await,
            "meta" if typ.eq_ignore_ascii_case("youtube") => {
                self.item(video_id(&id).ok_or(NOT_FOUND)?, settings, Some((&id, &typ)))
                    .await
            }
            "catalog" => self.catalog(&typ, &id, extra, settings).await,
            _ => Err(NOT_FOUND),
        }
    }
}
pub async fn handle(
    State(app): State<Arc<App>>,
    OriginalUri(uri): OriginalUri,
) -> ApiResult<Response> {
    let path = uri.path();
    if path.len() > 128 * 1024 {
        return Err(BAD);
    }
    let revision = app.revision.load(Ordering::Acquire);
    let key = format!("{}:{}", revision, digest(path));
    let mut hot = true;
    let reply = app
        .answers
        .try_get_with(key.clone(), async {
            hot = false;
            app.resource(path, false).await
        })
        .await
        .map_err(|e| *e)?;
    if !hot && reply.refresh && app.start_refresh(&key) {
        let path = path.to_owned();
        tokio::spawn(async move {
            if let Ok(fresh) = app.resource(&path, true).await
                && fresh.until > now()
                && revision == app.revision.load(Ordering::Acquire)
            {
                app.answers.insert(key.clone(), fresh).await;
            }
            app.refreshes.lock().remove(&key);
        });
    }
    Ok(reply.render(hot))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_ids_and_search() {
        assert_eq!(video_id("yt_id:channel:abcdefghijk"), Some("abcdefghijk"));
        assert_eq!(video_id("youstream:abcdefghijk"), Some("abcdefghijk"));
        assert!(video_id("yt_id:../../").is_none());
        assert!(searchable("猫") && !searchable("ab"));
    }
}
