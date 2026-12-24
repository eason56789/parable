# Parable Harness — HTTP API Wire Contract

Generated from source at `D:\Parable\workspace\parable\crates\harness` (crate `harness`).
Axum 0.8.9. All JSON is UTF-8, `Content-Type: application/json` unless stated.

**Base URL**: `http://<host>:<port>` — the server binds `127.0.0.1` by default
(`Config::bind_addr`, overridable with `--bind`). The port is dynamic (0 → random) unless
`--port` is given. The port is published into `AppState::port` *before* the accept loop starts.

---

## 0. TL;DR for a mobile client

| Concern | Answer |
|---|---|
| Base URL | `http://<host>:<port>` (e.g. `http://100.64.1.2:7788`) |
| Auth | Header `X-Parable-Token: <token>` **or** query `?token=<token>` |
| Auth failure | `401` + `{"error":"bad token"}` |
| Host failure | `403` + `{"error":"host not allowed"}` |
| Origin failure | `403` + `{"error":"origin not allowed"}` / `{"error":"referer not allowed"}` |
| CORS | **None.** No `Access-Control-*` headers are emitted anywhere. |
| Content-Type | `application/json` for JSON; `text/event-stream` for SSE |
| SSE framing | Default `message` event, payload in `data: <json>` — **no `event:` name, no `id:` field** |
| Resume | `?since=<seq>` query **or** `Last-Event-ID: <seq>` header |
| SSE session scoping | `?session=<id>` query |

---

## 1. Authentication

### 1.1 Where the token goes

Two accepted carriers, checked by `request_authed` (`crates/harness/src/server.rs:112`):

```rust
/// 单次请求是否已带有效凭证：`X-Parable-Token` 头或 `?token=` 二者其一。
/// SSE 走 EventSource，无法自定义请求头，所以查询参数这条路径必须保留。
fn request_authed(headers: &HeaderMap, query: Option<&str>, state: &AppState) -> bool {
    header_authed(headers, state)
        || query_token(query)
            .map(|t| ct_eq(t, &state.token))
            .unwrap_or(false)
}
```

1. **Header**: `X-Parable-Token: <token>` (header name is case-insensitive per HTTP; the code
   looks it up as `"x-parable-token"`).
2. **Query parameter**: `?token=<token>` — parsed by a minimal splitter, **no percent-decoding**
   is applied, so the token must be sent verbatim. The token is hex, so this is fine.

```rust
/// `X-Parable-Token` 头校验。
fn header_authed(headers: &HeaderMap, state: &AppState) -> bool {
    headers
        .get("x-parable-token")
        .and_then(|v| v.to_str().ok())
        .map(|s| ct_eq(s, &state.token))
        .unwrap_or(false)
}

/// 从查询串里取 `token`。token 是十六进制，不存在需要百分号解码的字符，
/// 所以这里只做最小解析，避免为一个参数引入 url 解码。
fn query_token(query: Option<&str>) -> Option<&str> {
    query?.split('&').find_map(|kv| kv.strip_prefix("token="))
}
```

**No cookie auth.** No `Authorization: Bearer` support. There is no CORS layer and no
`Access-Control-Allow-*` header anywhere in the crate (`grep -rn "cors\|Access-Control" src/`
returns nothing), so a browser-based client on another origin cannot read responses. A native
mobile client (no Origin header, no preflight) is unaffected.

### 1.2 The token value

- Generated per run by `generate_token()` in `main.rs` unless `--token` is passed.
- 244-bit random hex (`crates/harness/src/pairing.rs` doc comment: "token 默认每次启动随机生成（244 bit），用完即弃").
- The pairing QR deep link carries it:
  `parable://connect?host=<host>&port=<port>&token=<token>&name=<name>`
- The desktop startup URL is `http://127.0.0.1:<port>/?token=<token>`.

### 1.3 Failure response

```rust
fn unauthorized() -> Response {
    (StatusCode::UNAUTHORIZED, Json(json!({"error":"bad token"}))).into_response()
}
```

→ `401 Unauthorized`, body exactly `{"error":"bad token"}`.

### 1.4 Where auth applies

`auth_guard` is layered onto the whole `/api` sub-router *before* it is nested:

```rust
    .layer(axum::middleware::from_fn_with_state(
        state.clone(),
        auth_guard,
    ))
    .with_state(state.clone());
...
Router::new()
    .nest("/api", api)
```

So **every** `/api/*` path is authenticated, including unknown ones (404s also go through the
guard — the layer sits above the router's fallback). Note that a handful of handlers *also*
call `check_auth(&headers, None, &state)` redundantly — those handlers (e.g. `img_proxy`,
`takeover_answer`, `takeover_state`, `get_builtin_prompt`) therefore require the **header**
form specifically, because `check_auth` is called with `token: None`:

```rust
pub(crate) async fn img_proxy(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    if !check_auth(&headers, None, &state) {
        return unauthorized();
    }
```

**Recommendation for a mobile client: always send `X-Parable-Token` as a header**, and only
add `?token=` for `EventSource`-style SSE if you cannot set headers.

### 1.5 Note: `GET /` (the HTML shell)

`/` and `/index.html` are **not** under `/api`, so they are not auth-guarded — but they are
Host/Origin guarded. They only inline the token into the page when the request itself is
authenticated:

```rust
    let authed = check_auth(&headers, q.token.as_deref(), &state);
    let html = if authed {
        html.replace(
            "<head>",
            &format!("<head><script>window.__PARABLE_TOKEN={:?};</script>", state.token),
        )
    } else {
        html
    };
```

---

## 2. Host / Origin / CORS requirements for a mobile client

Three global middlewares wrap **all** routes (including `/api/*` and the static shell), applied
in this order (outermost last-applied wins for ordering; in axum, `.layer()` calls are applied
bottom-up, so the request flows `host_guard` → `origin_guard` → `security_headers_guard` →
router):

```rust
    .layer(axum::middleware::from_fn(security_headers_guard))
    .layer(axum::middleware::from_fn_with_state(
        state.clone(),
        origin_guard,
    ))
    .layer(axum::middleware::from_fn_with_state(
        state.clone(),
        host_guard,
    ))
```

### 2.1 `host_guard` — the `Host` header must be allowed

```rust
/// DNS rebinding 防护:Host 必须是 `127.0.0.1:<port>` 或 `localhost:<port>`。
fn host_allowed(host: &str, port: u16, extra: &[String]) -> bool {
    if port == 0 { return false; }
    let h = host.trim().to_ascii_lowercase();
    if h == format!("127.0.0.1:{port}") || h == format!("localhost:{port}") {
        return true;
    }
    // 裸主机名（不带端口）也放行：部分客户端（HTTP/1.0、某些代理）会省端口。
    let bare = h.rsplit_once(':').map(|(host, p)| {
        if p.bytes().all(|b| b.is_ascii_digit()) && !p.is_empty() { host.to_string() } else { h.clone() }
    }).unwrap_or_else(|| h.clone());
    for entry in extra {
        let e = entry.trim().to_ascii_lowercase();
        if e.is_empty() { continue; }
        // 条目可以写 `host` 或 `host:port`；写了端口就必须完全一致，
        // 没写端口则只比主机名（端口由服务端自己定，不该因端口不同就拒）。
        if let Some((eh, ep)) = e.rsplit_once(':') {
            if ep.bytes().all(|b| b.is_ascii_digit()) && !ep.is_empty() {
                if h == format!("{eh}:{ep}") { return true; }
                continue;
            }
        }
        if bare == e || h == e { return true; }
    }
    false
}
```

Allowed, in order:
1. `127.0.0.1:<port>` (exact)
2. `localhost:<port>` (exact)
3. Any entry in `Config::allowed_hosts` (config key `allowed_hosts`, CLI `--allow-host`):
   - `host` (bare) → matches the request's hostname regardless of port
   - `host:port` → must match host **and** port exactly

Case-insensitive (lower-cased before comparison).

Failure:
```rust
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"error": "host not allowed"})),
        )
            .into_response();
```

→ `403` + `{"error":"host not allowed"}`.

**Mobile implication**: `Host` is normally set by the HTTP client from the URL you connect to.
If you connect to `http://100.64.1.2:7788`, the client sends `Host: 100.64.1.2:7788`, which is
**rejected unless the operator started the server with `--allow-host 100.64.1.2`** (or the host
appears in `allowed_hosts` in `config.toml`). The default `allowed_hosts` is empty → *all
non-loopback hosts are rejected*. To reach it from a phone you need:

```
parable --bind 0.0.0.0 --allow-host 100.64.1.2
```

(The startup banner prints `remote access enabled — bind=…, allowed hosts: …` and warns when
`allowed_hosts` is empty that remote requests will be rejected.)

### 2.2 `origin_guard` — `Origin` (or `Referer`) must be allowed

```rust
async fn origin_guard(
    State(state): State<SharedState>,
    req: axum::extract::Request,
    next: Next,
) -> Response {
    let port = state.port.load(std::sync::atomic::Ordering::Relaxed);
    let extra = state.config.read().await.allowed_hosts.clone();
    if let Some(origin) = req.headers().get(axum::http::header::ORIGIN).and_then(|v| v.to_str().ok()) {
        if !origin_allowed(origin, port, &extra) {
            return (StatusCode::FORBIDDEN, Json(json!({"error": "origin not allowed"}))).into_response();
        }
    } else if let Some(referer) = req.headers().get(axum::http::header::REFERER).and_then(|v| v.to_str().ok()) {
        if !referer_allowed(referer, port, &extra) {
            return (StatusCode::FORBIDDEN, Json(json!({"error": "referer not allowed"}))).into_response();
        }
    }
    next.run(req).await
}
```

Allowed Origins:

```rust
fn origin_allowed(origin: &str, port: u16, extra: &[String]) -> bool {
    const TAURI: [&str; 3] = [
        "tauri://localhost",
        "https://tauri.localhost",
        "http://tauri.localhost",
    ];
    if TAURI.contains(&origin) { return true; }
    if port == 0 { return false; }
    if origin == format!("http://127.0.0.1:{port}") || origin == format!("http://localhost:{port}") {
        return true;
    }
    // Origin 形如 `http://host:port`，取 host 部分与白名单比对。
    let host_part = origin
        .split_once("://")
        .map(|(_, rest)| rest.split('/').next().unwrap_or(rest))
        .unwrap_or(origin)
        .to_ascii_lowercase();
    if host_part.is_empty() { return false; }
    for entry in extra {
        let e = entry.trim().to_ascii_lowercase();
        if e.is_empty() { continue; }
        let eh = e.rsplit_once(':').map(|(h, p)| {
            if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) { h.to_string() } else { e.clone() }
        }).unwrap_or_else(|| e.clone());
        if host_part == eh || host_part == format!("{eh}:{}", port) { return true; }
    }
    false
}
```

Allowed:
1. `tauri://localhost`, `https://tauri.localhost`, `http://tauri.localhost` (exact)
2. `http://127.0.0.1:<port>`, `http://localhost:<port>` (exact)
3. Any `allowed_hosts` entry, matched on the **host part** of the Origin (the part after
   `://`, minus any path), ignoring the port — either `host` exactly, or `host:<server_port>`.

`Referer` is checked the same way (`scheme://authority` extracted, then run through
`origin_allowed`). A `Referer` that is not `scheme://…` (e.g. `about:blank`) is rejected.

**Mobile implication**: a native app typically sends **no `Origin` and no `Referer`** → the
guard passes trivially (auth is then the only gate). A WebView with a custom scheme origin
(e.g. `capacitor://localhost`, `app://…`, `parable://…`) would be **rejected with 403** unless
that origin's host part is listed in `allowed_hosts` — note the three Tauri origins are the
only hardcoded exceptions. Add `capacitor://localhost` style hosts to `allowed_hosts` (or use
`--allow-host`) if your WebView sends an Origin.

### 2.3 `security_headers_guard`

Every response (JSON, HTML, file downloads) gets:

```rust
    resp.headers_mut().insert(
        axum::http::header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
```

→ `X-Content-Type-Options: nosniff`.

HTML responses additionally get CSP / `X-Frame-Options: DENY` / `Referrer-Policy: no-referrer`
and `Cache-Control: no-store, must-revalidate` (not relevant for JSON APIs).

### 2.4 Body size limit

```rust
const MAX_UPLOAD_BYTES: usize = 20 * 1024 * 1024;
...
    .layer(axum::extract::DefaultBodyLimit::max(MAX_UPLOAD_BYTES))
```

20 MB request-body limit globally. The upload handler itself returns `413` with
`{"error":"attachment too large: N bytes (limit 20 MB)"}` for oversized bodies.

---

## 3. Endpoints

All paths below are relative to the server root and **include** the `/api` prefix.

### 3.1 `GET /api/sessions`

Query params:
- `q` (string, optional) — case-insensitive **substring match on the session title only**
  (`state.store.list(&query)` filters `summary.title.to_lowercase().contains(&q)`).
- `limit` (integer, optional) — default `200`, clamped to `1..=1000`. Non-numeric → default.

Handler:
```rust
pub(crate) async fn list_sessions(
    State(state): State<SharedState>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let query = q.get("q").cloned().unwrap_or_default();
    let mut list = state.store.list(&query).await;
    let limit: usize = q
        .get("limit")
        .and_then(|v| v.parse().ok())
        .unwrap_or(200)
        .clamp(1, 1000);
    let total = list.len();
    list.truncate(limit);
    let mut out = Vec::with_capacity(list.len());
    for s in list {
        let mut v = serde_json::to_value(&s).unwrap_or_default();
        let st = if state.questions.has_pending_for(&s.id).await {
            "waiting"
        } else if state.agent.is_running(&s.id).await {
            "running"
        } else if s.outcome == "failed" {
            "failed"
        } else {
            "ok"
        };
        v["state"] = json!(st);
        out.push(v);
    }
    Json(json!({"sessions": out, "total": total, "limited": total > out.len()})).into_response()
}
```

**Response `200`:**

```json
{
  "sessions": [ /* SessionSummary + "state" */ ],
  "total": 128,
  "limited": true
}
```

`total` = number of matching sessions **before** truncation. `limited` = `total > sessions.length`.

Each element is a `SessionSummary` (serde default field names — snake_case) plus a `state` key:

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    pub workspace: String,
    pub created_at: u64,
    pub updated_at: u64,
    #[serde(default)] pub pinned: bool,
    #[serde(default)] pub archived: bool,
    #[serde(default)] pub group: String,
    #[serde(default)] pub model: String,
    #[serde(default)] pub permission_mode: String,
    #[serde(default)] pub thinking_level: u32,
    #[serde(default)] pub outcome: String,
    #[serde(default)] pub dot: bool,
    #[serde(default)] pub system_prompt: String,
}
```

Example element:

```json
{
  "id": "s_9f2a1b3c4d5e",
  "title": "Refactor the parser",
  "workspace": "C:\\work\\repo",
  "created_at": 1767225600000,
  "updated_at": 1767229200000,
  "pinned": false,
  "archived": false,
  "group": "",
  "model": "anthropic/claude-sonnet-4",
  "permission_mode": "ask",
  "thinking_level": 2,
  "outcome": "ok",
  "dot": false,
  "system_prompt": "",
  "state": "ok"
}
```

`state` values: `"waiting"` (a question is pending for this session) > `"running"` (a turn is
running) > `"failed"` (`outcome == "failed"`) > `"ok"`.

Sorting (from `store.list`): pinned first, then `updated_at` descending.

`created_at` / `updated_at` are **epoch milliseconds** (`crate::event::now_ms()`).

---

### 3.2 `GET /api/sessions/{id}` — **DOES NOT EXIST**

The router registers only `PATCH` and `DELETE` on `/sessions/{id}`:

```rust
.route("/sessions/{id}", patch(patch_session).delete(delete_session))
```

There is **no `GET`** handler. A `GET /api/sessions/{id}` will:
- pass auth, pass host/origin guards,
- then hit axum's method-not-allowed fallback → **`405 Method Not Allowed`** with an empty body
  (axum's `MethodRouter::new()` fallback responds `StatusCode::METHOD_NOT_ALLOWED` with no body).

To read a single session's metadata, either find it in `GET /api/sessions` (title-search) or
use `GET /api/sessions/{id}/messages`.

Session-id character whitelist (relevant when you construct ids):
```rust
fn valid_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}
```
Server-generated ids look like `s_<12 hex chars>` (e.g. `s_9f2a1b3c4d5e`). The store-level
check is stricter still (`is_valid_session_id`: `^[A-Za-z0-9_-]{1,80}$`).

---

### 3.3 `GET /api/sessions/{id}/messages`

No query params, no body.

```rust
pub(crate) async fn session_messages(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Response {
    let msgs = state.store.neutral_messages(&id).await;
    let stored = state.store.messages(&id).await;
    Json(json!({"messages": stored, "neutral": msgs})).into_response()
}
```

**Response `200`:**

```json
{
  "messages": [ /* StoredMessage[] */ ],
  "neutral":  [ /* provider Msg[] — same messages, re-parsed */ ]
}
```

`messages` = the raw stored messages (`StoredMessage`), **including `hidden: true` ones**
(the doc comment says the frontend filters them; the server does not).
`neutral` = the same set parsed back into `provider::Msg` (messages that fail to parse are
silently dropped from `neutral` but still present in `messages`).

**Query params:**

- `limit=<n>` — only the most recent `n` stored messages (mobile first paint).
- `ui=1` (desktop UI replay) — response is `{"messages": [...], "turnStats": {...}, "compactions": [...]}`:
  `messages` are passed through `compact_message_for_ui` (drops `Image` parts duplicated in
  `displays.data`, clears `ToolResult.content` when a display exists); `neutral` is omitted;
  **`compactions`** is the list of this session's context-compaction **archive metadata**
  (`CompactionArchive` with `messages: []` — id, created_at, folded, manual, summary).
  Archive bodies are fetched lazily via `GET /api/sessions/{id}/compactions/{cid}` so opening
  a session never ships every archive's full message bodies. Old sessions without archives
  return `"compactions": []`. The archive's `created_at` equals the `created_at` of the
  `[context compacted…]` checkpoint message it belongs to (the UI matches on this).

`StoredMessage` (serde default names, snake_case):

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredMessage {
    pub role: String,
    /// Neutral message parts, stored as JSON so any provider can rebuild them.
    pub parts: Value,
    /// Tool-card render payloads, aligned with the tool results in `parts`.
    #[serde(default)]
    pub displays: Vec<Value>,
    #[serde(default)]
    pub turn: String,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub created_at: u64,
}
```

Example:

```json
{
  "role": "assistant",
  "parts": { "Assistant": [ { "Thinking": { "text": "hmm", "signature": "sig", "ms": 4200 } }, { "Text": "answer" } ] },
  "displays": [],
  "turn": "t_1a2b3c4d5e",
  "hidden": false,
  "created_at": 1767229200123
}
```

> Note: `role` is `"user"` or `"assistant"`, but the **tool-result** message is also stored with
> `role: "user"` (its `parts` contain `ToolResult` parts).

`displays` is an array of tool-card payloads — one per tool result in `parts`. Each element is
one of the `DisplayKind::to_payload()` shapes:

```rust
DisplayKind::Plain(s)              => json!({"kind":"plain","text": s}),
DisplayKind::FileRead{..}          => json!({"kind":"read","path": path,"total": total,
                                             "lines":[{"n": u64, "text": String}]}),
DisplayKind::FileDiff{..}          => json!({"kind":"diff","path": path,"added": n,"removed": n,
                                             "lines":[{"sign":"+|-","old":u64,"new":u64,"text":String}]}),
DisplayKind::Shell{..}             => json!({"kind":"shell","command":c,"stdout":s,"stderr":s,"exit":i32}),
DisplayKind::Ask{..}               => json!({"kind":"ask","question":q,"options":[String],
                                             "answered": bool, "answer": Option<String>}),
DisplayKind::Todo(items)           => json!({"kind":"todo","todos": items}),
DisplayKind::Image{..}             => json!({"kind":"image","media_type":s,"data":base64}),
```

`neutral` is `Vec<crate::provider::Msg>`, serialized as an **externally-tagged enum**:
```json
{"User":  [ {"Text": "..."} ]}
{"Assistant": [ {"Text": "..."}, {"Thinking": {...}}, {"ToolUse": {...}} ]}
```

---

### 3.3b `GET /api/sessions/{id}/compactions/{cid}` — context-compaction archive

Returns one archived snapshot of the original messages folded by a context compaction
(manual `/compact` or automatic). The archive is pushed to `Session.compactions`
(`#[serde(default)] compactions: Vec<CompactionArchive>`, so old session files load with an
empty list) **before** `compact_store_neutral` drains the messages. Multiple compactions
append multiple archives in chronological order; each checkpoint's `created_at` equals its
archive's `created_at`.

```rust
pub struct CompactionArchive {
    pub id: String,            // "cmp_<12 hex>"
    pub created_at: u64,       // == checkpoint message created_at (bumped on collision)
    pub folded: usize,         // = messages.len()
    pub manual: bool,          // true for /compact, false for auto compaction
    pub summary: String,       // preview (first 280 chars of the summary body)
    pub messages: Vec<StoredMessage>, // original folded messages, verbatim
}
```

**Response `200`:**

```json
{ "archive": { "id": "cmp_1a2b3c4d5e6f", "created_at": 1767229205000, "folded": 12,
               "manual": false, "summary": "…",
               "messages": [ /* StoredMessage[] through compact_message_for_ui */ ] } }
```

`archive.messages` preserve `parts` / `displays` / `turn` / `created_at` / `hidden` so the UI
can replay the original conversation read-only (user bubbles, thinking, tool cards, text,
attachments, timestamps). Missing session or archive → `404 {"error": "compaction archive … not found…"}`.
Historical sessions compacted before v0.5.39 have no archives (their folded messages were
already dropped) → `"compactions": []` on the messages endpoint, no archive entries.

---

### 3.4 `POST /api/chat`

**Request JSON body** (`ChatReq`):

```rust
#[derive(Debug, Deserialize)]
pub(crate) struct ChatReq {
    #[serde(default)] session_id: String,
    #[serde(default)] text: String,
    #[serde(default)] attachments: Vec<Attachment>,
    #[serde(default)] model: String,
    #[serde(default)] permission_mode: String,
    #[serde(default)] thinking_level: u32,
    #[serde(default)] plan_mode: bool,
    #[serde(default)] delivery: String,
    #[serde(default)] retry: bool,
}
```

All fields optional (defaults). Exact names:

| Field | Type | Notes |
|---|---|---|
| `session_id` | string | Empty ⇒ **a new session is created** and its id returned. |
| `text` | string | The user's message. Required unless `attachments` is non-empty (or `retry: true`). |
| `attachments` | array of `Attachment` | `{ "path": string, "name": string, "size": u64 }` — `name`/`size` default. |
| `model` | string | `"<providerId>/<modelId>"` selector; empty ⇒ global default. |
| `permission_mode` | string | Must be `ask` \| `ws` \| `full` if non-empty; empty ⇒ global default. |
| `thinking_level` | u32 | `0`=explicitly off, `1`=low, `2`=medium, `3`=high. Server clamps with `.min(3)`. |
| `plan_mode` | bool | |
| `delivery` | string | `"queue"` \| `"steer"`; any other value ⇒ falls back to `Config::followup_mode`. |
| `retry` | bool | Regenerate: re-run the model on current history **without** appending a user message. |

`Attachment`:
```rust
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Attachment {
    pub path: String,
    #[serde(default)] pub name: String,
    #[serde(default)] pub size: u64,
}
```

Example request:
```json
{
  "session_id": "s_9f2a1b3c4d5e",
  "text": "Refactor the parser",
  "attachments": [],
  "model": "anthropic/claude-sonnet-4",
  "permission_mode": "ask",
  "thinking_level": 2,
  "plan_mode": false,
  "delivery": "queue",
  "retry": false
}
```

**Responses:**

`200` — turn started (session not busy):
```json
{ "sessionId": "s_9f2a1b3c4d5e", "turnId": "t_1a2b3c4d5e" }
```

`200` — session was busy, input was enqueued instead:
```rust
        Ok(item) => Json(json!({
            "sessionId": sid,
            "queued": true,
            "pendingId": item.id,
            "mode": item.kind,
        }))
```
```json
{ "sessionId": "s_…", "queued": true, "pendingId": "p_0a1b2c3d4e", "mode": "queue" }
```
`mode` is `"queue"` or `"steer"`.

`400` — validation:
- `"retry requires an existing session_id"`
- `"text or attachments is required"`
- `"permission_mode must be ask|ws|full"`

`409` — conflict (all use `{"error": "<message>"}`):
- Model/provider unusable (no key, unknown model) — validated *before* session creation:
  `{"error":"no usable model for `X`. Open Settings → Model, add a provider and paste an API key."}`
  or `{"error":"provider `X` has no API key. Open Settings → Model and paste one."}`
- `start_turn` failed: e.g. `"session {id} is archived; unarchive it before starting a turn"`,
  `"session {id} not found"`,
  `"this session already has a turn running; interrupt it first"`.

**Side effect**: when `session_id` is empty, a session is created and a `session.start` event is
published (see §4).

---

### 3.5 `POST /api/interrupt`

**Request body** (`SessionRef`):
```rust
#[derive(Debug, Deserialize)]
pub(crate) struct SessionRef {
    #[serde(default)]
    session_id: String,
}
```

```json
{ "session_id": "s_9f2a1b3c4d5e" }
```
(`session_id` optional; empty ⇒ interrupts nothing.)

**Response `200`:**
```rust
    let ok = state.agent.interrupt(&r.session_id).await;
    Json(json!({"interrupted": ok})).into_response()
```
```json
{ "interrupted": true }
```
`interrupted` = `true` only if there was a running turn to cancel.

---

### 3.5b Plan mode (explore → submit plan → review/approve/revise → execute)

Plan drafts and versions are persisted per session. The agent explores read-only,
submits a Markdown plan via the `submit_plan` tool, then waits. The client reviews
the plan in the side panel and approves it, requests changes, or exits plan mode.

**PlanState shape:**
```rust
pub struct PlanState {
    pub active: bool,                 // still in plan mode (false after approve/exit)
    pub versions: Vec<PlanVersion>,
    pub current: usize,               // index into `versions`
}
pub struct PlanVersion {
    pub version: u32,
    pub markdown: String,
    pub status: String,               // pending | approved | changes_requested
    pub feedback: String,             // user feedback when status == changes_requested
    pub created_at: u64,
    pub updated_at: u64,
}
```

#### `GET /api/sessions/{id}/plan`
Returns the current plan state (or `plan: null` when no draft exists).
```json
{ "plan": { "active": true, "current": 0,
  "versions": [{ "version": 1, "markdown": "# ...", "status": "pending",
    "feedback": "", "created_at": 1767229200000, "updated_at": 1767229200000 }] } }
```

#### `POST /api/sessions/{id}/plan/approve`
Approves the current pending version, exits plan mode, and the backend internally
starts an execution turn with the approved plan as context. Empty body allowed.
`200`: `{ "plan": PlanState, "turnId": "t_..." }`; `409` if a turn is running or
the turn failed to start; `400` if there is no pending plan.

#### `POST /api/sessions/{id}/plan/changes`
Body: `{ "feedback": "..." }` (required, ≤4000 chars). Marks the current version
`changes_requested`, stores the feedback, and starts a revision turn that stays in
plan mode; the agent revises and resubmits via `submit_plan` (new version, old kept).
`200`: `{ "plan": PlanState, "turnId": "t_..." }`; `409` if busy; `400` if no
pending plan / feedback empty.

#### `POST /api/sessions/{id}/plan/exit`
Exits plan mode without approving. History versions are kept. `200`: `{ "plan": PlanState }`.

SSE: `plan.update` carries `{ "plan": PlanState }` (optionally `version: u32`); see §4.5.

---

### 3.6 Permissions

#### `POST /api/permission`

**Request body** (`PermReq`):
```rust
#[derive(Debug, Deserialize)]
pub(crate) struct PermReq {
    call_id: String,
    decision: String,
}
```

```json
{ "call_id": "call_abc123", "decision": "once" }
```

`decision` accepted values (from `Decision::from_str`):
```rust
    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "once" | "ok" | "allow" => Some(Decision::Once),
            "always" => Some(Decision::Always),
            "no" | "deny" => Some(Decision::Deny),
            _ => None,
        }
    }
```
So: `"once"` | `"ok"` | `"allow"` | `"always"` | `"no"` | `"deny"`.

**Response `200`:**
```json
{ "resolved": true }
```
`resolved: false` means no pending request with that `call_id` (already resolved / timed out).

**Response `400`:** `{"error":"decision must be once|always|deny"}`

Note: `"always"` **persists** an allow-rule into `permissions.toml`:
```rust
        if decision == Decision::Always {
            let mut rules = self.rules.write().await;
            rules.allow.push(Rule {
                cmd: None,
                tool: tool.to_string(),
                path: command.unwrap_or(path).to_string(),
                action: "allow".into(),
                exact: true,
            });
```

#### `GET /api/permissions`

Returns the rule set from `permissions.toml`:
```rust
pub(crate) async fn get_permissions() -> Response {
    let rs = crate::permission::RuleSet::load();
    Json(json!({ "allow": rs.allow, "deny": rs.deny, "ask": rs.ask })).into_response()
}
```

```json
{
  "allow": [
    { "tool": "bash", "path": "git status", "action": "allow", "exact": true, "cmd": null }
  ],
  "deny": [],
  "ask": []
}
```
`Rule` shape:
```rust
pub struct Rule {
    #[serde(default = "star")] pub tool: String,   // tool name, or "*"
    #[serde(default = "star")] pub path: String,   // glob pattern, or literal when exact
    pub action: String,                             // "allow" | "deny"
    #[serde(default)] pub exact: bool,              // true = literal equality
    #[serde(default, skip_serializing_if = "Option::is_none")] pub cmd: Option<String>,
}
```
`cmd` is omitted from the JSON when `None`.

#### `GET /api/sessions/{id}/pending`

This is the **pending user inputs** (queued/steering messages), *not* permissions.

```rust
pub(crate) async fn list_pending(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Response {
    Json(json!({"pending": state.agent.pending_inputs(&id).await})).into_response()
}
```

```json
{
  "pending": [
    {
      "id": "p_0a1b2c3d4e",
      "kind": "queue",
      "text": "also update the README",
      "attachments": [],
      "opts": {
        "model_sel": "",
        "permission_mode": "ask",
        "thinking_level": 2,
        "plan_mode": false,
        "system_extra": "",
        "tool_filter": [],
        "model_label": ""
      },
      "created_at": 1767229300000
    }
  ]
}
```
`PendingInput` and `TurnOptions` are plain serde structs (no renames):
```rust
pub struct PendingInput {
    pub id: String,
    pub kind: String,       // "queue" | "steer"
    pub text: String,
    #[serde(default)] pub attachments: Vec<crate::agent::Attachment>,
    #[serde(default)] pub opts: crate::agent::TurnOptions,
    #[serde(default)] pub created_at: u64,
}
```
`TurnOptions` has `#[serde(default)]` at the struct level, so unknown/missing fields are fine:
```rust
pub struct TurnOptions {
    pub model_sel: String,
    pub permission_mode: String,
    pub thinking_level: u32,
    pub plan_mode: bool,
    pub system_extra: String,
    pub tool_filter: Vec<String>,
    pub model_label: String,
}
```

#### `GET /api/pending` (global permission panel)

```rust
pub(crate) async fn pending_permissions(State(state): State<SharedState>) -> Response {
    let list = state.broker.pending_list().await;
    Json(json!({"permissions": list})).into_response()
}
```

```json
{
  "permissions": [
    {
      "id": "call_abc123",
      "tool": "bash",
      "path": "C:\\work\\repo",
      "risk": "shell",
      "reason": "...",
      "diffPreview": null,
      "sessionId": "s_9f2a1b3c4d5e"
    }
  ]
}
```
The `id` here is the same value as the `callId` in the `permission.request` event.
`risk` values are from `Risk::as_str()`:
```rust
    pub fn as_str(&self) -> &'static str {
        match self {
            Risk::ReadOnly => "readonly",
            Risk::Write => "write",
            Risk::Destructive => "destructive",
            Risk::Network => "network",
            Risk::Shell => "shell",
        }
    }
```
i.e. `"readonly" | "write" | "destructive" | "network" | "shell"`.

Related endpoints:
- `POST /api/answer` — `{"call_id": "...", "answer": "..."}` → `{"answered": true}`.
- `POST /api/takeover` — `{"call_id": "...", "decision": "allow"|"remember"|"deny"}` → `{"resolved": true}`.

---

### 3.7 `GET /api/models`

```rust
pub(crate) async fn get_models(State(state): State<SharedState>) -> Response {
    let cfg = state.config.read().await;
    let mut out = Vec::new();
    for p in cfg.providers.iter().filter(|p| p.enabled) {
        for m in p.models.iter().filter(|m| m.enabled) {
            out.push(json!({
                "value": format!("{}/{}", p.id, m.id),
                "label": m.name,
                "provider": p.name,
                "context": m.context,
                "vision": m.vision,
                "thinking": m.thinking,
            }));
        }
    }
    Json(json!({"models": out, "current": cfg.model})).into_response()
}
```

**Response `200`:**
```json
{
  "models": [
    {
      "value": "anthropic/claude-sonnet-4",
      "label": "Claude Sonnet 4",
      "provider": "Anthropic",
      "context": 200000,
      "vision": true,
      "thinking": true
    }
  ],
  "current": "anthropic/claude-sonnet-4"
}
```
`value` is the string to send as `model` in `POST /api/chat`.

---

### 3.8 `POST /api/session/new`

**Request body** (`NewSessionReq`):
```rust
#[derive(Debug, Deserialize)]
pub(crate) struct NewSessionReq {
    #[serde(default)] workspace: String,
    #[serde(default)] title: String,
    #[serde(default)] side: bool,
}
```

```json
{ "workspace": "", "title": "My chat", "side": false }
```
- `workspace` — empty ⇒ global `Config::workspace`. Non-empty ⇒ canonicalized absolute path;
  if it doesn't exist / isn't a directory ⇒ falls back to the global workspace.
- `title` — empty ⇒ `"New chat"`.
- `side` — marks the session as a "side chat" (auxiliary); only echoed in the `session.start`
  event, not stored on the session.

**Response `200`:**
```rust
    Json(json!({"session": s.meta})).into_response()
```
```json
{
  "session": {
    "id": "s_9f2a1b3c4d5e",
    "title": "My chat",
    "workspace": "C:\\work\\repo",
    "created_at": 1767225600000,
    "updated_at": 1767225600000,
    "pinned": false,
    "archived": false,
    "group": "",
    "model": "",
    "permission_mode": "ask",
    "thinking_level": 2,
    "outcome": "",
    "dot": false,
    "system_prompt": ""
  }
}
```
Note the session id is `s_` + 12 hex chars (`uuid::Uuid::new_v4().simple().to_string()[..12]`).

Also publishes `session.start`.

---

### 3.9 `POST /api/session/fork`

**Request body** (`ForkSessionReq`):
```rust
#[derive(Debug, Deserialize)]
pub(crate) struct ForkSessionReq {
    session_id: String,
    #[serde(default)] title: String,
    #[serde(default)] side: bool,
    /// Exclusive cutoff index: copies only `messages[..at]`. Omitted (`None`)
    /// copies the whole history; out-of-range values are clamped to the source
    /// session length inside the store.
    #[serde(default)] at: Option<usize>,
    /// Override the fork target workspace. Omitted / blank ⇒ current config
    /// workspace; the store falls back to the source session's workspace when
    /// it receives an empty string.
    #[serde(default)] workspace: Option<String>,
}
```
- `session_id` — **required** (no `#[serde(default)]` → a missing field is a deserialize error
  ⇒ `422 Unprocessable Entity` from axum's `Json` extractor rejection, body is **plain text**:
  `Failed to deserialize the JSON body into the target type: missing field `session_id``).
- `title` — empty ⇒ `"Side chat"` (legacy behavior, kept unchanged for both side and main forks);
  non-empty values are passed through as-is.
- `side` — echoed in the `session.start` event.
- `at` — optional exclusive cutoff index into the source history. `None`/absent = copy all
  messages; `Some(k)` = copy only the first `k` messages.
- `workspace` — optional workspace override. A non-blank value (trimmed) resolves and validates
  like `POST /api/sessions`; absent/blank ⇒ the configured default workspace, and the store
  additionally falls back to the source session's workspace on an empty string.

```json
{ "session_id": "s_9f2a1b3c4d5e", "title": "", "side": true, "at": 2, "workspace": "C:\\repo" }
```

**Backward compatibility:** `at` and `workspace` are `#[serde(default)]` optional fields.
Legacy clients that omit them still deserialize and behave exactly as before (full-history
fork, current/default workspace); existing request/response shapes are unchanged.

**Response `200`:**
```rust
    Json(json!({
        "session": s.meta,
        "forked_at": forked_at,
    })).into_response()
```
```json
{
  "session": { /* SessionSummary of the NEW session */ },
  "forked_at": 42
}
```
`forked_at` = number of history messages copied into the fork (i.e. the effective message
count after the `at` cutoff — `at` omitted ⇒ full source history length).

**Error `500`** if the source session doesn't exist:
```rust
        None => return server_error(format!("fork: source session {} not found", r.session_id)),
```
→ `{"error":"fork: source session s_xxx not found"}`.

---

### 3.10 `PATCH /api/sessions/{id}`

**Request body** (`PatchSession`) — all fields optional:
```rust
#[derive(Debug, Deserialize)]
pub(crate) struct PatchSession {
    #[serde(default)] title: Option<String>,
    #[serde(default)] pinned: Option<bool>,
    #[serde(default)] archived: Option<bool>,
    #[serde(default)] group: Option<String>,
    #[serde(default)] dot: Option<bool>,
}
```

```json
{ "title": "Renamed", "pinned": true, "archived": false, "group": "work", "dot": false }
```

Semantics:
- `title` — ignored if empty string.
- `pinned` / `archived` — set the flag.
- `group` — set the sidebar group name.
- `dot` — the unread indicator; the client PATCHes `{"dot": false}` on entering a session.

Note: the desktop web UI also sends `{"systemPrompt": "..."}` here (see `web/index.html:12694`),
but **`systemPrompt` is not in `PatchSession`** — it is silently ignored by the server (the
serde struct has no `deny_unknown_fields`, so extra keys are accepted and dropped).

**Response `200`:** `{"ok": true}`
**Response `500`** on store failure: `{"error": "<message>"}`

---

### 3.11 `GET /api/health`

```rust
pub(crate) async fn health(State(state): State<SharedState>) -> Response {
    Json(json!({"ok": true, "uptimeMs": crate::event::now_ms().saturating_sub(state.started_at)}))
        .into_response()
}
```

```json
{ "ok": true, "uptimeMs": 123456 }
```

### 3.12 `GET /api/status`

```rust
pub(crate) async fn status(State(state): State<SharedState>) -> Response {
    let cfg = state.config.read().await;
    Json(json!({
        "uptimeMs": crate::event::now_ms().saturating_sub(state.started_at),
        "model": cfg.model,
        "permissionMode": cfg.permission_mode,
        "thinkingLevel": cfg.thinking_level,
        "workspace": cfg.workspace,
    }))
    .into_response()
}
```

```json
{
  "uptimeMs": 123456,
  "model": "anthropic/claude-sonnet-4",
  "permissionMode": "ask",
  "thinkingLevel": 2,
  "workspace": "C:\\work\\repo"
}
```

### 3.13 Workspaces — multi-workspace management

A workspace is the directory Parable reads and writes. The **current** one is
`config.workspace` (empty string = "not in a project"); the **list** of
registered ones is `config.workspaces`. Both are persisted in
`~/.parable/config.toml`.

Paths are normalised to forward slashes on save, and de-duplicated
case-insensitively — `D:\Work`, `d:/work/` and `d:\work` are one entry.
A drive root (`C:/`) keeps its trailing slash.

#### `GET /api/workspaces`

```json
{
  "current": "D:/work/repo",
  "workspaces": ["D:/work/repo", "D:/work/other"]
}
```

#### `POST /api/workspaces/add`

Body: `{"path": "D:/work/repo"}` — the directory **must exist**, otherwise
`400 {"error": "not a directory: ..."}`. Registers the path if it is new and
makes it current.

```json
{
  "ok": true,
  "current": "D:/work/repo",
  "workspaces": ["D:/work/repo", "D:/work/other"]
}
```

#### `POST /api/workspaces/select`

Body: `{"path": "D:/work/other"}` — switches the current workspace; an empty
string means "not in a project". Registers the path if it is new.

#### `POST /api/workspaces/remove`

Body: `{"path": "D:/work/other"}` — removes it from the list. Removing the
**current** workspace clears `current` (it does not leave a dangling path).

### 3.14 `POST /api/fs/pick-folder` — native folder picker (Windows)

Opens the **system** folder-selection dialog (`IFileDialog` with
`FOS_PICKFOLDERS`) — the same one Explorer uses. It is modal and blocks, so
the request stays open until the user picks a folder or cancels.

```json
{ "path": "D:/work/repo" }
```

`{"path": null}` means the user cancelled.

The dialog is parented to this process's largest visible window, so it
appears on top of the Parable window. There is **no** timeout: if nobody
answers, the request stays pending — which is exactly why the UI checks
`/api/fs/pick-folder/available` first.

### 3.15 `GET /api/fs/pick-folder/available`

```json
{ "available": true }
```

`true` when this process owns a visible main window (the desktop shell), so
the native dialog is usable. `false` for a browser talking to the server
directly — the UI must then fall back to the in-app directory browser.

### 3.16 Skill communities — ClawHub / SkillHub (`/api/skills/hub/*`)

Browsing, search, detail, install, uninstall and update for the two
third-party skill communities. All six endpoints share the same auth /
Host / Origin guards as the rest of the API (token header or `?token=`),
and proxy the upstream calls server-side — the client never talks to the
community directly.

Community skills are installed into the **user** skills root only
(`~/.parable/skills/<id>`, overridable via `PARABLE_HOME`); they are never
written into a project directory. A sidecar metadata file
`<skills-root>/.hub/<id>.json` records source, slug, version and install
time.

**Community id format** (`<id>` below): `clawhub-<slug>` or `skillhub-<slug>`.
The slug is restricted to `[a-z0-9._-]`, must start with an alphanumeric,
and must not contain `..`; anything else returns `400`.

#### Unified item object

`Item` (both sources normalized to the same shape; optional numeric /
text fields are omitted when the upstream does not provide them):

```json
{
  "id": "clawhub-self-improving-agent",
  "source": "clawhub",
  "slug": "self-improving-agent",
  "name": "Self-Improving Agent",
  "description": "One-line summary, whitespace-collapsed",
  "author": "pskoett",
  "version": "4.0.5",
  "downloads": 12345,
  "installs": 120,
  "stars": 12,
  "updatedAt": 1792672635457,
  "url": "https://clawhub.ai/pskoett/skills/self-improving-agent"
}
```

`iconUrl` may appear on SkillHub items; `installed: true|false` is added
by the search/browse endpoint.

#### `GET /api/skills/hub/search`

Browse or search both communities.

Query:

| Param | Required | Notes |
|---|---|---|
| `source` | optional | `clawhub` or `skillhub`; omitted → both sources |
| `q` | optional | free-text keyword; omitted → trending/latest list |

Response:

```json
{
  "items": [ /* Item[], each with `installed` */ ],
  "sources": { "clawhub": "ok", "skillhub": "failed" },
  "nextCursors": { "clawhub": "<opaque cursor>" }
}
```

One source failing only marks that entry `"failed"`; the other source's
items still return. `500` only when **every** requested source is
unreachable.

#### `GET /api/skills/hub/detail?id=<id>`

Full metadata plus the SKILL.md body.

Response:

```json
{ "item": { /* Item */ }, "detail": "SKILL.md body, frontmatter stripped" }
```

`detail` is omitted when the upstream exposes no readable body. `404`
when the slug does not exist upstream; `400` on an invalid id.

#### `GET /api/skills/hub/installed?check=1`

Skills already installed from a community, read from the local skills
root.

- `check=1` (optional): reach each community to compare the latest
  version; `updatable` is `true` when the local version differs from the
  latest, `false` when it matches, `null` when the check could not run.

Response:

```json
{
  "installed": [
    { "id": "clawhub-self-improving-agent", "source": "clawhub",
      "name": "Self-Improving Agent", "version": "4.0.5", "updatable": false }
  ]
}
```

#### `POST /api/skills/hub/install`

Install a community skill.

Body:

```json
{ "id": "clawhub-self-improving-agent", "overwrite": false }
```

`overwrite` defaults to `false`; a target directory that already exists
is rejected with `400` unless `overwrite: true` (the update flow sets it).
Files are downloaded one-by-one from the upstream manifest, verified by
SHA256 when declared, staged in a temp directory and atomically renamed
into place.

Response: `{ "ok": true, "skill": { /* Item */ } }`.

Errors: `400` invalid id / already installed / manifest violates the
size or file-count limits; `404` manifest has no file list or no
`SKILL.md`; `500` upstream unreachable.

#### `POST /api/skills/hub/update`

Force-reinstall the latest version of an installed skill (equivalent to
install with `overwrite: true`).

Body: `{ "id": "<id>" }` → same response shape as install.

#### `POST /api/skills/hub/uninstall`

Remove the skill directory and its sidecar.

Body: `{ "id": "<id>" }` → `{ "ok": true, "removed": true }`.

#### Server-side safety limits

- Host allowlist: exact `clawhub.ai`, `www.clawhub.ai`, `api.skillhub.cn`,
  `skillhub.cn`, plus suffixes `.clawhub.ai` and `.myqcloud.com` (SkillHub
  COS CDN). Redirect targets are re-validated against the same allowlist.
- Per-file 2 MiB, whole skill 20 MiB, at most 200 files; 15 s request
  timeout; transient 429 / 5xx / transport errors retried twice.
- Manifest paths are rejected for absolute paths, Windows drive letters,
  `..` traversal, or NUL bytes.

---

## 4. `GET /api/events` — the SSE stream

### 4.1 Request

- Method: `GET`
- Path: `/api/events`
- Query params (`EventsQuery`):
  ```rust
  #[derive(Debug, Deserialize)]
  struct EventsQuery {
      #[serde(default)] since: Option<u64>,
      #[serde(default)] session: Option<String>,
  }
  ```
  - `since` — the highest `seq` the client has already seen. Events with `seq > since` are
    replayed from the server's ring buffer before the live stream starts.
  - `session` — optional session scoping. When set, only that session's events are replayed
    and streamed.
- Header: `Last-Event-ID: <seq>` is used as a fallback for `since` when the query param is
  absent or `0`:
  ```rust
      let since = q
          .since
          .filter(|&s| s > 0)
          .or_else(|| crate::server::routes::system::parse_last_event_id(headers.get("last-event-id")));
  ```
  `parse_last_event_id` accepts any whitespace-trimmed u64; anything else → `None`.

Auth: `?token=` **or** `X-Parable-Token` header (the router-level guard accepts both).
EventSource cannot set headers, hence the query path.

Response headers: `Content-Type: text/event-stream`, plus `X-Content-Type-Options: nosniff`.
`Cache-Control`/`Connection` are not set explicitly; axum's `Sse` sets only the content type.

### 4.2 SSE framing

**There are no `event:` names and no `id:` fields.** The server uses
`Event::default().json_data(&value)` for every event, which emits a single `data:` line
containing the JSON, and a default (unnamed → `message`) event type.

Wire format of one event:

```
data: {"type":"text.delta","sessionId":"s_...","seq":42,"ts":1767229200123,"turnId":"t_...","text":"Hi"}

```

(axum's `EventDataWriter` writes `data: ` + payload, splits embedded newlines into additional
`data: ` lines, and terminates the event with a blank line.)

Keepalives:
- The stream body yields `Event::default().comment("keepalive")` every 20 s of inactivity →
  wire form `: keepalive\n\n`.
- axum's `KeepAlive::default()` additionally emits `:\n\n` every 15 s.

So a mobile client must:
- parse `data:` lines, ignore lines starting with `:` (comments),
- NOT rely on `event:` (there is none) — dispatch on the `type` field inside the JSON,
- NOT rely on `Last-Event-ID` being set by the server — **it is not**. You must track `seq`
  yourself and resend it as `?since=<seq>`.

### 4.3 The envelope

```rust
/// A single server -> frontend event. `payload` is flattened into the JSON object
/// so the frontend receives `{type, sessionId, seq, ts, ...}`.
#[derive(Clone, Debug, Serialize)]
pub struct Event {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(rename = "sessionId")]
    pub session_id: String,
    pub seq: u64,
    pub ts: u64,
    #[serde(flatten)]
    pub payload: Value,
}
```

Every event is a flat JSON object with **exactly these four envelope keys plus the
event-specific payload keys**:

| Key | Type | Meaning |
|---|---|---|
| `type` | string | Event kind (see §4.5) |
| `sessionId` | string | Session the event belongs to. `""` for global events (`schedule.updated`, `term.start`, `term.end`, `takeover.active` from the takeover-state endpoint). |
| `seq` | u64 | Monotonic global sequence, starting at 1. **Use this for resume.** |
| `ts` | u64 | Epoch milliseconds. |

`seq` is allocated globally across all sessions and strictly increasing
(`AtomicU64::fetch_add`). `ts` is `crate::event::now_ms()`.

### 4.4 Handshake, replay, and gap detection

The first thing on the wire is a synthetic handshake event (not published through the hub, so
its `seq` is `0`):

```rust
        let hello = json!({"type":"hello","sessionId": sid, "seq": 0, "ts": crate::event::now_ms(),
            "replay": replay, "latest": state.hub.latest_seq()});
        if let Ok(ev) = Event::default().json_data(&hello) {
            yield Ok::<_, Infallible>(ev);
        }
```

```json
{ "type": "hello", "sessionId": "", "seq": 0, "ts": 1767229200000, "replay": 3, "latest": 118 }
```
- `replay` = number of events that were about to be re-sent from the ring buffer.
- `latest` = the highest `seq` handed out by the hub at handshake time.
- `sessionId` echoes the `?session=` value (empty string if unscoped).

If the client's `since` is older than the oldest retained event, a synthetic
`events.lost` follows immediately:

```rust
        if gap {
            let lost = json!({"type":"events.lost","sessionId": sid, "ts": crate::event::now_ms()});
```

```json
{ "type": "events.lost", "sessionId": "", "ts": 1767229200000 }
```
(note: no `seq` key in this variant — it is built by hand, not via `Event`.)

Then the replayed events are streamed in `seq` order, then the live stream begins.

If the client falls behind the broadcast buffer mid-stream, another `events.lost` is emitted:
```rust
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                            let gap = json!({
                                "type": "events.lost",
                                "sessionId": sid,
                                "seq": 0,
                                "ts": crate::event::now_ms(),
                                "dropped": n,
                            });
```
```json
{ "type": "events.lost", "sessionId": "", "seq": 0, "ts": 1767229200000, "dropped": 42 }
```
The client is expected to re-sync from the store (re-fetch `GET /api/sessions/{id}/messages`).

**Resume algorithm for a mobile client**:
1. Keep the max `seq` seen (from the `seq` field of every event).
2. On reconnect, `GET /api/events?since=<maxSeq>` (and/or `Last-Event-ID: <maxSeq>`).
3. De-duplicate by `seq` — the server may replay an event that also arrives live.
4. On `events.lost`, re-fetch the session messages from the REST API.

Ring buffer capacity: `RING_CAP = 4096` events (the oldest are evicted).

Session scoping in the live stream:
```rust
                            let accepts = sid.is_empty() || ev.session_id == sid || ev.session_id.is_empty();
```
So an unscoped client (`?session=` absent) receives **everything**; a scoped client receives
events for its session **plus** events with an empty `sessionId` (global events).

---

### 4.5 Complete event catalogue

Below is every `publish(...)` call site in the crate, with its exact payload. Payload keys are
**in addition to** the envelope keys `type` / `sessionId` / `seq` / `ts`.

#### Core turn lifecycle

**`turn.start`** — `agent.rs:1414`
```rust
        self.hub.publish(
            session_id,
            "turn.start",
            json!({"turnId": turn_id, "model": opts.model_sel, "text": user_text}),
        );
```
```json
{ "type":"turn.start", "sessionId":"s_...", "seq":10, "ts":1767229200000,
  "turnId":"t_1a2b3c4d5e", "model":"anthropic/claude-sonnet-4", "text":"Refactor the parser" }
```
`text` is the user text of the turn (empty for tool-continuation / goal / scheduled turns).

**`text.delta`** — `agent.rs:2084` (per token) and `agent.rs:1727` (step-limit notice)
```rust
                                    self.hub.publish(session_id, "text.delta",
                                        json!({"turnId": turn_id, "text": t}));
```
```json
{ "type":"text.delta", "sessionId":"s_...", "seq":11, "ts":1767229200100,
  "turnId":"t_1a2b3c4d5e", "text":"Hello" }
```

**`reasoning.delta`** — `agent.rs:2107`
```rust
                                    self.hub.publish(session_id, "reasoning.delta",
                                        json!({"turnId": turn_id, "text": r}));
```
```json
{ "type":"reasoning.delta", "sessionId":"s_...", "seq":12, "ts":1767229200200,
  "turnId":"t_1a2b3c4d5e", "text":"let me think..." }
```

**`text.done`** — `agent.rs:2266`
```rust
                self.hub.publish(session_id, "text.done", json!({"turnId": turn_id, "text": text_buf}));
```
```json
{ "type":"text.done", "sessionId":"s_...", "seq":30, "ts":1767229205000,
  "turnId":"t_1a2b3c4d5e", "text":"Hello world" }
```
Emitted when a model step produced text and **no** tool calls (i.e. the answer is complete).
`text` is the accumulated text of that step.

**`tool.call`** — `agent.rs:2127`
```rust
                                    self.hub.publish(session_id, "tool.call",
                                        json!({"turnId": turn_id, "callId": id, "tool": name,
                                               "title": name, "args": args.clone()}));
```
```json
{ "type":"tool.call", "sessionId":"s_...", "seq":13, "ts":1767229200300,
  "turnId":"t_1a2b3c4d5e", "callId":"call_abc", "tool":"read_file",
  "title":"read_file", "args": {"path":"src/main.rs"} }
```

**`tool.result`** — `agent.rs:2781` (success) / `agent.rs:2806` (error)
```rust
        self.hub.publish(
            session_id,
            "tool.result",
            json!({
                "turnId": turn_id,
                "callId": call_id,
                "tool": tool,
                "ok": out.ok,
                "title": out.title,
                "display": out.display.to_payload(),
                "output": out.for_model,
            }),
        );
```
Error variant:
```rust
            json!({
                "turnId": turn_id,
                "callId": call_id,
                "tool": tool,
                "ok": false,
                "title": format!("{tool} · failed"),
                "display": {"kind":"plain","text": e.to_string()},
                "output": e.for_model(),
            }),
```
```json
{ "type":"tool.result", "sessionId":"s_...", "seq":14, "ts":1767229200400,
  "turnId":"t_...", "callId":"call_abc", "tool":"read_file", "ok":true,
  "title":"Read src/main.rs · 214 lines",
  "display": {"kind":"read","path":"src/main.rs","total":214,
              "lines":[{"n":1,"text":"fn main() {"}]},
  "output":"<text handed to the model>" }
```
`display` uses the `DisplayKind::to_payload()` shapes listed in §3.3.

**`tool.progress`** — `tools/shell.rs:372` (streaming stdout of a background shell tool)
```rust
                                hub.publish(&sid, "tool.progress", json!({"callId": cid, "chunk": line}));
```
```json
{ "type":"tool.progress", "sessionId":"s_...", "seq":15, "ts":1767229200500,
  "callId":"call_abc", "chunk":"building..." }
```

**`step.persisted`** — `agent.rs:1748`, `2205`, `2325`, `2557`
```rust
                        self.hub.publish(session_id, "step.persisted",
                            json!({"turnId": turn_id, "role": "assistant"}));
```
```json
{ "type":"step.persisted", "sessionId":"s_...", "seq":16, "ts":1767229200600,
  "turnId":"t_...", "role":"assistant" }
```
`role` ∈ `"user"` | `"assistant"`. Emitted after the assistant/tool-result message was written
to disk — the client should drop its streaming buffer for that step and re-read from the store.

**`turn.end`** — `agent.rs:2757`
```rust
        self.hub.publish(
            session_id,
            "turn.end",
            json!({
                "turnId": turn_id,
                "ms": wall,
                "usage": turn_usage,
                "stopReason": stop_reason,
                "modelMs": model_ms,
                "toolMs": tool_ms,
                "ttftMs": ttft_ms,
            }),
        );
```
```json
{ "type":"turn.end", "sessionId":"s_...", "seq":40, "ts":1767229210000,
  "turnId":"t_1a2b3c4d5e", "ms":10000,
  "usage": {"input_tokens":1234,"output_tokens":567,
            "cache_read_input_tokens":0,"cache_creation_input_tokens":0},
  "stopReason":"end_turn", "modelMs":9000, "toolMs":500, "ttftMs":420 }
```
`usage` is `crate::token::Usage`:
```rust
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default)] pub cache_read_input_tokens: u64,
    #[serde(default)] pub cache_creation_input_tokens: u64,
}
```
`stopReason` values seen in source: `"end_turn"` (default), `"tool_use"`, `"cancelled"`,
`"max_steps"`, `"error"`.

**Panic path** also emits a `turn.end`:
```rust
                    me.hub.publish(
                        &sid,
                        "turn.end",
                        json!({"turnId": tid, "ms": 0, "stopReason": "error"}),
                    );
```
(this variant has **no** `usage`/`modelMs`/`toolMs`/`ttftMs` keys — only `turnId`, `ms`,
`stopReason`.)

**`error`** — `agent.rs:874` (fatal), `2228`, `2259` (non-fatal)
```rust
                me.hub.publish(
                    &sid,
                    "error",
                    json!({"turnId": tid, "message": e.to_string(), "fatal": true}),
                );
```
```rust
                    self.hub.publish(session_id, "error",
                        json!({"turnId": turn_id, "message": e.to_string(), "fatal": false}));
```
```json
{ "type":"error", "sessionId":"s_...", "seq":41, "ts":1767229209000,
  "turnId":"t_...", "message":"...", "fatal":true }
```

**`status`** — `agent.rs:2852`, `2883`, `2969`
```rust
        self.hub.publish(
            session_id,
            "status",
            json!({
                "turns": st.turns,
                "steps": st.steps,
                "tps": tps.round(),
                "modelMs": model_ms,
                "toolMs": tool_ms,
                "ttftMs": ttft_ms,
                "tokens": {
                    "total": usage.total(),
                    "cacheHit": (usage.cache_hit_rate() * 100.0).round(),
                    "uncached": usage.input_tokens,
                    "cacheRead": usage.cache_read_input_tokens,
                    "output": usage.output_tokens,
                },
                "context": {
                    "used": ctx_sys + ctx_tools + ctx_msgs,
                    "limit": ctx_limit,
                    "system": ctx_sys,
                    "tools": ctx_tools,
                    "messages": ctx_msgs,
                }
            }),
        );
```
A third variant (from `compact_history`) is `json!({"note": "compacted"})` — only a `note` key.

**`compaction`** — manual `/compact` and automatic compaction in `agent.rs`
```rust
// manual (/compact)
json!({"turnId": "", "compacted": folded, "remaining": KEEP + 1, "manual": true,
       "archiveId": archive_id}),
// auto
json!({"turnId": turn_id, "compacted": n, "remaining": history.len(),
       "archiveId": archive_id}),
```
```json
{ "type":"compaction", "sessionId":"s_...", "seq":50, "ts":1767229205000,
  "turnId":"t_...", "compacted":12, "remaining":7, "manual":false,
  "archiveId":"cmp_1a2b3c4d5e6f" }
```
(the manual variant adds `"manual": true` and has `"turnId": ""`)
`archiveId` identifies the `CompactionArchive` holding the folded original messages
(read it back via `GET /api/sessions/{id}/compactions/{archiveId}`); the live UI uses it
to insert a compaction separator with a “view original conversation” entry. The manual
`/compact` HTTP reply also carries `archiveId`.

**`model.auto`** — `agent.rs:1886`, `1950`
```rust
            self.hub.publish(
                session_id,
                "model.auto",
                json!({
                    "provider": current.provider_id,
                    "model": current.model_id,
                    "reason": auto_reason,
                }),
            );
```
```json
{ "type":"model.auto", "sessionId":"s_...", "seq":20, "ts":1767229200000,
  "provider":"anthropic", "model":"claude-sonnet-4", "reason":"..." }
```

**`model.fallback`** — `agent.rs:1943`
```rust
                                    "model.fallback",
                                    json!({
                                        "from": {"provider": current.provider_id, "model": current.model_id},
                                        "to": {"provider": cand.desc.provider_id, "model": cand.desc.model_id},
                                        "reason": e.fallback_reason(),
                                    }),
```
```json
{ "type":"model.fallback", "sessionId":"s_...", "seq":21, "ts":1767229200200,
  "from": {"provider":"anthropic","model":"claude-sonnet-4"},
  "to":   {"provider":"openai","model":"gpt-5"},
  "reason":"..." }
```

**`model.retry`** — `agent.rs:1981`, `2232`
```rust
                        self.hub.publish(
                            session_id,
                            "model.retry",
                            json!({
                                "turnId": turn_id,
                                "attempt": retry_count,
                                "maxRetries": MODEL_RETRY_MAX,
                                "delayMs": MODEL_RETRY_DELAY_MS,
                                "error": e.to_string(),
                            }),
                        );
```
```json
{ "type":"model.retry", "sessionId":"s_...", "seq":22, "ts":1767229200300,
  "turnId":"t_...", "attempt":1, "maxRetries":10, "delayMs":1000, "error":"..." }
```

**`persist.error`** — `agent.rs:662`, `1576`, `2210`, `2330`, `2562`
```rust
                self.hub.publish(
                    session_id,
                    "persist.error",
                    json!({"turnId": turn_id, "role": "user", "error": e.to_string()}),
                );
```
```json
{ "type":"persist.error", "sessionId":"s_...", "seq":23, "ts":1767229200400,
  "turnId":"t_...", "role":"user", "error":"..." }
```
(The subagent variant `subagent.rs:520` omits `turnId`: `{"role": role, "error": ...}`.)

#### Session events

**`session.start`** — `server/routes/sessions.rs:97` (new session), `sessions.rs:127` (fork),
`server/routes/chat.rs:63` (implicit session from `/api/chat`)

```rust
    state.hub.publish(&s.meta.id, "session.start", json!({
        "sessionId": s.meta.id,
        "title": s.meta.title,
        "workspace": s.meta.workspace,
        "side": r.side,
    }));
```
(fork variant adds `"forkedFrom": r.session_id`; the `/api/chat` variant omits `"side"`)
```json
{ "type":"session.start", "sessionId":"s_9f2a1b3c4d5e", "seq":5, "ts":1767229200000,
  "sessionId2": null }
```
Careful — the payload **re-declares `sessionId`**, which collides with the envelope's
`sessionId`. With `#[serde(flatten)]` the flattened payload's `sessionId` **overwrites** the
envelope's `sessionId` in the emitted JSON (serde_json's flatten writes payload keys last).
The value is the same string in all cases, so this is benign. The full emitted object is:
```json
{ "type":"session.start", "sessionId":"s_9f2a1b3c4d5e", "seq":5, "ts":1767229200000,
  "title":"My chat", "workspace":"C:\\work\\repo", "side":false }
```
(the fork variant also has `"forkedFrom":"s_src"`).

**`session.archived`** — `agent.rs:722` / `agent.rs:734`
```rust
        self.hub.publish(
            session_id,
            "session.archived",
            json!({"id": session_id, "archived": true}),
        );
```
```json
{ "type":"session.archived", "sessionId":"s_...", "seq":60, "ts":1767229210000,
  "id":"s_...", "archived":true }
```

#### Permission & question events

**`permission.request`** — `permission.rs:764`
```rust
        self.hub.publish(
            session_id,
            "permission.request",
            json!({
                "callId": call_id,
                "tool": tool,
                "path": path,
                "risk": risk.as_str(),
                "reason": reason,
                "diffPreview": diff_preview,
            }),
        );
```
```json
{ "type":"permission.request", "sessionId":"s_...", "seq":70, "ts":1767229200000,
  "callId":"call_abc", "tool":"bash", "path":"C:\\work\\repo",
  "risk":"shell", "reason":"...", "diffPreview":null }
```
`diffPreview` is `null` when absent.

**`permission.resolved`** — `permission.rs:805`
```rust
        self.hub.publish(
            session_id,
            "permission.resolved",
            json!({"id": call_id, "decision": match decision {
                Decision::Once => "once",
                Decision::Always => "always",
                Decision::Deny => "deny",
            }}),
        );
```
```json
{ "type":"permission.resolved", "sessionId":"s_...", "seq":71, "ts":1767229200100,
  "id":"call_abc", "decision":"once" }
```
Note the key is **`id`**, not `callId`.

**`question`** — `tools/mod.rs:2393`
```rust
        ctx.hub.publish(
            &ctx.session_id,
            "question",
            json!({"callId": ctx.call_id, "question": question, "options": options.clone()}),
        );
```
```json
{ "type":"question", "sessionId":"s_...", "seq":72, "ts":1767229200000,
  "callId":"call_xyz", "question":"Which one?", "options":["A","B"] }
```
Answered via `POST /api/answer` `{"call_id": "...", "answer": "..."}`.

**`question.resolved`** — `tools/mod.rs:2418` (auto-timeout only)
```rust
                    ctx.hub.publish(
                        &ctx.session_id,
                        "question.resolved",
                        json!({"callId": ctx.call_id, "answer": auto, "auto": true}),
                    );
```
```json
{ "type":"question.resolved", "sessionId":"s_...", "seq":73, "ts":1767229200300,
  "callId":"call_xyz", "answer":"A", "auto":true }
```
(There is **no** `question.resolved` event when the user answers via the API — only the
auto-timeout path publishes it.)

#### Pending input / queue events

**`pending.changed`** — `agent.rs:569`
```rust
        self.hub
            .publish(session_id, "pending.changed", json!({"pending": pending}));
```
```json
{ "type":"pending.changed", "sessionId":"s_...", "seq":80, "ts":1767229200000,
  "pending": [ /* PendingInput[] */ ] }
```
`pending` is the full `Vec<PendingInput>` (same shape as `GET /api/sessions/{id}/pending`).

**`pending.queued`** — `agent.rs:544`
```rust
        self.hub.publish(
            session_id,
            "pending.queued",
            json!({"item": item, "mode": item.kind}),
        );
```
```json
{ "type":"pending.queued", "sessionId":"s_...", "seq":81, "ts":1767229200000,
  "item": { /* PendingInput */ }, "mode":"queue" }
```

**`queue.started`** — `agent.rs:603`
```rust
                self.hub.publish(
                    session_id,
                    "queue.started",
                    json!({"pendingId": pending_id, "turnId": turn_id}),
                );
```

**`queue.error`** — `agent.rs:613`
```rust
                self.hub.publish(
                    session_id,
                    "queue.error",
                    json!({"pendingId": pending_id, "message": e.to_string()}),
                );
```

**`steer.drained`** — `agent.rs:668`
```rust
            self.hub.publish(
                session_id,
                "steer.drained",
                json!({"turnId": turn_id, "pendingId": item.id, "text": item.text}),
            );
```

**`steer.fallback`** — `agent.rs:684`
```rust
        self.hub.publish(
            session_id,
            "steer.fallback",
            json!({"turnId": turn_id, "items": promoted}),
        );
```
`items` is `Vec<PendingInput>`.

#### Goal events

**`goal`** — three different payload shapes!

1. `server/routes/sessions.rs:387` (from `POST /api/sessions/{id}/goal`):
   ```rust
   state.hub.publish(&id, "goal", json!({"goal": goal}));
   ```
   ```json
   { "type":"goal", "sessionId":"s_...", "seq":90, "ts":1767229200000,
     "goal": { "objective":"...", "status":"active", "rounds":0, "max_rounds":32,
               "stalls":0, "last_reason":"", "updated_at":1767229200000 } }
   ```
   `GoalState`:
   ```rust
   pub struct GoalState {
       pub objective: String,
       /// "active" | "paused" | "complete"
       pub status: String,
       #[serde(default)] pub rounds: u32,
       #[serde(default = "goal_max_rounds")] pub max_rounds: u32,   // default 32
       #[serde(default)] pub stalls: u32,
       #[serde(default)] pub last_reason: String,
       #[serde(default)] pub updated_at: u64,
   }
   ```
2. `agent.rs:1036` / `agent.rs:1074` / `agent.rs:1132`:
   ```rust
   json!({"status": "paused", "reason": "用户中断了上一轮"})
   json!({"status": "paused", "reason": format!("连续 3 轮没有进展：{reason}")})
   json!({"status": status, "reason": reason})
   ```
   ```json
   { "type":"goal", "sessionId":"s_...", "seq":91, "ts":1767229200100,
     "status":"paused", "reason":"用户中断了上一轮" }
   ```
3. `agent.rs:1088` (auto-continuation):
   ```rust
   json!({"status": "active", "rounds": rounds, "maxRounds": max})
   ```
   ```json
   { "type":"goal", "sessionId":"s_...", "seq":92, "ts":1767229200200,
     "status":"active", "rounds":3, "maxRounds":32 }
   ```

**A client must handle all three shapes** — check for the presence of a `goal` key vs `status`.

#### Plan events

**`plan.update`** — `server/routes/sessions.rs` (approve/changes/exit) and
`tools/mod.rs` (`submit_plan`):
```rust
state.hub.publish(&id, "plan.update", json!({"plan": plan}));
```
```json
{ "type":"plan.update", "sessionId":"s_...", "seq":93, "ts":1767229200300,
  "plan": { "active": true, "current": 0, "versions": [
    { "version": 1, "markdown": "# ...", "status": "pending",
      "feedback": "", "created_at": 1767229200000, "updated_at": 1767229200000 } ] } }
```
`submit_plan` also sends `version: <u32>` alongside `plan`. The client re-renders
the plan side panel and opens it when a `pending` version arrives.

#### Schedule / automation events

**`schedule.updated`** — `schedule.rs:783`
```rust
    fn publish(&self, t: &Task) {
        self.hub.publish("", "schedule.updated", serde_json::to_value(t).unwrap_or_default());
    }
```
The payload is the whole `Task` struct serialized (camelCase renames):
```rust
pub struct Task {
    pub id: String,
    pub name: String,
    #[serde(default)] pub action: TaskAction,
    pub prompt: String,
    #[serde(default, rename = "modelSel")] pub model_sel: String,
    pub timing: Timing,
    pub target: Target,
    pub status: TaskStatus,
    #[serde(rename = "scheduledAt")] pub scheduled_at: Option<String>,
    #[serde(default, rename = "anchorAt")] pub anchor_at: Option<String>,
    #[serde(rename = "createdAt")] pub created_at: String,
    #[serde(rename = "lastRunAt", default)] pub last_run_at: Option<String>,
    #[serde(default, rename = "runCount")] pub run_count: u64,
    #[serde(default, rename = "boundSessionId")] pub bound_session_id: Option<String>,
}
```
```json
{ "type":"schedule.updated", "sessionId":"", "seq":100, "ts":1767229200000,
  "id":"task_1", "name":"nightly build", "action":{...}, "prompt":"run the build",
  "modelSel":"", "timing":{...}, "target":{...}, "status":"active",
  "scheduledAt":"2026-12-07T03:00:00.000Z", "anchorAt":"...",
  "createdAt":"2026-12-06T12:00:00.000Z", "lastRunAt":null, "runCount":0,
  "boundSessionId":null }
```
`action` / `timing` / `target` / `status` are enums (`TaskAction`, `Timing`, `Target`,
`TaskStatus`) — externally tagged serde enums.

#### Terminal events

**`term.start`** — `term.rs:142` (sessionId is `""` — global)
```rust
        hub.publish(
            "",
            "term.start",
            json!({
                "id": id, "callId": call_id, "command": command,
                "cwd": cwd.display().to_string(), "at": job.started_at,
            }),
        );
```
```json
{ "type":"term.start", "sessionId":"", "seq":110, "ts":1767229200000,
  "id":"term_abc", "callId":"call_1", "command":"npm run dev", "cwd":"C:\\work\\repo",
  "at":1767229200000 }
```

**`term.end`** — `term.rs:168` / `term.rs:216`
```rust
            hub2.publish(
                "",
                "term.end",
                json!({"id": jid, "callId": cid, "exit": exit, "ok": ok}),
            );
```
```rust
        hub.publish(
            "",
            "term.end",
            json!({"id": id, "callId": call_id, "exit": null, "ok": false, "killed": true}),
        );
```
```json
{ "type":"term.end", "sessionId":"", "seq":111, "ts":1767229300000,
  "id":"term_abc", "callId":"call_1", "exit":0, "ok":true }
```

#### Takeover (OS-level desktop control) events

**`takeover.request`** — `takeover.rs:117`
```rust
                self.hub.publish(
                    &ctx.session_id,
                    "takeover.request",
                    json!({
                        "callId": ctx.call_id,
                        "tool": "desktop",
                    }),
                );
```

**`takeover.active`** — `takeover.rs:247`, `takeover.rs:309`, `server/routes/chat.rs:358`
```rust
            self.hub
                .publish(session_id, "takeover.active", json!({"active": true}));
...
            .publish(session_id, "takeover.active", json!({"active": false}));
```
```json
{ "type":"takeover.active", "sessionId":"s_...", "seq":120, "ts":1767229200000, "active":true }
```
The variant published by `GET /api/takeover/state` uses `sessionId: ""`.

**`takeover.step`** — `takeover.rs:282`
```rust
        self.hub.publish(
            session_id,
            "takeover.step",
            json!({"step": label, "tool": tool}),
        );
```
```json
{ "type":"takeover.step", "sessionId":"s_...", "seq":121, "ts":1767229200100,
  "step":"点击", "tool":"desktop_click" }
```
`step` is a ≤10-char Chinese label (model-supplied `summary` or a built-in tool label).

**`takeover.ended`** — `takeover.rs:301`
```rust
        self.hub.publish(
            session_id,
            "takeover.ended",
            json!({"graceMs": grace_secs * 1000}),
        );
```

#### Subagent events

**`subagent.start`** — `subagent.rs:483`, `subagent.rs:987`
```rust
        self.hub.publish(
            parent_session,
            "subagent.start",
            json!({"agentId": child_id, "name": name, "label": req.label}),
        );
```
```json
{ "type":"subagent.start", "sessionId":"s_parent", "seq":130, "ts":1767229200000,
  "agentId":"agent_1", "name":"researcher", "label":"研究 API" }
```

**`subagent.end`** — `subagent.rs:789` (normal) / `subagent.rs:893` (failure path)
```rust
            let payload = json!({
                "agentId": cid, "name": cname, "label": label,
                "status": match status {
                    ChildStatus::Done => "done",
                    ChildStatus::Failed => "failed",
                    ChildStatus::Cancelled => "cancelled",
                    ChildStatus::Running => "running",
                },
                "result": summary,
                "error": err,
            });
            hub.publish(&parent_sid, "subagent.end", payload.clone());
```
Failure variant:
```rust
                        "subagent.end",
                        json!({
                            "agentId": cid_c, "name": cname_c, "label": label_c,
                            "status": "failed", "result": "", "error": err,
                        }),
```
```json
{ "type":"subagent.end", "sessionId":"s_parent", "seq":140, "ts":1767229250000,
  "agentId":"agent_1", "name":"researcher", "label":"研究 API",
  "status":"done", "result":"...", "error":null }
```

**`subagent.result`** — `subagent.rs:824`
```rust
                hub.publish(
                    &parent_sid,
                    "subagent.result",
                    json!({
                        "agentId": cid, "name": cname, "label": label,
                        "result": payload["result"], "error": err,
                    }),
                );
```

**`subagent.say`** — `subagent.rs:941`
```rust
        self.hub.publish(
            &child.parent_session,
            "subagent.say",
            json!({"agentId": child.id, "name": child.name, "label": child.label, "text": text}),
        );
```

#### Team (Agent Teams) events

**`team.mode`** — `server/routes/agents.rs:288`
```rust
    state.hub.publish(
        &root,
        "team.mode",
        json!({"enabled": r.enabled}),
    );
```

**`team.task`** — `server/routes/agents.rs:346`, `agents.rs:433`, `tools/mod.rs:3084`
```rust
    state.hub.publish(
        &root,
        "team.task",
        json!({"taskId": view.id, "status": view.status.as_str(), "revision": view.revision}),
    );
```
The `tools/mod.rs` variant additionally carries `subject` and `owner`:
```rust
        serde_json::json!({
            "taskId": view.id,
            "status": view.status.as_str(),
            "revision": view.revision,
            "subject": view.subject,
            "owner": view.owner_name.clone().or(view.owner_id.clone()),
        }),
```

### 4.6 Complete `type` value list

```
hello                 (synthetic handshake, not from the hub)
events.lost           (synthetic, two payload variants)
turn.start
text.delta
reasoning.delta
text.done
tool.call
tool.result
tool.progress
step.persisted
turn.end
error
status
compaction
model.auto
model.fallback
model.retry
persist.error
session.start
session.archived
permission.request
permission.resolved
question
question.resolved
pending.changed
pending.queued
queue.started
queue.error
steer.drained
steer.fallback
goal
plan.update
schedule.updated
term.start
term.end
takeover.request
takeover.active
takeover.step
takeover.ended
subagent.start
subagent.end
subagent.result
subagent.say
team.mode
team.task
```

---

## 5. `StoredMessage.parts` — the exact JSON shape

### 5.1 It is an OBJECT keyed by role, not a flat array

`parts` is a `serde_json::Value` holding the serialized `provider::Msg` enum, which is an
**externally tagged** enum with two variants:

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Msg {
    User(Vec<UserPart>),
    Assistant(Vec<AsstPart>),
}
```

serde's default external tagging for a newtype variant produces
`{"User": [ ...parts... ]}` / `{"Assistant": [ ...parts... ]}`.

So:

```json
{"User": [ {"Text": "hello"} ]}
```

**not** a flat array. The whole document is:

```json
{
  "role": "user",
  "parts": { "User": [ { "Text": "hello" } ] },
  "displays": [],
  "turn": "t_...",
  "hidden": false,
  "created_at": 1767229200000
}
```

The key present in `parts` matches `role`: `"User"` for `role: "user"`, `"Assistant"` for
`role: "assistant"`. (There is exactly one key per message; the code always writes only one.)

Note: the key is capitalized `"User"` / `"Assistant"`, and each **part** is also capitalized.

### 5.2 User parts (`UserPart`)

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum UserPart {
    Text(String),
    /// Base64 image for vision (computer use screenshots).
    Image {
        media_type: String,
        data: String,
    },
    ToolResult {
        id: String,
        content: String,
        #[serde(default)]
        is_error: bool,
    },
    /// 用户附件的 UI 元数据（芯片行 + 点击打开文件所在位置）。
    File {
        name: String,
        path: String,
        #[serde(default)]
        size: u64,
    },
}
```

Serialized shapes:

| Rust variant | JSON |
|---|---|
| `Text(String)` | `{"Text": "the text"}` |
| `Image { media_type, data }` | `{"Image": {"media_type": "image/png", "data": "<base64>"}}` |
| `ToolResult { id, content, is_error }` | `{"ToolResult": {"id": "call_abc", "content": "output", "is_error": false}}` |
| `File { name, path, size }` | `{"File": {"name": "a.png", "path": "/tmp/a.png", "size": 1234}}` |

### 5.3 Assistant parts (`AsstPart`)

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum AsstPart {
    Text(String),
    Thinking {
        text: String,
        /// Provider signature, required when replaying thinking blocks.
        #[serde(default)]
        signature: String,
        /// 这段思考实际花了多少毫秒。
        #[serde(default)]
        ms: u64,
    },
    ToolUse {
        id: String,
        name: String,
        args: Value,
    },
}
```

| Rust variant | JSON |
|---|---|
| `Text(String)` | `{"Text": "the answer"}` |
| `Thinking { text, signature, ms }` | `{"Thinking": {"text": "hmm", "signature": "sig", "ms": 4200}}` |
| `ToolUse { id, name, args }` | `{"ToolUse": {"id": "call_abc", "name": "bash", "args": {"command": "ls"}}}` |

### 5.4 Full examples

**User message with text + an attachment chip:**
```json
{
  "role": "user",
  "parts": {
    "User": [
      { "Text": "[附件] a.png" },
      { "Text": "Refactor the parser" },
      { "File": { "name": "a.png", "path": "C:\\Users\\x\\.parable\\uploads\\1767229200000-a.png", "size": 20480 } }
    ]
  },
  "displays": [],
  "turn": "t_1a2b3c4d5e",
  "hidden": false,
  "created_at": 1767229200000
}
```
(the first `Text` is the inlined attachment note, produced by `inline_attachments(&attachments)`;
the `File` part is UI-only metadata and is not sent to the model.)

**Assistant message with thinking + text + a tool call:**
```json
{
  "role": "assistant",
  "parts": {
    "Assistant": [
      { "Thinking": { "text": "Let me read the file", "signature": "abc123", "ms": 4200 } },
      { "ToolUse": { "id": "call_abc", "name": "read_file", "args": { "path": "src/main.rs" } } }
    ]
  },
  "displays": [],
  "turn": "t_1a2b3c4d5e",
  "hidden": false,
  "created_at": 1767229200500
}
```

**Tool-result message (stored with `role: "user"`):**
```json
{
  "role": "user",
  "parts": {
    "User": [
      { "ToolResult": { "id": "call_abc", "content": "fn main() { … }", "is_error": false } }
    ]
  },
  "displays": [
    { "kind": "read", "path": "src/main.rs", "total": 214, "lines": [ { "n": 1, "text": "fn main() {" } ] }
  ],
  "turn": "t_1a2b3c4d5e",
  "hidden": false,
  "created_at": 1767229200600
}
```

**Hidden message (subagent result delivery) — `role: "user"`, `hidden: true`:**
```json
{
  "role": "user",
  "parts": { "User": [ { "Text": "子代理 `researcher` 已完成工作。\n[系统] …" } ] },
  "displays": [],
  "turn": "",
  "hidden": true,
  "created_at": 1767229250000
}
```

### 5.5 Where these are constructed (all writers)

1. **User message with text/attachments** — `agent.rs:1564`:
   ```rust
                   .append_message(session_id, StoredMessage {
                       role: "user".into(),
                       parts: serde_json::to_value(&Msg::User(user_parts.clone()))
                           .unwrap_or(Value::Null),
                       displays: Vec::new(),
                       turn: turn_id.to_string(),
                       hidden: false,
                       created_at: crate::event::now_ms(),
                   })
   ```
2. **Assistant message (thinking/text/tool_use)** — `agent.rs:2191`:
   ```rust
                   .append_message(session_id, StoredMessage {
                       role: "assistant".into(),
                       parts: serde_json::to_value(&Msg::Assistant(persisted.clone())).unwrap_or(Value::Null),
                       displays: Vec::new(),
                       turn: turn_id.to_string(),
                       hidden: false,
                       created_at: crate::event::now_ms(),
                   })
   ```
   The parts are assembled as: all `Thinking` blocks first, then one `Text`, then all `ToolUse`
   (`agent.rs:2160-2175`).
3. **Tool-result message** — `agent.rs:2546`:
   ```rust
                       parts: serde_json::to_value(&Msg::User(results)).unwrap_or(Value::Null),
                       displays,
   ```
   `results` is `Vec<UserPart>` of `ToolResult` (+ optional `Image` parts for computer-use
   screenshots). `displays` holds the matching card payloads.
4. **Steering message** — `agent.rs:648`:
   ```rust
                       parts: serde_json::to_value(&Msg::User(parts)).unwrap_or(Value::Null),
   ```
   with `parts = vec![UserPart::Text(item.text.clone())]`.
5. **Step-limit notice** — `agent.rs:1736`: `Msg::Assistant(vec![AsstPart::Text(notice)])`.
6. **Cancelled-tool synthetic error result** — `agent.rs:2314`:
   `Msg::User(vec![UserPart::ToolResult { id, content: "用户已终止本轮", is_error: true }])`.
7. **Subagent seed history** — `subagent.rs:507`: `serde_json::to_value(m)` where `m` is already a
   `Msg` ⇒ same shape.
8. **Subagent result delivery (hidden)** — `subagent.rs:808`:
   ```rust
                           parts: json!({"User": [{"Text": text}]}),
   ```
   i.e. hand-built, same shape.
9. **Compaction summary** — `session.rs:1165`: `parts: serde_json::json!({"User": [{"Text": summary}]})`.
10. **Message edit** — `session.rs:885` / `session.rs:958` / `session.rs:980` / `session.rs:1034`:
    hand-built `{"Text": ...}`, `{"ToolUse": {...}}`, `{"ToolResult": {...}}` — same shapes.

### 5.6 Reader-side expectations (for validation)

```rust
/// Flatten a neutral message's text parts into one searchable string.
pub fn message_text(parts: &Value) -> Option<String> {
    let arr = parts.get("User").or_else(|| parts.get("Assistant"))?.as_array()?;
    ...
}
```

```rust
fn has_tool_use(m: &StoredMessage) -> bool {
    ... .map_or(false, |arr| arr.iter().any(|p| p.get("ToolUse").is_some()))
}
```

So: the client must look up `parts["User"]` or `parts["Assistant"]` (an array), then test each
element for the presence of the key `"Text"` / `"ToolUse"` / `"ToolResult"` / `"Thinking"` /
`"Image"` / `"File"`. The *value* of that key is either a plain string (for `Text`) or an
object (for the rest).

---

## 6. Error response shapes (summary)

| Status | Body | Source |
|---|---|---|
| 401 | `{"error":"bad token"}` | `unauthorized()` |
| 403 | `{"error":"host not allowed"}` | `host_guard` |
| 403 | `{"error":"origin not allowed"}` | `origin_guard` |
| 403 | `{"error":"referer not allowed"}` | `origin_guard` |
| 400 | `{"error":"<message>"}` | `bad_request(msg)` |
| 404 | `{"error":"not found: <what>"}` | `not_found(what)` |
| 405 | *(empty body)* | axum method-not-allowed fallback |
| 409 | `{"error":"<message>"}` | chat handler (model / turn conflicts) |
| 413 | `{"error":"attachment too large: N bytes (limit 20 MB)"}` | upload handler |
| 400 | `Failed to parse the request body as JSON: <serde error>` (**plain text**, not JSON) | axum `JsonSyntaxError` |
| 415 | `Expected request with `Content-Type: application/json`` (**plain text**) | axum `MissingJsonContentType` — send `Content-Type: application/json` on every POST/PATCH |
| 422 | `Failed to deserialize the JSON body into the target type: <serde error>` (**plain text**) | axum `JsonDataError` — valid JSON but a required field is missing / wrong type |
| 500 | `{"error":"<message>"}` | `server_error(e)` |

---

## 7. Minimal mobile client flow

1. Get `host`, `port`, `token` — from the pairing QR (`parable://connect?host=…&port=…&token=…`)
   or from the server's stdout banner.
2. `GET /api/health` with `X-Parable-Token` → `{"ok":true,…}` (proves auth + host).
3. `GET /api/sessions?limit=200` → sidebar list.
4. `POST /api/session/new` `{"title":"…"}` → `{"session":{"id":"s_…"}}`.
5. Open the event stream:
   `GET /api/events?token=<token>&session=<sid>` (or with the header if your client supports it).
   - Read `data:` lines, JSON-parse, dispatch on `type`.
   - Track the max `seq`.
6. `POST /api/chat` `{"session_id":"s_…","text":"…"}` → `{"sessionId":"s_…","turnId":"t_…"}`.
7. Consume `turn.start` → `text.delta`* → `text.done` → `turn.end`.
8. On reconnect: `GET /api/events?since=<maxSeq>&session=<sid>`; de-dup by `seq`.
   Handle `events.lost` by re-fetching `GET /api/sessions/<sid>/messages`.
9. `POST /api/permission` `{"call_id":"…","decision":"once"}` to answer a
   `permission.request` event.
10. `POST /api/interrupt` `{"session_id":"s_…"}` to stop a turn.

**Server-side requirement for phone access:** start with
`parable --bind 0.0.0.0 --allow-host <phone-visible-host>` (the host the phone puts in the
URL must be in `allowed_hosts`, otherwise `host_guard` returns 403).
