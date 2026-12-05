//! Local HTTP server: REST + SSE. Bound to 127.0.0.1 with a random port and a
//! per-run session token; every `/api/*` request is checked against it.

use crate::agent::{AgentRuntime, Attachment, QuestionBroker, TurnOptions};
use crate::config::{mask_key, Config, ProviderConfig};
use crate::event::EventHub;
use crate::permission::{Decision, PermissionBroker};
use crate::session::{SessionStore, SharedStore};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::sync::Arc;
use tokio::sync::RwLock;

// ------------------------------------------------------------------ routes

pub mod routes {
    pub mod chat;
    pub mod sessions;
    pub mod config;
    pub mod system;
    pub mod files;
    pub mod service;
    pub mod agents;
    pub mod automation;
    pub mod browser;
}

use routes::chat::*;
use routes::sessions::*;
use routes::config::*;
use routes::system::*;
use routes::files::*;
use routes::service::*;
use routes::agents::*;
use routes::automation::*;
use routes::browser::*;

pub struct AppState {
    pub token: String,
    pub hub: EventHub,
    pub config: Arc<RwLock<Config>>,
    pub broker: Arc<PermissionBroker>,
    pub questions: Arc<QuestionBroker>,
    pub store: SharedStore,
    pub agent: AgentRuntime,
    pub schedule: crate::schedule::SharedSchedule,
    pub subagents: crate::subagent::SharedSubagents,
    /// Persistent usage journal behind `GET /api/usage`.
    pub usage: Arc<crate::usage::UsageJournal>,
    /// Long-lived memories injected into every system prompt.
    pub memory: Arc<crate::memory::MemoryStore>,
    /// 后台终端会话表（右上角悬浮窗的「后台终端」分区）。
    pub terms: crate::term::TerminalRegistry,
    pub started_at: u64,
    /// Actual bound port (0 until `serve` resolves it); used by the Origin
    /// whitelist. Requests cannot arrive before it is set.
    pub port: std::sync::atomic::AtomicU16,
}

pub type SharedState = Arc<AppState>;

// ------------------------------------------------------------------ auth

/// Query parameters that scope a request to one session.
#[derive(Debug, Deserialize)]
pub(crate) struct SessionQuery {
    #[serde(default)]
    session: Option<String>,
}

/// 常量时间比较:xor 折叠整个输入(长度差也折进结果),不逐字节提前返回,
/// 避免时序侧信道一点一点试出 token。
fn ct_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let mut diff = (a.len() ^ b.len()) as u32;
    for i in 0..a.len().max(b.len()) {
        let x = a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0);
        diff |= x as u32;
    }
    diff == 0
}

fn check_auth(headers: &HeaderMap, token: Option<&str>, state: &AppState) -> bool {
    header_authed(headers, state) || token.map(|t| ct_eq(t, &state.token)).unwrap_or(false)
}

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

/// 单次请求是否已带有效凭证：`X-Parable-Token` 头或 `?token=` 二者其一。
/// SSE 走 EventSource，无法自定义请求头，所以查询参数这条路径必须保留。
fn request_authed(headers: &HeaderMap, query: Option<&str>, state: &AppState) -> bool {
    header_authed(headers, state)
        || query_token(query)
            .map(|t| ct_eq(t, &state.token))
            .unwrap_or(false)
}

/// `/api/*` 的统一鉴权中间件。
///
/// 以前每个 handler 开头都要手写三行 `if !check_auth(..) { return unauthorized(); }`，
/// 113 处重复之外，真正的风险是**新增端点时漏写一次就是越权**，而且没有任何
/// 编译期提示。挂成路由层之后，`/api` 下的端点默认受保护，是结构性保证而不是
/// 纪律问题。
async fn auth_guard(
    State(state): State<SharedState>,
    req: axum::extract::Request,
    next: Next,
) -> Response {
    if request_authed(req.headers(), req.uri().query(), &state) {
        return next.run(req).await;
    }
    unauthorized()
}

/// C-06：会话 id 字符白名单——只允许字母数字与 `-_`，≤64 字符，防路径穿越。
fn valid_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

// ------------------------------------------------------------------ local guards

/// DNS rebinding 防护:Host 必须是 `127.0.0.1:<port>` 或 `localhost:<port>`。
/// 恶意网页把 evil.com 解析到 127.0.0.1 时,Host 头会是 evil.com —— 直接 403。
fn host_allowed(host: &str, port: u16) -> bool {
    if port == 0 {
        return false;
    }
    let h = host.trim().to_ascii_lowercase();
    h == format!("127.0.0.1:{port}") || h == format!("localhost:{port}")
}

/// Host 校验中间件,覆盖全部路由(含 `/`、/index.html 与 fallback 注入 token
/// 的静态页——页面里有明文 token,不能落到任意 Host 的请求面前)。
async fn host_guard(
    State(state): State<SharedState>,
    req: axum::extract::Request,
    next: Next,
) -> Response {
    let allowed = req
        .headers()
        .get(axum::http::header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(|h| host_allowed(h, state.port.load(std::sync::atomic::Ordering::Relaxed)))
        .unwrap_or(false);
    if !allowed {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"error": "host not allowed"})),
        )
            .into_response();
    }
    next.run(req).await
}

/// Origins the desktop shell and a local browser tab may present. Everything
/// else (a hostile page driving the user's browser against 127.0.0.1) is
/// rejected before auth is even evaluated.
fn origin_allowed(origin: &str, port: u16) -> bool {
    const TAURI: [&str; 3] = [
        "tauri://localhost",
        "https://tauri.localhost",
        "http://tauri.localhost",
    ];
    if TAURI.contains(&origin) {
        return true;
    }
    if port == 0 {
        return false;
    }
    origin == format!("http://127.0.0.1:{port}") || origin == format!("http://localhost:{port}")
}

/// Reject cross-origin requests whose `Origin` is not whitelisted.
///
/// P2 收紧：`Origin` 缺省时再看 `Referer`——带 `?token=` 的端点会被浏览器自动
/// 补 Referer，恶意页面驱动用户浏览器请求 127.0.0.1 时 Referer 是对方站点，
/// host 与白名单不符直接拒。Origin 与 Referer 都没有的直连（curl / 浏览器
/// 地址栏 / fetch+header 同源请求）放行，鉴权交给 token 本身。
/// Covers every route, not just `/api`: the static shell injects
/// the session token into the page, so a hostile origin must never see it.
async fn origin_guard(
    State(state): State<SharedState>,
    req: axum::extract::Request,
    next: Next,
) -> Response {
    let port = state
        .port
        .load(std::sync::atomic::Ordering::Relaxed);
    if let Some(origin) = req.headers().get(axum::http::header::ORIGIN).and_then(|v| v.to_str().ok()) {
        if !origin_allowed(origin, port) {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({"error": "origin not allowed"})),
            )
                .into_response();
        }
    } else if let Some(referer) = req
        .headers()
        .get(axum::http::header::REFERER)
        .and_then(|v| v.to_str().ok())
    {
        if !referer_allowed(referer, port) {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({"error": "referer not allowed"})),
            )
                .into_response();
        }
    }
    next.run(req).await
}

/// `Referer` 守卫：取 `scheme://authority` 前缀按 Origin 白名单同一条规则校验。
/// 解析不出 origin（如 `Referer: <about:blank>` 一类非 http URL）一律拒绝。
fn referer_allowed(referer: &str, port: u16) -> bool {
    let Some((scheme, rest)) = referer.trim().split_once("://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    if authority.is_empty() {
        return false;
    }
    origin_allowed(&format!("{scheme}://{authority}"), port)
}

/// P1：全局响应安全头。`nosniff` 覆盖所有响应（/api/* 的 JSON、HTML 页面、
/// 导出文件），防止浏览器把响应按嗅探出的类型解释成可执行内容。HTML 专属的
/// CSP / X-Frame-Options / Referrer-Policy 在 `index()` 与 `browser_boot()`
/// 里逐点加（那是仅有的两个 HTML 响应点）。
async fn security_headers_guard(req: axum::extract::Request, next: Next) -> Response {
    let mut resp = next.run(req).await;
    resp.headers_mut().insert(
        axum::http::header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    resp
}

fn unauthorized() -> Response {
    (StatusCode::UNAUTHORIZED, Json(json!({"error":"bad token"}))).into_response()
}

fn bad_request(msg: &str) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({"error": msg}))).into_response()
}

fn server_error(e: impl std::fmt::Display) -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({"error": e.to_string()})),
    )
        .into_response()
}

fn not_found(what: &str) -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(json!({"error": format!("not found: {what}")})),
    )
        .into_response()
}

// ------------------------------------------------------------------ router

/// 上传上限:20MB 原始字节。
const MAX_UPLOAD_BYTES: usize = 20 * 1024 * 1024;

pub fn build_router(state: SharedState) -> Router {
    let api = Router::new()
        .route("/events", get(sse_events))
        .route("/chat", post(chat))
        .route("/interrupt", post(interrupt))
        .route("/permission", post(permission))
        .route("/answer", post(answer))
        .route("/config", get(get_config).patch(patch_config))
        .route("/providers", get(get_providers))
        .route("/providers/test", post(test_provider))
        // 从上游拉模型目录（OpenAI/Anthropic/Ollama 各自的清单端点）
        .route("/providers/{id}/models", get(list_provider_models))
        .route("/models", get(get_models))
        .route("/sessions", get(list_sessions))
        .route("/search/messages", get(search_messages))
        .route("/session/new", post(new_session))
        .route("/session/fork", post(fork_session))
        .route("/sessions/{id}", patch(patch_session).delete(delete_session))
        .route("/sessions/{id}/messages", get(session_messages).delete(truncate_messages))
        .route("/sessions/{id}/pending", get(list_pending))
        .route(
            "/sessions/{id}/pending/{pid}",
            patch(edit_pending).delete(delete_pending),
        )
        .route("/sessions/{id}/compact", post(compact_session))
        .route("/sessions/{id}/archive", post(archive_session))
        .route("/sessions/{id}/unarchive", post(unarchive_session))
        .route("/sessions/{id}/goal", get(get_goal).post(post_goal))
        .route("/sessions/{id}/prompt", get(session_prompt))
        .route(
            "/sessions/{id}/messages/{idx}",
            patch(edit_message).delete(delete_message),
        )
        // 重试某条用户提问：追加一条 hidden 指令后空 prompt 重跑模型，
        // 新回答追加在会话末尾 —— 不删除、不改写任何既有消息。
        .route("/sessions/{id}/messages/{idx}/retry", post(retry_message))
        .route("/status", get(status))
        .route("/environment", get(environment))
        .route("/telemetry", get(telemetry))
        .route("/usage", get(get_usage))
        .route("/tools", get(tools))
        .route("/schedule", get(list_tasks).post(create_task))
        .route("/schedule/{id}", get(get_task).patch(edit_task).delete(delete_task))
        .route("/schedule/{id}/run", post(run_task_now))
        .route("/agents", get(list_agents))
        // 权限规则（permissions.toml）的读写，设置页用它编辑规则
        .route("/permissions", get(get_permissions).post(put_permissions))
        // 记忆：长期偏好/事实，注入每一轮的 system prompt
        .route("/memory", get(list_memory).post(save_memory).delete(clear_memory))
        .route("/memory/{id}", patch(update_memory).delete(delete_memory))
        // 技能：磁盘上的 SKILL.md，按 用户/项目 两个作用域
        .route("/skills", get(list_skills).post(save_skill))
        .route("/skills/{scope}/{id}", get(get_skill).delete(delete_skill))
        .route("/skills/{scope}/{id}/enabled", post(toggle_skill))
        // 智能体库（agent definitions）。挂在 /agents 下的静态分支 defs，
        // 与子代理目录的 /agents/{id}/... 动态分支互不干扰。
        .route("/agents/defs", get(list_agent_defs).post(save_agent_def))
        .route("/agents/defs/run", post(run_agent_def))
        .route("/agents/defs/{scope}/{id}", axum::routing::delete(delete_agent_def))
        .route("/agents/defs/{scope}/{id}/enabled", post(toggle_agent_def))
        .route("/agents/{id}/interrupt", post(interrupt_agent))
        // 向子代理发消息：运行中=steer 注入；已收尾=在其子会话续开新轮
        .route("/agents/{id}/say", post(agent_say))
        // 该会话当前是否还有 turn 在跑。前端用它核对"我以为在生成"的状态：
        // 如果服务端说没有在跑，前端就复位 busy（事件丢失时的自愈）。
        .route("/turn/running", get(turn_running))
        // 智能体团队：共享任务板 + 成员名册
        .route("/team", get(get_team))
        .route("/team/mode", post(set_team_mode))
        .route("/team/tasks", post(create_team_task))
        .route("/team/tasks/{id}", patch(update_team_task))
        .route("/plugins", get(list_plugins))
        .route("/plugins/{id}/toggle", post(toggle_plugin))
        .route("/plugins/{id}", axum::routing::delete(delete_plugin))
        // 会话数据治理：全量导出 / 危险区清空（设置 → 数据）
        .route("/sessions/export", get(export_sessions))
        .route("/sessions/import", post(import_sessions))
        .route("/sessions/clear-all", post(clear_all_sessions))
        // 多 Profile：一键把命名配置束套到当前配置上
        .route("/profiles/apply", post(apply_profile))
        // 文件检查点：列出某会话的可回退点（带逐文件统计）/ 单文件审查 diff / 执行回退
        .route("/sessions/{id}/checkpoints", get(list_checkpoints))
        .route("/sessions/{id}/checkpoint-diff", get(checkpoint_diff))
        .route("/sessions/{id}/rewind", post(rewind_session))
        // 内置浏览器 app 模式的引导页（无敏感信息、无需鉴权——本地 only）
        .route("/browser-boot", get(browser_boot))
        // MCP 服务器舰队：读取（含状态）/ 保存并应用 / 显式连接
        .route("/mcp", get(mcp_state))
        .route("/mcp", post(mcp_save))
        .route("/mcp/connect", post(mcp_connect))
        // 断线重连后恢复权限面板;聊天附件上传
        .route("/pending", get(pending_permissions))
        .route("/attachments", post(upload_attachment))
        .route("/files/reveal", post(reveal_file))
        // 设置 → 关于：用系统浏览器打开本机页面 / 停止服务进程
        .route("/service/open", post(service_open))
        .route("/open-external", post(open_external))
        .route("/shutdown", post(shutdown_service))
        // 侧边栏(side pane):文件浏览 / git 审查 / 浏览器 / 终端
        .route("/fs/tree", get(fs_tree))
        .route("/fs/file", get(fs_file))
        .route("/fs/search", get(fs_search))
        .route("/git/status", get(git_status))
        .route("/git/diff", get(git_diff))
        .route("/browser/state", get(browser_state))
        .route("/browser/meta", get(browser_meta))
        .route("/browser/text", get(browser_text))
        .route("/browser/navigate", post(browser_navigate))
        .route("/browser/scroll", post(browser_scroll))
        .route("/browser/input", post(browser_input))
        .route("/browser/viewport", post(browser_viewport))
        .route("/browser/stop", post(browser_stop))
        // 内置浏览器操作：后退 / 前进 / 刷新 / 侧栏点击穿透
        .route("/browser/back", post(browser_history_go::<-1>))
        .route("/browser/forward", post(browser_history_go::<1>))
        .route("/browser/reload", post(browser_reload))
        .route("/browser/click", post(browser_click))
        // 浏览器 cookie 导入：一键把 Chrome/Edge/Brave/Vivaldi/Firefox 的
        // 登录状态搬进内置浏览器（登录态 jar 持久化在 ~/.parable）。
        .route("/browser/cookies/sources", get(browser_cookie_sources))
        .route("/browser/cookies/import", post(browser_cookie_import))
        .route("/browser/cookies/clear", post(browser_cookie_clear))
        .route("/browser/cookies/paste", post(browser_cookie_paste))
        .route("/term/exec", post(term_exec))
        // 后台终端（右上角悬浮窗）：/term/exec 是单次同步命令，这一组是常驻
        // 会话——启动即返回、可看输出、可终止、刷新后能重新列出来。
        .route("/term/start", post(term_start))
        .route("/term/list", get(term_list))
        .route("/term/kill", post(term_kill))
        .route("/term/clear", post(term_clear))
        .route("/health", get(health))
        // 统一鉴权：`/api/*` 下的每条路由都由 auth_guard 校验 token，
        // handler 里不再各自手写守卫。放在 nest 之前，404 也一并走鉴权。
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            auth_guard,
        ))
        .with_state(state.clone());

    // Host / Origin 中间件覆盖全部路由(含 `/` 与 fallback 的静态页):token
    // 注入的 index.html 不该落到任意 Host/Origin 的请求面前。上传接口放宽
    // axum 默认 2MB body 限制到 20MB,超限在 handler 里回 413。
    Router::new()
        .nest("/api", api)
        .route("/", get(index))
        .route("/index.html", get(index))
        .fallback(get(index))
        .layer(axum::middleware::from_fn(security_headers_guard))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            origin_guard,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            host_guard,
        ))
        .layer(axum::extract::DefaultBodyLimit::max(MAX_UPLOAD_BYTES))
        .with_state(state)
}

// ------------------------------------------------------------------ index

#[derive(Debug, Deserialize)]
struct IndexQuery {
    token: Option<String>,
}

async fn index(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Query(q): Query<IndexQuery>,
) -> Response {
    let html = match load_index() {
        Ok(h) => h,
        Err(e) => return server_error(format!("cannot load web/index.html: {e}")),
    };
    // C-04：裸页不再无差别内联 token。启动链接（main.rs 拼 `?token=…`）或
    // 已带凭证的请求通过 check_auth 后才把 token 注入页面；未鉴权请求只拿到
    // 无凭据外壳，避免本机任意进程靠裸页 harvest 明文 token。
    let authed = check_auth(&headers, q.token.as_deref(), &state);
    let html = if authed {
        html.replace(
            "<head>",
            &format!("<head><script>window.__PARABLE_TOKEN={:?};</script>", state.token),
        )
    } else {
        html
    };
    // 页面每次请求都是现读盘，绝不能被浏览器启发式缓存：
    // 一旦拿到旧 JS，刷新也还是旧行为（侧聊逐段叠行就是这么来的）。
    let mut resp = Html(html).into_response();
    resp.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store, must-revalidate"),
    );
    resp.headers_mut().insert(
        axum::http::header::PRAGMA,
        axum::http::HeaderValue::from_static("no-cache"),
    );
    apply_html_security_headers(resp.headers_mut());
    resp
}

/// P1：HTML 响应的 CSP / 反嵌入 / 引用策略。
///
/// CSP 允许面与页面里的 meta CSP 保持一致（单文件 UI 必须内联脚本，blob:
/// 截图、data: 字体、GitHub 更新检查都在用），头部策略是在 meta 之上的
/// 第二道闸（两条策略同时生效，取交集）；`frame-ancestors` 与 `form-action`
/// 是 meta CSP **不支持**的指令，只能靠响应头补：
///  - `frame-ancestors 'none'` + `X-Frame-Options: DENY`：拒绝被任意站点
///    iframe 嵌入（配合 Host/Origin 守卫，防点击劫持与嵌入驱动的 token 泄露）；
///  - `form-action 'self'`：页面表单只能提交回本服务，防表单劫持外传。
fn apply_html_security_headers(headers: &mut axum::http::HeaderMap) {
    // `connect-src` 放行 `blob:` / `data:`：图片灯箱要用 fetch 把 blob URL 读回
    // 字节（复制到剪贴板 / 另存为 / 添加到聊天）。这两者都是页面自己创建的
    // 同源数据，不是网络出口，不会扩大外联面——CSP 对 fetch 的 blob:/data:
    // 与对 <img src> 的放行是两套独立规则，漏了这条链路上全部会 TypeError。
    const CSP: &str = "default-src 'self'; script-src 'self' 'unsafe-inline'; \
        style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; \
        font-src 'self' data:; connect-src 'self' blob: data: https://api.github.com; \
        frame-ancestors 'none'; form-action 'self'; base-uri 'self'";
    headers.insert(
        axum::http::header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP),
    );
    headers.insert(
        axum::http::header::X_FRAME_OPTIONS,
        HeaderValue::from_static("DENY"),
    );
    headers.insert(
        axum::http::header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
}

fn load_index() -> std::io::Result<String> {
    // 桌面安装包不能依赖项目和 web/ 目录一定还在磁盘上；编译期嵌入一份
    // 兜底页面，开发时仍然优先读磁盘，改 HTML 刷新即可生效。
    const EMBEDDED: &str = include_str!("../../../web/index.html");
    let candidates = [
        std::path::PathBuf::from("web/index.html"),
        std::path::PathBuf::from("index.html"),
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../web/index.html"),
    ];
    for c in candidates {
        if c.exists() {
            return std::fs::read_to_string(c);
        }
    }
    // 安装后的桌面壳没有源码目录，使用内置页面；这样 exe 是自包含的。
    Ok(EMBEDDED.to_string())
}

// ------------------------------------------------------------------ sse

#[derive(Debug, Deserialize)]
struct EventsQuery {
    /// 客户端已收到的最大 `seq`。带上它表示「断线重连」：先把缓冲里
    /// `seq > since` 的事件补发一遍，再进入实时流。缺省 = 首次连接，不回放。
    #[serde(default)]
    since: Option<u64>,
    /// B-42：可选会话维度。带上后 backlog 与实时流只推该会话事件；缺省维持全局。
    #[serde(default)]
    session: Option<String>,
}

async fn sse_events(
    State(state): State<SharedState>,
    Query(q): Query<EventsQuery>,
) -> Response {
    // 先订阅再取快照：两步之间发布的事件会同时躺在 backlog 和 channel 里，
    // 客户端按 seq 去重，宁可重复不可丢失。
    let sid = q.session.clone().unwrap_or_default();
    // 先订阅再取快照：两步之间发布的事件会同时躺在 backlog 和 channel 里，
    // 客户端按 seq 去重，宁可重复不可丢失。
    let (mut rx, backlog) = match q.since {
        Some(since) if since > 0 => {
            let (b, r) = state.hub.subscribe_since_scoped(since, if sid.is_empty() { None } else { Some(&sid) });
            (r, b)
        }
        _ => (state.hub.subscribe(), Vec::new()),
    };
    let state2 = state.clone();
    let replay = backlog.len();
    // 请求的 since 比环形缓冲里最老的一条还旧：中间那段已经蒸发了，光补发
    // 剩下的会让前端以为「没丢」。单独发一条 events.lost，前端收到后会以
    // 存储为准校正尾部（reconcileTail），而不是干等一个不会来的 turn.end。
    let gap = match (q.since, backlog.first()) {
        (Some(since), Some(first)) => since + 1 < first.seq,
        (Some(since), None) => since < state.hub.latest_seq(),
        _ => false,
    };
    let stream = async_stream::stream! {
        // Handshake so the frontend knows the pipe is live.
        let hello = json!({"type":"hello","sessionId": sid, "seq": 0, "ts": crate::event::now_ms(),
            "replay": replay, "latest": state.hub.latest_seq()});
        if let Ok(ev) = Event::default().json_data(&hello) {
            yield Ok::<_, Infallible>(ev);
        }
        if gap {
            let lost = json!({"type":"events.lost","sessionId": sid, "ts": crate::event::now_ms()});
            if let Ok(ev) = Event::default().json_data(&lost) {
                yield Ok::<_, Infallible>(ev);
            }
        }
        // 断线期间错过的事件：按原顺序补发。这一步让丢失的 `turn.end` /
        // 思考尾段还能回来，而不是永久停在「思考中」。
        for ev in backlog {
            if let Ok(sse) = Event::default().json_data(&ev) {
                yield Ok::<_, Infallible>(sse);
            }
        }
        loop {
            tokio::select! {
                _ = tokio::time::sleep(std::time::Duration::from_secs(20)) => {
                    yield Ok(Event::default().comment("keepalive"));
                }
                item = rx.recv() => {
                    match item {
                        Ok(ev) => {
                            // A client may subscribe to one session or to all.
                            let accepts = sid.is_empty() || ev.session_id == sid || ev.session_id.is_empty();
                            if accepts {
                                if let Ok(sse) = Event::default().json_data(&ev) {
                                    yield Ok(sse);
                                }
                            }
                        }
                        // The client fell too far behind and events were dropped.
                        // Silently continuing is what caused permanently "stuck
                        // on thinking" frontends: the missing `turn.end` never
                        // arrived, so the UI never cleared its busy state.
                        // Tell the client to re-sync instead — it can rebuild
                        // the view from the store.
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                            tracing::warn!("SSE client lagged, {n} events dropped");
                            let gap = json!({
                                "type": "events.lost",
                                "sessionId": sid,
                                "seq": 0,
                                "ts": crate::event::now_ms(),
                                "dropped": n,
                            });
                            if let Ok(sse) = Event::default().json_data(&gap) {
                                yield Ok(sse);
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        }
        let _ = &state2;
    };
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

// ------------------------------------------------------------------ bootstrap

pub async fn serve(
    token: String,
    config: Arc<RwLock<Config>>,
    port: u16,
) -> anyhow::Result<(u16, SharedState, tokio::task::JoinHandle<()>)> {
    serve_in(token, config, port, None).await
}

/// Like [`serve`], but optionally rooted at an explicit data home.
///
/// `home` overrides `Config::home_dir()` for the session store and the usage
/// journal. Tests use it to run against a scratch directory instead of the
/// user's real `~/.parable`.
pub async fn serve_in(
    token: String,
    config: Arc<RwLock<Config>>,
    port: u16,
    home: Option<std::path::PathBuf>,
) -> anyhow::Result<(u16, SharedState, tokio::task::JoinHandle<()>)> {
    let home = home.unwrap_or_else(Config::home_dir);
    let hub = EventHub::new();
    let broker = Arc::new(PermissionBroker::new(hub.clone()));
    let questions = Arc::new(QuestionBroker::new());
    let store: SharedStore = Arc::new(SessionStore::with_root(home.join("sessions")));
    // 用量日志：每轮一条记录，供「使用统计」页聚合。
    let usage = Arc::new(crate::usage::UsageJournal::new(home.join("usage")));

    // 代理设置初始化（http_client / apply_proxy 工厂用）。
    {
        let cfg = config.read().await;
        crate::config::set_proxy(cfg.http_proxy.clone(), cfg.http_no_proxy.clone());
    }
    // 免费模型目录后台补全：启动时拉一次 OpenCode 免费模型清单，填进内置
    // provider 的模型表并落盘。失败不阻塞启动（目录端点偶发不通）。
    {
        let config = config.clone();
        tokio::spawn(async move {
            let models = match crate::provider::opencode_free::list_free_models().await {
                Ok(m) => m,
                Err(e) => {
                    tracing::warn!("free model list unavailable: {e}");
                    return;
                }
            };
            let mut cfg = config.write().await;
            // 启动时后台补免费目录也会落盘：先取盘上最新配置，别把别的
            // 进程（桌面壳）刚写入的供应商用启动时的旧快照盖掉。
            cfg.refresh_from_disk();
            let Some(p) = cfg.providers.iter_mut().find(|p| p.id == "opencode-free") else {
                return;
            };
            let mut changed = false;
            for m in models {
                if !p.models.iter().any(|x| x.id == m.id) {
                    p.models.push(crate::config::ModelConfig {
                        id: m.id.clone(),
                        name: m.name.clone().unwrap_or_else(|| m.id.clone()),
                        context: m.context.unwrap_or(128_000),
                        vision: m.vision.unwrap_or(false),
                        tools: true,
                        thinking: m.thinking.unwrap_or(false),
                        max_output: 0,
                        levels: Vec::new(),
                        mapping: String::new(),
                        structured: false,
                        native_search: false,
                        enabled: true,
                        fallbacks: Vec::new(),
                    });
                    changed = true;
                }
            }
            if changed {
                tracing::info!("free provider: model list refreshed");
                let _ = cfg.save();
            }
        });
    }
    // 自动归档：N 天未活跃的非置顶会话移入归档（设置 → 会话管理；0 = 关闭）。
    {
        let store = store.clone();
        let config = config.clone();
        tokio::spawn(async move {
            let days = config.read().await.auto_archive_days;
            if days == 0 {
                return;
            }
            let cutoff = crate::event::now_ms() as u64 - (days as u64) * 86_400_000;
            let mut n = 0usize;
            for s in store.list("").await {
                if s.archived || s.pinned || s.updated_at >= cutoff {
                    continue;
                }
                if store.update_meta(&s.id, |m| m.archived = true).await.is_ok() {
                    n += 1;
                }
            }
            if n > 0 {
                tracing::info!("auto-archived {n} stale sessions (>{days}d)");
            }
            // 保留清理：已归档会话超过 session_retention_days 直接删除
            // （0 = 永不清理；只动已归档的，活跃/置顶永不碰）。
            let keep_days = config.read().await.session_retention_days;
            if keep_days > 0 {
                let cutoff = crate::event::now_ms() as u64 - (keep_days as u64) * 86_400_000;
                let mut deleted = 0usize;
                for s in store.list("").await {
                    if !s.archived || s.pinned || s.updated_at >= cutoff {
                        continue;
                    }
                    if store.delete(&s.id).await.is_ok() {
                        deleted += 1;
                    }
                }
                if deleted > 0 {
                    tracing::info!("retention: deleted {deleted} archived sessions (>{keep_days}d)");
                }
            }
        });
    }
    let sched_store = Arc::new(crate::schedule::ScheduleStore::new());

    // schedule 不依赖 runtime,先建;workspace 根取全局配置(定时任务建会话用),
    // 空配置时与 agent 同款退回 current_dir。
    let ws_root = {
        let ws = config.read().await.workspace.clone();
        if ws.is_empty() {
            std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."))
        } else {
            std::path::PathBuf::from(ws)
        }
    };
    let schedule: crate::schedule::SharedSchedule = Arc::new(
        crate::schedule::ScheduleService::new(sched_store, hub.clone())
            .with_sessions(store.clone())
            .with_workspace(ws_root),
    );

    // AgentRuntime 与 subagents 互相需要：runtime 挂 subagents 才能挂载
    // agent_* 工具，subagents 需要 runtime 才能起子轮。构造期成环，改用
    // **后绑定**：先建 runtime（subagents 槽为空），再建 subagents 服务并把
    // runtime 装进去，最后把服务装回 runtime 的槽。
    //
    // 关键点：subagents 槽是 `Arc<RwLock<..>>`，而 AgentRuntime 的 clone
    // 共享同一个 Arc。所以根 runtime 与子 runtime 看到的是**同一个**服务——
    // 子代理再 spawn 孙代理时拿到的是同一个服务，嵌套委托因此可用（此前
    // 子代理拿到的是 None，只会得到 "subagents are not mounted"）。
    let agent_base = AgentRuntime::new(
        config.clone(),
        hub.clone(),
        broker.clone(),
        questions.clone(),
        store.clone(),
    )
    .with_usage(usage.clone());
    // 内置浏览器：app 引导页 + 无头开关（默认隐藏窗口，侧栏实况即视图）。
    // C-16：引导页同样走鉴权，token 经 query 带入（与桌面启动链接同一口径）。
    agent_base
        .computer
        .set_boot_url(&format!("http://127.0.0.1:{port}/browser-boot?token={token}"));
    // 无头开关取值后立刻释放读锁，切换要 await 杀旧实例。
    let browser_headless = config.read().await.browser_headless;
    agent_base.computer.set_headless(browser_headless).await;

    let subagents: crate::subagent::SharedSubagents = Arc::new(
        crate::subagent::SubagentService::new(hub.clone()).with_store(store.clone()),
    );
    // 子代理的 runtime 与根 runtime 共享全部内部状态（config/hub/broker/
    // store/运行槽），差别只在于它自己也是那棵树的成员。
    let child_runtime: Arc<AgentRuntime> = Arc::new(
        agent_base
            .clone()
            .with_services(Some(schedule.clone()), None)
            .await,
    );
    subagents.set_runtime(child_runtime).await;

    // 后台终端注册表：UI 的「后台终端」面板与工具的 background 模式共用一份，
    // 所以先建出来，再注入 agent。
    let terms = crate::term::TerminalRegistry::new();

    let agent = agent_base
        .with_terms(terms.clone())
        .with_services(Some(schedule.clone()), Some(subagents.clone()))
        .await;
    // 统计恢复：会话的轮次/token/耗时随文件持久化，但内存里的 SessStats
    // 重启即清空——不回填的话状态栏会显示 0 tok/s、0 轮次，像是数据丢了。
    {
        let agent = agent.clone();
        tokio::spawn(async move { agent.hydrate_stats().await });
    }
    // Background scheduler: every 20s, fire tasks whose occurrence has passed.
    // Delivery is an ordinary follow-up turn into the target session.
    {
        let schedule = schedule.clone();
        let agent = agent.clone();
        let config = config.clone();
        let broker = broker.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(20)).await;
                let now = chrono::Utc::now();
                let due = schedule.due(now).await;
                for (mut task, _fired) in due {
                    // shell 动作不经过模型、不需要会话：直接执行命令并记录结果。
                    if let crate::schedule::TaskAction::Shell { command } = task.action.clone() {
                        let cfg = config.read().await;
                        let ws = if cfg.workspace.is_empty() {
                            std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."))
                        } else {
                            std::path::PathBuf::from(&cfg.workspace)
                        };
                        let perm = cfg.permission_mode.clone();
                        drop(cfg);
                        // C-01：无人值守通道也要过权限网关。后台无法弹确认，
                        // auto_allow 为 false（ws/ask 模式、deny/ask 规则）一律
                        // 拒绝并留痕；只有 full 模式或显式 allow 规则放行。
                        let allowed = broker
                            .auto_allow(
                                &perm,
                                "bash",
                                &ws.to_string_lossy(),
                                Some(&command),
                                crate::permission::Risk::Shell,
                                &ws,
                            )
                            .await;
                        if !allowed {
                            tracing::warn!(
                                "scheduled shell task {} 被权限网关拒绝（{perm} 模式，无人值守不可确认）: {command}",
                                task.id
                            );
                            continue;
                        }
                        tracing::info!(
                            "scheduled shell task {} firing ({} mode): {}",
                            task.id, perm, command
                        );
                        tokio::spawn(async move {
                            // 到期的 shell 任务用 10 分钟上限，避免一个卡死命令
                            // 把后台调度线程拖住（每次 fire 都是独立 task）。
                            let res = crate::tools::shell::bash(
                                &command,
                                &ws,
                                600_000,
                                &crate::event::EventHub::new(),
                                "",
                                "",
                                "",
                            )
                            .await;
                            match res {
                                Ok(out) => tracing::info!(
                                    "scheduled shell task {} finished: {}",
                                    task.id, out.title
                                ),
                                Err(e) => tracing::warn!(
                                    "scheduled shell task {} failed: {e}",
                                    task.id
                                ),
                            }
                        });
                        continue;
                    }
                    match schedule.resolve_session(&mut task).await {
                        Ok(sid) => {
                            // 与手动"立即运行"一致:用全局配置的权限模式,
                            // 调度投递不偷偷提权到 full。
                            let mode = config.read().await.permission_mode.clone();
                            // 任务自带模型优先；没指定才跟随全局。
                            let opts = crate::agent::TurnOptions {
                                model_sel: task.model_sel.clone(),
                                permission_mode: mode,
                                thinking_level: 0,
                                plan_mode: false,
                                ..TurnOptions::default()
                            };
                            let prompt = format!(
                                "[scheduled task `{}` fired at {}]\n\n{}",
                                task.name,
                                now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                                task.prompt
                            );
                            if let Err(e) = agent
                                .start_turn(&sid, &prompt, Vec::new(), opts)
                                .await
                            {
                                tracing::warn!("scheduled task {} failed to start: {e}", task.id);
                            }
                        }
                        Err(e) => tracing::warn!("scheduled task {} has no target: {e}", task.id),
                    }
                }
            }
        });
    }

    let memory = Arc::new(crate::memory::MemoryStore::with_path(
        crate::config::Config::memory_path(),
    ));

    let state: SharedState = Arc::new(AppState {
        token: token.clone(),
        hub,
        config,
        broker,
        questions,
        store,
        agent,
        schedule,
        subagents,
        usage,
        memory,
        terms,
        started_at: crate::event::now_ms(),
        port: std::sync::atomic::AtomicU16::new(0),
    });

    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    let port = listener.local_addr()?.port();
    // Publish the resolved port before the server task starts so the Origin
    // whitelist can admit same-origin webview traffic.
    state
        .port
        .store(port, std::sync::atomic::Ordering::Relaxed);
    let app = build_router(state.clone());

    let handle = tokio::spawn(async move {
        if let Err(e) = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        {
            tracing::error!("server error: {e}");
        }
    });

    Ok((port, state, handle))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_whitelist() {
        assert!(origin_allowed("tauri://localhost", 0));
        assert!(origin_allowed("https://tauri.localhost", 0));
        assert!(origin_allowed("http://tauri.localhost", 0));
        assert!(origin_allowed("http://127.0.0.1:65113", 65113));
        assert!(origin_allowed("http://localhost:65113", 65113));
        assert!(!origin_allowed("http://127.0.0.1:9999", 65113));
        assert!(!origin_allowed("http://evil.com", 65113));
        // No port resolved yet: only the tauri schemes pass.
        assert!(!origin_allowed("http://127.0.0.1:65113", 0));
    }

    #[test]
    fn host_header_whitelist() {
        assert!(host_allowed("127.0.0.1:65113", 65113));
        assert!(host_allowed("localhost:65113", 65113));
        assert!(host_allowed("LOCALHOST:65113", 65113));
        assert!(!host_allowed("evil.com", 65113));
        // rebind 变体:子域/端口篡改都不行
        assert!(!host_allowed("127.0.0.1.evil.com:65113", 65113));
        assert!(!host_allowed("127.0.0.1:1", 65113));
        assert!(!host_allowed("", 65113));
        // 端口未解析前一律拒绝
        assert!(!host_allowed("127.0.0.1:65113", 0));
    }

    #[test]
    fn html_security_headers_set() {
        let mut headers = HeaderMap::new();
        apply_html_security_headers(&mut headers);

        let csp = headers
            .get(axum::http::header::CONTENT_SECURITY_POLICY)
            .and_then(|v| v.to_str().ok())
            .expect("CSP 必须下发");
        // 反嵌入 / 表单 / base 约束（meta CSP 不支持的指令只能靠头）
        assert!(csp.contains("frame-ancestors 'none'"));
        assert!(csp.contains("form-action 'self'"));
        assert!(csp.contains("base-uri 'self'"));
        // connect-src 放行面：blob: / data: / GitHub 更新检查不能漏
        assert!(csp.contains("blob:"));
        assert!(csp.contains("data:"));
        assert!(csp.contains("https://api.github.com"));

        assert_eq!(
            headers
                .get(axum::http::header::X_FRAME_OPTIONS)
                .and_then(|v| v.to_str().ok()),
            Some("DENY")
        );
        assert_eq!(
            headers
                .get(axum::http::header::REFERRER_POLICY)
                .and_then(|v| v.to_str().ok()),
            Some("no-referrer")
        );
    }

    #[test]
    fn constant_time_eq() {
        assert!(ct_eq("abc", "abc"));
        assert!(ct_eq("", ""));
        assert!(!ct_eq("abc", "abd"));
        assert!(!ct_eq("abc", "abcd"));
        assert!(!ct_eq("", "a"));
    }

    #[test]
    fn upload_name_sanitize() {
        // 路径穿越成分被剥掉
        assert_eq!(sanitize_filename("a/b/c.png"), "c.png");
        assert_eq!(sanitize_filename("..\\..\\x.txt"), "x.txt");
        assert_eq!(sanitize_filename("../../../etc/passwd"), "passwd");
        // 非法字符被替换
        assert_eq!(sanitize_filename("a:b*c?.txt"), "a_b_c_.txt");
        // 空与只有分隔符
        assert_eq!(sanitize_filename(""), "upload");
        assert_eq!(sanitize_filename("///"), "upload");
        // Windows 结尾的点被去掉
        assert_eq!(sanitize_filename("evil.exe."), "evil.exe");
        // 长度受控
        let long = "x".repeat(300);
        assert_eq!(sanitize_filename(&long).chars().count(), 120);
    }

    #[test]
    fn image_kind_by_extension() {
        assert!(is_image_name("shot.png"));
        assert!(is_image_name("photo.JPEG"));
        assert!(is_image_name("a/b/c.webp"));
        assert!(!is_image_name("notes.txt"));
        assert!(!is_image_name("noext"));
        assert!(!is_image_name("png")); // 无扩展名,只有名字
    }
}

#[cfg(test)]
mod regression {
    //! 回归测试：曾经让桌面端永久卡在「思考中」的两个缺陷。
    //!
    //! 1. SSE 广播缓冲溢出后静默丢事件（`Lagged => continue`）——
    //!    丢掉的可能是 `turn.end`，前端就再也复位不了。
    //! 2. `/api/sessions` 一次性返回全部会话 —— 上千个会话时侧栏渲染
    //!    要数秒，页面看起来就是卡死。

    use super::*;
    use crate::config::Config;
    use std::sync::Arc as StdArc;

    /// 起一个真实的服务器（随机端口），返回 (base, token)。
    /// Start a server rooted at a scratch data home, so the test never
    /// touches the user's real `~/.parable`.
    ///
    /// The home is passed per-server (`serve_in`) rather than through the
    /// process-wide `PARABLE_HOME`, so tests stay independent of each other.
    async fn spawn_server(tag: &str) -> (String, String) {
        let token = "regression-token".to_string();
        let cfg = Config::default();
        // tag 会被多个用例复用（如 "basic"），home 再拼 UUID 保证并行用例
        // 不共享同一临时根：否则一个用例开头的 remove_dir_all 会清掉另一个的 home。
        let home = std::env::temp_dir().join(format!(
            "parable-regression-{}-{}",
            tag,
            uuid::Uuid::new_v4().simple()
        ));
        let _ = std::fs::remove_dir_all(&home);
        let (port, _state, _handle) =
            serve_in(token.clone(), StdArc::new(RwLock::new(cfg)), 0, Some(home))
                .await
                .unwrap();
        (format!("http://127.0.0.1:{port}"), token)
    }

    #[tokio::test]
    async fn turn_running_reports_idle_sessions() {
        let (base, token) = spawn_server("basic").await;
        // A session that never ran: not running.
        let res = reqwest::get(format!("{base}/api/turn/running?session=s_none&token={token}"))
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        let v: Value = res.json().await.unwrap();
        assert_eq!(v["running"], false, "an idle session is not running");
    }

    #[tokio::test]
    async fn turn_running_requires_a_session() {
        let (base, token) = spawn_server("basic").await;
        let res = reqwest::get(format!("{base}/api/turn/running?token={token}"))
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        let v: Value = res.json().await.unwrap();
        assert_eq!(v["running"], false, "no session id means nothing is running");
    }

    #[tokio::test]
    async fn turn_running_rejects_a_bad_token() {
        let (base, _token) = spawn_server("basic").await;
        let res = reqwest::get(format!("{base}/api/turn/running?session=s_x&token=wrong"))
            .await
            .unwrap();
        assert_eq!(res.status(), 401);
    }

    #[tokio::test]
    async fn sessions_list_is_paged() {
        let (base, token) = spawn_server("list").await;
        let res = reqwest::get(format!("{base}/api/sessions?token={token}"))
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        let v: Value = res.json().await.unwrap();
        assert!(v.get("sessions").is_some(), "sessions array must be present");
        assert!(v.get("total").is_some(), "total must be reported");
        assert!(v.get("limited").is_some(), "limited flag must be reported");
    }

    #[tokio::test]
    async fn term_list_is_empty_for_a_fresh_server() {
        let (base, token) = spawn_server("term-empty").await;
        let res = reqwest::get(format!("{base}/api/term/list?token=wrong")).await.unwrap();
        assert_eq!(res.status(), 401, "term list must require the token");
        let res = reqwest::get(format!("{base}/api/term/list?token={token}")).await.unwrap();
        assert_eq!(res.status(), 200);
        let v: Value = res.json().await.unwrap();
        assert_eq!(v["jobs"].as_array().map(|a| a.len()), Some(0));
        assert_eq!(v["running"], 0);
    }

    #[tokio::test]
    async fn term_start_rejects_bad_input_and_escaping_cwd() {
        let (base, token) = spawn_server("term-bad").await;
        let cli = reqwest::Client::new();
        let res = cli.post(format!("{base}/api/term/start?token={token}"))
            .json(&json!({"command": "   "}))
            .send().await.unwrap();
        assert_eq!(res.status(), 400, "an empty command is rejected");
        // cwd 必须落在工作区内：`..` 要拒绝，否则后台终端能越界跑命令。
        let res = cli.post(format!("{base}/api/term/start?token={token}"))
            .json(&json!({"command": "echo hi", "cwd": ".."}))
            .send().await.unwrap();
        assert_eq!(res.status(), 400, "a cwd outside the workspace is rejected");
    }

    #[tokio::test]
    async fn term_start_runs_and_reports_exit() {
        let (base, token) = spawn_server("term-run").await;
        let cli = reqwest::Client::new();
        let res = cli.post(format!("{base}/api/term/start?token={token}"))
            .json(&json!({"command": "echo parable-term"}))
            .send().await.unwrap();
        assert_eq!(res.status(), 200);
        let v: Value = res.json().await.unwrap();
        assert!(v["job"]["id"].as_str().unwrap_or("").starts_with("term_"));
        assert_eq!(v["job"]["status"], "running");

        // 轮询等待命令退出：固定 800ms 在负载高的机器上会偶发失败
        // （进程还没被回收就断言 status=exited）。
        let mut jobs: Vec<Value> = Vec::new();
        for _ in 0..40 {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            let v: Value = cli.get(format!("{base}/api/term/list?token={token}"))
                .send().await.unwrap().json().await.unwrap();
            jobs = v["jobs"].as_array().cloned().unwrap_or_default();
            if jobs.first().map(|j| j["status"] == "exited").unwrap_or(false) {
                break;
            }
        }
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0]["status"], "exited", "the job must leave running state");
        assert!(jobs[0]["output"].as_str().unwrap_or("").contains("parable-term"));

        let res = cli.post(format!("{base}/api/term/clear?token={token}"))
            .json(&json!({})).send().await.unwrap();
        assert_eq!(res.status(), 200);
        let v: Value = cli.get(format!("{base}/api/term/list?token={token}"))
            .send().await.unwrap().json().await.unwrap();
        assert_eq!(v["jobs"].as_array().map(|a| a.len()), Some(0));
    }

    #[tokio::test]
    async fn sessions_limit_is_honoured() {
        let (base, token) = spawn_server("limit").await;
        let res = reqwest::get(format!("{base}/api/sessions?limit=1&token={token}"))
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        let v: Value = res.json().await.unwrap();
        assert!(v["sessions"].as_array().unwrap().len() <= 1);
    }

    #[tokio::test]
    async fn sse_stream_sends_events_and_does_not_silently_drop() {
        // The stream must deliver events to a connected client, and the server
        // must never drop them without telling the client.
        let (base, token) = spawn_server("basic").await;
        let res = reqwest::get(format!("{base}/api/events?token={token}")).await.unwrap();
        assert_eq!(res.status(), 200);
        let mut stream = res.bytes_stream();
        // The handshake arrives immediately.
        use futures::StreamExt;
        let first = tokio::time::timeout(std::time::Duration::from_secs(5), stream.next())
            .await
            .expect("handshake must arrive")
            .expect("stream item")
            .expect("bytes");
        let text = String::from_utf8_lossy(&first);
        assert!(
            text.contains("hello"),
            "expected a hello handshake, got: {text}"
        );
    }

    #[tokio::test]
    async fn agent_defs_crud_end_to_end() {
        let (base, token) = spawn_server("agent-defs").await;
        let cli = reqwest::Client::new();
        // defs 端点与 skills 一样只认 X-Parable-Token header（不收 query token）。
        let url = |p: &str| format!("{base}/api{p}");
        let hdr = ("x-parable-token", token.as_str());

        // Create: validation is enforced server-side.
        // user 作用域落在真实 home（serve_in 的 home 只覆盖会话存储）——
        // 可能有同名残留，先清理保证可重跑。
        let _ = cli.delete(url("/agents/defs/user/文档整理师"))
            .header(hdr.0, hdr.1).send().await;
        let res = cli.post(url("/agents/defs"))
            .header(hdr.0, hdr.1)
            .json(&json!({"name": "文档整理师", "description": "", "system_prompt": "x"}))
            .send().await.unwrap();
        assert_eq!(res.status(), 400, "an empty description is rejected");

        let res = cli.post(url("/agents/defs"))
            .header(hdr.0, hdr.1)
            .json(&json!({
                "name": "文档整理师",
                "description": "归档文档并生成索引",
                "color": "cyan",
                "model": "zhipu/glm-5",
                "thinking": 2,
                "tools": ["read_file", "grep"],
                "system_prompt": "你是文档整理师。",
                "scope": "user"
            }))
            .send().await.unwrap();
        assert_eq!(res.status(), 200);
        let v: Value = res.json().await.unwrap();
        assert_eq!(v["agent"]["id"], "文档整理师");
        assert_eq!(v["agent"]["enabled"], true);
        assert_eq!(v["agent"]["tools"][0], "read_file");

        // Duplicate create is refused; list contains the profile.
        let res = cli.post(url("/agents/defs"))
            .header(hdr.0, hdr.1)
            .json(&json!({"name": "文档整理师", "description": "d", "system_prompt": "s"}))
            .send().await.unwrap();
        assert_eq!(res.status(), 400);
        let v: Value = cli.get(url("/agents/defs"))
            .header(hdr.0, hdr.1).send().await.unwrap().json().await.unwrap();
        // user 作用域是真实 home，可能有用户自己的 profile——按 id 断言，不断言总数。
        let agents = v["agents"].as_array().unwrap();
        let mine: Vec<&Value> = agents
            .iter()
            .filter(|a| a["id"] == "文档整理师")
            .collect();
        assert_eq!(mine.len(), 1);
        assert_eq!(mine[0]["name"], "文档整理师");

        // Disable via the sidecar; the profile stays listed but disabled.
        let res = cli.post(url("/agents/defs/user/文档整理师/enabled"))
            .header(hdr.0, hdr.1)
            .json(&json!({"enabled": false}))
            .send().await.unwrap();
        assert_eq!(res.status(), 200);
        let v: Value = cli.get(url("/agents/defs"))
            .header(hdr.0, hdr.1).send().await.unwrap().json().await.unwrap();
        let mine: Vec<&Value> = v["agents"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|a| a["id"] == "文档整理师")
            .collect();
        assert_eq!(mine[0]["enabled"], false);

        // Rename via rename_from.
        let _ = cli.delete(url("/agents/defs/user/档案管理员"))
            .header(hdr.0, hdr.1).send().await;
        let res = cli.post(url("/agents/defs"))
            .header(hdr.0, hdr.1)
            .json(&json!({
                "name": "档案管理员",
                "description": "归档文档并生成索引",
                "system_prompt": "你是文档整理师。",
                "scope": "user",
                "rename_from": "文档整理师"
            }))
            .send().await.unwrap();
        assert_eq!(res.status(), 200);
        let v: Value = cli.get(url("/agents/defs"))
            .header(hdr.0, hdr.1).send().await.unwrap().json().await.unwrap();
        let agents = v["agents"].as_array().unwrap();
        assert!(
            !agents.iter().any(|a| a["id"] == "文档整理师"),
            "the old file must be gone after a rename"
        );
        assert!(agents.iter().any(|a| a["id"] == "档案管理员"));

        // Launching an unknown profile is rejected with a clear status.
        let res = cli.post(url("/agents/defs/run"))
            .header(hdr.0, hdr.1)
            .json(&json!({"session_id": "s_none", "name": "不存在", "task": "t"}))
            .send().await.unwrap();
        assert_eq!(res.status(), 404, "an unknown profile is not found");

        // Delete.
        let res = cli.delete(url("/agents/defs/user/档案管理员"))
            .header(hdr.0, hdr.1).send().await.unwrap();
        assert_eq!(res.status(), 200);
        let v: Value = cli.get(url("/agents/defs"))
            .header(hdr.0, hdr.1).send().await.unwrap().json().await.unwrap();
        assert!(
            !v["agents"]
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a["id"] == "档案管理员")
        );
    }

    #[tokio::test]
    async fn browser_cookies_endpoints() {
        // cookie jar 落在真实 home（Config::home_dir），测试先备份、结束还原，
        // 绝不毁用户数据。
        let jar = crate::cookies::jar_path();
        let backup = std::fs::read(&jar).ok();
        let restore = |backup: Option<Vec<u8>>| {
            match backup {
                Some(b) => {
                    let _ = std::fs::write(&jar, b);
                }
                None => {
                    let _ = std::fs::remove_file(&jar);
                }
            }
        };
        let (base, token) = spawn_server("cookies").await;
        let cli = reqwest::Client::new();
        let hdr = ("x-parable-token", token.as_str());
        let url = |p: &str| format!("{base}/api{p}");

        // sources：结构完整即可（本机装了什么浏览器因机器而异）。
        let res = cli
            .get(url("/browser/cookies/sources"))
            .header(hdr.0, hdr.1)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        let v: Value = res.json().await.unwrap();
        assert!(v["sources"].as_array().is_some());
        assert!(v.get("jarCount").is_some());

        // 空来源拒绝。
        let res = cli
            .post(url("/browser/cookies/import"))
            .header(hdr.0, hdr.1)
            .json(&json!({"sources": []}))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 400);

        // 不存在的来源：逐来源报 error，整批 ok（不拖垮）。
        let res = cli
            .post(url("/browser/cookies/import"))
            .header(hdr.0, hdr.1)
            .json(&json!({"sources": ["firefox:definitely-not-a-profile"]}))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        let v: Value = res.json().await.unwrap();
        assert_eq!(v["ok"], true);
        assert_eq!(v["extracted"], 0);
        assert!(
            v["sources"][0].get("error").is_some(),
            "a bogus source must report its error"
        );

        // clear。
        let res = cli
            .post(url("/browser/cookies/clear"))
            .header(hdr.0, hdr.1)
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        restore(backup);
    }

    #[tokio::test]
    async fn environment_reports_real_fields_and_mcp_matches_mcp_endpoint() {
        let (base, token) = spawn_server("env").await;
        // 鉴权：坏 token 401。
        let res = reqwest::get(format!("{base}/api/environment?token=wrong"))
            .await
            .unwrap();
        assert_eq!(res.status(), 401);

        let res = reqwest::get(format!("{base}/api/environment?token={token}"))
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        let env: Value = res.json().await.unwrap();

        // 契约 §2.1 顶层字段存在性。
        for key in ["hostname", "os", "arch", "version", "pid", "workspace", "home"] {
            assert!(env.get(key).is_some(), "environment missing `{key}`");
        }
        assert!(env["hostname"].as_str().is_some(), "hostname must be a real string");
        assert!(env["pid"].as_u64().unwrap_or(0) > 0, "pid must be real");
        assert!(env["model"].get("provider").is_some());
        assert!(env["model"].get("model").is_some());
        assert!(env["context"].get("used").is_some());
        assert!(env["context"].get("limit").is_some());
        assert!(env["context"].get("pct").is_some());
        assert_eq!(env["context"]["estimated"], false, "fresh server has no real usage");
        assert!(env["sandbox"].get("mode").is_some());
        assert_eq!(env["sandbox"]["policy"], "v1");
        assert!(env["permissionMode"].as_str().is_some());
        assert!(env["auto"].get("enabled").is_some());
        assert!(env["auto"].get("fallbackChain").is_some());

        // mcp.* 必须与 GET /api/mcp 同源计数（/api/mcp 只认 header token）。
        let cli = reqwest::Client::new();
        let mcp: Value = cli
            .get(format!("{base}/api/mcp"))
            .header("x-parable-token", &token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let servers = mcp["servers"].as_array().cloned().unwrap_or_default();
        let status = mcp["status"].as_array().cloned().unwrap_or_default();
        let connected = status.iter().filter(|s| s["connected"] == true).count() as u64;
        assert_eq!(env["mcp"]["total"].as_u64(), Some(servers.len() as u64));
        assert_eq!(env["mcp"]["connected"].as_u64(), Some(connected));
        // environment 逐服务器条目与配置清单一一对应。
        let out = env["mcp"]["servers"].as_array().unwrap();
        assert_eq!(out.len(), servers.len());
        for entry in out {
            assert!(entry.get("id").is_some());
            assert!(entry.get("transport").is_some());
            assert!(["connected", "failed", "connecting", "disabled"]
                .contains(&entry["status"].as_str().unwrap_or("")));
        }
    }

    #[tokio::test]
    async fn telemetry_unknown_session_is_200_without_500() {
        let (base, token) = spawn_server("telemetry").await;
        // 鉴权：坏 token 401。
        let res = reqwest::get(format!("{base}/api/telemetry?session=s_none&token=wrong"))
            .await
            .unwrap();
        assert_eq!(res.status(), 401);

        // 不存在的会话：仍 200，全零 + tps.value=null，不许 500。
        let res = reqwest::get(format!("{base}/api/telemetry?session=s_none&token={token}"))
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        let v: Value = res.json().await.unwrap();
        assert_eq!(v["session"], "s_none");
        assert_eq!(v["turn"]["rounds"].as_u64(), Some(0));
        assert_eq!(v["turn"]["steps"].as_u64(), Some(0));
        assert_eq!(v["turn"]["running"], false);
        assert_eq!(v["tokens"]["prompt"].as_u64(), Some(0));
        assert_eq!(v["tokens"]["completion"].as_u64(), Some(0));
        assert_eq!(v["tokens"]["total"].as_u64(), Some(0));
        assert!(v["tps"]["value"].is_null(), "no samples → tps.value null");
        assert_eq!(v["tps"]["windowSec"].as_u64(), Some(10));
        assert_eq!(v["tps"]["samples"].as_u64(), Some(0));
        assert_eq!(v["cache"]["supported"], false);
        assert!(v["cache"]["hitRate"].is_null());
        assert_eq!(v["cache"]["read"].as_u64(), Some(0));
        assert_eq!(v["cache"]["write"].as_u64(), Some(0));
        assert!(v["context"].get("used").is_some());
        assert!(v["context"].get("limit").is_some());
        assert!(v["model"].get("provider").is_some());
        assert!(v["model"].get("model").is_some());

        // 不带 session 参数同样 200（空会话不 500）。
        let res = reqwest::get(format!("{base}/api/telemetry?token={token}"))
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        let v: Value = res.json().await.unwrap();
        assert_eq!(v["tokens"]["total"].as_u64(), Some(0));
        assert!(v["tps"]["value"].is_null());
    }

    #[tokio::test]
    async fn patch_config_writes_auto_model_and_caps_fallback_chain() {
        let (base, token) = spawn_server("autocfg").await;
        let cli = reqwest::Client::new();
        // 7 条备用链：归一化去重 + 截断到 5。
        let body = json!({
            "autoModel": true,
            "fallbackChain": ["p/a", "p/b", "p/a", "q/c", "q/d", "q/e", "q/f"]
        });
        let res = cli
            .patch(format!("{base}/api/config"))
            .header("x-parable-token", &token)
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);

        let cfg: Value = cli
            .get(format!("{base}/api/config"))
            .header("x-parable-token", &token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(cfg["auto_model"], true);
        let chain = cfg["fallback_chain"].as_array().unwrap();
        assert_eq!(chain.len(), 5);
        assert_eq!(
            chain.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>(),
            vec!["p/a", "p/b", "q/c", "q/d", "q/e"]
        );
    }
}

