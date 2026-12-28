//! Coalesce misses before looking on disk or contacting a provider. Memory
//! holds fresh values only. SQLite can supply a bounded fallback on outages.
use crate::{
    db::{Db, derive, digest, now, open, seal},
    settings::Settings,
};
use anyhow::Result;
use moka::{Expiry, future::Cache};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::{
    future::Future,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

pub const DAY: u64 = 86400;
pub const NAMES: &[&str] = &[
    "metadata", "search", "browse", "video", "channel", "cooldown", "dislikes",
];
pub type Upstream<T> = std::result::Result<T, &'static str>;

#[derive(Clone)]
pub struct Entry {
    pub data: Arc<Value>,
    pub stale: Option<&'static str>,
    pub until: i64,
    size: u32,
}

pub trait Timed {
    fn until(&self) -> i64;
}
impl Timed for Entry {
    fn until(&self) -> i64 {
        self.until
    }
}
pub struct Expires;
impl<K, V: Timed> Expiry<K, V> for Expires {
    fn expire_after_create(&self, _: &K, v: &V, _: Instant) -> Option<Duration> {
        Some(Duration::from_millis((v.until() - now()).max(0) as u64))
    }
    fn expire_after_update(
        &self,
        k: &K,
        v: &V,
        t: Instant,
        _: Option<Duration>,
    ) -> Option<Duration> {
        self.expire_after_create(k, v, t)
    }
}
pub struct Store {
    mem: Cache<String, Entry>,
    db: Db,
    key: [u8; 32],
    budget: u64,
    stale: u64,
    pub hits: AtomicU64,
    pub loads: AtomicU64,
    pub fallbacks: AtomicU64,
    writes: AtomicU64,
    generation: AtomicU64,
}
fn read_entry(data: Vec<u8>, until: i64) -> Result<Entry> {
    let size = data.len() as u32;
    Ok(Entry {
        data: Arc::new(serde_json::from_slice(&data)?),
        stale: None,
        until,
        size,
    })
}
impl Store {
    pub fn new(db: Db, s: &Settings) -> Self {
        Self {
            mem: Cache::builder()
                .weigher(|_: &String, v: &Entry| v.size.saturating_mul(3).saturating_add(256))
                .max_capacity(s.memory)
                .expire_after(Expires)
                .build(),
            db,
            key: derive(&s.secret, b"cache", "cache", "v1"),
            budget: s.disk,
            stale: s.stale,
            hits: 0.into(),
            loads: 0.into(),
            fallbacks: 0.into(),
            writes: 0.into(),
            generation: 0.into(),
        }
    }
    fn key(ns: &str, id: &str) -> String {
        format!("{ns}:{}", digest(id))
    }
    async fn read(&self, key: &str) -> Option<(Entry, i64)> {
        if self.budget == 0 {
            return None;
        }
        let (key, secret) = (key.to_string(), self.key);
        self.db
            .run(move |db| {
                let row = db
                    .query_row(
                        "SELECT data,fresh,expires FROM rust_cache WHERE key=? AND expires>?",
                        params![key, now()],
                        |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, i64>(1)?,
                                r.get::<_, i64>(2)?,
                            ))
                        },
                    )
                    .optional()?;
                let Some((data, fresh, expires)) = row else {
                    return Ok(None);
                };
                let field = format!("{key}:{fresh}:{expires}");
                Ok(open(&secret, &data, &field)
                    .and_then(|bytes| read_entry(bytes, fresh).ok().map(|v| (v, expires))))
            })
            .await
            .unwrap_or_default()
    }
    async fn write(&self, ns: &'static str, key: String, entry: &Entry, stale: u64) {
        if self.budget == 0 || u64::from(entry.size) > self.budget / 2 {
            return;
        }
        let (fresh, data, secret, budget) =
            (entry.until, entry.data.clone(), self.key, self.budget);
        let prune = self
            .writes
            .fetch_add(1, Ordering::Relaxed)
            .is_multiple_of(32)
            || entry.size > 65536
            || self.budget < 8 << 20;
        let result = self
            .db
            .run(move |db| {
                let expires = fresh + stale as i64 * 1000;
                let bytes = serde_json::to_vec(data.as_ref())?;
                let body = seal(&secret, bytes, &format!("{key}:{fresh}:{expires}"))?;
                let tx = db.transaction()?;
                tx.execute(
                    "INSERT OR REPLACE INTO rust_cache(key,ns,data,fresh,expires,size)
                 VALUES(?,?,?,?,?,?)",
                    params![key, ns, body, fresh, expires, body.len()],
                )?;
                if prune {
                    tx.execute("DELETE FROM rust_cache WHERE expires<=?", [now()])?;
                    let size: u64 =
                        tx.query_row("SELECT COALESCE(SUM(size),0) FROM rust_cache", [], |r| {
                            r.get(0)
                        })?;
                    if size > budget {
                        tx.execute(
                            "DELETE FROM rust_cache WHERE rowid IN (SELECT rowid FROM (
                            SELECT rowid,SUM(size) OVER (ORDER BY rowid DESC) AS bytes
                            FROM rust_cache) WHERE bytes>?)",
                            [budget * 9 / 10],
                        )?;
                    }
                }
                tx.commit()?;
                Ok(())
            })
            .await;
        if result.is_err() {
            eprintln!("SQLite cache write failed; serving from memory");
        }
    }
    pub async fn peek(&self, ns: &'static str, id: &str) -> Option<Entry> {
        let key = Self::key(ns, id);
        if let Some(record) = self.mem.get(&key).await {
            return Some(record);
        }
        let record = self.read(&key).await?.0;
        if record.until <= now() {
            return None;
        }
        self.mem.insert(key, record.clone()).await;
        Some(record)
    }
    pub async fn remember(&self, ns: &'static str, id: &str, value: &Value, ttl: u64) {
        if ttl > 0 {
            let record = Entry {
                size: value.to_string().len() as u32,
                data: Arc::new(value.clone()),
                until: now() + ttl as i64 * 1000,
                stale: None,
            };
            self.mem.insert(Self::key(ns, id), record).await;
        }
    }
    pub async fn put(&self, ns: &'static str, id: &str, value: Value, ttl: u64) {
        let key = Self::key(ns, id);
        let e = Entry {
            size: value.to_string().len() as u32,
            data: Arc::new(value),
            until: now() + ttl as i64 * 1000,
            stale: None,
        };
        self.write(ns, key.clone(), &e, 0).await;
        self.mem.insert(key, e).await;
    }
    pub async fn get<F>(
        &self,
        ns: &'static str,
        id: &str,
        ttl: u64,
        load: F,
    ) -> Upstream<(Entry, bool)>
    where
        F: Future<Output = Upstream<Value>>,
    {
        let key = Self::key(ns, id);
        let generation = self.generation.load(Ordering::Acquire);
        let mut hit = true;
        let entry = self
            .mem
            .try_get_with(key.clone(), async {
                let disk = self.read(&key).await;
                if let Some((ref entry, _)) = disk
                    && entry.until > now()
                {
                    return Ok(entry.clone());
                }
                self.loads.fetch_add(1, Ordering::Relaxed);
                match load.await {
                    Ok(data) => {
                        hit = false;
                        let ttl = if ns == "video" && (data["live"] == "live" || data.is_null()) {
                            ttl.min(120)
                        } else {
                            ttl
                        };
                        let size = data.to_string().len() as u32;
                        let e = Entry {
                            size,
                            data: Arc::new(data),
                            stale: None,
                            until: now() + ttl as i64 * 1000,
                        };
                        let extra = if ns == "browse" && ttl <= 120 {
                            600
                        } else {
                            self.stale
                        };
                        if ttl > 0 && self.generation.load(Ordering::Acquire) == generation {
                            self.write(ns, key, &e, extra.min((30 * DAY).saturating_sub(ttl)))
                                .await;
                        }
                        Ok(e)
                    }
                    Err(kind) => {
                        let Some((mut old, expires)) = disk else {
                            return Err(kind);
                        };
                        self.fallbacks.fetch_add(1, Ordering::Relaxed);
                        old.stale = Some(kind);
                        if expires <= now() {
                            return Err(kind);
                        }
                        old.until = expires.min(now() + 15000);
                        Ok(old)
                    }
                }
            })
            .await
            .map_err(|e| *e)?;
        if hit {
            self.hits.fetch_add(1, Ordering::Relaxed);
        }
        Ok((entry, hit))
    }
    pub async fn clear(&self, ns: String) -> Result<usize> {
        self.generation.fetch_add(1, Ordering::AcqRel);
        let count = self
            .db
            .run(move |db| Ok(db.execute("DELETE FROM rust_cache WHERE ?1='all' OR ns=?1", [ns])?))
            .await?;
        self.mem.invalidate_all();
        Ok(count)
    }
    pub async fn stats(&self) -> Result<Value> {
        let entries = self
            .db
            .run(|db| {
                let mut stats = json!({});
                for ns in NAMES {
                    stats[*ns] = json!(db.query_row(
                        "SELECT COUNT(*) FROM rust_cache WHERE ns=? AND expires>?",
                        params![ns, now()],
                        |r| r.get::<_, u64>(0)
                    )?);
                }
                Ok(stats)
            })
            .await?;
        Ok(
            json!({"store":"sqlite","entries":entries,"hits":self.hits.load(Ordering::Relaxed),
            "loads":self.loads.load(Ordering::Relaxed),"stale":self.fallbacks.load(Ordering::Relaxed),
            "memoryWeight":self.mem.weighted_size()}),
        )
    }
}
