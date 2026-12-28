use crate::{App, cache::Upstream};
use reqwest::{Client, RequestBuilder, StatusCode, redirect::Policy};
use serde_json::Value;
use std::time::Duration;

pub fn client() -> anyhow::Result<Client> {
    let builder = Client::builder()
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(8))
        .pool_idle_timeout(Duration::from_secs(90))
        .pool_max_idle_per_host(6)
        .tcp_nodelay(true)
        .gzip(true)
        .user_agent("YouStream/0.19 (+https://github.com/nicpaesk/YouStream)");
    #[cfg(feature = "loopback-fixtures")]
    let builder = builder.redirect(Policy::none());
    #[cfg(not(feature = "loopback-fixtures"))]
    let builder = builder.https_only(true).redirect(Policy::limited(4));
    Ok(builder.build()?)
}
impl App {
    // All callers construct URLs from fixed hosts and validated identifiers.
    // Fixture binaries never use real providers, even on a redirect.
    pub fn endpoint(&self, url: &str) -> String {
        #[cfg(feature = "loopback-fixtures")]
        return format!(
            "http://127.0.0.1:{}/{}",
            self.cfg.fixture_port,
            url.strip_prefix("https://").unwrap()
        );
        #[cfg(not(feature = "loopback-fixtures"))]
        url.to_owned()
    }
    pub async fn request(&self, req: RequestBuilder) -> Upstream<(StatusCode, Value)> {
        let _slot = self.upstream.acquire().await.map_err(|_| "unavailable")?;
        let mut res = req.send().await.map_err(|_| "unavailable")?;
        let status = res.status();
        let mut body = Vec::new();
        while let Some(chunk) = res.chunk().await.map_err(|_| "unavailable")? {
            if body.len() + chunk.len() > 16 << 20 {
                return Err("unavailable");
            }
            body.extend_from_slice(&chunk);
        }
        let value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        if status.is_success() && value.is_null() {
            return Err("unavailable");
        }
        Ok((status, value))
    }
}
pub fn text<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("")
}
pub fn list(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
pub fn number(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str()?.parse().ok())
}
pub fn valid_id(s: &str) -> bool {
    s.len() == 11
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
}
