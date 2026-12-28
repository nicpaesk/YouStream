mod addon;
mod cache;
mod candidates;
mod config;
mod datasets;
mod db;
mod http;
mod items;
mod matching;
mod metadata;
mod native;
mod profiles;
mod settings;
mod streams;
mod web;
mod writer;
mod youtube;

#[global_allocator]
static ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;

use anyhow::{Result, bail};
use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use moka::future::Cache;
use serde_json::{Value, json};
use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::sync::Semaphore;

#[derive(Clone, Copy, Debug)]
pub struct ApiError(u16, &'static str);
pub type ApiResult<T> = std::result::Result<T, ApiError>;
impl From<anyhow::Error> for ApiError {
    fn from(_: anyhow::Error) -> Self {
        Self(500, "YouStream could not complete this request.")
    }
}
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            StatusCode::from_u16(self.0).unwrap(),
            Json(json!({"error":self.1})),
        )
            .into_response()
    }
}

struct App {
    cfg: settings::Settings,
    db: db::Db,
    client: reqwest::Client,

    store: cache::Store,
    datasets: datasets::Datasets,
    tv_token: metadata::TvToken,
    upstream: Semaphore,
    refreshes: parking_lot::Mutex<std::collections::HashSet<String>>,
    policy: String,
    timings: metadata::Timings,
    channel_fetch: Cache<String, Arc<tokio::sync::Mutex<()>>>,
    password_slots: Arc<Semaphore>,
    limits: profiles::Limits,
    answers: Cache<String, addon::Answer>,
    configs: Cache<String, Arc<Value>>,
    revision: AtomicU64,
    typing: moka::sync::Cache<String, String>,
}

impl App {
    fn new(cfg: settings::Settings) -> Result<Self> {
        let db = db::Db::start(&cfg)?;
        let store = cache::Store::new(db.clone(), &cfg);
        let answers = Cache::builder()
            .weigher(|_: &String, a: &addon::Answer| a.size())
            .max_capacity((cfg.memory / 4).max(1 << 20))
            .expire_after(cache::Expires)
            .build();
        let policy = cfg.policy();
        Ok(Self {
            cfg,
            db,
            store,
            answers,
            client: http::client()?,

            configs: Cache::builder()
                .max_capacity(64)
                .time_to_live(Duration::from_secs(60))
                .build(),
            datasets: Default::default(),
            tv_token: Default::default(),
            upstream: Semaphore::new(12),
            refreshes: Default::default(),
            policy,
            timings: Default::default(),
            channel_fetch: Cache::new(128),
            password_slots: Arc::new(Semaphore::new(2)),
            limits: Default::default(),
            revision: 0.into(),
            typing: moka::sync::Cache::builder()
                .max_capacity(512)
                .time_to_live(Duration::from_secs(10))
                .build(),
        })
    }
    fn invalidate(&self) {
        self.revision.fetch_add(1, Ordering::AcqRel);
        self.configs.invalidate_all();
        self.answers.invalidate_all();
    }
    async fn normalize(&self, raw: Value) -> Result<Value> {
        config::run(
            "settings",
            &json!({"raw":raw,"baseUrl":self.cfg.base,"serverTmdb":!self.cfg.tmdb.is_empty()}),
        )
    }
}

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<()> {
    match std::env::args().nth(1).as_deref() {
        Some("--version") => {
            println!(
                "youstream {}{}",
                env!("CARGO_PKG_VERSION"),
                if cfg!(feature = "loopback-fixtures") {
                    " (fixtures)"
                } else {
                    ""
                }
            );
            return Ok(());
        }
        Some("--init") => return settings::init(),
        None => (),
        _ => bail!("usage: youstream [--version | --init]"),
    }
    let cfg = settings::Settings::load()?;
    let bind = cfg.bind;
    let app = Arc::new(App::new(cfg)?);
    let server = web::router(app.clone());
    let socket = tokio::net::TcpListener::bind(bind).await?;
    app.db.start_cleanup();
    app.start_datasets();
    println!(
        "YouStream listening on {}. Open {}/configure",
        socket.local_addr()?,
        app.cfg.base
    );
    axum::serve(socket, server)
        .with_graceful_shutdown(shutdown())
        .await?;
    app.store.writer.flush().await;
    Ok(())
}
async fn shutdown() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).expect("SIGTERM");
        tokio::select! { _=term.recv()=>(),_=tokio::signal::ctrl_c()=>() }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}
