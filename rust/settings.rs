use anyhow::{Context, Result, ensure};
use rand::{RngCore, rngs::OsRng};
use regex::Regex;
use serde_json::{Value, json};
use std::collections::HashSet;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::{
    env,
    fs::{DirBuilder, OpenOptions},
    io::Write,
    net::SocketAddr,
    path::Path,
};
use url::Url;

pub fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    OsRng.fill_bytes(&mut bytes);
    bytes
}

pub fn init() -> Result<()> {
    let mut opts = OpenOptions::new();
    opts.create_new(true).write(true);
    #[cfg(unix)]
    opts.mode(0o600);
    let mut env = opts
        .open(".env")
        .context("creating .env (will not overwrite an existing file)")?;
    writeln!(
        env,
        "# Keep this file and the database private. Use your Managed Link origin.
HOST=127.0.0.1
PORT=17001
PUBLIC_BASE_URL=http://127.0.0.1:17001
SECRET_KEY={}
DATABASE_URL=sqlite://./data/youstream.db
# After creating your profile, set this to false and restart.
ALLOW_REGISTRATION=true
CACHE_MEMORY_MB=32
CACHE_DATABASE_MB=256
SEARCH_SETTLE_MS=150
PARALLEL_MOVIE_SEARCH=true
PARALLEL_EPISODE_SEARCH=true
CACHE_SWR_TTL=1h
METADATA_TIMEOUT_MS=2000
IMDB_DATASETS=off
ANIME_DATASET=off
# TMDB_API_KEY=
# TVDB_API_KEY=
# TVDB_PIN=
# BLOCKED_VIDEOS=
# BLOCKED_CHANNELS=
# CACHE_ADMIN_TOKEN=",
        hex::encode(random::<32>())
    )?;
    println!("Created .env. Set PUBLIC_BASE_URL to your Whatbox HTTPS origin before installing.");
    Ok(())
}

pub fn var(name: &str, default: &str) -> String {
    env::var(name)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(|v| v.trim().to_owned())
        .unwrap_or_else(|| default.into())
}
fn number(name: &str, default: u64, min: u64, max: u64) -> Result<u64> {
    let value = var(name, &default.to_string())
        .parse()
        .with_context(|| format!("invalid {name}"))?;
    ensure!(
        (min..=max).contains(&value),
        "{name} must be between {min} and {max}"
    );
    Ok(value)
}
fn ttl(name: &str, default: &str) -> Result<u64> {
    let input = var(name, default).to_ascii_lowercase();
    let (n, factor) = match input.as_bytes().last() {
        Some(b'd') => (&input[..input.len() - 1], 86400),
        Some(b'h') => (&input[..input.len() - 1], 3600),
        Some(b'm') => (&input[..input.len() - 1], 60),
        Some(b's') => (&input[..input.len() - 1], 1),
        _ => (input.as_str(), 1),
    };
    let seconds = n
        .trim()
        .parse::<f64>()
        .with_context(|| format!("invalid {name}"))?
        * factor as f64;
    ensure!(seconds.is_finite() && seconds >= 0.0, "invalid {name}");
    Ok((seconds.round() as u64).min(30 * 86400))
}
fn flag(name: &str, default: &str) -> Result<bool> {
    match var(name, default).to_ascii_lowercase().as_str() {
        "true" | "on" | "yes" | "1" => Ok(true),
        "false" | "off" | "no" | "0" => Ok(false),
        _ => anyhow::bail!("invalid value for {name}"),
    }
}
pub fn clean_key(text: &str) -> &str {
    let s = text.trim();
    if s.len() <= 512
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
    {
        s
    } else {
        ""
    }
}
fn blocked(name: &str, pattern: &str) -> Result<HashSet<String>> {
    let re = Regex::new(pattern)?;
    var(name, "")
        .split([',', ' ', '\t', '\n', '\r'])
        .filter(|s| !s.is_empty())
        .map(|val| {
            re.captures(val)
                .map(|m| m[1].to_owned())
                .with_context(|| format!("invalid entry in {name}"))
        })
        .collect()
}
pub struct Settings {
    pub bind: SocketAddr,
    pub base: String,
    pub database: String,
    pub secret: [u8; 32],
    pub registration: bool,
    pub memory: u64,
    pub disk: u64,
    pub settle: u64,
    pub parallel_movies: bool,
    pub parallel_episodes: bool,
    pub swr: u64,
    pub metadata_timeout: u64,
    pub search: u64,
    pub recent: u64,
    pub recent_days: u64,
    pub metadata: u64,
    pub stale: u64,
    pub max_age: u64,
    pub empty_age: u64,
    pub tmdb: String,
    pub tvdb: String,
    pub pin: String,
    pub admin: String,
    pub films: bool,
    pub anime: bool,
    pub videos: HashSet<String>,
    pub channels: HashSet<String>,
    #[cfg(feature = "loopback-fixtures")]
    pub fixture_port: u16,
}
impl Settings {
    pub fn load() -> Result<Self> {
        if Path::new(".env").exists() {
            dotenvy::from_path(".env").map_err(|_| anyhow::anyhow!("cannot parse .env"))?;
        }
        let bind: SocketAddr =
            format!("{}:{}", var("HOST", "127.0.0.1"), var("PORT", "17001")).parse()?;
        let url = Url::parse(&var("PUBLIC_BASE_URL", &format!("http://{bind}")))?;
        ensure!(
            url.path() == "/"
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
                && (url.scheme() == "https"
                    || (url.scheme() == "http"
                        && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")))),
            "PUBLIC_BASE_URL must be an HTTPS origin or local HTTP origin"
        );
        let secret = hex::decode(var("SECRET_KEY", ""))
            .ok()
            .and_then(|v| v.try_into().ok())
            .context("set SECRET_KEY to 64 hex digits or run --init in a new directory")?;
        let db = var("DATABASE_URL", "sqlite://./data/youstream.db");
        let database = if db == "sqlite::memory:" {
            ":memory:".to_owned()
        } else {
            let file = db
                .strip_prefix("sqlite://")
                .filter(|p| p.starts_with('/') || p.starts_with("./"))
                .context("Rust requires a SQLite DATABASE_URL")?;
            let file = percent_encoding::percent_decode_str(file)
                .decode_utf8()?
                .to_string();
            if let Some(parent) = Path::new(&file).parent() {
                let mut dir = DirBuilder::new();
                #[cfg(unix)]
                dir.mode(0o700);
                dir.recursive(true).create(parent)?;
            }
            file
        };
        Ok(Self {
            bind,
            base: url.origin().ascii_serialization(),
            database,
            secret,
            registration: flag("ALLOW_REGISTRATION", "true")?,
            memory: number("CACHE_MEMORY_MB", 32, 1, 4096)? << 20,
            disk: number("CACHE_DATABASE_MB", 256, 0, 65536)? << 20,
            parallel_movies: flag("PARALLEL_MOVIE_SEARCH", "true")?,
            parallel_episodes: flag("PARALLEL_EPISODE_SEARCH", "true")?,
            swr: ttl("CACHE_SWR_TTL", "1h")?.min(86400),
            metadata_timeout: number("METADATA_TIMEOUT_MS", 2000, 100, 8000)?,
            settle: number("SEARCH_SETTLE_MS", 150, 0, 5000)?,
            search: ttl("CACHE_SEARCH_TTL", "24h")?,
            recent: ttl("CACHE_SEARCH_RECENT_TTL", "3h")?,
            recent_days: number("CACHE_RECENT_DAYS", 30, 0, 3650)?,
            metadata: ttl("CACHE_METADATA_TTL", "3d")?,
            stale: ttl("CACHE_STALE_TTL", "7d")?,
            max_age: ttl("STREAM_CACHE_MAX_AGE", "6h")?,
            empty_age: ttl("STREAM_CACHE_MAX_AGE_EMPTY", "1h")?,
            tmdb: clean_key(&var("TMDB_API_KEY", "")).into(),
            tvdb: var("TVDB_API_KEY", ""),
            pin: var("TVDB_PIN", ""),
            admin: var("CACHE_ADMIN_TOKEN", ""),
            films: flag("IMDB_DATASETS", "off")?,
            anime: flag("ANIME_DATASET", "off")?,
            videos: blocked(
                "BLOCKED_VIDEOS",
                r"(?:^|[?&]v=|youtu\.be/|/(?:shorts|embed|live)/)([\w-]{11})(?:$|[?&#/])",
            )?,
            channels: blocked(
                "BLOCKED_CHANNELS",
                r"(?:^|/channel/)(UC[\w-]{22})(?:$|[?&#/])",
            )?,
            #[cfg(feature = "loopback-fixtures")]
            fixture_port: env::var("FIXTURE_PORT")
                .context("test build requires FIXTURE_PORT")?
                .parse()?,
        })
    }
    // A restart with a changed blocklist, provider or lifetime must never
    // restore results from a different host policy.
    pub fn policy(&self) -> String {
        let mut videos: Vec<_> = self.videos.iter().collect();
        let mut channels: Vec<_> = self.channels.iter().collect();
        videos.sort_unstable();
        channels.sort_unstable();
        crate::db::digest(
            json!([
                env!("CARGO_PKG_VERSION"),
                self.tmdb,
                self.tvdb,
                self.pin,
                videos,
                channels,
                self.films,
                self.anime,
                self.search,
                self.recent,
                self.recent_days,
                self.metadata,
                self.stale,
                self.swr,
                self.max_age,
                self.empty_age,
                self.parallel_movies,
                self.parallel_episodes,
                self.metadata_timeout
            ])
            .to_string(),
        )
    }
    pub fn blocked(&self, v: &Value) -> bool {
        self.videos.contains(v["id"].as_str().unwrap_or(""))
            || self
                .channels
                .contains(v["channelId"].as_str().unwrap_or(""))
    }
    pub fn credits(&self) -> Value {
        let mut credits = vec![
            json!({"text":"This product uses the TMDB API but is not endorsed or certified by TMDB.","href":"https://www.themoviedb.org","image":"/tmdb.svg","imageAlt":"TMDB"}),
            json!({"text":"Episode runtimes from TVmaze.com (CC BY-SA 4.0)","href":"https://www.tvmaze.com"}),
            json!({"text":"Dislike estimates from Return YouTube Dislike","href":"https://returnyoutubedislike.com"}),
        ];
        if !self.tvdb.is_empty() {
            credits
                .push(json!({"text":"Episode data from TheTVDB.com","href":"https://thetvdb.com"}))
        }
        if self.films {
            credits.push(json!({"text":"Information courtesy of IMDb (https://www.imdb.com). Used with permission.","href":"https://www.imdb.com"}))
        }
        if self.anime {
            credits.push(json!({"text":"Anime names and ids from the anime offline database, under the Open Database License (ODbL 1.0)","href":"https://github.com/manami-project/anime-offline-database"}))
        }
        json!(credits)
    }
}
