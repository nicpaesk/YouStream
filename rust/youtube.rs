use crate::{
    App,
    cache::{DAY, Upstream},
    db::digest,
    http::{list, number, text, valid_id},
    settings::clean_key,
};
use chrono::{Timelike, Utc};
use serde_json::{Value, json};
use std::{sync::atomic::Ordering, time::Duration};

const YOUTUBE: &str = "https://www.googleapis.com/youtube/v3";
const PARTS: &str = "snippet,contentDetails,statistics,status,liveStreamingDetails,player";
const FIELDS: &str = "items(id,snippet(title,description,channelTitle,channelId,publishedAt,defaultAudioLanguage,defaultLanguage,liveBroadcastContent,categoryId,tags,thumbnails(maxres,high,medium)),contentDetails(duration,definition,licensedContent,contentRating,regionRestriction),statistics(viewCount,likeCount),liveStreamingDetails(actualStartTime,actualEndTime,scheduledStartTime,concurrentViewers),player(embedWidth,embedHeight),status(embeddable)),nextPageToken";

fn classify(status: u16, error: &Value) -> &'static str {
    for reason in list(&error["errors"]).iter().chain(list(&error["details"])) {
        match text(reason, "reason") {
            "quotaExceeded" | "dailyLimitExceeded" => return "quota",
            "rateLimitExceeded" | "userRateLimitExceeded" | "RATE_LIMIT_EXCEEDED" => return "rate",
            "accessNotConfigured" | "SERVICE_DISABLED" => return "disabled",
            "ipRefererBlocked"
            | "API_KEY_HTTP_REFERRER_BLOCKED"
            | "API_KEY_IP_ADDRESS_BLOCKED"
            | "API_KEY_SERVICE_BLOCKED" => return "restricted",
            "keyInvalid" | "keyExpired" | "API_KEY_INVALID" | "forbidden" => return "invalid",
            _ => (),
        }
    }
    match status {
        429 => "rate",
        500.. => "unavailable",
        _ => "error",
    }
}

impl App {
    async fn yt(&self, key: &str, path: &str, params: Value, check: bool) -> Upstream<Value> {
        let generation = self.store.generation.load(Ordering::Acquire);
        let user = digest(key);
        if !check && let Some(entry) = self.store.peek("cooldown", &user).await {
            return Err(if entry.data.as_str() == Some("rate") {
                "rate"
            } else {
                "quota"
            });
        }
        let mut pairs = vec![("key", key)];
        for (k, v) in params.as_object().ok_or("error")? {
            if let Some(s) = v.as_str().filter(|s| !s.is_empty()) {
                pairs.push((k, s));
            }
        }
        let req = self
            .client
            .get(self.endpoint(&format!("{YOUTUBE}/{path}")))
            .query(&pairs);
        let (status, body) = self.request(req).await?;
        if status.is_success() && body["error"].is_null() {
            return Ok(body);
        }
        let kind = classify(status.as_u16(), &body["error"]);
        if !check && matches!(kind, "quota" | "rate") {
            let local = Utc::now().with_timezone(&chrono_tz::America::Los_Angeles);
            let delay = if kind == "rate" {
                60
            } else {
                3600.min(DAY - local.num_seconds_from_midnight() as u64)
            };
            self.store
                .put(generation, "cooldown", &user, json!(kind), delay)
                .await;
        }
        Err(kind)
    }
    pub async fn check_keys(&self, input: &Value) -> Value {
        let key = clean_key(text(input, "youtubeKey"));
        let tm = clean_key(text(input, "tmdbKey"));
        let (yt, tmdb) = tokio::join!(
            async {
                if key.is_empty() {
                    return "missing";
                }
                match self
                    .yt(key, "videos", json!({"part":"id","id":"jNQXAC9IVRw"}), true)
                    .await
                {
                    Ok(_) => "ok",
                    Err("quota" | "rate") => "quota",
                    Err(k @ ("invalid" | "disabled" | "restricted")) => k,
                    _ => "unreachable",
                }
            },
            async {
                if tm.is_empty() {
                    return "absent";
                }
                match self.request(self.tm_request(tm, "configuration")).await {
                    Ok((s, _)) if s.is_success() => "ok",
                    Ok((s, _)) if s.as_u16() == 401 => "invalid",
                    _ => "unreachable",
                }
            }
        );
        json!({"youtube":yt,"tmdb":tmdb})
    }
    pub async fn source(&self, input: &Value) -> anyhow::Result<Value> {
        let key = clean_key(text(input, "youtubeKey"));
        let kind = text(input, "kind");
        if !matches!(kind, "channel" | "playlist") || key.is_empty() {
            return Ok(json!({"error":"Choose a source and enter a YouTube key."}));
        }
        let parsed = crate::config::run(
            "parseSource",
            &json!({"kind":kind,"input":text(input,"input").chars().take(500).collect::<String>()}),
        )?;
        if !parsed["error"].is_null() {
            return Ok(parsed);
        }
        let (path, params) = if kind == "playlist" {
            (
                "playlists",
                json!({"id":parsed["playlistId"],"part":"snippet"}),
            )
        } else {
            (
                "channels",
                json!({"id":parsed["id"],"forHandle":parsed["handle"],"forUsername":parsed["username"],"part":"snippet"}),
            )
        };
        let res = match self.yt(key, path, params, false).await {
            Ok(data) => data,
            Err(reason) => {
                return Ok(json!({"error":format!("YouTube lookup failed ({reason}).")}));
            }
        };
        let v = &res["items"][0];
        let entry = crate::config::run(
            "source",
            &json!({(kind):v["id"],"name":v["snippet"]["title"]}),
        )?;
        if entry.is_null() {
            return Ok(json!({"error":"No public source found at that link."}));
        }
        Ok(json!({"entry":entry}))
    }
    pub async fn videos(&self, key: &str, ids: &[&str], full: bool) -> Upstream<Value> {
        if ids.is_empty() {
            return Ok(json!([]));
        }
        let params = if full {
            json!({"part":PARTS,"id":ids.join(","),"maxHeight":"1000","fields":FIELDS})
        } else {
            json!({"part":crate::candidates::PARTS,"id":ids.join(","),"fields":crate::candidates::FIELDS})
        };
        let details = self.yt(key, "videos", params, false).await?;
        let mut map = std::collections::HashMap::new();
        for detail in list(&details["items"]) {
            map.insert(text(detail, "id"), detail);
        }
        let ordered = ids.iter().filter_map(|id| map.get(id).copied());
        if !full {
            return Ok(Value::Array(
                ordered.map(crate::candidates::parse).collect(),
            ));
        }
        Ok(Value::Array(ordered.map(crate::items::parse).collect()))
    }
    pub async fn page(
        &self,
        key: &str,
        path: &str,
        mut params: Value,
        full: bool,
    ) -> Upstream<Value> {
        params["maxResults"] = json!("50");
        match path {
            "search" => {
                // search.list requires part=snippet. The fields mask keeps only ids.
                params["part"] = json!("snippet");
                params["fields"] = json!("items(id/videoId),nextPageToken");
            }
            "playlistItems" => {
                params["part"] = json!("contentDetails");
                params["fields"] = json!("items(contentDetails/videoId),nextPageToken");
            }
            "videos" => {
                params["part"] = json!(PARTS);
                params["maxHeight"] = json!("1000");
                params["fields"] = json!(FIELDS);
            }
            _ => return Err("error"),
        }
        let body = self.yt(key, path, params, false).await?;
        let items = list(&body["items"]);
        let videos = if path == "videos" {
            Value::Array(items.iter().map(crate::items::parse).collect())
        } else {
            let field = if path == "search" {
                "id"
            } else {
                "contentDetails"
            };
            let ids: Vec<&str> = items
                .iter()
                .map(|v| text(&v[field], "videoId"))
                .filter(|v| valid_id(v))
                .take(50)
                .collect();
            self.videos(key, &ids, full).await?
        };
        Ok(json!({"videos":videos,"next":body["nextPageToken"]}))
    }
    pub async fn subscribers(&self, key: &str, ids: &Value) -> Value {
        let channels: Vec<&str> = list(ids).iter().filter_map(Value::as_str).collect();
        if channels.is_empty() {
            return json!({});
        }
        let generation = self.store.generation.load(Ordering::Acquire);
        let user = digest(key);
        let mut stats = json!({});
        // Channel counts only refine the resolution estimate. Reuse an ID
        // across differing result sets, and batch all remaining IDs once.
        let fetch = async {
            let gate = self
                .channel_fetch
                .get_with(user.clone(), async { Default::default() })
                .await;
            let _guard = gate.lock().await;
            let mut missing = Vec::new();
            for id in channels {
                if let Some(entry) = self.store.peek("channel", &format!("{user}:{id}")).await {
                    stats[id] = entry.data.as_ref().clone();
                } else {
                    missing.push(id)
                }
            }
            if missing.is_empty() {
                return;
            }
            let Ok(data) = self
                .yt(
                    key,
                    "channels",
                    json!({"part":"statistics","id":missing.join(","),"maxResults":"50",
                "fields":"items(id,statistics(hiddenSubscriberCount,subscriberCount))"}),
                    false,
                )
                .await
            else {
                return;
            };
            for c in list(&data["items"]) {
                let s = &c["statistics"];
                if s["hiddenSubscriberCount"] != true
                    && let Some(n) = number(&s["subscriberCount"])
                {
                    stats[text(c, "id")] = json!(n);
                }
            }
            for id in missing {
                self.store
                    .put(
                        generation,
                        "channel",
                        &format!("{user}:{id}"),
                        stats[id].clone(),
                        DAY.min(self.cfg.search),
                    )
                    .await;
            }
        };
        let _ = tokio::time::timeout(Duration::from_millis(750), fetch).await;
        stats
    }
    pub async fn dislikes(&self, id: &str) -> Value {
        let generation = self.store.generation.load(Ordering::Acquire);
        let result = self
            .store
            .get("dislikes", id, self.cfg.search, async {
                if self.store.peek("dislikes", "paused").await.is_some() {
                    return Err("unavailable");
                }
                let url = self.endpoint("https://returnyoutubedislikeapi.com/votes");
                let req = self
                    .client
                    .get(url)
                    .query(&[("videoId", id)])
                    .timeout(Duration::from_millis(1200));
                match self.request(req).await {
                    Ok((s, v)) if s.is_success() => Ok(json!(v["dislikes"].as_u64())),
                    Ok((s, _)) if matches!(s.as_u16(), 400 | 404) => Ok(Value::Null),
                    _ => {
                        self.store
                            .put(generation, "dislikes", "paused", json!(true), 60)
                            .await;
                        Err("unavailable")
                    }
                }
            })
            .await;
        result
            .map(|(e, _)| e.data.as_ref().clone())
            .unwrap_or_default()
    }
}
