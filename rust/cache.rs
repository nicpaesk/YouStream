//! Coalesce misses before looking on disk or contacting a provider. Memory
//! holds fresh values only. SQLite can supply a bounded fallback on outages.
use crate::{
    db::{Db, derive, digest, now, open},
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
    "metadata",
    "search",
    "browse",
    "video",
    "channel",
    "cooldown",
    "dislikes",
    "responses",
];
pub type Upstream<T> = std::result::Result<T, &'static str>;

#[derive(Clone)]
pub struct Entry {
    pub data: Arc<Value>,
    pub stale: Option<&'static str>,
    pub until: i64,
    pub(crate) size: u32,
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
    // Epochs isolate in-flight Moka loads across a clear. Disk keys stay stable.
    mem: Cache<(u64, String), Entry>,
    clearing: tokio::sync::RwLock<()>,
    db: Db,
    key: [u8; 32],
    budget: u64,
    stale: u64,
    pub hits: AtomicU64,
    pub loads: AtomicU64,
    pub fallbacks: AtomicU64,
    pub writer: crate::writer::Writer,
    pub generation: AtomicU64,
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
                .weigher(|_: &(u64, String), v: &Entry| {
                    v.size.saturating_mul(3).saturating_add(256)
                })
                .max_capacity(s.memory)
                .expire_after(Expires)
                .build(),
            writer: crate::writer::Writer::spawn(
                db.clone(),
                derive(&s.secret, b"cache", "cache", "v1"),
                s.disk,
            ),
            db,
            key: derive(&s.secret, b"cache", "cache", "v1"),
            budget: s.disk,
            stale: s.stale,
            hits: 0.into(),
            loads: 0.into(),
            fallbacks: 0.into(),
            clearing: Default::default(),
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
    pub async fn response(&self, id: &str) -> Option<(Entry, i64)> {
        self.read(&Self::key("responses", id)).await
    }
    fn queue(&self, generation: u64, ns: &'static str, key: String, e: &Entry, stale: u64) {
        // A clear flushes the queue before deleting rows. Never enqueue old
        // work behind its barrier, even if a provider finishes during DELETE.
        if let Ok(_guard) = self.clearing.try_read()
            && generation == self.generation.load(Ordering::Acquire)
        {
            self.writer.queue(ns, key, e, stale.min(self.stale));
        }
    }
    pub fn save_response(&self, generation: u64, id: &str, data: Value, until: i64, stale: u64) {
        let entry = Entry {
            size: data.to_string().len() as u32,
            data: Arc::new(data),
            stale: None,
            until,
        };
        self.queue(
            generation,
            "responses",
            Self::key("responses", id),
            &entry,
            stale,
        );
    }
    pub async fn peek(&self, ns: &'static str, id: &str) -> Option<Entry> {
        let key = Self::key(ns, id);
        let memory_key = (self.generation.load(Ordering::Acquire), key.clone());
        if let Some(record) = self.mem.get(&memory_key).await {
            return Some(record);
        }
        let record = self.read(&key).await?.0;
        if record.until <= now() {
            return None;
        }
        self.mem.insert(memory_key, record.clone()).await;
        Some(record)
    }
    pub async fn remember(
        &self,
        generation: u64,
        ns: &'static str,
        id: &str,
        value: &Value,
        ttl: u64,
    ) {
        if ttl > 0 {
            let record = Entry {
                size: value.to_string().len() as u32,
                data: Arc::new(value.clone()),
                until: now() + ttl as i64 * 1000,
                stale: None,
            };
            self.mem
                .insert((generation, Self::key(ns, id)), record)
                .await;
        }
    }
    pub async fn put(&self, generation: u64, ns: &'static str, id: &str, value: Value, ttl: u64) {
        let key = Self::key(ns, id);
        let e = Entry {
            size: value.to_string().len() as u32,
            data: Arc::new(value),
            until: now() + ttl as i64 * 1000,
            stale: None,
        };
        self.queue(generation, ns, key.clone(), &e, 0);
        self.mem.insert((generation, key), e).await;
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
            .try_get_with((generation, key.clone()), async {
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
                        if ttl > 0 {
                            self.queue(
                                generation,
                                ns,
                                key,
                                &e,
                                extra.min((30 * DAY).saturating_sub(ttl)),
                            );
                        }
                        Ok(e)
                    }
                    Err(kind) => {
                        let Some((mut old, expires)) = disk else {
                            return Err(kind);
                        };
                        // A restart can shorten or disable fallback for existing rows.
                        let expires = expires.min(old.until + self.stale as i64 * 1000);
                        let time = now();
                        if expires <= time {
                            return Err(kind);
                        }
                        self.fallbacks.fetch_add(1, Ordering::Relaxed);
                        old.stale = Some(kind);
                        old.until = expires.min(time + 15000);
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
        let _clear = self.clearing.write().await;
        self.writer.flush().await;
        let count = self
            .db
            .run(move |db| {
                let tx = db.transaction()?;
                let count = tx.execute("DELETE FROM rust_cache WHERE ?1='all' OR ns=?1", [&ns])?;
                tx.execute("DELETE FROM rust_cache WHERE ns='responses'", [])?;
                tx.commit()?;
                Ok(count)
            })
            .await?;
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.mem.invalidate_all();
        Ok(count)
    }
    pub async fn stats(&self) -> Result<Value> {
        self.writer.flush().await;
        let (batches, skipped) = self.writer.counters();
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
            json!({"store":"sqlite","writeBatches":batches,"skippedWrites":skipped,"entries":entries,"hits":self.hits.load(Ordering::Relaxed),
            "loads":self.loads.load(Ordering::Relaxed),"stale":self.fallbacks.load(Ordering::Relaxed),
            "memoryWeight":self.mem.weighted_size()}),
        )
    }
}
