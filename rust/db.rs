//! SQLite transactions are short and run off Tokio's I/O threads. Profile
//! tables and field encryption are interoperable with src/profiles/store.js.
use crate::settings::{Settings, random};
use aes_gcm::{
    Aes256Gcm, KeyInit, Nonce,
    aead::{Aead, Payload},
};
use anyhow::{Context, Result, anyhow, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use parking_lot::Mutex;
use rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::sync::Arc;

pub fn digest(text: impl AsRef<[u8]>) -> String {
    hex::encode(Sha256::digest(text))
}
pub fn token() -> String {
    B64.encode(random::<32>())
}
pub fn derive(secret: &[u8], material: &[u8], purpose: &str, id: &str) -> [u8; 32] {
    let mut key = [0; 32];
    Hkdf::<Sha256>::new(Some(secret), material)
        .expand(format!("youstream {purpose} {id}").as_bytes(), &mut key)
        .expect("fixed key size");
    key
}
pub fn seal(key: &[u8; 32], data: impl AsRef<[u8]>, field: &str) -> Result<String> {
    let nonce = random::<12>();
    let body = Aes256Gcm::new(key.into())
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: data.as_ref(),
                aad: field.as_bytes(),
            },
        )
        .map_err(|_| anyhow!("could not seal field"))?;
    Ok(format!(
        "v1.{}",
        B64.encode([nonce.as_slice(), &body].concat())
    ))
}
pub fn open(key: &[u8; 32], sealed: &str, field: &str) -> Option<Vec<u8>> {
    let raw = B64.decode(sealed.strip_prefix("v1.")?).ok()?;
    if raw.len() < 28 {
        return None;
    }
    Aes256Gcm::new(key.into())
        .decrypt(
            Nonce::from_slice(&raw[..12]),
            Payload {
                msg: &raw[12..],
                aad: field.as_bytes(),
            },
        )
        .ok()
}
pub fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

#[derive(Clone)]
pub struct Db(Arc<Mutex<Connection>>);
impl Db {
    pub fn start(config: &Settings) -> Result<Self> {
        let mut db = Connection::open(&config.database).context("open SQLite database")?;
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON; PRAGMA trusted_schema=OFF;")?;
        let tx = db.transaction()?;
        tx.execute_batch(include_str!(concat!(env!("OUT_DIR"), "/profiles.sql")))?;
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&config.secret)?;
        mac.update(b"youstream profiles");
        let fingerprint = hex::encode(mac.finalize().into_bytes());
        tx.execute(
            "INSERT OR IGNORE INTO profile_store(name,value) VALUES ('secret',?)",
            [&fingerprint],
        )?;
        let saved: String = tx.query_row(
            "SELECT value FROM profile_store WHERE name='secret'",
            [],
            |r| r.get(0),
        )?;
        ensure!(
            saved == fingerprint,
            "SECRET_KEY does not match this database"
        );
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS rust_cache(
            key TEXT PRIMARY KEY, ns TEXT NOT NULL, data TEXT NOT NULL, fresh INTEGER NOT NULL,
            expires INTEGER NOT NULL, size INTEGER NOT NULL);
            CREATE INDEX IF NOT EXISTS rust_expiry ON rust_cache(expires);",
        )?;
        tx.execute("DELETE FROM profile_sessions WHERE expires_at<=?", [now()])?;
        tx.execute("DELETE FROM rust_cache WHERE expires<=?", [now()])?;
        if config.disk == 0 {
            tx.execute("DELETE FROM rust_cache", [])?;
        }
        tx.commit()?;
        Ok(Self(Arc::new(Mutex::new(db))))
    }
    pub fn start_cleanup(&self) {
        let db = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
                let _ = db
                    .run(|db| {
                        db.execute("DELETE FROM profile_sessions WHERE expires_at<=?", [now()])?;
                        db.execute("DELETE FROM rust_cache WHERE expires<=?", [now()])?;
                        Ok(())
                    })
                    .await;
            }
        });
    }
    pub async fn run<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let db = self.0.clone();
        tokio::task::spawn_blocking(move || f(&mut db.lock())).await?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn encrypted_fields_are_bound_to_their_context() {
        let key = random::<32>();
        let text = seal(&key, "secret", "id/config").unwrap();
        assert_eq!(open(&key, &text, "id/config").unwrap(), b"secret");
        assert!(open(&key, &text, "other/config").is_none());
        assert!(open(&random(), &text, "id/config").is_none());
    }
}
