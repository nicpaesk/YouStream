//! Only disposable cache data uses this queue. Profile writes stay synchronous.
//! The queue is bounded by both entry count and estimated retained bytes.
use crate::db::{Db, now, seal};
use anyhow::Result;
use rusqlite::params;
use serde_json::Value;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot},
    time::{Duration, Instant, timeout_at},
};

struct Record {
    ns: &'static str,
    key: String,
    data: Arc<Value>,
    fresh: i64,
    expires: i64,
    _permit: OwnedSemaphorePermit,
}
enum Command {
    Write(Record),
    Barrier(oneshot::Sender<()>),
}
pub struct Writer {
    out: mpsc::Sender<Command>,
    capacity: Arc<Semaphore>,
    budget: u64,
    skipped: AtomicU64,
    batches: Arc<AtomicU64>,
}
impl Writer {
    pub fn spawn(db: Db, key: [u8; 32], budget: u64) -> Self {
        let (out, rx) = mpsc::channel(256);
        let batches = Arc::new(AtomicU64::new(0));
        tokio::spawn(worker(rx, db, key, budget, batches.clone()));
        Self {
            out,
            capacity: Arc::new(Semaphore::new(budget.min(16 << 20) as usize)),
            budget,
            skipped: 0.into(),
            batches,
        }
    }
    pub fn counters(&self) -> (u64, u64) {
        (
            self.batches.load(Ordering::Relaxed),
            self.skipped.load(Ordering::Relaxed),
        )
    }
    pub fn queue(&self, ns: &'static str, key: String, e: &crate::cache::Entry, stale: u64) {
        if self.budget == 0 {
            return;
        }
        let weight = e.size.saturating_mul(3).saturating_add(384);
        if let Ok(permit) = self.capacity.clone().try_acquire_many_owned(weight) {
            let item = Record {
                ns,
                key,
                data: e.data.clone(),
                fresh: e.until,
                expires: e.until + stale as i64 * 1000,
                _permit: permit,
            };
            if self.out.try_send(Command::Write(item)).is_ok() {
                return;
            }
        }
        self.skipped.fetch_add(1, Ordering::Relaxed);
    }
    pub async fn flush(&self) {
        let (tx, rx) = oneshot::channel();
        if self.out.send(Command::Barrier(tx)).await.is_ok() {
            let _ = rx.await;
        }
    }
}
async fn worker(
    mut rx: mpsc::Receiver<Command>,
    db: Db,
    key: [u8; 32],
    budget: u64,
    batches: Arc<AtomicU64>,
) {
    while let Some(first) = rx.recv().await {
        let until = Instant::now() + Duration::from_millis(8);
        let mut batch = Vec::with_capacity(32);
        let mut barrier = None;
        let mut next = first;
        loop {
            match next {
                Command::Write(r) => batch.push(r),
                Command::Barrier(tx) => {
                    barrier = Some(tx);
                    break;
                }
            }
            if batch.len() == 32 {
                break;
            }
            let Ok(Some(c)) = timeout_at(until, rx.recv()).await else {
                break;
            };
            next = c;
        }
        if !batch.is_empty() {
            let prune = batches.fetch_add(1, Ordering::Relaxed).is_multiple_of(16)
                || budget < 8 << 20
                || batch.iter().any(|r| r._permit.num_permits() > 65536);
            if commit(&db, key, budget, batch, prune).await.is_err() {
                eprintln!("SQLite cache batch failed. Continuing with memory cache.");
            }
        }
        if let Some(tx) = barrier {
            let _ = tx.send(());
        }
    }
}
async fn commit(
    db: &Db,
    secret: [u8; 32],
    budget: u64,
    batch: Vec<Record>,
    prune: bool,
) -> Result<()> {
    // Encrypt off the async runtime, before acquiring the profile database.
    let rows = tokio::task::spawn_blocking(move || -> Result<Vec<_>> {
        batch
            .into_iter()
            .map(|r| {
                let field = format!("{}:{}:{}", r.key, r.fresh, r.expires);
                let body = seal(&secret, serde_json::to_vec(&*r.data)?, &field)?;
                Ok((r.key, r.ns, r.fresh, r.expires, body))
            })
            .collect()
    })
    .await??;
    db.run(move |db| {
        let tx=db.transaction()?;
        {
            let mut statement=tx.prepare_cached(
                "INSERT OR REPLACE INTO rust_cache(key,ns,data,fresh,expires,size)
                 VALUES(?,?,?,?,?,?)"
            )?;
            for (key,ns,fresh,expires,body) in rows{
                statement.execute(params![key,ns,body,fresh,expires,body.len()])?;
            }
        }
        if prune{
            tx.execute("DELETE FROM rust_cache WHERE expires<=?",[now()])?;
            let size:u64=tx.query_row("SELECT COALESCE(SUM(size),0) FROM rust_cache",[],|r|r.get(0))?;
            if size>budget{
                tx.execute("DELETE FROM rust_cache WHERE rowid IN (SELECT rowid FROM (
                  SELECT rowid,SUM(size) OVER (ORDER BY rowid DESC) AS bytes FROM rust_cache) WHERE bytes>?)",[budget*9/10])?;
            }
        }
        tx.commit()?;
        Ok(())
    })
    .await
}
