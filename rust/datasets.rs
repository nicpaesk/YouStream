//! Optional large public datasets. Build new indexes away from the request
//! path. The default installation makes no network requests at startup.
use crate::{
    App,
    http::{list, number, text},
};
use anyhow::{Result, ensure};
use flate2::read::GzDecoder;
use parking_lot::RwLock;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs::File,
    io::{BufRead, BufReader},
    path::Path,
    sync::Arc,
    time::Duration,
};
use tokio::io::AsyncWriteExt;

type AnimeIndex = HashMap<String, Arc<Value>>;
#[derive(Default)]
pub struct Datasets {
    films: RwLock<Vec<(u32, u16)>>,
    anime: RwLock<AnimeIndex>,
}
impl Datasets {
    pub fn ready(&self, films: bool) -> bool {
        if films {
            !self.films.read().is_empty()
        } else {
            !self.anime.read().is_empty()
        }
    }
    pub fn film(&self, id: Option<&str>) -> Option<u64> {
        let id = id?.strip_prefix("tt")?.parse().ok()?;
        let index = self.films.read();
        let pos = index.binary_search_by_key(&id, |v| v.0).ok()?;
        Some(index[pos].1 as u64 * 60)
    }
    pub fn anime(&self, source: &str, id: &str) -> Value {
        self.anime
            .read()
            .get(&format!("{source}:{id}"))
            .map(|v| v.as_ref().clone())
            .unwrap_or_default()
    }
    pub fn status(&self, films: bool, enabled: bool) -> Value {
        if !enabled {
            return json!("off");
        }
        let count = if films {
            self.films.read().len()
        } else {
            self.anime.read().len()
        };
        if count == 0 {
            json!("loading")
        } else {
            json!({"entries":count})
        }
    }
    fn load(&self, path: &Path, films: bool) -> Result<()> {
        let file = File::open(path)?;
        if films {
            let mut rows = vec![];
            let mut reader = BufReader::new(GzDecoder::new(file)).take(8u64 << 30);
            let mut line = String::new();
            while reader.read_line(&mut line)? > 0 {
                let mut fields = line.split('\t');
                let id = fields.next().and_then(|v| v.strip_prefix("tt"));
                if matches!(
                    fields.next(),
                    Some("movie" | "tvMovie" | "tvSpecial" | "video" | "short")
                ) && let Some(n) = id.and_then(|s| s.parse::<u32>().ok())
                    && let Some(mins) = fields
                        .nth(5)
                        .and_then(|s| s.parse::<u16>().ok())
                        .filter(|m| *m > 0)
                {
                    rows.push((n, mins));
                }
                line.clear();
            }
            ensure!(
                !rows.is_empty() && reader.limit() > 0,
                "invalid IMDb dataset"
            );
            rows.sort_unstable_by_key(|r| r.0);
            *self.films.write() = rows;
        } else {
            let mut map = AnimeIndex::new();
            for row in BufReader::new(file).lines() {
                let v: Value = serde_json::from_str(&row?)?;
                let title = text(&v, "title").trim();
                if title.is_empty() {
                    continue;
                }
                let mut ids = json!({});
                let mut keys = vec![];
                for src in list(&v["sources"]).iter().filter_map(Value::as_str) {
                    let Some((site, n)) = src.split_once("/anime/") else {
                        continue;
                    };
                    let kind = match site {
                        "https://kitsu.app" | "https://kitsu.io" => "kitsu",
                        "https://myanimelist.net" => "mal",
                        "https://anilist.co" => "anilist",
                        "https://anidb.net" => "anidb",
                        _ => continue,
                    };
                    if let Ok(n) = n.parse::<u64>() {
                        ids[kind] = json!(n);
                        keys.push(format!("{kind}:{n}"));
                    }
                }
                if keys.is_empty() {
                    continue;
                }
                let names: Vec<_> = list(&v["synonyms"])
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|n| n.len() >= 2)
                    .take(100)
                    .collect();
                let seconds = number(&v["duration"]["value"])
                    .filter(|s| *s > 0 && v["duration"]["unit"] == "SECONDS");
                let entry = Arc::new(
                    json!({"title":title,"names":names,"ids":ids,"year":v["animeSeason"]["year"],"seconds":seconds}),
                );
                for k in keys {
                    map.insert(k, entry.clone());
                }
            }
            ensure!(!map.is_empty(), "no recognised anime IDs");
            *self.anime.write() = map;
        }
        Ok(())
    }
}
use std::io::Read;

impl App {
    pub fn start_datasets(self: &Arc<Self>) {
        for (films, enabled) in [(true, self.cfg.films), (false, self.cfg.anime)] {
            if !enabled {
                continue;
            }
            let app = self.clone();
            tokio::spawn(async move {
                let period = Duration::from_secs(if films { 86400 } else { 7 * 86400 });
                let dir = Path::new(&app.cfg.database)
                    .parent()
                    .unwrap_or(Path::new("."));
                let path = dir.join(if films {
                    "title.basics.tsv.gz"
                } else {
                    "anime-offline-database.jsonl"
                });
                if path.is_file()
                    && app.load_index(&path, films).await.is_ok()
                    && let Ok(age) = path
                        .metadata()
                        .and_then(|m| m.modified())
                        .and_then(|t| t.elapsed().map_err(std::io::Error::other))
                {
                    tokio::time::sleep(period.saturating_sub(age)).await;
                }
                loop {
                    let ok = app.refresh_index(&path, films).await.is_ok();
                    if !ok {
                        eprintln!("Optional dataset update failed. Will retry in an hour.")
                    }
                    tokio::time::sleep(if ok {
                        period
                    } else {
                        Duration::from_secs(3600)
                    })
                    .await;
                }
            });
        }
    }
    async fn load_index(self: &Arc<Self>, path: &Path, films: bool) -> Result<()> {
        let app = self.clone();
        let file = path.to_owned();
        tokio::task::spawn_blocking(move || app.datasets.load(&file, films)).await?
    }
    async fn refresh_index(self: &Arc<Self>, path: &Path, films: bool) -> Result<()> {
        let url = if films {
            "https://datasets.imdbws.com/title.basics.tsv.gz"
        } else {
            "https://github.com/cedya77/anime-offline-database/releases/download/latest/anime-offline-database.jsonl"
        };
        let mut res = self
            .client
            .get(self.endpoint(url))
            .header("Accept-Encoding", "identity")
            .timeout(Duration::from_secs(900))
            .send()
            .await?
            .error_for_status()?;
        let temp = path.with_extension("download");
        let mut out = tokio::fs::File::create(&temp).await?;
        let mut size = 0;
        while let Some(bytes) = res.chunk().await? {
            size += bytes.len();
            ensure!(size <= 1 << 30, "oversized dataset");
            out.write_all(&bytes).await?;
        }
        out.flush().await?;
        drop(out);
        self.load_index(&temp, films).await?;
        tokio::fs::rename(temp, path).await?;
        Ok(())
    }
}
