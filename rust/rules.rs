//! The shared, deterministic rules run off the async executor. Only the
//! bundled source is compiled. Requests cross the boundary as JSON data.
use anyhow::{Result, anyhow};
use rquickjs::{CatchResultExt, Context, Function, Runtime, function::Func};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    cell::Cell,
    rc::Rc,
    thread,
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, oneshot};
use url::Url;

struct Job {
    op: &'static str,
    input: Value,
    send: oneshot::Sender<Result<Value>>,
}

#[derive(Clone)]
pub struct Rules(mpsc::Sender<Job>);

fn parse_url(input: String) -> String {
    let Ok(url) = Url::parse(&input) else {
        return "null".into();
    };
    let query: std::collections::BTreeMap<_, _> = url.query_pairs().collect();
    json!({"hostname":url.host_str(),"pathname":url.path(),"query":query}).to_string()
}

impl Rules {
    pub fn new() -> Result<Self> {
        let (send, mut recv) = mpsc::channel::<Job>(64);
        let (ready, wait) = std::sync::mpsc::channel();
        thread::Builder::new()
            .name("rules".into())
            .stack_size(4 << 20)
            .spawn(move || {
                let rt = Runtime::new().expect("QuickJS runtime");
                rt.set_memory_limit(48 << 20);
                rt.set_max_stack_size(1 << 20);
                let start = Rc::new(Cell::new(Instant::now()));
                let timer = start.clone();
                rt.set_interrupt_handler(Some(Box::new(move || {
                    timer.get().elapsed() > Duration::from_secs(2)
                })));
                let ctx = Context::full(&rt).expect("QuickJS context");
                let loaded = ctx.with(|c| {
                    c.globals().set("parseUrl", Func::from(parse_url))?;
                    c.globals().set(
                        "sha256",
                        Func::from(|input: String| hex::encode(Sha256::digest(input))),
                    )?;
                    c.eval::<(), _>(include_str!(concat!(env!("OUT_DIR"), "/rules.js")))
                        .catch(&c)
                        .map_err(|e| anyhow!("loading rules: {e}"))
                });
                if ready.send(loaded).is_err() {
                    return;
                }
                while let Some(job) = recv.blocking_recv() {
                    if job.send.is_closed() {
                        continue;
                    }
                    start.set(Instant::now());
                    let result = ctx.with(|c| -> Result<Value> {
                        let dispatch: Function = c.globals().get("dispatch")?;
                        let data: String = dispatch
                            .call((job.op, job.input.to_string()))
                            .catch(&c)
                            .map_err(|_| anyhow!("error running {}", job.op))?;
                        Ok(serde_json::from_str(&data)?)
                    });
                    let _ = job.send.send(result);
                }
            })?;
        wait.recv()??;
        Ok(Self(send))
    }
    pub async fn run(&self, op: &'static str, input: Value) -> Result<Value> {
        let (send, wait) = oneshot::channel();
        self.0
            .send(Job { op, input, send })
            .await
            .map_err(|_| anyhow!("rules worker stopped"))?;
        wait.await?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn shared_rules() {
        let r = Rules::new().unwrap();
        let data = r.run("settings",json!({"raw":{"youtubeKey":"abc","catalogs":[{"q":"some news"}]},"baseUrl":"https://example.net"})).await.unwrap();
        assert_eq!(data["settings"]["maxResults"], 5);
        assert_eq!(data["manifest"]["catalogs"].as_array().unwrap().len(), 2);
        let html = r
            .run("configure", json!({"baseUrl":"https://example.net"}))
            .await
            .unwrap();
        assert!(html.as_str().unwrap().contains("/configure.js?v="));
    }
}
