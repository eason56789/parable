//! Thin async HTTP client over the in-process harness REST API + a helper to spawn
//! background tasks on the shared tokio runtime and wake the egui event loop.

use serde_json::Value;
use std::sync::{OnceLock, RwLock};
use std::time::Duration;

pub struct Api {
    pub base: String,
    pub token: String,
    pub client: reqwest::Client,
}

static API: OnceLock<RwLock<Api>> = OnceLock::new();
static RT: OnceLock<tokio::runtime::Handle> = OnceLock::new();
static CTX: OnceLock<RwLock<Option<egui::Context>>> = OnceLock::new();

impl Api {
    fn new(base: &str, token: &str) -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(180))
            .connect_timeout(Duration::from_secs(5))
            .no_proxy()
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Api {
            base: base.trim_end_matches('/').to_string(),
            token: token.to_string(),
            client,
        }
    }
}

pub fn init(base: &str, token: &str) {
    let holder = API.get_or_init(|| RwLock::new(Api::new(base, token)));
    if let Ok(mut w) = holder.write() {
        *w = Api::new(base, token);
    }
}

pub fn base() -> String {
    API.get()
        .and_then(|r| r.read().ok().map(|a| a.base.clone()))
        .unwrap_or_default()
}

pub fn token() -> String {
    API.get()
        .and_then(|r| r.read().ok().map(|a| a.token.clone()))
        .unwrap_or_default()
}

/// Register the tokio runtime used for all background work.
pub fn set_runtime(h: tokio::runtime::Handle) {
    let _ = RT.set(h);
}

pub fn handle() -> Option<tokio::runtime::Handle> {
    RT.get().cloned()
}

/// Register the egui context so background tasks can request repaints.
pub fn set_ctx(ctx: egui::Context) {
    let holder = CTX.get_or_init(|| RwLock::new(None));
    if let Ok(mut w) = holder.write() {
        *w = Some(ctx);
    }
}

pub fn repaint() {
    if let Some(holder) = CTX.get() {
        if let Ok(g) = holder.read() {
            if let Some(ctx) = g.as_ref() {
                ctx.request_repaint();
            }
        }
    }
}

/// Spawn a fire-and-forget task on the shared runtime; wakes the UI when it finishes.
pub fn spawn<F>(fut: F)
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    if let Some(h) = handle() {
        h.spawn(async move {
            fut.await;
            repaint();
        });
    }
}

fn client_snapshot() -> (String, String, reqwest::Client) {
    match API.get().and_then(|r| r.read().ok().map(|a| (a.base.clone(), a.token.clone(), a.client.clone()))) {
        Some(x) => x,
        None => ("http://127.0.0.1:0".into(), String::new(), reqwest::Client::new()),
    }
}

fn err_text(status: reqwest::StatusCode, body: &str) -> String {
    let msg = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(|s| s.to_string()))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            let t = body.trim();
            if t.is_empty() {
                status.to_string()
            } else if t.len() > 240 {
                let mut end = 240.min(t.len());
                while end > 0 && !t.is_char_boundary(end) {
                    end -= 1;
                }
                format!("{}…", &t[..end])
            } else {
                t.to_string()
            }
        });
    if status == reqwest::StatusCode::UNAUTHORIZED {
        format!("401 {}", msg)
    } else {
        format!("{} {}", status.as_u16(), msg)
    }
}

async fn send(method: reqwest::Method, path: &str, body: Option<Value>) -> Result<Value, String> {
    let (base, token, client) = client_snapshot();
    let url = format!("{}{}", base, path);
    let mut req = client.request(method, &url).header("X-Parable-Token", token);
    if let Some(b) = body {
        req = req.json(&b);
    }
    match req.send().await {
        Ok(resp) => {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            if !status.is_success() {
                return Err(err_text(status, &text));
            }
            if text.trim().is_empty() {
                return Ok(Value::Null);
            }
            match serde_json::from_str::<Value>(&text) {
                Ok(v) => Ok(v),
                Err(_) => Ok(Value::String(text)),
            }
        }
        Err(e) => Err(format!("{}", e)),
    }
}

pub async fn request(method: &str, path: &str, body: Option<Value>) -> Result<Value, String> {
    let m = reqwest::Method::from_bytes(method.to_ascii_uppercase().as_bytes())
        .unwrap_or(reqwest::Method::GET);
    send(m, path, body).await
}

pub async fn get(path: &str) -> Result<Value, String> {
    send(reqwest::Method::GET, path, None).await
}

pub async fn post(path: &str, body: Value) -> Result<Value, String> {
    send(reqwest::Method::POST, path, Some(body)).await
}

pub async fn post_empty(path: &str) -> Result<Value, String> {
    send(reqwest::Method::POST, path, Some(Value::Object(Default::default()))).await
}

pub async fn patch(path: &str, body: Value) -> Result<Value, String> {
    send(reqwest::Method::PATCH, path, Some(body)).await
}

pub async fn put(path: &str, body: Value) -> Result<Value, String> {
    send(reqwest::Method::PUT, path, Some(body)).await
}

pub async fn delete(path: &str) -> Result<Value, String> {
    send(reqwest::Method::DELETE, path, None).await
}

pub async fn delete_body(path: &str, body: Value) -> Result<Value, String> {
    send(reqwest::Method::DELETE, path, Some(body)).await
}

/// Percent-encode a query value (RFC 3986 unreserved kept).
pub fn urlencode(s: &str) -> String {
    let mut out = String::new();
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(*b as char),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

/// `POST /api/attachments?name=…` with a raw byte body. Returns `{path, kind, name, size}`.
pub async fn upload_attachment(name: &str, bytes: Vec<u8>) -> Result<Value, String> {
    let (base, token, client) = client_snapshot();
    let url = format!("{}/api/attachments?name={}", base, urlencode(name));
    match client
        .post(&url)
        .header("X-Parable-Token", token)
        .header("Content-Type", "application/octet-stream")
        .body(bytes)
        .send()
        .await
    {
        Ok(resp) => {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            if !status.is_success() {
                return Err(err_text(status, &text));
            }
            serde_json::from_str::<Value>(&text).map_err(|e| format!("bad response: {}", e))
        }
        Err(e) => Err(format!("{}", e)),
    }
}

/// Aggregated per-session usage counters (mirrors the web UI stats popover).
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct UsageAgg {
    #[serde(default)]
    pub input: u64,
    #[serde(default)]
    pub output: u64,
    #[serde(default)]
    pub cache_read: u64,
    #[serde(default)]
    pub cache_write: u64,
    #[serde(default)]
    pub turns: u64,
    #[serde(default)]
    pub cost_usd: f64,
    #[serde(default)]
    pub last_ctx: u64,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub last_ts: u64,
}

impl UsageAgg {
    pub fn total_tokens(&self) -> u64 {
        self.input + self.output + self.cache_read + self.cache_write
    }
    pub fn add_usage(&mut self, usage: &Value) {
        self.input += crate::util::vu64(usage, "input_tokens");
        self.output += crate::util::vu64(usage, "output_tokens");
        self.cache_read += crate::util::vu64(usage, "cache_read_input_tokens");
        self.cache_write += crate::util::vu64(usage, "cache_creation_input_tokens");
        self.turns += 1;
    }
    pub fn merge(&mut self, o: &UsageAgg) {
        self.input += o.input;
        self.output += o.output;
        self.cache_read += o.cache_read;
        self.cache_write += o.cache_write;
        self.turns += o.turns;
        self.cost_usd += o.cost_usd;
        if o.last_ts >= self.last_ts {
            self.last_ts = o.last_ts;
            if !o.model.is_empty() {
                self.model = o.model.clone();
            }
            if o.last_ctx > 0 {
                self.last_ctx = o.last_ctx;
            }
        }
    }
}