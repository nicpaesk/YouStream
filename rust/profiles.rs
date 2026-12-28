use crate::{
    ApiError, ApiResult, App,
    db::{derive, digest, now, open, seal, token},
    http::text,
    settings::random,
};
use anyhow::{Context, Result, ensure};
use axum::{
    Json,
    body::Bytes,
    extract::{OriginalUri, State},
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use parking_lot::Mutex;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::{collections::VecDeque, sync::Arc};
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

const DAY: i64 = 86_400_000;
const LOGIN: ApiError = ApiError(401, "Sign in to your profile first.");
const WRONG: ApiError = ApiError(401, "That profile ID and password don't match.");
const CHANGED: ApiError = ApiError(409, "The profile changed. Please sign in again.");
const BUSY: ApiError = ApiError(429, "Too many requests. Please try again later.");
const KDF: &str = "scrypt:15:8:1";

#[derive(Default)]
pub struct Limits {
    creates: Mutex<VecDeque<i64>>,
    passwords: Mutex<VecDeque<i64>>,
    api: Mutex<VecDeque<i64>>,
}
// A private instance has one request budget. Never trust a client-supplied
// forwarding header on a shared server.
fn limit(queue: &Mutex<VecDeque<i64>>, max: usize, window: i64) -> ApiResult<()> {
    let t = now();
    let mut q = queue.lock();
    while q.front().is_some_and(|v| t - *v >= window) {
        q.pop_front();
    }
    if q.len() >= max {
        return Err(BUSY);
    }
    q.push_back(t);
    Ok(())
}
#[derive(Clone)]
struct Access {
    id: String,
    key: [u8; 32],
    version: i64,
}

pub struct Session {
    access: Access,
    remembered: bool,
    expires: i64,
    pub cookie: Option<String>,
    pub info: Value,
}
fn session_token(headers: &HeaderMap) -> String {
    headers
        .get(header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .split(';')
        .find_map(|s| s.trim().strip_prefix("youstream_session="))
        .filter(|v| valid_token(v))
        .unwrap_or_default()
        .into()
}
fn valid_token(v: &str) -> bool {
    v.len() == 43
        && v.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
}
pub fn parse_link(segment: &str) -> Option<(&str, &str)> {
    let (id, secret) = segment.split_once('.')?;
    (valid_token(secret) && id.len() == 36 && Uuid::parse_str(id).is_ok()).then_some((id, secret))
}
fn read_info(db: &Connection, a: &Access, base: &str) -> Result<Value> {
    let id = &a.id;
    let (link, config, created, updated): (String, String, i64, i64) = db.query_row(
        "SELECT link_token,config,created_at,updated_at FROM profiles WHERE id=? AND key_version=?",
        params![id, a.version],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    let token =
        String::from_utf8(open(&a.key, &link, &format!("{id}/link-token")).context("link")?)?;
    let raw = open(&a.key, &config, &format!("{id}/config")).context("profile")?;
    let value: Value = serde_json::from_slice(&raw)?;
    Ok(
        json!({"id":id,"installUrl":format!("{base}/{id}.{token}/manifest.json"),"config":value,
        "createdAt":created,"updatedAt":updated}),
    )
}
fn new_password(pw: &str) -> ApiResult<()> {
    if !(8..=256).contains(&pw.encode_utf16().count()) {
        return Err(ApiError(400, "Use a password of 8 to 256 characters."));
    }
    Ok(())
}
struct Fields {
    salt: String,
    password: String,
    link: String,
    token: String,
    config: String,
}
impl App {
    pub async fn resolve_link(&self, id: &str, link: &str) -> Result<Option<Value>> {
        let id = id.to_owned();
        let k = derive(&self.cfg.secret, link.as_bytes(), "link", &id);
        self.db
            .run(move |db| {
                let row = db
                    .query_row(
                        "SELECT key_by_link,config,last_used_at FROM profiles WHERE id=?",
                        [&id],
                        |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, i64>(2)?,
                            ))
                        },
                    )
                    .optional()?;
                let Some((encrypted, config, t)) = row else {
                    return Ok(None);
                };
                let Some(key) = open(&k, &encrypted, &format!("{id}/key-by-link")) else {
                    return Ok(None);
                };
                let key = key.try_into().ok().context("profile key")?;
                let bytes =
                    open(&key, &config, &format!("{id}/config")).context("profile config")?;
                if now() - t >= 3600000 {
                    db.execute(
                        "UPDATE profiles SET last_used_at=? WHERE id=?",
                        params![now(), id],
                    )?;
                }
                Ok(Some(serde_json::from_slice(&bytes)?))
            })
            .await
    }
    fn cookie(&self, token: &str, age: Option<i64>) -> String {
        let secure = if self.cfg.base.starts_with("https://") {
            "; Secure"
        } else {
            ""
        };
        let age = age
            .map(|s| format!("; Max-Age={}", s.max(0)))
            .unwrap_or_default();
        format!("youstream_session={token}; Path=/; HttpOnly; SameSite=Lax{secure}{age}")
    }
    pub async fn session(&self, headers: &HeaderMap) -> Result<Option<Session>> {
        let token = session_token(headers);
        if token.is_empty() {
            return Ok(None);
        }
        let sid = digest(&token);
        let secret = self.cfg.secret;
        let base = self.cfg.base.clone();
        let result = self
            .db
            .run(move |db| {
                let row = db
                    .query_row(
                        "SELECT s.profile_id,s.profile_key,s.key_version,s.remembered,s.created_at,s.last_used_at,s.expires_at
                FROM profile_sessions s JOIN profiles p ON p.id=s.profile_id AND s.key_version=p.key_version
                WHERE s.id=? AND s.expires_at>?",
                        params![sid, now()],
                        |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, i64>(2)?,
                                r.get::<_, bool>(3)?,
                                r.get::<_, i64>(4)?,
                                r.get::<_, i64>(5)?,
                                r.get::<_, i64>(6)?,
                            ))
                        },
                    )
                    .optional()?;
                let Some((id, encrypted, version, remembered, created, last, mut expires)) = row else { return Ok(None) };
                let derived = derive(&secret, token.as_bytes(), "session", &id);
                let Some(key) = open(&derived, &encrypted, &format!("{sid}/profile-key")) else { return Ok(None) };
                let access = Access {
                    id,
                    key: key.try_into().ok().context("session key")?,
                    version,
                };
                let t = now();
                let renew = t - last >= 3600000;
                if renew {
                    if remembered {
                        expires = (t + 30 * DAY).min(created + 90 * DAY)
                    }
                    db.execute("UPDATE profile_sessions SET last_used_at=?,expires_at=? WHERE id=?", params![t, expires, sid])?;
                }
                let mut info = read_info(db, &access, &base)?;
                info["remembered"] = json!(remembered);
                info["expiresAt"] = json!(expires);
                Ok(Some(Session {
                    access,
                    remembered,
                    expires,
                    info,
                    cookie: (renew && remembered).then_some(token),
                }))
            })
            .await?;
        Ok(result.map(|mut session| {
            session.cookie = session
                .cookie
                .map(|t| self.cookie(&t, Some((session.expires - now()) / 1000)));
            session
        }))
    }
    async fn sign_in(
        &self,
        a: Access,
        previous: String,
        remember: bool,
        mut reply: Value,
        created: bool,
    ) -> ApiResult<Response> {
        let tok = token();
        let sid = digest(&tok);
        let bound = derive(&self.cfg.secret, tok.as_bytes(), "session", &a.id);
        let field = seal(&bound, a.key, &format!("{sid}/profile-key"))?;
        let t = now();
        let expires = t + if remember { 30 * DAY } else { DAY };
        self.db
            .run(move |db| {
                let tx = db.transaction()?;
                tx.execute("DELETE FROM profile_sessions WHERE id=? OR expires_at<=?", params![digest(previous), t])?;
                let n = tx.execute(
                    "INSERT INTO profile_sessions (id,profile_id,profile_key,key_version,remembered,created_at,last_used_at,expires_at)
                SELECT ?,id,?,key_version,?,?,?,? FROM profiles WHERE id=? AND key_version=?",
                    params![sid, field, remember, t, t, expires, a.id, a.version],
                )?;
                ensure!(n == 1, "profile changed");
                tx.execute(
                    "DELETE FROM profile_sessions WHERE profile_id=?1 AND id NOT IN
                (SELECT id FROM profile_sessions WHERE profile_id=?1 ORDER BY last_used_at DESC,created_at DESC LIMIT 20)",
                    [a.id],
                )?;
                tx.commit()?;
                Ok(())
            })
            .await?;
        if reply.get("changed").is_none() {
            reply["remembered"] = json!(remember);
            reply["expiresAt"] = json!(expires)
        }
        let status = if created {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        };
        Ok((
            status,
            [(
                header::SET_COOKIE,
                self.cookie(&tok, remember.then_some((expires - t) / 1000)),
            )],
            Json(reply),
        )
            .into_response())
    }
    async fn password_key(&self, id: &str, pw: &str, salt: &str) -> ApiResult<[u8; 32]> {
        let slot = self
            .password_slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| BUSY)?;
        let pw = pw.nfc().collect::<String>();
        let salt = B64.decode(salt).map_err(|_| WRONG)?;
        let secret = self.cfg.secret;
        let id = id.to_string();
        tokio::task::spawn_blocking(move || {
            let _slot = slot;
            let mut bytes = [0; 32];
            let params = scrypt::Params::new(15, 8, 1, 32).expect("scrypt parameters");
            scrypt::scrypt(pw.as_bytes(), &salt, &params, &mut bytes).expect("scrypt output size");
            derive(&secret, &bytes, "password", &id)
        })
        .await
        .map_err(|_| BUSY)
    }
    async fn verify(&self, id: &str, pw: &str) -> ApiResult<Access> {
        if id.len() != 36
            || Uuid::parse_str(id).is_err()
            || pw.is_empty()
            || pw.encode_utf16().count() > 256
        {
            return Err(WRONG);
        }
        limit(&self.limits.passwords, 20, 900000)?;
        let subject = id.to_owned();
        let row = self
            .db
            .run(move |db| {
                Ok(db
                    .query_row("SELECT password_salt,password_kdf,key_by_password,key_version FROM profiles WHERE id=?", [subject], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(3)?))
                    })
                    .optional()?)
            })
            .await?;
        let (salt, kdf, encrypted, version) =
            row.unwrap_or_else(|| (B64.encode(random::<16>()), KDF.into(), String::new(), 0));
        let derived = self.password_key(id, pw, &salt).await?;
        if kdf != KDF {
            return Err(WRONG);
        }
        let key = open(&derived, &encrypted, &format!("{id}/key-by-password"))
            .and_then(|v| v.try_into().ok())
            .ok_or(WRONG)?;
        Ok(Access {
            id: id.into(),
            key,
            version,
        })
    }
    async fn fields(
        &self,
        access: &Access,
        pw: &str,
        link: &str,
        config: &Value,
    ) -> ApiResult<Fields> {
        let id = &access.id;
        let key = access.key;
        let salt = B64.encode(random::<16>());
        let pkey = self.password_key(id, pw, &salt).await?;
        let lkey = derive(&self.cfg.secret, link.as_bytes(), "link", id);
        Ok(Fields {
            salt,
            password: seal(&pkey, key, &format!("{id}/key-by-password"))?,
            link: seal(&lkey, key, &format!("{id}/key-by-link"))?,
            token: seal(&key, link, &format!("{id}/link-token"))?,
            config: seal(&key, config.to_string(), &format!("{id}/config"))?,
        })
    }
    async fn profile_input(&self, input: &Value) -> ApiResult<Value> {
        let result = self.normalize(input["config"].clone()).await?;
        if text(&result["compact"], "youtubeKey").is_empty() {
            return Err(ApiError(400, "Enter your YouTube API key."));
        }
        Ok(result)
    }
    async fn profile_api(
        &self,
        headers: &HeaderMap,
        method: &Method,
        path: &str,
        input: &Value,
    ) -> ApiResult<Response> {
        limit(&self.limits.api, 120, 60000)?;
        let remember = input["remember"] != false;
        let old = session_token(headers);
        let pw = text(input, "password");
        let target = text(input, "id").trim().to_ascii_lowercase();
        let clear = [(header::SET_COOKIE, self.cookie("", Some(0)))];
        match (method.as_str(), path) {
            ("POST", "") => {
                if !self.cfg.registration {
                    return Err(ApiError(403, "Profile registration is closed."));
                }
                new_password(pw)?;
                let config = self.profile_input(input).await?;
                limit(&self.limits.creates, 10, 3600000)?;
                let id = Uuid::new_v4().to_string();
                let a = Access {
                    id: id.clone(),
                    key: random(),
                    version: 1,
                };
                let link = token();
                let f = self.fields(&a, pw, &link, &config["compact"]).await?;
                let reply = json!({"id":id,"installUrl":format!("{}/{id}.{link}/manifest.json",self.cfg.base)});
                self.db
                    .run(move |db| {
                        let t = now();
                        db.execute(
                            "INSERT INTO profiles(id,password_salt,password_kdf,key_by_password,key_by_link,link_token,config,key_version,created_at,updated_at,last_used_at)
                        VALUES(?,?,?,?,?,?,?,1,?,?,?)",
                            params![id, f.salt, KDF, f.password, f.link, f.token, f.config, t, t, t],
                        )?;
                        Ok(())
                    })
                    .await?;
                return self.sign_in(a, old, remember, reply, true).await;
            }
            ("POST", "/session") => {
                let a = self.verify(&target, pw).await?;
                return self
                    .sign_in(a, old, remember, json!({"id":target}), false)
                    .await;
            }
            ("DELETE", "/session") => {
                self.db
                    .run(move |db| {
                        Ok(db.execute("DELETE FROM profile_sessions WHERE id=?", [digest(old)])?)
                    })
                    .await?;
                return Ok((StatusCode::NO_CONTENT, clear).into_response());
            }
            _ => (),
        }
        let session = self.session(headers).await?;
        let owner = session.as_ref().map(|s| s.access.id.as_str());
        let target = if target.is_empty() {
            owner.unwrap_or("").to_string()
        } else {
            target
        };
        let audience = owner == Some(target.as_str());
        let mut reply = match (method.as_str(), path) {
            ("GET" | "HEAD", "") => Json(&session.as_ref().ok_or(LOGIN)?.info).into_response(),
            ("PUT", "") => {
                let s = session.as_ref().ok_or(LOGIN)?;
                let before = self.normalize(s.info["config"].clone()).await?;
                let config = self.profile_input(input).await?;
                let changed = before["manifest"] != config["manifest"];
                let a = s.access.clone();
                let encrypted = seal(
                    &a.key,
                    config["compact"].to_string(),
                    &format!("{}/config", a.id),
                )?;
                let n = self
                    .db
                    .run(move |db| {
                        Ok(db.execute(
                            "UPDATE profiles SET config=?,updated_at=?,last_used_at=? WHERE id=? AND key_version=?",
                            params![encrypted, now(), now(), a.id, a.version],
                        )?)
                    })
                    .await?;
                if n == 0 {
                    return Err(CHANGED);
                }
                self.invalidate();
                Json(json!({"saved":true,"manifestChanged":changed})).into_response()
            }
            ("DELETE", "/sessions") => {
                let id = session.as_ref().ok_or(LOGIN)?.access.id.clone();
                let n = self
                    .db
                    .run(move |db| {
                        Ok(db.execute("DELETE FROM profile_sessions WHERE profile_id=?", [id])?)
                    })
                    .await?;
                return Ok((clear, Json(json!({"signedOut":n}))).into_response());
            }
            ("POST", "/link") => {
                let a = self.verify(&target, pw).await?;
                let link = token();
                let lkey = derive(&self.cfg.secret, link.as_bytes(), "link", &target);
                let wrapped = seal(&lkey, a.key, &format!("{target}/key-by-link"))?;
                let tok = seal(&a.key, &link, &format!("{target}/link-token"))?;
                let n = self
                    .db
                    .run(move |db| {
                        Ok(db.execute(
                            "UPDATE profiles SET key_by_link=?,link_token=?,updated_at=? WHERE id=? AND key_version=?",
                            params![wrapped, tok, now(), a.id, a.version],
                        )?)
                    })
                    .await?;
                if n == 0 {
                    return Err(CHANGED);
                }
                self.invalidate();
                Json(
                    json!({"installUrl":format!("{}/{target}.{link}/manifest.json",self.cfg.base)}),
                )
                .into_response()
            }
            ("DELETE", "") => {
                let a = self.verify(&target, pw).await?;
                let n = self
                    .db
                    .run(move |db| {
                        Ok(db.execute(
                            "DELETE FROM profiles WHERE id=? AND key_version=?",
                            params![a.id, a.version],
                        )?)
                    })
                    .await?;
                if n == 0 {
                    return Err(CHANGED);
                }
                self.invalidate();
                if audience {
                    return Ok((StatusCode::NO_CONTENT, clear).into_response());
                }
                StatusCode::NO_CONTENT.into_response()
            }
            ("POST", "/password") => {
                let current = text(input, "currentPassword");
                let next = text(input, "newPassword");
                new_password(next)?;
                if next == current {
                    return Err(ApiError(400, "Choose a different password."));
                }
                let a = self.verify(&target, current).await?;
                let copy = a.clone();
                let info = self.db.run(move |db| read_info(db, &copy, "")).await?;
                let segment = text(&info, "installUrl")
                    .split('/')
                    .nth(1)
                    .and_then(parse_link)
                    .ok_or(CHANGED)?;
                let new_access = Access {
                    id: target,
                    key: random(),
                    version: a.version + 1,
                };
                let f = self
                    .fields(&new_access, next, segment.1, &info["config"])
                    .await?;
                let updated = info["updatedAt"].as_i64().ok_or(CHANGED)?;
                let n = self
                    .db
                    .run(move |db| {
                        let tx = db.transaction()?;
                        let n = tx.execute(
                            "UPDATE profiles SET password_salt=?,password_kdf=?,key_by_password=?,key_by_link=?,link_token=?,config=?,key_version=key_version+1,updated_at=?
                        WHERE id=? AND key_version=? AND updated_at=?",
                            params![f.salt, KDF, f.password, f.link, f.token, f.config, now(), a.id, a.version, updated],
                        )?;
                        if n == 1 {
                            tx.execute("DELETE FROM profile_sessions WHERE profile_id=?", [a.id])?;
                        }
                        tx.commit()?;
                        Ok(n)
                    })
                    .await?;
                if n == 0 {
                    return Err(CHANGED);
                }
                self.invalidate();
                let success = json!({"changed":true});
                if audience {
                    return self
                        .sign_in(
                            new_access,
                            old,
                            session.as_ref().is_some_and(|s| s.remembered),
                            success,
                            false,
                        )
                        .await;
                }
                Json(success).into_response()
            }
            _ => return Err(ApiError(404, "Unknown profile action.")),
        };
        if let Some(cookie) = session.and_then(|s| s.cookie) {
            reply
                .headers_mut()
                .insert(header::SET_COOKIE, cookie.parse().unwrap());
        }
        Ok(reply)
    }
}

pub async fn api(
    State(app): State<Arc<App>>,
    OriginalUri(uri): OriginalUri,
    method: Method,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Response> {
    if !matches!(method, Method::GET | Method::HEAD)
        && (headers
            .get("origin")
            .is_some_and(|v| v != app.cfg.base.as_str())
            || headers
                .get("sec-fetch-site")
                .is_some_and(|v| v != "same-origin" && v != "none"))
    {
        return Err(ApiError(403, "Requests from other sites are refused."));
    }
    let body = if bytes.is_empty() {
        json!({})
    } else {
        if !headers
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|s| s.split(';').next() == Some("application/json"))
        {
            return Err(ApiError(415, "Use JSON."));
        }
        serde_json::from_slice(&bytes).map_err(|_| ApiError(400, "Invalid JSON."))?
    };
    app.profile_api(
        &headers,
        &method,
        uri.path().trim_start_matches("/api/profile"),
        &body,
    )
    .await
}
