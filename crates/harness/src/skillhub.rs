//! 技能社区（ClawHub / SkillHub）：浏览、搜索、详情、安装、卸载、更新。
//!
//! 对齐 MeowCode 的第三方市场模型：社区技能按「文件清单逐个下载」安装，**不使用
//! zip/tar 压缩包**。上游清单里每个文件给出 `path`、可选 `sha256`、可选 `size`。
//!
//! ## 上游端点（实测公开可用，免 token）
//!
//! | 源 | 列表/搜索 | 详情 | 文件清单 | 单文件 |
//! | --- | --- | --- | --- | --- |
//! | ClawHub `https://clawhub.ai` | `/api/v1/skills?limit=50&sort=downloads&cursor=`；搜索 `/api/v1/search?q=` | `/api/v1/skills/<slug>`（409 AMBIGUOUS_SKILL_SLUG → 带 `?owner=` 重试） | `/api/v1/skills/<slug>/versions/<version>` → `version.files` | `/api/v1/skills/<slug>/file?path=` |
//! | SkillHub `https://api.skillhub.cn` | `/api/skills?page=1&pageSize=50&keyword=`（`{code:0,data:{skills,total}}`） | `/api/v1/skills/<slug>` → `skill` | `/api/v1/skills/<slug>/files` → `files` | `/api/v1/skills/<slug>/file?path=`（302 跳腾讯云 COS CDN） |
//!
//! ## 安全边界
//!
//! - **域名白名单**：只请求官方域名与其 CDN；自定义 redirect 策略对跳一跳目标
//!   再次校验，落到白名单外直接 `stop()`，不跟随。
//! - **ID 校验**：社区 id 必须是 `clawhub-<slug>` / `skillhub-<slug>`，slug 走
//!   `[a-z0-9._-]` 字符集且不含 `..`，不接受绝对路径/盘符/换行。
//! - **清单路径校验**：上游给的文件路径不许穿越技能目录（拒绝 `..`、绝对路径、
//!   Windows 盘符、`\0`）。
//! - **大小/数量上限**：单文件 2 MiB、整包 20 MiB、最多 200 个文件；请求 15s 超时。
//! - **原子安装**：先全部落到唯一临时目录并校验 SHA256，再整体 rename 到目标
//!   技能目录；跨盘 rename 失败回落复制。目标已存在时，除非显式覆盖（更新），
//!   否则拒绝安装。
//! - **只装用户作用域**：社区技能落到 `~/.parable/skills/<id>`，不写项目目录。

use crate::error::HarnessError;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

// ------------------------------------------------------------------ 常量

const CLAWHUB_BASE: &str = "https://clawhub.ai";
const SKILLHUB_BASE: &str = "https://api.skillhub.cn";

/// 单文件大小上限（2 MiB）。
const MAX_FILE_BYTES: usize = 2 * 1024 * 1024;
/// 整技能大小上限（20 MiB）。
const MAX_TOTAL_BYTES: usize = 20 * 1024 * 1024;
/// 最多文件数。
const MAX_FILES: usize = 200;
/// 单请求超时。
const FETCH_TIMEOUT: Duration = Duration::from_secs(15);
/// 瞬时错误（429 / 5xx / 传输失败）重试次数。
const RETRIES: u32 = 2;
/// 跳转次数上限。
const MAX_REDIRECTS: usize = 3;

/// 白名单域名（精确匹配）。
const ALLOWED_HOSTS: &[&str] = &[
    "clawhub.ai",
    "www.clawhub.ai",
    "api.skillhub.cn",
    "skillhub.cn",
];
/// 白名单后缀（CDN 等）：主机等于后缀或以后缀结尾即放行。
const ALLOWED_SUFFIXES: &[&str] = &[
    ".clawhub.ai",
    ".myqcloud.com", // 腾讯云 COS：SkillHub 文件直链（*.cos.accelerate.myqcloud.com）
];

// ------------------------------------------------------------------ 来源

/// 两个上游社区。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Source {
    Clawhub,
    Skillhub,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Clawhub => "clawhub",
            Self::Skillhub => "skillhub",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "clawhub" => Some(Self::Clawhub),
            "skillhub" => Some(Self::Skillhub),
            _ => None,
        }
    }
}

// ------------------------------------------------------------------ 白名单 / ID / 路径校验

/// 主机是否在白名单内（精确域名或后缀匹配）。
pub fn host_allowed(host: &str) -> bool {
    let h = host.trim().to_ascii_lowercase();
    if h.is_empty() {
        return false;
    }
    if ALLOWED_HOSTS.contains(&h.as_str()) {
        return true;
    }
    ALLOWED_SUFFIXES.iter().any(|suf| h.ends_with(suf))
}

fn id_pattern_ok(text: &str) -> bool {
    let mut chars = text.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphanumeric() => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// 解析并校验社区 id：`clawhub-<slug>` / `skillhub-<slug>`。
pub fn assert_safe_id(id: &str) -> Result<(Source, String), HarnessError> {
    if !id_pattern_ok(id) || id.contains("..") {
        return Err(HarnessError::Config(format!("invalid community skill id: {id}")));
    }
    let (_prefix, source, slug) = if let Some(slug) = id.strip_prefix("clawhub-") {
        ("clawhub-", Source::Clawhub, slug.to_owned())
    } else if let Some(slug) = id.strip_prefix("skillhub-") {
        ("skillhub-", Source::Skillhub, slug.to_owned())
    } else {
        return Err(HarnessError::Config(format!(
            "community skill id must start with clawhub- or skillhub-: {id}"
        )));
    };
    if slug.is_empty() || !id_pattern_ok(&slug) {
        return Err(HarnessError::Config(format!("invalid community skill slug: {slug}")));
    }
    Ok((source, slug))
}

/// 上游清单里的文件路径是否安全：相对路径、无穿越段、非绝对路径。
pub fn assert_safe_rel_path(path: &str) -> Result<(), HarnessError> {
    if path.is_empty() || path.chars().count() > 512 || path.contains('\0') {
        return Err(HarnessError::Config(format!("unsafe file path: {path}")));
    }
    // Windows 盘符 `C:\x`、UNC `\\server`、POSIX 绝对路径 `/x` 都拒。
    let bytes = path.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        return Err(HarnessError::Config(format!("unsafe file path: {path}")));
    }
    if path.starts_with('\\') || path.starts_with('/') {
        return Err(HarnessError::Config(format!("unsafe file path: {path}")));
    }
    let normalized = normalize_posix(path);
    if normalized == ".." || normalized.starts_with("../") || normalized.contains("/../") {
        return Err(HarnessError::Config(format!("unsafe file path: {path}")));
    }
    Ok(())
}

/// 把 `/`、`\` 统一成 `/`，折掉 `.` 段（不做语义解析，只做文本归一）。
fn normalize_posix(path: &str) -> String {
    path.replace('\\', "/")
        .split('/')
        .filter(|seg| !seg.is_empty() && *seg != ".")
        .collect::<Vec<_>>()
        .join("/")
}

// ------------------------------------------------------------------ HTTP 客户端

/// 构造一个走配置代理、带白名单跳转策略的 reqwest 客户端。
fn client() -> Result<reqwest::Client, HarnessError> {
    let redirect = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= MAX_REDIRECTS {
            return attempt.stop();
        }
        let host = attempt.url().host_str().unwrap_or("");
        if !host_allowed(host) {
            return attempt.stop();
        }
        attempt.follow()
    });
    let builder = crate::config::apply_proxy(
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(FETCH_TIMEOUT)
            .redirect(redirect)
            .user_agent("parable-skill-hub/1.0"),
    );
    builder
        .build()
        .map_err(|e| HarnessError::Other(format!("HTTP client init failed: {e}")))
}

async fn fetch_text(client: &reqwest::Client, url: &str) -> Result<String, HarnessError> {
    let bytes = fetch_bytes(client, url).await?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// 下载字节，带瞬时错误重试与大小上限；超限直接中止。
async fn fetch_bytes(client: &reqwest::Client, url: &str) -> Result<Vec<u8>, HarnessError> {
    let (status, body) = fetch_raw(client, url).await?;
    if !(200..300).contains(&status) {
        return Err(HarnessError::Other(format!(
            "upstream request failed ({status}): {url}"
        )));
    }
    Ok(body)
}

/// 发出 GET 并保留非 2xx 状态码与响应体（供 ClawHub 409 歧义 slug 解析使用）。
/// 429/5xx 与网络错误仍按原策略重试，最终失败返回最后一次错误。
async fn fetch_raw(
    client: &reqwest::Client,
    url: &str,
) -> Result<(u16, Vec<u8>), HarnessError> {
    if let Some(host) = reqwest::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_string()))
    {
        if !host_allowed(&host) {
            return Err(HarnessError::Other(format!("blocked host: {host}")));
        }
    }
    let mut last: Option<HarnessError> = None;
    for attempt in 0..=RETRIES {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_millis(500 * u64::from(attempt))).await;
        }
        match client.get(url).send().await {
            Ok(resp) => {
                let status = resp.status();
                if status.is_redirection() {
                    return Err(HarnessError::Other(format!("unexpected redirect: {url}")));
                }
                let code = status.as_u16();
                let body = resp
                    .bytes()
                    .await
                    .map_err(|e| HarnessError::Other(format!("download failed: {e}")))?;
                if body.len() > MAX_FILE_BYTES {
                    return Err(HarnessError::Config(format!("file too large: {url}")));
                }
                if code == 429 || status.is_server_error() {
                    last = Some(HarnessError::Other(format!("upstream {code}: {url}")));
                    continue;
                }
                return Ok((code, body.to_vec()));
            }
            Err(e) => {
                last = Some(HarnessError::Other(format!("network error: {e}")));
            }
        }
    }
    Err(last.unwrap_or_else(|| HarnessError::Other("fetch failed".into())))
}

async fn fetch_json(client: &reqwest::Client, url: &str) -> Result<Value, HarnessError> {
    let text = fetch_text(client, url).await?;
    serde_json::from_str::<Value>(&text)
        .map_err(|e| HarnessError::Other(format!("bad payload from {url}: {e}")))
}

// ------------------------------------------------------------------ 条目归一化

fn as_str(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn as_num(v: Option<&Value>) -> Option<f64> {
    v.and_then(Value::as_f64)
}

fn collapse(desc: &str) -> String {
    let mut out = String::with_capacity(desc.len());
    let mut space = false;
    for ch in desc.chars() {
        if ch.is_whitespace() {
            space = true;
            continue;
        }
        if space && !out.is_empty() {
            out.push(' ');
        }
        space = false;
        out.push(ch);
    }
    out = out.trim().to_string();
    if out.chars().count() > 240 {
        out = out.chars().take(240).collect();
    }
    out
}

/// 从 ClawHub 原始条目构造统一 item。
fn clawhub_item(id: &str, item: &Value) -> Value {
    let slug = as_str(item.get("slug"));
    let name = match item.get("displayName") {
        Some(v) if !as_str(Some(v)).is_empty() => as_str(Some(v)),
        _ => slug.clone(),
    };
    let owner = as_str(item.get("ownerHandle"));
    let url = if !owner.is_empty() && !slug.is_empty() {
        format!("{}/{} /skills/{}", CLAWHUB_BASE, owner, slug)
            .replace(" /skills/", "/skills/")
    } else {
        CLAWHUB_BASE.to_string()
    };
    let mut m = Map::new();
    m.insert("id".into(), Value::String(id.into()));
    m.insert("source".into(), Value::String("clawhub".into()));
    m.insert("slug".into(), Value::String(slug));
    m.insert("name".into(), Value::String(name));
    m.insert("description".into(), Value::String(collapse(&as_str(item.get("summary")))));
    m.insert("author".into(), Value::String(owner));
    m.insert(
        "version".into(),
        item.get("latestVersion")
            .and_then(|v| v.get("version"))
            .map(|v| as_str(Some(v)))
            .filter(|s| !s.is_empty())
            .map(Value::String)
            .unwrap_or_else(|| json!("0.0.0")),
    );
    if let Some(d) = as_num(item.get("stats").and_then(|s| s.get("downloads"))) {
        m.insert("downloads".into(), json!(d));
    }
    if let Some(i) = as_num(item.get("stats").and_then(|s| s.get("installs"))) {
        m.insert("installs".into(), json!(i));
    }
    if let Some(s) = as_num(item.get("stats").and_then(|s| s.get("stars"))) {
        m.insert("stars".into(), json!(s));
    }
    if let Some(u) = item.get("updatedAt") {
        m.insert("updatedAt".into(), u.clone());
    }
    m.insert("url".into(), Value::String(url));
    Value::Object(m)
}

/// 从 SkillHub 原始条目构造统一 item。
fn skillhub_item(id: &str, item: &Value) -> Value {
    let slug = as_str(item.get("slug"));
    let name = item
        .get("name")
        .filter(|v| !as_str(Some(v)).is_empty())
        .or_else(|| item.get("displayName").filter(|v| !as_str(Some(v)).is_empty()))
        .map(|v| as_str(Some(v)))
        .unwrap_or_else(|| slug.clone());
    let desc_key = ["description_zh", "description", "summary_zh", "summary"]
        .iter()
        .find_map(|k| item.get(*k).filter(|v| !as_str(Some(v)).is_empty()));
    let author = item
        .get("publisher")
        .and_then(|p| p.get("name"))
        .map(|v| as_str(Some(v)))
        .filter(|s| !s.is_empty())
        .or_else(|| {
            item.get("namespace")
                .and_then(|n| n.get("displayName"))
                .map(|v| as_str(Some(v)))
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| as_str(item.get("ownerName")));
    let url = item
        .get("homepage")
        .filter(|v| !as_str(Some(v)).is_empty())
        .map(|v| as_str(Some(v)))
        .unwrap_or_else(|| format!("{}/{}", SKILLHUB_BASE, slug));
    let mut m = Map::new();
    m.insert("id".into(), Value::String(id.into()));
    m.insert("source".into(), Value::String("skillhub".into()));
    m.insert("slug".into(), Value::String(slug));
    m.insert("name".into(), Value::String(name));
    m.insert(
        "description".into(),
        Value::String(collapse(&as_str(desc_key))),
    );
    m.insert("author".into(), Value::String(author));
    m.insert(
        "version".into(),
        item.get("version")
            .filter(|v| !as_str(Some(v)).is_empty())
            .map(|v| Value::String(as_str(Some(v))))
            .unwrap_or_else(|| json!("0.0.0")),
    );
    if let Some(d) = as_num(item.get("downloads")) {
        m.insert("downloads".into(), json!(d));
    }
    if let Some(i) = as_num(item.get("installs")) {
        m.insert("installs".into(), json!(i));
    }
    if let Some(s) = as_num(item.get("stars")) {
        m.insert("stars".into(), json!(s));
    }
    if let Some(u) = item.get("updated_at") {
        m.insert("updatedAt".into(), u.clone());
    }
    if let Some(icon) = item.get("iconUrl").filter(|v| !as_str(Some(v)).is_empty()) {
        m.insert("iconUrl".into(), Value::String(as_str(Some(icon))));
    }
    m.insert("url".into(), Value::String(url));
    Value::Object(m)
}

// ------------------------------------------------------------------ ClawHub 读

struct ClawFetch<'a> {
    client: &'a reqwest::Client,
    /// slug → ownerHandle 记忆：409 歧义时记住第一个 owner，后续请求带上。
    owner_cache: std::sync::Mutex<HashMap<String, String>>,
}

impl<'a> ClawFetch<'a> {
    fn new(client: &'a reqwest::Client) -> Self {
        Self {
            client,
            owner_cache: std::sync::Mutex::new(HashMap::new()),
        }
    }

    async fn fetch(&self, url: &mut UrlBuilder, slug: &str) -> Result<String, HarnessError> {
        if let Some(owner) = self
            .owner_cache
            .lock()
            .ok()
            .and_then(|c| c.get(slug).cloned())
        {
            if !url.has("owner") {
                url.set("owner", &owner);
            }
        }
        let (status, raw) = fetch_raw(self.client, &url.to_url()).await?;
        let text = String::from_utf8_lossy(&raw).into_owned();
        // ClawHub 对歧义 slug 返回 HTTP 409 + JSON(code=AMBIGUOUS_SKILL_SLUG)；
        // 旧实现直接按非 2xx 报错，导致带 matches 的响应体被丢弃、重试带 owner 的逻辑无法触达。
        if let Some(owner) = parse_ambiguous_owner(&text, slug)? {
            if let Ok(mut c) = self.owner_cache.lock() {
                c.insert(slug.to_owned(), owner.clone());
            }
            url.set("owner", &owner);
            let (status, raw) = fetch_raw(self.client, &url.to_url()).await?;
            if !(200..300).contains(&status) {
                return Err(HarnessError::Other(format!(
                    "upstream request failed ({status}): {}",
                    url.to_url()
                )));
            }
            return Ok(String::from_utf8_lossy(&raw).into_owned());
        }
        if !(200..300).contains(&status) {
            return Err(HarnessError::Other(format!(
                "upstream request failed ({status}): {}",
                url.to_url()
            )));
        }
        Ok(text)
    }
}

/// 解析 ClawHub 歧义 slug 响应（HTTP 409 或 200 的 JSON 信封），返回首个 ownerHandle。
/// 非歧义响应返回 `Ok(None)`；歧义但没有可用 match 返回错误。
fn parse_ambiguous_owner(text: &str, slug: &str) -> Result<Option<String>, HarnessError> {
    let Ok(probe) = serde_json::from_str::<Value>(text) else {
        return Ok(None);
    };
    if probe.get("code").and_then(Value::as_str) != Some("AMBIGUOUS_SKILL_SLUG") {
        return Ok(None);
    }
    let owner = probe
        .get("matches")
        .and_then(|m| m.get(0))
        .and_then(|f| f.get("ownerHandle"))
        .map(|v| as_str(Some(v)))
        .filter(|s| !s.is_empty());
    match owner {
        Some(o) => Ok(Some(o)),
        None => Err(HarnessError::Other(format!(
            "clawhub ambiguous slug without owner match: {slug}"
        ))),
    }
}

async fn clawhub_list(
    client: &reqwest::Client,
    query: Option<&str>,
) -> Result<(Vec<Value>, Option<String>), HarnessError> {
    if let Some(q) = query {
        let mut url = UrlBuilder::new(format!("{}/api/v1/search", CLAWHUB_BASE));
        url.set("q", q);
        let data = fetch_json(client, &url.to_url()).await?;
        let results = data
            .get("results")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut items = Vec::new();
        for r in results.iter().filter(|r| clawhub_native(r)).take(50) {
            let slug = as_str(r.get("slug"));
            if slug.is_empty() {
                continue;
            }
            let id = format!("clawhub-{slug}");
            let mut synth = Map::new();
            synth.insert("slug".into(), Value::String(slug));
            if let Some(v) = r.get("displayName") {
                synth.insert("displayName".into(), v.clone());
            }
            if let Some(v) = r.get("summary") {
                synth.insert("summary".into(), v.clone());
            }
            if let Some(v) = r.get("downloads") {
                let mut stats = Map::new();
                stats.insert("downloads".into(), v.clone());
                synth.insert("stats".into(), Value::Object(stats));
            }
            if let Some(v) = r.get("updatedAt") {
                synth.insert("updatedAt".into(), v.clone());
            }
            items.push(clawhub_item(&id, &Value::Object(synth)));
        }
        return Ok((items, None));
    }
    let mut url = UrlBuilder::new(format!("{}/api/v1/skills", CLAWHUB_BASE));
    url.set("limit", "50");
    url.set("sort", "downloads");
    let data = fetch_json(client, &url.to_url()).await?;
    let list = data
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut items = Vec::new();
    for item in list.iter().filter(|v| !as_str(v.get("slug")).is_empty()) {
        let id = format!("clawhub-{}", as_str(item.get("slug")));
        items.push(clawhub_item(&id, item));
    }
    let cursor = data
        .get("nextCursor")
        .filter(|v| !as_str(Some(v)).is_empty())
        .map(|v| as_str(Some(v)));
    Ok((items, cursor))
}

fn clawhub_native(r: &Value) -> bool {
    if !r.get("slug").is_some() {
        return false;
    }
    match r.get("source") {
        None => {}
        Some(v) if v.as_str() == Some("clawhub") => {}
        Some(_) => return false,
    }
    true
}

async fn clawhub_detail(
    client: &reqwest::Client,
    slug: &str,
) -> Result<(Value, Option<String>, Vec<Value>, String), HarnessError> {
    let cf = ClawFetch::new(client);
    let mut url = UrlBuilder::new(format!("{}/api/v1/skills/{slug}", CLAWHUB_BASE));
    let text = cf.fetch(&mut url, slug).await?;
    let data: Value = serde_json::from_str(&text)
        .map_err(|e| HarnessError::Other(format!("bad clawhub payload: {e}")))?;
    let skill = data.get("skill").cloned().unwrap_or(Value::Null);
    if skill.get("slug").is_none() {
        return Err(HarnessError::NotFound(format!("clawhub skill not found: {slug}")));
    }
    let id = format!("clawhub-{slug}");
    let mut item = clawhub_item(&id, &skill);
    // 详情信封里的 owner.handle 即 ownerHandle；skill 节点本身不带该字段。
    let owner = data
        .get("owner")
        .and_then(|o| o.get("handle"))
        .map(|v| as_str(Some(v)))
        .filter(|s| !s.is_empty());
    if let Some(o) = &owner {
        if let Some(m) = item.as_object_mut() {
            m.insert("author".into(), Value::String(o.clone()));
        }
    }
    let latest: Option<String> = data
        .get("latestVersion")
        .and_then(|v| v.get("version"))
        .map(|v| as_str(Some(v)))
        .filter(|s| !s.is_empty())
        .or_else(|| {
            skill
                .get("latestVersion")
                .and_then(|v| v.get("version"))
                .map(|v| as_str(Some(v)))
                .filter(|s| !s.is_empty())
        });
    let latest_str = latest.clone().unwrap_or_default();
    let mut files: Vec<Value> = Vec::new();
    if let Some(version) = latest {
        let mut vurl = UrlBuilder::new(format!(
            "{}/api/v1/skills/{}/versions/{}",
            CLAWHUB_BASE, slug, version
        ));
        if let Ok(vtext) = cf.fetch(&mut vurl, slug).await {
            if let Ok(vdata) = serde_json::from_str::<Value>(&vtext) {
                files = vdata
                    .get("version")
                    .and_then(|v| v.get("files"))
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
            }
        }
    }
    // ClawHub 的 description 即 SKILL.md 全文（含 frontmatter）。
    let body = skill
        .get("description")
        .map(|v| as_str(Some(v)))
        .filter(|s| !s.is_empty())
        .map(|s| strip_frontmatter(&s));
    Ok((item, body, files, latest_str))
}

// ------------------------------------------------------------------ SkillHub 读

async fn skillhub_list(
    client: &reqwest::Client,
    query: Option<&str>,
) -> Result<(Vec<Value>, Option<String>), HarnessError> {
    let mut url = UrlBuilder::new(format!("{}/api/skills", SKILLHUB_BASE));
    url.set("page", "1");
    url.set("pageSize", "50");
    if let Some(q) = query {
        url.set("keyword", q);
    }
    let envelope = fetch_json(client, &url.to_url()).await?;
    let code_ok = envelope.get("code").and_then(Value::as_f64) == Some(0.0);
    let skills = envelope
        .get("data")
        .and_then(|d| d.get("skills"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if !code_ok || skills.is_empty() {
        let msg = envelope
            .get("message")
            .map(|v| as_str(Some(v)))
            .unwrap_or_else(|| "bad payload".into());
        return Err(HarnessError::Other(format!("skillhub responded: {msg}")));
    }
    let mut items = Vec::new();
    for item in skills.iter().filter(|v| !as_str(v.get("slug")).is_empty()) {
        let id = format!("skillhub-{}", as_str(item.get("slug")));
        items.push(skillhub_item(&id, item));
    }
    Ok((items, None))
}

async fn skillhub_detail(
    client: &reqwest::Client,
    slug: &str,
) -> Result<(Value, Option<String>, Vec<Value>, String), HarnessError> {
    let data = fetch_json(
        client,
        &format!("{}/api/v1/skills/{}", SKILLHUB_BASE, enc(slug)),
    ).await?;
    let skill = data.get("skill").cloned().unwrap_or(Value::Null);
    if skill.get("slug").is_none() {
        return Err(HarnessError::NotFound(format!("skillhub skill not found: {slug}")));
    }
    let id = format!("skillhub-{slug}");
    let mut item = skillhub_item(&id, &skill);
    let files_env = fetch_json(
        client,
        &format!("{}/api/v1/skills/{}/files", SKILLHUB_BASE, enc(slug)),
    )
    .await
    .unwrap_or(json!({}));
    let files: Vec<Value> = files_env
        .get("files")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let version = files_env
        .get("version")
        .map(|v| as_str(Some(v)))
        .filter(|s| !s.is_empty())
        .or_else(|| item.get("version").map(|v| as_str(Some(v))))
        .unwrap_or_default();
    if let Some(m) = item.as_object_mut() {
        m.insert("version".into(), Value::String(version.clone()));
    }
    let mut body = None;
    if files.iter().any(|f| f.get("path").and_then(Value::as_str) == Some("SKILL.md")) {
        let mut furl = UrlBuilder::new(format!(
            "{}/api/v1/skills/{}/file",
            SKILLHUB_BASE, enc(slug)
        ));
        furl.set("path", "SKILL.md");
        if let Ok(text) = fetch_text(client, &furl.to_url()).await {
            body = Some(strip_frontmatter(&text));
        }
    } else if let Some(ov) = skill.get("overviewMd").map(|v| as_str(Some(v))) {
        if !ov.is_empty() {
            body = Some(strip_frontmatter(&ov));
        }
    }
    Ok((item, body, files, version))
}

/// 去掉 SKILL.md 开头的 `---` frontmatter，正文截断到 60k 字符。
fn strip_frontmatter(raw: &str) -> String {
    let normalized = raw.replace("\r\n", "\n");
    let body = match normalized.strip_prefix("---\n") {
        Some(rest) => match rest.find("\n---") {
            Some(offset) => rest[offset + 4..].trim_start_matches('\n').to_string(),
            None => normalized,
        },
        None => normalized,
    };
    let trimmed = body.trim().to_string();
    if trimmed.chars().count() > 60_000 {
        let head: String = trimmed.chars().take(59_999).collect();
        format!("{head}…")
    } else {
        trimmed
    }
}

// ------------------------------------------------------------------ URL 辅助

/// 极简 URL 构造：base + 有序查询参数（百分号编码）。
struct UrlBuilder {
    base: String,
    params: Vec<(String, String)>,
}

impl UrlBuilder {
    fn new(base: impl Into<String>) -> Self {
        Self {
            base: base.into(),
            params: Vec::new(),
        }
    }
    fn set(&mut self, key: &str, value: &str) {
        if let Some(slot) = self.params.iter_mut().find(|(k, _)| k == key) {
            slot.1 = value.to_owned();
        } else {
            self.params.push((key.to_owned(), value.to_owned()));
        }
    }
    fn has(&self, key: &str) -> bool {
        self.params.iter().any(|(k, _)| k == key)
    }
    fn to_url(&self) -> String {
        if self.params.is_empty() {
            return self.base.clone();
        }
        let q = self
            .params
            .iter()
            .map(|(k, v)| format!("{}={}", enc(k), enc(v)))
            .collect::<Vec<_>>()
            .join("&");
        format!("{}?{q}", self.base)
    }
}

fn enc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

// ------------------------------------------------------------------ 公共 API

/// 社区技能安装目录：`~/.parable/skills/<id>`。
pub fn install_dir(skills_dir: &Path, id: &str) -> PathBuf {
    skills_dir.join(id)
}

/// 已安装社区技能的侧car 清单：`<skills_dir>/.hub/<id>.json`。
fn sidecar(skills_dir: &Path, id: &str) -> PathBuf {
    skills_dir.join(".hub").join(format!("{id}.json"))
}

fn read_sidecar(skills_dir: &Path, id: &str) -> Option<Value> {
    let text = std::fs::read_to_string(sidecar(skills_dir, id)).ok()?;
    serde_json::from_str::<Value>(&text).ok()
}

/// 列出本机已安装的社区技能；`check_updates` 时逐源拉详情比对版本。
pub async fn installed(
    skills_dir: &Path,
    check_updates: bool,
) -> Result<Value, HarnessError> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(skills_dir) else {
        return Ok(json!({ "installed": out }));
    };
    let ids: Vec<String> = rd
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter(|e| e.file_name().to_string_lossy().chars().next().is_some_and(|c| c.is_ascii_alphanumeric()))
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|name| name.starts_with("clawhub-") || name.starts_with("skillhub-"))
        .collect();

    let client = client()?;
    for id in ids {
        let mut meta = read_sidecar(skills_dir, &id).unwrap_or(json!({}));
        let local_version = meta.get("version").map(|v| as_str(Some(v)));
        let mut updatable = Value::Null;
        if check_updates {
            if let Ok((item, _, _, latest)) = detail_inner(&client, &id).await {
                if !latest.is_empty() {
                    if let Some(cur) = local_version.as_deref() {
                        updatable = json!(!cur.is_empty() && cur != latest);
                    }
                }
                if meta.is_object() {
                    let m = meta.as_object_mut().unwrap();
                    m.insert("name".into(), item.get("name").cloned().unwrap_or(json!("")));
                    m.insert("source".into(), item.get("source").cloned().unwrap_or(json!("")));
                }
            }
        }
        let mut m = Map::new();
        m.insert("id".into(), Value::String(id));
        if let Some(source) = meta.get("source") {
            m.insert("source".into(), source.clone());
        }
        if let Some(name) = meta.get("name") {
            m.insert("name".into(), name.clone());
        } else if let Some(name) = meta.get("slug") {
            m.insert("name".into(), name.clone());
        }
        if let Some(v) = local_version {
            m.insert("version".into(), Value::String(v));
        }
        m.insert("updatable".into(), updatable);
        out.push(Value::Object(m));
    }
    Ok(json!({ "installed": out }))
}

/// 搜索 / 浏览两个社区。单源失败只标记 `failed`，不拖垮另一源。
pub async fn search(
    skills_dir: &Path,
    query: Option<&str>,
    source: Option<Source>,
) -> Result<Value, HarnessError> {
    let wanted: Vec<Source> = match source {
        Some(s) => vec![s],
        None => vec![Source::Clawhub, Source::Skillhub],
    };
    let client = client()?;
    let mut items: Vec<Value> = Vec::new();
    let mut sources = Map::new();
    let mut cursors = Map::new();
    let mut failed = 0;

    for s in &wanted {
        let result = match s {
            Source::Clawhub => clawhub_list(&client, query).await,
            Source::Skillhub => skillhub_list(&client, query).await,
        };
        match result {
            Ok((list, cursor)) => {
                sources.insert(s.as_str().into(), json!("ok"));
                if let Some(c) = cursor {
                    cursors.insert(s.as_str().into(), Value::String(c));
                }
                items.extend(list);
            }
            Err(_) => {
                sources.insert(s.as_str().into(), json!("failed"));
                failed += 1;
            }
        }
    }

    let installed_ids: std::collections::HashSet<String> =
        list_installed_ids(skills_dir).into_iter().collect();
    for it in &mut items {
        let id = it.get("id").map(|v| as_str(Some(v))).unwrap_or_default();
        if let Some(m) = it.as_object_mut() {
            m.insert("installed".into(), json!(installed_ids.contains(&id)));
        }
    }

    if items.is_empty() && failed == wanted.len() {
        return Err(HarnessError::Other(
            "all community sources are unreachable: clawhub and skillhub unavailable".into(),
        ));
    }
    Ok(json!({ "items": items, "sources": Value::Object(sources), "nextCursors": Value::Object(cursors) }))
}

/// 详情：返回 `{ item, detail }`。
pub async fn detail(id: &str) -> Result<Value, HarnessError> {
    let client = client()?;
    let (item, body, _, _) = detail_inner(&client, id).await?;
    let mut out = Map::new();
    out.insert("item".into(), item);
    if let Some(body) = body {
        out.insert("detail".into(), Value::String(body));
    }
    Ok(Value::Object(out))
}

async fn detail_inner(
    client: &reqwest::Client,
    id: &str,
) -> Result<(Value, Option<String>, Vec<Value>, String), HarnessError> {
    let (source, slug) = assert_safe_id(id)?;
    match source {
        Source::Clawhub => clawhub_detail(client, &slug).await,
        Source::Skillhub => skillhub_detail(client, &slug).await,
    }
}

/// 安装社区技能。`overwrite=false` 时目标已存在直接拒绝；更新走 `overwrite=true`。
pub async fn install(
    skills_dir: &Path,
    id: &str,
    overwrite: bool,
) -> Result<Value, HarnessError> {
    let (source, slug) = assert_safe_id(id)?;
    let client = client()?;
    let (item, _body, files, version) = detail_inner(&client, id).await?;

    if files.is_empty() {
        return Err(HarnessError::NotFound(format!(
            "community skill has no file list: {id}"
        )));
    }
    if !files
        .iter()
        .any(|f| f.get("path").and_then(Value::as_str) == Some("SKILL.md"))
    {
        return Err(HarnessError::Config(format!(
            "community skill has no SKILL.md: {id}"
        )));
    }
    if files.len() > MAX_FILES {
        return Err(HarnessError::Config(format!(
            "community skill has too many files: {id}"
        )));
    }
    let declared_total: usize = files.iter().map(file_size).sum();
    if files.iter().any(|f| file_size(f) > MAX_FILE_BYTES) || declared_total > MAX_TOTAL_BYTES {
        return Err(HarnessError::Config(format!(
            "community skill exceeds size limits: {id}"
        )));
    }

    let target = install_dir(skills_dir, id);
    if target.exists() && !overwrite {
        return Err(HarnessError::Config(format!("skill already installed: {id}")));
    }

    let owner = item.get("author").map(|v| as_str(Some(v)));
    let tmp_dir = unique_tmp_dir()?;
    let outcome = install_files(&client, source, &slug, owner.as_deref(), &files, &tmp_dir, overwrite).await;
    if let Err(e) = outcome {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        return Err(e);
    }

    // 原子替换：先建父目录，rename 失败回落复制。
    // 注意临时目录必须先完成搬移/复制才能清理——早先在这里先删 tmp 再
    // rename，导致每次安装都报「系统找不到指定的文件 (os error 2)」。
    let committed = commit_staged_dir(&tmp_dir, &target);
    let _ = std::fs::remove_dir_all(&tmp_dir);
    committed?;

    // 侧车元数据：供已安装清单与更新比对。
    std::fs::create_dir_all(skills_dir.join(".hub"))?;
    let meta = json!({
        "id": id,
        "source": source.as_str(),
        "slug": slug,
        "version": version,
        "name": item.get("name").map(|v| as_str(Some(v))).unwrap_or_default(),
        "installedAt": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
    });
    crate::atomic_write(&sidecar(skills_dir, id), &serde_json::to_vec_pretty(&meta)?)?;

    Ok(json!({ "ok": true, "skill": item }))
}

/// 更新：强制覆盖重装。
pub async fn update(skills_dir: &Path, id: &str) -> Result<Value, HarnessError> {
    self::install(skills_dir, id, true).await
}

/// 卸载：删除技能目录与侧车。
pub async fn uninstall(skills_dir: &Path, id: &str) -> Result<Value, HarnessError> {
    let (_, _) = assert_safe_id(id)?;
    let target = install_dir(skills_dir, id);
    // 双保险：目标必须落在 skills 根内。
    let root = skills_dir;
    if !target.starts_with(root) {
        return Err(HarnessError::Config(format!("invalid skill id: {id}")));
    }
    if target.exists() {
        std::fs::remove_dir_all(&target)?;
    }
    let _ = std::fs::remove_file(sidecar(skills_dir, id));
    Ok(json!({ "ok": true, "removed": true }))
}

/// 已安装社区技能 id 集合（只看目录名前缀）。
fn list_installed_ids(skills_dir: &Path) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(skills_dir) else {
        return Vec::new();
    };
    rd.flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.starts_with("clawhub-") || n.starts_with("skillhub-"))
        .collect()
}

fn file_size(f: &Value) -> usize {
    f.get("size")
        .and_then(Value::as_f64)
        .filter(|n| *n > 0.0 && !n.is_nan())
        .map_or(0, |n| n as usize)
}

async fn install_files(
    client: &reqwest::Client,
    source: Source,
    slug: &str,
    owner: Option<&str>,
    files: &[Value],
    tmp_dir: &Path,
    _overwrite: bool,
) -> Result<(), HarnessError> {
    let mut actual_total = 0usize;
    for file in files {
        let rel = as_str(file.get("path"));
        assert_safe_rel_path(&rel)?;
        let url = match source {
            Source::Clawhub => {
                let mut u = UrlBuilder::new(format!(
                    "{}/api/v1/skills/{}/file",
                    CLAWHUB_BASE, enc(slug)
                ));
                u.set("path", &rel);
                // 歧义 slug 必须带 owner，否则文件端点 409。
                if let Some(o) = owner {
                    u.set("owner", o);
                }
                u.to_url()
            }
            Source::Skillhub => {
                let mut u = UrlBuilder::new(format!(
                    "{}/api/v1/skills/{}/file",
                    SKILLHUB_BASE, enc(slug)
                ));
                u.set("path", &rel);
                u.to_url()
            }
        };
        let content = fetch_bytes(client, &url).await?;
        if content.len() > MAX_FILE_BYTES {
            return Err(HarnessError::Config(format!("file too large: {rel}")));
        }
        actual_total += content.len();
        if actual_total > MAX_TOTAL_BYTES {
            return Err(HarnessError::Config("community skill exceeds total size limit".into()));
        }
        if let Some(expected) = file.get("sha256").filter(|v| !as_str(Some(v)).is_empty()) {
            let expected = as_str(Some(expected)).to_lowercase();
            if sha256_hex(&content) != expected {
                return Err(HarnessError::Config(format!(
                    "checksum mismatch for {rel}: {slug}"
                )));
            }
        }
        let dest = rel
            .replace('\\', "/")
            .split('/')
            .fold(tmp_dir.to_path_buf(), |acc, part| acc.join(part));
        if !dest.starts_with(tmp_dir) {
            return Err(HarnessError::Config(format!("unsafe file path: {rel}")));
        }
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&dest, &content)?;
    }
    Ok(())
}

fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    hex::encode(h.finalize())
}

/// 把已完成下载的暂存目录落到最终技能目录：同卷 rename，跨卷回落递归复制。
fn commit_staged_dir(tmp_dir: &Path, target: &Path) -> Result<(), HarnessError> {
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if target.exists() {
        std::fs::remove_dir_all(target)?;
    }
    if std::fs::rename(tmp_dir, target).is_err() {
        if let Err(e) = copy_recursive(tmp_dir, target) {
            let _ = std::fs::remove_dir_all(target);
            return Err(e);
        }
    }
    Ok(())
}

fn unique_tmp_dir() -> Result<PathBuf, HarnessError> {
    let base = std::env::temp_dir().join(format!(
        "parable-hub-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&base)?;
    Ok(base)
}

fn copy_recursive(src: &Path, dst: &Path) -> Result<(), HarnessError> {
    if !src.is_dir() {
        std::fs::copy(src, dst)?;
        return Ok(());
    }
    std::fs::create_dir_all(dst)?;
    for e in std::fs::read_dir(src)? {
        let e = e?;
        let next = dst.join(e.file_name());
        copy_recursive(&e.path(), &next)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commit_staged_dir_moves_downloaded_files_into_place() {
        let base = std::env::temp_dir().join(format!(
            "parable-hub-commit-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let tmp = base.join("stage");
        let target = base.join("skills").join("clawhub-demo");
        std::fs::create_dir_all(tmp.join("scripts")).unwrap();
        std::fs::write(tmp.join("SKILL.md"), "---\nname: demo\n---\n").unwrap();
        std::fs::write(tmp.join("scripts").join("run.py"), "print(1)\n").unwrap();
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("stale.txt"), "old").unwrap();

        commit_staged_dir(&tmp, &target).unwrap();
        assert!(target.join("SKILL.md").exists(), "downloaded SKILL.md must be committed");
        assert!(target.join("scripts").join("run.py").exists());
        assert!(!target.join("stale.txt").exists(), "old install should be replaced");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn ambiguous_owner_parsed_from_http_409_body() {
        let body = r#"{"code":"AMBIGUOUS_SKILL_SLUG","message":"multiple","slug":"self-improving-agent","matches":[{"ownerHandle":"pskoett","slug":"self-improving-agent"},{"ownerHandle":"other","slug":"self-improving-agent"}]}"#;
        assert_eq!(
            parse_ambiguous_owner(body, "self-improving-agent").unwrap(),
            Some("pskoett".into())
        );
        // 非歧义 JSON / 非 JSON 返回 None，由调用方按状态码决定是否报错。
        assert_eq!(parse_ambiguous_owner(r#"{"skill":{"slug":"alpha"}}"#, "alpha").unwrap(), None);
        assert_eq!(parse_ambiguous_owner("not json", "alpha").unwrap(), None);
        // 歧义信封没有 matches 时必须报错，避免静默落到无 owner 的错误请求。
        let empty = r#"{"code":"AMBIGUOUS_SKILL_SLUG","matches":[]}"#;
        assert!(parse_ambiguous_owner(empty, "alpha").is_err());
    }

    #[test]
    fn whitelist_hosts_pass_and_others_rejected() {
        assert!(host_allowed("clawhub.ai"));
        assert!(host_allowed("api.skillhub.cn"));
        assert!(host_allowed("skillhub-1388575217.cos.accelerate.myqcloud.com"));
        assert!(host_allowed("sub.clawhub.ai"));
        assert!(!host_allowed("evil.com"));
        assert!(!host_allowed("myqcloud.com.evil.com"));
        assert!(!host_allowed(""));
        assert!(!host_allowed("127.0.0.1"));
    }

    #[test]
    fn ids_require_source_prefix_and_safe_slug() {
        assert_eq!(
            assert_safe_id("clawhub-alpha").unwrap(),
            (Source::Clawhub, "alpha".into())
        );
        assert_eq!(
            assert_safe_id("skillhub-Beta_1.0").unwrap(),
            (Source::Skillhub, "Beta_1.0".into())
        );
        for bad in ["evil-skill", "clawhub-", "clawhub-..x", "-clawhub-a", "skillhub-a\n", ""] {
            assert!(assert_safe_id(bad).is_err(), "{bad} should be rejected");
        }
    }

    #[test]
    fn relative_paths_reject_traversal_and_absolute() {
        assert!(assert_safe_rel_path("SKILL.md").is_ok());
        assert!(assert_safe_rel_path("refs/biology.md").is_ok());
        assert!(assert_safe_rel_path("../escape.md").is_err());
        assert!(assert_safe_rel_path("a/../../b.md").is_err());
        assert!(assert_safe_rel_path("/etc/passwd").is_err());
        assert!(assert_safe_rel_path("C:\\Windows\\x").is_err());
        assert!(assert_safe_rel_path("").is_err());
    }

    #[test]
    fn clawhub_items_map_fields() {
        let raw = json!({
            "slug": "alpha",
            "ownerHandle": "pskoett",
            "displayName": "Alpha",
            "summary": "  Alpha  skill\nsummary ",
            "stats": { "downloads": 100, "installs": 20, "stars": 5 },
            "latestVersion": { "version": "4.0.5" },
            "updatedAt": 1_700_000_000
        });
        let item = clawhub_item("clawhub-alpha", &raw);
        assert_eq!(item["id"], "clawhub-alpha");
        assert_eq!(item["source"], "clawhub");
        assert_eq!(item["name"], "Alpha");
        assert_eq!(item["description"], "Alpha skill summary");
        assert_eq!(item["author"], "pskoett");
        assert_eq!(item["version"], "4.0.5");
        assert_eq!(item["downloads"].as_f64(), Some(100.0));
        assert!(item["url"].as_str().unwrap().starts_with("https://clawhub.ai/"));
    }

    #[test]
    fn skillhub_items_map_fields() {
        let raw = json!({
            "slug": "beta",
            "name": "Beta Tool",
            "description_zh": "中文描述",
            "publisher": { "name": "发行方" },
            "version": "3.0.8",
            "downloads": 907,
            "homepage": "https://api.skillhub.cn/indiv-x/beta",
            "iconUrl": null
        });
        let item = skillhub_item("skillhub-beta", &raw);
        assert_eq!(item["id"], "skillhub-beta");
        assert_eq!(item["source"], "skillhub");
        assert_eq!(item["name"], "Beta Tool");
        assert_eq!(item["description"], "中文描述");
        assert_eq!(item["author"], "发行方");
        assert_eq!(item["version"], "3.0.8");
        assert_eq!(item["downloads"].as_f64(), Some(907.0));
        assert!(item.get("iconUrl").is_none());
    }

    #[test]
    fn strip_frontmatter_works() {
        assert_eq!(strip_frontmatter("---\nname: a\n---\n# Body"), "# Body");
        assert_eq!(strip_frontmatter("---\r\nname: a\r\n---\r\n\r\n正文\r\n"), "正文");
        assert_eq!(strip_frontmatter("plain body"), "plain body");
    }

    #[test]
    fn sha256_vector_matches() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn installed_scan_lists_hub_dirs_only() {
        let sc = crate::testutil::TestHome::new("hubinst");
        let skills = crate::config::Config::skills_dir();
        // 两个社区目录 + 一个普通技能目录
        std::fs::create_dir_all(skills.join("clawhub-old")).unwrap();
        std::fs::create_dir_all(skills.join("skillhub-beta")).unwrap();
        std::fs::create_dir_all(skills.join("plain-skill")).unwrap();
        let ids = list_installed_ids(&skills);
        assert!(ids.contains(&"clawhub-old".into()));
        assert!(ids.contains(&"skillhub-beta".into()));
        assert!(!ids.contains(&"plain-skill".into()));
        // 清理 TestHome 会删整个 PARABLE_HOME。
        drop(sc);
    }
}
