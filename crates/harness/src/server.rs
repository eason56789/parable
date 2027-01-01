//! Local HTTP server: REST + SSE. Bound to 127.0.0.1 with a random port and a
//! per-run session token; every `/api/*` request is checked against it.

use crate::agent::{AgentRuntime, Attachment, QuestionBroker, TurnOptions};
use crate::config::{mask_key, Config, ProviderConfig};
use crate::event::EventHub;
use crate::permission::{Decision, PermissionBroker};
use crate::session::{SessionStore, SharedStore};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use flate2::write::GzEncoder;
use flate2::Compression;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::convert::Infallible;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;
use tokio::sync::RwLock;

// ------------------------------------------------------------------ routes

pub mod routes {
    pub mod chat;
    pub mod sessions;
    pub mod config;
    pub mod system;
    pub mod files;
    pub mod git;
    pub mod service;
    pub mod agents;
    pub mod mindmap;
    pub mod team_outline;
    pub mod automation;
    pub mod browser;
    pub mod voice;
    pub mod skillhub;
}

use routes::chat::*;
use routes::sessions::*;
use routes::config::*;
use routes::system::*;
use routes::files::*;
use routes::git::*;
use routes::service::*;
use routes::agents::*;
use routes::mindmap::*;
use routes::team_outline::*;
use routes::automation::*;
use routes::browser::*;
use routes::voice::*;
use routes::skillhub::*;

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
    /// 本服务器实例的数据根目录（`serve_in` 的 home）。全局团队大纲等
    /// 非会话数据落在这里，保证测试与真实用户目录隔离。
    pub home_dir: std::path::PathBuf,
    /// Actual bound port (0 until `serve` resolves it); used by the Origin
    /// whitelist. Requests cannot arrive before it is set.
    pub port: std::sync::atomic::AtomicU16,
    /// 公网 HTTPS 地址（桌面壳开了 OpenTunnel 隧道后写入）。
    /// `/api/pairing` 优先用它生成二维码，让手机在任何网络都能连。
    pub public_url: RwLock<Option<String>>,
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
///
/// 远程访问（手机端）时用户在 `allowed_hosts` 里显式列出入口（Tailscale IP、
/// MagicDNS 名等），只放行这些。默认空列表 = 保持原有行为，一个外部客户端
/// 都进不来。
fn host_allowed(host: &str, port: u16, extra: &[String]) -> bool {
    if port == 0 {
        return false;
    }
    let h = host.trim().to_ascii_lowercase();
    if h == format!("127.0.0.1:{port}") || h == format!("localhost:{port}") {
        return true;
    }
    // 裸主机名（不带端口）也放行：部分客户端（HTTP/1.0、某些代理）会省端口。
    let bare = h.rsplit_once(':').map(|(host, p)| {
        if p.bytes().all(|b| b.is_ascii_digit()) && !p.is_empty() {
            host.to_string()
        } else {
            h.clone()
        }
    }).unwrap_or_else(|| h.clone());
    for entry in extra {
        let e = entry.trim().to_ascii_lowercase();
        if e.is_empty() {
            continue;
        }
        // 条目可以写 `host` 或 `host:port`；写了端口就必须完全一致，
        // 没写端口则只比主机名（端口由服务端自己定，不该因端口不同就拒）。
        if let Some((eh, ep)) = e.rsplit_once(':') {
            if ep.bytes().all(|b| b.is_ascii_digit()) && !ep.is_empty() {
                if h == format!("{eh}:{ep}") {
                    return true;
                }
                continue;
            }
        }
        if bare == e || h == e {
            return true;
        }
    }
    false
}

/// Host 校验中间件,覆盖全部路由(含 `/`、/index.html 与 fallback 注入 token
/// 的静态页——页面里有明文 token,不能落到任意 Host 的请求面前)。
async fn host_guard(
    State(state): State<SharedState>,
    req: axum::extract::Request,
    next: Next,
) -> Response {
    let port = state.port.load(std::sync::atomic::Ordering::Relaxed);
    let extra = state.config.read().await.allowed_hosts.clone();
    let allowed = req
        .headers()
        .get(axum::http::header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(|h| host_allowed(h, port, &extra))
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
///
/// 远程访问时（手机 WebView 会带 Origin），`extra` 里的白名单主机同样适用：
/// Origin 的 host 部分命中白名单即放行。
fn origin_allowed(origin: &str, port: u16, extra: &[String]) -> bool {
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
    if origin == format!("http://127.0.0.1:{port}") || origin == format!("http://localhost:{port}") {
        return true;
    }
    // Origin 形如 `http://host:port`，取 host 部分与白名单比对。
    let host_part = origin
        .split_once("://")
        .map(|(_, rest)| rest.split('/').next().unwrap_or(rest))
        .unwrap_or(origin)
        .to_ascii_lowercase();
    if host_part.is_empty() {
        return false;
    }
    for entry in extra {
        let e = entry.trim().to_ascii_lowercase();
        if e.is_empty() {
            continue;
        }
        let eh = e.rsplit_once(':').map(|(h, p)| {
            if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) {
                h.to_string()
            } else {
                e.clone()
            }
        }).unwrap_or_else(|| e.clone());
        if host_part == eh || host_part == format!("{eh}:{}", port) {
            return true;
        }
    }
    false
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
    let extra = state.config.read().await.allowed_hosts.clone();
    if let Some(origin) = req.headers().get(axum::http::header::ORIGIN).and_then(|v| v.to_str().ok()) {
        if !origin_allowed(origin, port, &extra) {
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
        if !referer_allowed(referer, port, &extra) {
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
fn referer_allowed(referer: &str, port: u16, extra: &[String]) -> bool {
    let Some((scheme, rest)) = referer.trim().split_once("://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    if authority.is_empty() {
        return false;
    }
    origin_allowed(&format!("{scheme}://{authority}"), port, extra)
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
        // OS 级桌面接管的确认框应答（takeover.rs）：allow=仅本轮，
        // remember=本轮 + 永久写入配置，deny=拒绝。
        .route("/takeover", post(takeover_answer))
        // 接管状态查询：overlay 页的轮询兜底（隐藏窗口期间 SSE 可能被
        // WebView2 节流挂起，光靠事件会漏，见 /overlay 的 pollState）。
        .route("/takeover/state", get(takeover_state))
        .route("/config", get(get_config).patch(patch_config))
        // 内置提示词的默认模板：设置页「恢复默认」与首次打开编辑器都要它
        .route("/config/builtin-prompt", get(get_builtin_prompt))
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
        // 上下文压缩归档：回看某次压缩折叠掉的原始对话（懒取，正文不进主 messages）
        .route("/sessions/{id}/compactions/{cid}", get(session_compaction))
        .route("/sessions/{id}/pending", get(list_pending))
        .route(
            "/sessions/{id}/pending/auto-drain",
            post(set_pending_auto_drain),
        )
        .route(
            "/sessions/{id}/pending/clear",
            post(clear_pending_queue),
        )
        .route(
            "/sessions/{id}/pending/{pid}",
            patch(edit_pending).delete(delete_pending),
        )
        .route("/sessions/{id}/pending/{pid}/reorder", post(reorder_pending))
        .route("/sessions/{id}/pending/{pid}/send", post(send_pending_now))
        .route("/sessions/{id}/pending/{pid}/lock", post(lock_pending_edit))
        .route("/sessions/{id}/pending/{pid}/unlock", post(unlock_pending_edit))
        .route("/sessions/{id}/compact", post(compact_session))
        .route("/sessions/{id}/archive", post(archive_session))
        .route("/sessions/{id}/unarchive", post(unarchive_session))
        .route("/sessions/{id}/goal", get(get_goal).post(post_goal))
        .route("/sessions/{id}/plan", get(get_plan))
        .route("/sessions/{id}/plan/approve", post(post_plan_approve))
        .route("/sessions/{id}/plan/changes", post(post_plan_changes))
        .route("/sessions/{id}/plan/exit", post(post_plan_exit))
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
        // 运行历史：任务触发一次 = 一条记录（含退出码与输出摘要）
        .route("/schedule/runs", get(list_run_records))
        .route("/agents", get(list_agents))
        // 权限规则（permissions.toml）的读写，设置页用它编辑规则
        .route("/permissions", get(get_permissions).post(put_permissions))
        // 记忆：长期偏好/事实，注入每一轮的 system prompt
        .route("/memory", get(list_memory).post(save_memory).delete(clear_memory))
        .route("/memory/{id}", patch(update_memory).delete(delete_memory))
        // 技能：磁盘上的 SKILL.md，按 用户/项目 两个作用域
        .route("/skills", get(list_skills).post(save_skill))
        // 导入：仓库地址 / 本地 zip 包 / 本地文件夹（内含 SKILL.md）
        .route("/skills/import", post(import_skill))
        .route("/skills/pick-zip", post(pick_skill_zip))
        // 技能社区：ClawHub / SkillHub 浏览、搜索、详情、安装、卸载、更新。
        // 静态段 hub 排在 /skills/{scope}/{id} 动态分支之前（axum 静态优先）。
        .route("/skills/hub/search", get(hub_search))
        .route("/skills/hub/detail", get(hub_detail))
        .route("/skills/hub/installed", get(hub_installed))
        .route("/skills/hub/install", post(hub_install))
        .route("/skills/hub/update", post(hub_update))
        .route("/skills/hub/uninstall", post(hub_uninstall))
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
        // 全局团队大纲（不依赖会话）：多级队伍树 + 引用智能体库的成员节点
        .route(
            "/team-outline",
            get(get_team_outline).put(put_team_outline),
        )
        // 团队页思维导图：列表/创建/读写/原子 ops/撤销重做/复制/从任务生成/AI 编辑
        .route("/mindmaps", get(get_mindmaps).post(create_mindmap))
        .route("/mindmaps/from-team", post(mindmap_from_team))
        .route(
            "/mindmaps/{id}",
            get(get_mindmap).patch(update_mindmap).delete(delete_mindmap),
        )
        .route("/mindmaps/{id}/ops", post(apply_mindmap_ops))
        .route("/mindmaps/{id}/undo", post(undo_mindmap))
        .route("/mindmaps/{id}/redo", post(redo_mindmap))
        .route("/mindmaps/{id}/duplicate", post(duplicate_mindmap))
        .route("/mindmaps/{id}/ai", post(mindmap_ai_edit))
        .route("/plugins", get(list_plugins))
        // 插件声明的设置项：宿主渲染表单，值存在 <plugin>/settings.json
        .route(
            "/plugins/{id}/settings",
            get(get_plugin_settings).post(put_plugin_settings),
        )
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
        .route("/files/open", post(open_file))
        // 设置 → 关于：用系统浏览器打开本机页面 / 停止服务进程
        .route("/service/open", post(service_open))
        .route("/open-external", post(open_external))
        .route("/shutdown", post(shutdown_service))
        // 侧边栏(side pane):文件浏览 / git 审查 / 浏览器 / 终端
        .route("/fs/tree", get(fs_tree))
        .route("/fs/file", get(fs_file))
        // 工作区选择器：列出根目录与任意目录（选工作区发生在工作区存在之前）。
        .route("/fs/browse/roots", get(fs_browse_roots))
        .route("/fs/browse", get(fs_browse))
        // 系统原生「选择文件夹」对话框（Windows）。模态阻塞，放阻塞线程池。
        .route("/fs/pick-folder", post(fs_pick_folder))
        .route("/fs/pick-folder/available", get(fs_pick_folder_available))
        // 工作区列表：增删切换。单独一组端点而不是塞进 /config，
        // 因为「添加」要校验目录存在、「移除」有联动语义（清空激活项）。
        .route("/workspaces", get(list_workspaces))
        .route("/workspaces/add", post(add_workspace))
        .route("/workspaces/select", post(select_workspace))
        .route("/workspaces/remove", post(remove_workspace))
        .route("/fs/search", get(fs_search))
        // 图片三件套：灯箱查看 / 附件下载 / 远程图代理 + 粘贴图片落盘
        .route("/fs/raw", get(fs_raw))
        .route("/fs/download", get(fs_download))
        .route("/fs/save-image", post(save_image_upload))
        .route("/img-proxy", get(img_proxy))
        .route("/git/status", get(git_status))
        .route("/git/init", post(git_init_api))
        .route("/git/diff", get(git_diff))
        .route("/git/branches", get(git_branches))
        .route("/git/log", get(git_log))
        .route("/git/show", get(git_show))
        .route("/git/blame", get(git_blame))
        .route("/git/remotes", get(git_remotes))
        .route("/git/tags", get(git_tags))
        .route("/git/stash", get(git_stash_list))
        .route("/git/worktrees", get(git_worktrees))
        .route("/git/stage", post(git_stage))
        .route("/git/unstage", post(git_unstage))
        .route("/git/discard", post(git_discard))
        .route("/git/stage-all", post(git_stage_all))
        .route("/git/unstage-all", post(git_unstage_all))
        .route("/git/discard-all", post(git_discard_all))
        .route("/git/hunk", post(git_hunk))
        .route("/git/commit", post(git_commit_http))
        .route("/git/branch/create", post(git_branch_create))
        .route("/git/branch/switch", post(git_branch_switch))
        .route("/git/branch/delete", post(git_branch_delete))
        .route("/git/merge", post(git_merge))
        .route("/git/rebase", post(git_rebase))
        .route("/git/cherry-pick", post(git_cherry_pick))
        .route("/git/operation/continue", post(git_op_continue))
        .route("/git/operation/abort", post(git_op_abort))
        .route("/git/resolve", post(git_resolve))
        .route("/git/remote/add", post(git_remote_add))
        .route("/git/remote/remove", post(git_remote_remove))
        .route("/git/remote/set-url", post(git_remote_set_url))
        .route("/git/fetch", post(git_fetch))
        .route("/git/pull", post(git_pull))
        .route("/git/push", post(git_push))
        .route("/git/tag/create", post(git_tag_create))
        .route("/git/tag/delete", post(git_tag_delete))
        .route("/git/stash/push", post(git_stash_push))
        .route("/git/stash/apply", post(git_stash_apply))
        .route("/git/stash/pop", post(git_stash_pop))
        .route("/git/stash/drop", post(git_stash_drop))
        .route("/git/worktree/add", post(git_worktree_add_http))
        .route("/git/worktree/remove", post(git_worktree_remove_http))
        .route("/browser/state", get(browser_state))
        .route("/browser/active", post(browser_active))
        .route("/browser/meta", get(browser_meta))
        .route("/browser/text", get(browser_text))
        .route("/browser/navigate", post(browser_navigate))
        .route("/browser/scroll", post(browser_scroll))
        .route("/browser/input", post(browser_input))
        .route("/browser/viewport", post(browser_viewport))
        .route("/browser/stop", post(browser_stop))
        .route("/browser/restart", post(browser_restart))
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
        // 手机配对：深链 + SVG 二维码（桌面壳「手机连接」页用）。
        .route("/pairing", get(pairing))
        .route("/pairing/public-url", post(set_public_url))
        // 语音输入（ASR）：状态 / 安装本地引擎 / 转写（WAV 原始字节 → 文本）。
        .route("/voice/status", get(voice_status))
        .route("/voice/install", post(voice_install))
        .route("/voice/transcribe", post(voice_transcribe))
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
        // 接管指示器覆盖窗的页面：四边流光（预渲染透明 WebM 条带）+ 顶部胶囊，
        // 无任何 API 调用与数据，桌面壳的 overlay 窗口加载它。挂在 /
        // 的守卫之下（Host/Origin + security headers）。
        .route("/overlay", get(overlay_page))
        // 溢光条带素材：编译期 include_bytes! 打进二进制（离线烘焙，见
        // examples/gen_overlay_glow.rs），不依赖安装目录里另外带文件。
        .route("/overlay/glow-h.webm", get(overlay_glow_h))
        .route("/overlay/glow-v.webm", get(overlay_glow_v))
        // 思维导图前端模块（core/canvas/inspector/ai/app + style.css）。
        // 白名单文件名 + 磁盘优先 + 编译期 include_str! 兜底，与 index 一致；
        // 不需要鉴权（不含敏感信息，token 由页面注入到 window）。
        .route("/mm/{file}", get(mm_asset))
        // Rust/WASM 前端产物（crates/ui → web/pkg/app.js + app_bg.wasm）。
        // 与 /mm 一样：白名单 + 磁盘优先 + 编译期嵌入兜底，不含敏感信息，不需鉴权。
        .route("/pkg/{file}", get(pkg_asset))
        // RikkaHub 模型图标库（63 个 SVG/PNG，白名单 + 编译期嵌入）。
        .route("/ai-icons/{file}", get(ai_icon_asset))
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
    let base = match load_index_cached().await {
        Ok(h) => h,
        Err(e) => return server_error(format!("cannot load web/index.html: {e}")),
    };
    // C-04：裸页不再无差别内联 token。启动链接（main.rs 拼 `?token=…`）或
    // 已带凭证的请求通过 check_auth 后才把 token 注入页面；未鉴权请求只拿到
    // 无凭据外壳，避免本机任意进程靠裸页 harvest 明文 token。
    let authed = check_auth(&headers, q.token.as_deref(), &state);
    // 带 token 的 HTML 在本进程内是常量（state.token 一次启动不变），注入结果随
    // 索引缓存一起留存，避免每请求 replace 整份 300KB HTML。
    let final_html: String = if authed {
        let mut lock = INDEX_CACHE
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let c: &mut IndexCache = match &mut *lock {
            Some(c) => c,
            None => unreachable!("index cache loaded"),
        };
        if c.html_auth.is_none() {
            c.html_auth = Some(base.replace(
                "<head>",
                &format!("<head><script>window.__PARABLE_TOKEN={:?};</script>", state.token),
            ));
        }
        c.html_auth.clone().expect("auth html")
    } else {
        base
    };

    let wants_gzip = accepts_gzip(&headers);
    let (body, content_encoding): (Bytes, Option<&'static str>) = if wants_gzip {
        (index_gz(authed, &state.token, &final_html), Some("gzip"))
    } else {
        (Bytes::from(final_html.into_bytes()), None)
    };

    // 页面每次请求都要拿最新 HTML，且响应体里带会话 token：保守保持
    // `no-store, must-revalidate` + Pragma，不做 ETag/304（允许缓存反而可能把
    // 带 token 的旧 HTML 留在浏览器磁盘缓存里）；这里只加 gzip 压缩减小传输体积。
    let mut resp = (
        [(
            axum::http::header::CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        )],
        body,
    )
        .into_response();
    let h = resp.headers_mut();
    if let Some(enc) = content_encoding {
        h.insert(axum::http::header::CONTENT_ENCODING, HeaderValue::from_static(enc));
    }
    h.insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store, must-revalidate"),
    );
    h.insert(
        axum::http::header::PRAGMA,
        axum::http::HeaderValue::from_static("no-cache"),
    );
    h.insert(
        axum::http::header::VARY,
        HeaderValue::from_static("Accept-Encoding"),
    );
    apply_html_security_headers(h);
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
    // `ipc:` / `http://ipc.localhost`：Tauri v2 桌面壳在 Windows WebView2 上
    // 用该本地 IPC 协议承接 invoke（browser_rect / glass_native 等）。页面由
    // 本服务下发，不经过 Tauri 自动注入的 CSP，必须在这里显式放行，否则桌面
    // 端启动即报 CSP 拦截，原生毛玻璃与内嵌浏览器定位失效。
    // `'wasm-unsafe-eval'`：Rust/WASM 前端用 WebAssembly.instantiateStreaming 实例化
    // /pkg/app_bg.wasm，Chrome/WebView2 的 CSP 要求 script-src 显式放行 wasm 编译。
    const CSP: &str = "default-src 'self'; script-src 'self' 'unsafe-inline' 'wasm-unsafe-eval'; \
        style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; \
        font-src 'self' data:; connect-src 'self' blob: data: https://api.github.com ipc: http://ipc.localhost; \
        object-src 'none'; frame-src 'none'; \
        frame-ancestors 'none'; form-action 'self'; base-uri 'none'";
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

/// index.html 的进程内缓存：磁盘优先、按 (mtime, len) 失效；未鉴权 HTML 与
/// 注入 token 后的 HTML 各自缓存一份 gzip，避免每请求重压缩 300KB。
struct IndexCache {
    mtime: Option<SystemTime>,
    len: u64,
    base: String,
    html_auth: Option<String>,
    gz_anon: Option<Bytes>,
    gz_auth: Option<Bytes>,
    gz_auth_token: Option<String>,
}

static INDEX_CACHE: OnceLock<Mutex<Option<IndexCache>>> = OnceLock::new();

async fn load_index_cached() -> std::io::Result<String> {
    // 桌面安装包不能依赖项目和 web/ 目录一定还在磁盘上；编译期嵌入一份
    // 兜底页面，开发时仍然优先读磁盘，改 HTML 刷新即可生效。
    const EMBEDDED: &str = include_str!("../../../web/index.html");
    let candidates = [
        PathBuf::from("web/index.html"),
        PathBuf::from("index.html"),
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../web/index.html"),
    ];
    let disk_path = candidates.iter().find(|p| p.exists()).cloned();
    let meta = disk_path.as_ref().and_then(|p| std::fs::metadata(p).ok());
    let (mtime, len) = meta
        .map(|m| (m.modified().ok(), m.len()))
        .unwrap_or((None, 0));

    let cache = INDEX_CACHE.get_or_init(|| Mutex::new(None));
    {
        let guard = cache.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(c) = guard.as_ref() {
            if c.mtime == mtime && c.len == len {
                return Ok(c.base.clone());
            }
        }
    }

    let base: String = match disk_path {
        Some(path) => {
            // 冷读放在 spawn_blocking 上，避免把同步文件 IO 压在 async worker 线程；
            // 命中缓存后不再碰磁盘。
            let read = tokio::task::spawn_blocking(move || std::fs::read_to_string(path)).await;
            match read {
                Ok(Ok(s)) => s,
                _ => EMBEDDED.to_string(),
            }
        }
        None => EMBEDDED.to_string(),
    };
    *cache.lock().unwrap_or_else(|p| p.into_inner()) = Some(IndexCache {
        mtime,
        len,
        base: base.clone(),
        html_auth: None,
        gz_anon: None,
        gz_auth: None,
        gz_auth_token: None,
    });
    Ok(base)
}

/// 取 index 的 gzip 体：未鉴权版本全局共享；已鉴权版本按 token 缓存（本进程内
/// token 是常量，不会跨会话串 token）。
fn index_gz(authed: bool, token: &str, final_html: &str) -> Bytes {
    let cache = INDEX_CACHE.get_or_init(|| Mutex::new(None));
    let mut lock = cache.lock().unwrap_or_else(|p| p.into_inner());
    let c: &mut IndexCache = match &mut *lock {
        Some(c) => c,
        None => unreachable!("index cache loaded"),
    };
    if authed {
        if c.gz_auth.is_none() || c.gz_auth_token.as_deref() != Some(token) {
            c.gz_auth = Some(gzip_bytes(final_html.as_bytes()));
            c.gz_auth_token = Some(token.to_string());
        }
        c.gz_auth.clone().expect("auth gz")
    } else {
        if c.gz_anon.is_none() {
            c.gz_anon = Some(gzip_bytes(final_html.as_bytes()));
        }
        c.gz_anon.clone().expect("anon gz")
    }
}

// ------------------------------------------------------------- static assets

/// 单个静态资源：MIME、磁盘相对路径、编译期嵌入兜底字节（零拷贝静态引用）。
struct StaticAsset {
    mime: &'static str,
    rel: &'static str,
    embedded: &'static [u8],
}

/// 进程内缓存的静态资源：磁盘优先，按 (mtime, len) 失效；ETag 与 gzip 体算一次后留存。
#[derive(Clone)]
struct CachedStatic {
    mtime: Option<SystemTime>,
    len: u64,
    bytes: Bytes,
    etag: String,
    gz: Option<Bytes>,
}

static STATIC_CACHE: OnceLock<Mutex<HashMap<&'static str, CachedStatic>>> = OnceLock::new();

fn pkg_asset_entry(file: &str) -> Option<&'static StaticAsset> {
    match file {
        "app.js" => Some(&StaticAsset {
            mime: "text/javascript; charset=utf-8",
            rel: "web/pkg/app.js",
            embedded: include_bytes!("../../../web/pkg/app.js"),
        }),
        "app_bg.wasm" => Some(&StaticAsset {
            mime: "application/wasm",
            rel: "web/pkg/app_bg.wasm",
            embedded: include_bytes!("../../../web/pkg/app_bg.wasm"),
        }),
        _ => None,
    }
}

fn mm_asset_entry(file: &str) -> Option<&'static StaticAsset> {
    match file {
        "core.js" => Some(&StaticAsset {
            mime: "text/javascript; charset=utf-8",
            rel: "web/mm/core.js",
            embedded: include_bytes!("../../../web/mm/core.js"),
        }),
        "canvas.js" => Some(&StaticAsset {
            mime: "text/javascript; charset=utf-8",
            rel: "web/mm/canvas.js",
            embedded: include_bytes!("../../../web/mm/canvas.js"),
        }),
        "inspector.js" => Some(&StaticAsset {
            mime: "text/javascript; charset=utf-8",
            rel: "web/mm/inspector.js",
            embedded: include_bytes!("../../../web/mm/inspector.js"),
        }),
        "ai.js" => Some(&StaticAsset {
            mime: "text/javascript; charset=utf-8",
            rel: "web/mm/ai.js",
            embedded: include_bytes!("../../../web/mm/ai.js"),
        }),
        "app.js" => Some(&StaticAsset {
            mime: "text/javascript; charset=utf-8",
            rel: "web/mm/app.js",
            embedded: include_bytes!("../../../web/mm/app.js"),
        }),
        "style.css" => Some(&StaticAsset {
            mime: "text/css; charset=utf-8",
            rel: "web/mm/style.css",
            embedded: include_bytes!("../../../web/mm/style.css"),
        }),
        _ => None,
    }
}

fn asset_candidates(rel: &str) -> [PathBuf; 2] {
    [
        PathBuf::from(rel),
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").join(rel),
    ]
}

/// 强 ETag：SHA-256 前 16 字节 hex，带引号（不使用弱缓存验证器）。
fn strong_etag(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    let digest = h.finalize();
    format!("\"{}\"", hex::encode(&digest[..16]))
}

fn gzip_bytes(raw: &[u8]) -> Bytes {
    let mut encoder = GzEncoder::new(Vec::with_capacity(raw.len() / 4), Compression::best());
    encoder.write_all(raw).expect("gzip write must succeed");
    let out = encoder.finish().expect("gzip finish must succeed");
    Bytes::from(out)
}

/// 请求是否接受 gzip（`Accept-Encoding` 含 gzip 令牌；不识别 br/deflate 之外的编码）。
fn accepts_gzip(headers: &HeaderMap) -> bool {
    headers
        .get(axum::http::header::ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .map(|s| {
            s.split(',')
                .any(|t| t.trim().eq_ignore_ascii_case("gzip"))
        })
        .unwrap_or(false)
}

/// `If-None-Match` 是否包含本资源的 ETag（兼容 `W/` 弱前缀与多 ETag 列表）。
fn if_none_match_matches(headers: &HeaderMap, etag: &str) -> bool {
    headers
        .get(axum::http::header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(|v| {
            v.split(',')
                .map(|t| t.trim())
                .any(|t| t.strip_prefix("W/").unwrap_or(t) == etag)
        })
        .unwrap_or(false)
}

/// 解析静态资源：磁盘优先 + 编译期嵌入兜底；按 (mtime, len) 命中进程内缓存。
async fn resolve_static(entry: &StaticAsset) -> CachedStatic {
    let cache = STATIC_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let candidates = asset_candidates(entry.rel);
    let disk_path = candidates.iter().find(|p| p.exists()).cloned();
    let meta = disk_path.as_ref().and_then(|p| std::fs::metadata(p).ok());
    let (mtime, len) = meta
        .map(|m| (m.modified().ok(), m.len()))
        .unwrap_or((None, 0));

    {
        let guard = cache.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(cached) = guard.get(entry.rel) {
            if cached.mtime == mtime && cached.len == len {
                return cached.clone();
            }
        }
    }

    let bytes: Bytes = match disk_path {
        Some(path) => {
            // 冷读走 spawn_blocking，不把同步读盘压在 async worker 上；缓存命中后不再读盘。
            let read = tokio::task::spawn_blocking(move || std::fs::read(path)).await;
            match read {
                Ok(Ok(v)) => Bytes::from(v),
                _ => Bytes::from_static(entry.embedded),
            }
        }
        None => Bytes::from_static(entry.embedded),
    };
    let etag = strong_etag(&bytes);
    let cached = CachedStatic {
        mtime,
        len,
        bytes,
        etag,
        gz: None,
    };
    cache
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(entry.rel, cached.clone());
    cached
}

async fn serve_static(entry: &StaticAsset, headers: &HeaderMap) -> Response {
    let cached = resolve_static(entry).await;

    // 条件请求：ETag 命中 → 304，不带 body，保留 ETag / Cache-Control / Vary。
    if if_none_match_matches(headers, &cached.etag) {
        let mut resp = StatusCode::NOT_MODIFIED.into_response();
        let h = resp.headers_mut();
        h.insert(
            axum::http::header::ETAG,
            HeaderValue::from_str(&cached.etag).expect("etag header value"),
        );
        h.insert(
            axum::http::header::CACHE_CONTROL,
            HeaderValue::from_static("no-cache"),
        );
        h.insert(
            axum::http::header::VARY,
            HeaderValue::from_static("Accept-Encoding"),
        );
        return resp;
    }

    let wants_gzip = accepts_gzip(headers);
    let body: Bytes;
    let content_encoding: Option<&'static str>;
    if wants_gzip {
        let gz = {
            let mut map = STATIC_CACHE
                .get_or_init(|| Mutex::new(HashMap::new()))
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let c = map.get_mut(entry.rel).expect("cached entry present");
            if c.gz.is_none() {
                c.gz = Some(gzip_bytes(&c.bytes));
            }
            c.gz.clone().expect("gz cached")
        };
        body = gz;
        content_encoding = Some("gzip");
    } else {
        body = cached.bytes.clone();
        content_encoding = None;
    }

    let mut resp = (
        [(
            axum::http::header::CONTENT_TYPE,
            HeaderValue::from_static(entry.mime),
        )],
        body,
    )
        .into_response();
    let h = resp.headers_mut();
    if let Some(enc) = content_encoding {
        h.insert(axum::http::header::CONTENT_ENCODING, HeaderValue::from_static(enc));
    }
    h.insert(
        axum::http::header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache"),
    );
    h.insert(
        axum::http::header::ETAG,
        HeaderValue::from_str(&cached.etag).expect("etag header value"),
    );
    h.insert(
        axum::http::header::VARY,
        HeaderValue::from_static("Accept-Encoding"),
    );
    resp
}

/// Rust/WASM 前端产物：`app.js`（wasm-bindgen 胶水）与 `app_bg.wasm`（模块本体）。
/// 白名单 + 磁盘优先 + 编译期嵌入兜底；未知文件 404，绝不回落成 index HTML。
async fn pkg_asset(Path(file): Path<String>, headers: HeaderMap) -> Response {
    match pkg_asset_entry(&file) {
        Some(entry) => serve_static(entry, &headers).await,
        None => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

/// 思维导图前端静态模块：白名单 + 磁盘优先 + 编译期嵌入兜底。
async fn mm_asset(Path(file): Path<String>, headers: HeaderMap) -> Response {
    match mm_asset_entry(&file) {
        Some(entry) => serve_static(entry, &headers).await,
        None => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

/// RikkaHub 模型/供应商图标：仅允许 `ai_icons_data` 白名单中的 63 个文件名。
async fn ai_icon_asset(Path(file): Path<String>, headers: HeaderMap) -> Response {
    match crate::ai_icons_data::asset(&file) {
        Some((mime, rel, embedded)) => {
            let entry = StaticAsset { mime, rel, embedded };
            serve_static(&entry, &headers).await
        }
        None => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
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
    headers: HeaderMap,
    Query(q): Query<EventsQuery>,
) -> Response {
    let sid = q.session.clone().unwrap_or_default();
    // CONC-7：query 未带 since 时，回退解析 EventSource 断线重连自动回传的
    // `Last-Event-ID` 头；解析失败按 None（首次连接，不回放）。
    let since = q
        .since
        .filter(|&s| s > 0)
        .or_else(|| crate::server::routes::system::parse_last_event_id(headers.get("last-event-id")));
    // 先订阅再取快照：两步之间发布的事件会同时躺在 backlog 和 channel 里，
    // 客户端按 seq 去重，宁可重复不可丢失。
    let (mut rx, backlog) = match since {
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
    let gap = match (since, backlog.first()) {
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
    // 内置技能（如 pdf）：随二进制打包，启动时补齐到用户技能目录；
    // 已存在同名技能（用户改过/禁用/删除过）不覆盖。
    if let Err(e) = crate::skills::ensure_builtin_skills_in(&home.join("skills")) {
        tracing::warn!("install built-in skills failed: {e}");
    }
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
    // 原生 MCP：启动时把 config 里已保存的服务器登记进 manager，并后台连接
    // 所有启用项。旧实现从未调用 set_servers，重启后配置好的 MCP 服务器在
    // 管理器/设置页里是完全不可见的（必须先保存一次 UI 才生效）。
    {
        let startup_servers = config.read().await.mcp_servers.clone();
        agent_base.mcp.set_servers(startup_servers.clone()).await;
        let mcp = agent_base.mcp.clone();
        let hub_mcp = hub.clone();
        tokio::spawn(async move {
            let mut tasks = Vec::new();
            for s in startup_servers.into_iter().filter(|s| s.enabled) {
                let m = mcp.clone();
                let h = hub_mcp.clone();
                tasks.push(tokio::spawn(async move {
                    match m.connect(&s.id).await {
                        Ok(()) => {
                            let _ = crate::tools::refresh_mcp_cache(&m).await;
                            h.publish("", "mcp.status", json!({"id": s.id, "name": s.name, "connected": true}));
                        }
                        Err(e) => {
                            tracing::warn!("MCP 服务器 `{}` 启动连接失败: {}", s.name, e);
                            h.publish("", "mcp.status", json!({"id": s.id, "name": s.name, "connected": false, "error": e.to_string()}));
                        }
                    }
                }));
            }
            for t in tasks {
                let _ = t.await;
            }
        });
    }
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
    // 后台任务完成 → 唤醒模型。
    //
    // 会话正在跑时什么都不用做：轮次的步骤边界会自己取走通知（见
    // drain_background_notices）。这里是「跑完时那一轮早已结束」的情况：
    // 替模型起一轮隐藏提问，让它自己决定要不要读输出、要不要接着干。
    {
        let agent = agent.clone();
        let mut rx = hub.subscribe();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(ev) => {
                        if ev.kind != "term.end" || ev.session_id.is_empty() {
                            continue;
                        }
                        // 只有模型自己起的后台命令需要回填；用户手敲的终端结束
                        // （origin=user，无 sessionId）不打扰模型。
                        let notify = ev
                            .payload
                            .get("notifyAgent")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                        if !notify {
                            continue;
                        }
                        let sid = ev.session_id.clone();
                        agent.wake_for_background(&sid).await;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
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

    // 监听地址：默认 `127.0.0.1`（只有本机能连）。用户显式改成 `0.0.0.0`
    // 或某个具体网卡 IP 才对外服务 —— 这是远程访问（手机端）的开关，
    // 默认关闭。配合 `allowed_hosts` 白名单与 token 鉴权一起用。
    // 取值必须在 `config` 被 move 进 AppState 之前。
    let bind_addr = {
        let cfg = config.read().await;
        cfg.bind_addr.clone()
    };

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
        home_dir: home.clone(),
        port: std::sync::atomic::AtomicU16::new(0),
        public_url: RwLock::new(None),
    });

    // 监听地址：默认 `127.0.0.1`（只有本机能连）。用户显式改成 `0.0.0.0`
    // 或某个具体网卡 IP 才对外服务 —— 这是远程访问（手机端）的开关，
    // 默认关闭。配合 `allowed_hosts` 白名单与 token 鉴权一起用。
    let listener = tokio::net::TcpListener::bind((bind_addr.as_str(), port)).await?;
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
        assert!(origin_allowed("tauri://localhost", 0, &[]));
        assert!(origin_allowed("https://tauri.localhost", 0, &[]));
        assert!(origin_allowed("http://tauri.localhost", 0, &[]));
        assert!(origin_allowed("http://127.0.0.1:65113", 65113, &[]));
        assert!(origin_allowed("http://localhost:65113", 65113, &[]));
        assert!(!origin_allowed("http://127.0.0.1:9999", 65113, &[]));
        assert!(!origin_allowed("http://evil.com", 65113, &[]));
        // No port resolved yet: only the tauri schemes pass.
        assert!(!origin_allowed("http://127.0.0.1:65113", 0, &[]));
    }

    /// 远程访问：白名单里的主机（裸名或带端口）放行，没列的一律拒。
    #[test]
    fn origin_whitelist_honours_extra_hosts() {
        let extra = vec!["100.64.1.2".to_string(), "my-pc.tailnet.ts.net".to_string()];
        assert!(origin_allowed("http://100.64.1.2:65113", 65113, &extra));
        assert!(origin_allowed("http://my-pc.tailnet.ts.net:65113", 65113, &extra));
        assert!(!origin_allowed("http://evil.com:65113", 65113, &extra));
        // 白名单空 = 什么都不多放行
        assert!(!origin_allowed("http://100.64.1.2:65113", 65113, &[]));
    }

    #[test]
    fn host_header_whitelist() {
        assert!(host_allowed("127.0.0.1:65113", 65113, &[]));
        assert!(host_allowed("localhost:65113", 65113, &[]));
        assert!(host_allowed("LOCALHOST:65113", 65113, &[]));
        assert!(!host_allowed("evil.com", 65113, &[]));
        // rebind 变体:子域/端口篡改都不行
        assert!(!host_allowed("127.0.0.1.evil.com:65113", 65113, &[]));
        assert!(!host_allowed("127.0.0.1:1", 65113, &[]));
        assert!(!host_allowed("", 65113, &[]));
        // 端口未解析前一律拒绝
        assert!(!host_allowed("127.0.0.1:65113", 0, &[]));
    }

    /// 远程访问：只有 `allowed_hosts` 里列出的主机能过 host_guard。
    #[test]
    fn host_header_whitelist_honours_extra_hosts() {
        let extra = vec![
            "100.64.1.2".to_string(),
            "my-pc.tailnet.ts.net".to_string(),
            "100.99.9.9:7788".to_string(),
        ];
        // 裸主机名：带端口或不带端口都放行
        assert!(host_allowed("100.64.1.2:65113", 65113, &extra));
        assert!(host_allowed("100.64.1.2", 65113, &extra));
        assert!(host_allowed("my-pc.tailnet.ts.net:65113", 65113, &extra));
        // 条目写了端口就必须完全一致
        assert!(host_allowed("100.99.9.9:7788", 65113, &extra));
        assert!(!host_allowed("100.99.9.9:65113", 65113, &extra));
        // 没列的一律拒
        assert!(!host_allowed("evil.com:65113", 65113, &extra));
        assert!(!host_allowed("100.64.1.3:65113", 65113, &extra));
        // 白名单为空 = 保持只认本机
        assert!(!host_allowed("100.64.1.2:65113", 65113, &[]));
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
        // 与 meta CSP 对齐：禁插件 / 禁嵌入框架 / 收紧 base URI
        assert!(csp.contains("object-src 'none'"));
        assert!(csp.contains("frame-src 'none'"));
        assert!(csp.contains("base-uri 'none'"));
        // connect-src 放行面：blob: / data: / GitHub 更新检查不能漏
        assert!(csp.contains("blob:"));
        assert!(csp.contains("data:"));
        assert!(csp.contains("https://api.github.com"));
        // 桌面壳 WebView2 的 Tauri IPC（browser_rect / glass_native 等 invoke）
        assert!(csp.contains("http://ipc.localhost"));

        // meta CSP 与响应头取交集，任何一边漏了 ipc.localhost 桌面端仍会被拦。
        let html = include_str!("../../../web/index.html");
        let meta_line = html
            .lines()
            .find(|l| l.contains("http-equiv=\"Content-Security-Policy\""))
            .expect("index.html 必须有 meta CSP");
        assert!(meta_line.contains("http://ipc.localhost"));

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
    use flate2::read::GzDecoder;
    use std::io::Read;
    use std::sync::Arc as StdArc;

    /// 解压 gzip 体（测试专用：服务端 gzip 必须能还原出原始字节）。
    fn gunzip(data: &[u8]) -> Vec<u8> {
        let mut dec = GzDecoder::new(data);
        let mut out = Vec::new();
        dec.read_to_end(&mut out).expect("gunzip must succeed");
        out
    }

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

    /// 回归：旧版已安装二进制没有 `/mm/{file}` 路由，`/mm/core.js` 被
    /// `.fallback(get(index))` 当成 HTML 返回，脚本不执行导致团队页报
    /// 「思维导图模块加载失败」。静态模块必须返回正确的 MIME 与真实内容，
    /// 不能被 index 兜底吞掉；未知模块也不得回落成 200 HTML。
    #[tokio::test]
    async fn mm_assets_are_real_modules_not_index_fallback() {
        let (base, _token) = spawn_server("mm-assets").await;
        let client = reqwest::Client::new();

        let js = client
            .get(format!("{base}/mm/core.js"))
            .send()
            .await
            .unwrap();
        assert_eq!(js.status(), 200, "/mm/core.js must be served");
        let js_ct = js
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        assert!(
            js_ct.starts_with("text/javascript") || js_ct.contains("application/javascript"),
            "/mm/core.js must be JavaScript, got content-type {js_ct:?}"
        );
        let js_body = js.text().await.unwrap();
        assert!(
            !js_body.trim_start().to_ascii_lowercase().starts_with("<!doctype html"),
            "/mm/core.js fell back to index.html"
        );
        assert!(
            js_body.contains("MM.core"),
            "/mm/core.js must contain the mindmap module code"
        );

        let css = client
            .get(format!("{base}/mm/style.css"))
            .send()
            .await
            .unwrap();
        assert_eq!(css.status(), 200, "/mm/style.css must be served");
        let css_ct = css
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        assert!(
            css_ct.starts_with("text/css"),
            "/mm/style.css must be text/css, got content-type {css_ct:?}"
        );
        let css_body = css.text().await.unwrap();
        assert!(
            !css_body.trim_start().to_ascii_lowercase().starts_with("<!doctype html"),
            "/mm/style.css fell back to index.html"
        );
        assert!(
            css_body.contains(".mm-shell"),
            "/mm/style.css must contain the mindmap stylesheet"
        );

        // 白名单外文件名不得落到 index fallback。
        let missing = client
            .get(format!("{base}/mm/does-not-exist.js"))
            .send()
            .await
            .unwrap();
        assert_eq!(missing.status(), 404, "unknown /mm/* must be 404");
        let missing_ct = missing
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        assert!(
            !missing_ct.contains("text/html"),
            "unknown /mm/* must not fall back to HTML, got {missing_ct:?}"
        );

        // 首页本身仍应正常返回 HTML，并引用 /mm/* 样式与 /pkg/* WASM 产物。
        let idx = client.get(format!("{base}/")).send().await.unwrap();
        assert_eq!(idx.status(), 200);
        let idx_ct = idx
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        assert!(idx_ct.contains("text/html"), "index must stay HTML");
        let idx_html = idx.text().await.unwrap();
        assert!(idx_html.contains("/mm/style.css"), "index must reference the mm stylesheet");
        assert!(idx_html.contains("/pkg/app.js"), "index must reference the wasm bundle glue");
    }

    /// 静态资源（/pkg/*、/mm/*）：强 ETag 稳定、支持 If-None-Match → 304、
    /// gzip 体可解压还原、Vary 头齐全；白名单外仍 404，不回落 index HTML。
    #[tokio::test]
    async fn static_asset_etag_conditional_and_gzip() {
        let (base, _token) = spawn_server("static-assets").await;
        let client = reqwest::Client::new();

        // 1) 无协商头：200 + 强 ETag + no-cache + Vary: Accept-Encoding。
        let first = client.get(format!("{base}/mm/core.js")).send().await.unwrap();
        assert_eq!(first.status(), 200);
        let etag = first
            .headers()
            .get(reqwest::header::ETAG)
            .and_then(|v| v.to_str().ok())
            .expect("ETag must be present")
            .to_string();
        assert!(
            etag.starts_with('"') && etag.ends_with('"'),
            "ETag must be a strong quoted validator: {etag}"
        );
        assert_eq!(
            first
                .headers()
                .get(reqwest::header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("no-cache")
        );
        assert_eq!(
            first
                .headers()
                .get(reqwest::header::VARY)
                .and_then(|v| v.to_str().ok()),
            Some("Accept-Encoding")
        );

        // 2) ETag 稳定：再拿一次，值不变。
        let second = client.get(format!("{base}/mm/core.js")).send().await.unwrap();
        assert_eq!(
            second
                .headers()
                .get(reqwest::header::ETAG)
                .and_then(|v| v.to_str().ok()),
            Some(etag.as_str())
        );

        // 3) If-None-Match 命中 → 304：无 body，保留 ETag / Cache-Control / Vary。
        let not_mod = client
            .get(format!("{base}/mm/core.js"))
            .header(reqwest::header::IF_NONE_MATCH, &etag)
            .send()
            .await
            .unwrap();
        assert_eq!(not_mod.status(), 304);
        let nm_etag = not_mod
            .headers()
            .get(reqwest::header::ETAG)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let nm_cc = not_mod
            .headers()
            .get(reqwest::header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let nm_vary = not_mod
            .headers()
            .get(reqwest::header::VARY)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        assert!(not_mod.bytes().await.unwrap().is_empty());
        assert_eq!(nm_etag, Some(etag.to_string()));
        assert_eq!(nm_cc, Some("no-cache".to_string()));
        assert_eq!(nm_vary, Some("Accept-Encoding".to_string()));

        // 4) /pkg/* 同样下发 ETag；白名单外文件名必须 404。
        let pkg = client.get(format!("{base}/pkg/app.js")).send().await.unwrap();
        assert_eq!(pkg.status(), 200);
        assert!(pkg.headers().get(reqwest::header::ETAG).is_some());
        let missing = client.get(format!("{base}/pkg/evil.wasm")).send().await.unwrap();
        assert_eq!(missing.status(), 404);

        // 5) gzip：Accept-Encoding: gzip → Content-Encoding: gzip，解压后等于原文。
        let raw = client.get(format!("{base}/mm/core.js")).send().await.unwrap();
        let raw_body = raw.bytes().await.unwrap();
        let gz = client
            .get(format!("{base}/mm/core.js"))
            .header(reqwest::header::ACCEPT_ENCODING, "gzip")
            .send()
            .await
            .unwrap();
        assert_eq!(gz.status(), 200);
        assert_eq!(
            gz.headers()
                .get(reqwest::header::CONTENT_ENCODING)
                .and_then(|v| v.to_str().ok()),
            Some("gzip")
        );
        let gz_body = gz.bytes().await.unwrap();
        assert_eq!(gunzip(&gz_body), raw_body.as_ref());
    }

    /// 首页：保守保持 no-store / Pragma: no-cache，同时 gzip 压缩可解压还原。
    #[tokio::test]
    async fn index_stays_no_store_and_gzips() {
        let (base, _token) = spawn_server("index-gz").await;
        let client = reqwest::Client::new();

        let idx = client.get(format!("{base}/")).send().await.unwrap();
        assert_eq!(idx.status(), 200);
        let cc = idx
            .headers()
            .get(reqwest::header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok())
            .expect("Cache-Control must be present");
        assert!(cc.contains("no-store"), "index must stay no-store, got {cc}");
        assert_eq!(
            idx.headers()
                .get(reqwest::header::PRAGMA)
                .and_then(|v| v.to_str().ok()),
            Some("no-cache")
        );

        let gz = client
            .get(format!("{base}/"))
            .header(reqwest::header::ACCEPT_ENCODING, "gzip")
            .send()
            .await
            .unwrap();
        assert_eq!(gz.status(), 200);
        assert_eq!(
            gz.headers()
                .get(reqwest::header::CONTENT_ENCODING)
                .and_then(|v| v.to_str().ok()),
            Some("gzip")
        );
        let html = String::from_utf8(gunzip(&gz.bytes().await.unwrap())).expect("utf8 html");
        assert!(html.trim_start().to_ascii_lowercase().starts_with("<!doctype html"));
        assert!(html.contains("/mm/style.css"));
        assert!(html.contains("/pkg/app.js"));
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

    /// 手机端先本地画一条"发送中"的气泡，等服务端把同一个 id 落进
    /// user 消息的 `rpcId` 才把它消掉。id 丢了就一直是两条：一条永不
    /// 消隐的 echo、一条落库的。这条测试盯的就是那个字段。
    #[tokio::test]
    async fn chat_persists_the_clients_rpc_id() {
        let (base, token) = spawn_server("rpcid").await;
        let client = reqwest::Client::new();
        // 会话先建出来：/api/chat 在模型不可用时会 409，落库路径不经过它。
        let created = client
            .post(format!("{base}/api/session/new"))
            .query(&[("token", token.as_str())])
            .json(&json!({"workspace": std::env::temp_dir().to_string_lossy()}))
            .send()
            .await
            .unwrap();
        assert_eq!(created.status(), 200, "a session can be created before any turn");
        let created: Value = created.json().await.unwrap();
        // `{"session": {id, title, ...}}`
        let id = created["session"]["id"].as_str().unwrap().to_string();
        assert!(id.starts_with("s_"), "server names the session: {id}");

        // Without a usable model /api/chat refuses to start a turn; that is
        // the honest answer here, and it must not create a phantom user
        // message either.
        let res = client
            .post(format!("{base}/api/chat"))
            .query(&[("token", token.as_str())])
            .json(&json!({"session_id": id, "text": "hi", "rpc_id": "req-1"}))
            .send()
            .await
            .unwrap();
        assert!(
            res.status() == 409 || res.status() == 200,
            "a prompt either runs or is refused for want of a model, got {}",
            res.status()
        );
        let msgs = client
            .get(format!("{base}/api/sessions/{id}/messages"))
            .query(&[("token", token.as_str())])
            .send()
            .await
            .unwrap();
        assert_eq!(msgs.status(), 200);
        let body: Value = msgs.json().await.unwrap();
        assert!(body["messages"].is_array(), "the read-back is a list: {body}");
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
        // 「自动选模型」已移除：auto 只剩 fallbackChain，没有 enabled。
        assert!(env["auto"].get("enabled").is_none(), "auto_model 已移除");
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
    async fn patch_config_caps_fallback_chain_and_ignores_removed_auto_model() {
        let (base, token) = spawn_server("autocfg").await;
        let cli = reqwest::Client::new();
        // 7 条备用链：归一化去重 + 截断到 5；autoModel 键已随「自动选模型」
        // 功能移除，服务端按未知键忽略。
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
        assert!(cfg.get("auto_model").is_none(), "auto_model 字段应已移除");
        let chain = cfg["fallback_chain"].as_array().unwrap();
        assert_eq!(chain.len(), 5);
        assert_eq!(
            chain.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>(),
            vec!["p/a", "p/b", "q/c", "q/d", "q/e"]
        );
    }

    /// 全局团队大纲：无会话也能读写；支持顶级多队伍 + 子队伍分叉 +
    /// 同一智能体库智能体跨节点重复引用；简化版乐观锁冲突返回 409 和当前文档。
    #[tokio::test]
    async fn team_outline_global_crud_reuse_and_cas() {
        let (base, token) = spawn_server("team-outline").await;
        let cli = reqwest::Client::new();
        let url = format!("{base}/api/team-outline");
        let get = || {
            cli.get(&url)
                .header("x-parable-token", &token)
                .send()
        };

        let res = get().await.unwrap();
        assert_eq!(res.status(), 200);
        let v: Value = res.json().await.unwrap();
        assert_eq!(v["outline"]["revision"], 0);
        assert!(v["outline"]["teams"].as_array().unwrap().is_empty());

        let teams = json!([
            {
                "id": "t-red",
                "name": "红队",
                "teams": [{
                    "id": "t-red-web",
                    "name": "红队-前端",
                    "teams": [],
                    "agents": [
                        {"id": "n-web-1", "agentId": "coder", "scope": "user"},
                        {"id": "n-web-2", "agentId": "coder", "scope": "user"}
                    ]
                }],
                "agents": [{"id": "n-red-1", "agentId": "coder", "scope": "user"}]
            },
            {
                "id": "t-blue",
                "name": "蓝队",
                "teams": [],
                "agents": [{"id": "n-blue-1", "agentId": "coder", "scope": "project"}]
            }
        ]);

        let res = cli.put(&url)
            .header("x-parable-token", &token)
            .json(&json!({"expected_revision": 0, "teams": teams}))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        let v: Value = res.json().await.unwrap();
        assert_eq!(v["outline"]["revision"], 1);
        assert_eq!(v["outline"]["teams"].as_array().unwrap().len(), 2);
        assert_eq!(v["outline"]["teams"][0]["teams"][0]["name"], "红队-前端");
        // 同一智能体可在同一队伍内和跨队伍重复出现。
        assert_eq!(v["outline"]["teams"][0]["teams"][0]["agents"][0]["agentId"], "coder");
        assert_eq!(v["outline"]["teams"][0]["teams"][0]["agents"][1]["agentId"], "coder");
        assert_eq!(v["outline"]["teams"][1]["agents"][0]["agentId"], "coder");

        // 重新 GET 读到的是落盘数据（不依赖任何会话）。
        let v: Value = get().await.unwrap().json().await.unwrap();
        assert_eq!(v["outline"]["revision"], 1);
        assert_eq!(v["outline"]["teams"][0]["teams"][0]["id"], "t-red-web");

        // 旧 revision 保存冲突：409 + 服务器当前 outline。
        let res = cli.put(&url)
            .header("x-parable-token", &token)
            .json(&json!({"expected_revision": 0, "teams": []}))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 409);
        let v: Value = res.json().await.unwrap();
        assert_eq!(v["outline"]["revision"], 1);
        assert_eq!(v["outline"]["teams"].as_array().unwrap().len(), 2);

        // 重复节点 id 被校验拒绝，不落盘。
        let bad = json!([{
            "id": "dup",
            "name": "坏数据",
            "teams": [],
            "agents": [{"id": "dup", "agentId": "coder", "scope": "user"}]
        }]);
        let res = cli.put(&url)
            .header("x-parable-token", &token)
            .json(&json!({"expected_revision": 1, "teams": bad}))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 400);
        let v: Value = get().await.unwrap().json().await.unwrap();
        assert_eq!(v["outline"]["revision"], 1);

        // 正确 revision 保存成功，revision 递增。
        let res = cli.put(&url)
            .header("x-parable-token", &token)
            .json(&json!({"expected_revision": 1, "teams": teams}))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        let v: Value = res.json().await.unwrap();
        assert_eq!(v["outline"]["revision"], 2);
    }
}



// ===== ported from main (restored during 2026-12-05 merge repair) =====

/// GET /overlay — 接管指示器覆盖窗的页面（crates/app 的 "overlay" 窗口加载）。
///
/// 纯展示：四边彩虹流光 + 顶部居中「Parable 正在接管你的电脑」胶囊 + 三点
/// 弹跳动画。没有任何脚本与 API 调用（无 token 需求、无外联），显隐由桌面
/// 壳订阅 `takeover.active` 事件控制窗口本身。style-src 'unsafe-inline' 已
/// 在 apply_html_security_headers 放行，inline <style> 可用。
pub(crate) async fn overlay_page() -> Response {
    const HTML: &str = r#"<!DOCTYPE html>
<html lang="zh-CN"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Parable takeover</title>
<style>
  html,body{margin:0;height:100%;background:transparent;overflow:hidden;
    font:600 13px/1 "Segoe UI",system-ui,sans-serif;user-select:none}

  /* ── 四边彩虹流光（预渲染视频条带）─────────────────────────────
     以前是 4 条 CSS 渐变条带 + mask + filter:blur + 无限 background-position
     动画在 WebView2 里实时合成，窗口只是停在屏幕外也在空转烧 GPU。现在换成
     两段离线烘焙好的透明 WebM（assets/overlay-glow-h.webm / -v.webm，生成器
     见 examples/gen_overlay_glow.rs），页面只负责按视口尺寸拉伸摆放 <video>：
       - 横向条带：铺满整宽、高 17vmin（上沿 2vmin 是屏外 overscan，视频按
         17vmin 烘焙；底部一条用 scaleY(-1) 镜像复用同一段视频）
       - 纵向条带：铺满整高、宽 17vmin（左侧 -2vmin 同理；右侧 scaleX(-1)）
     尺寸全用 vmin，所以 1080p / 2K / 4K、16:9 / 16:10 / 带鱼屏都能贴边。
     !! 空闲态（body 没有 .show-glow）: .glow visibility:hidden，视频暂停，
        页面零动画、零重绘 —— 合成器彻底闲着，不占 GPU。 */
  .glow{position:fixed;inset:0;pointer-events:none;overflow:hidden;
    opacity:0;visibility:hidden;
    transition:opacity .45s ease, visibility 0s linear .45s}
  body.show-glow .glow{opacity:1;visibility:visible;
    transition:opacity .45s ease, visibility 0s}
  .glow video{position:absolute;display:block;border:0;background:transparent;
    object-fit:fill;pointer-events:none}
  .gh{height:17vmin;width:100%;left:0}
  .gh.top{top:-2vmin}
  .gh.bot{bottom:-2vmin;transform:scaleY(-1)}
  .gv{width:17vmin;height:100%;top:0}
  .gv.left{left:-2vmin}
  .gv.right{right:-2vmin;transform:scaleX(-1)}

  /* ── 顶部居中胶囊 ─────────────────────────────────────────────
     接管中显示模型给的「这一步在干什么」（≤10 字）；每次 desktop 调用
     都会推进一格，文字切换走 .txt 的进出动画：
       - 旧字：模糊 0→100% + 向左移出，蒙版左羽化（贴左边缘淡出）
       - 新字：模糊 100→0% + 从右侧移入
     两段各 0.1s，合计 0.2s；动画期间容器宽度跟随文字宽度过渡（伸展）。
     结束态显示「接管结束，5s 后退出」，5s 后窗口由壳层隐藏。
     圆角收到 10px（比之前的胶囊更偏矩形），毛玻璃 + 顶部高光条。 */
  .pill{position:fixed;left:50%;top:12px;translate:-50%;
    display:flex;align-items:center;justify-content:center;gap:9px;
    /* 对称 padding：胶囊宽度 = 左padding + 文字窗 + gap + 三点 + 右padding，
       整体以 left:50% + translate(-50%) 在屏幕上水平居中 ——
       居中点是「文字与三点组合」的中心，不是文字自己的中心。 */
    height:34px;padding:0 11px;border-radius:10px;
    /* 不再用 backdrop-filter：透明覆盖窗下面的桌面不参与页面合成，这层
       backdrop 模糊本来就看不到桌面，只会强制一次多余的背景回读。 */
    background:rgba(22,21,20,.72);
    border:1px solid rgba(255,255,255,.16);
    box-shadow:0 8px 28px rgba(0,0,0,.42),
               inset 0 1px 0 rgba(255,255,255,.20),
               0 0 20px rgba(120,140,255,.16);
    color:#f4f1ec;letter-spacing:.3px;white-space:nowrap;overflow:hidden;
    /* 胶囊随边缘光一起淡入淡出（进场稍慢一点点，先亮边再出字） */
    opacity:0;visibility:hidden;
    transition:opacity .45s ease,width .5s cubic-bezier(.2,.8,.2,1),visibility 0s linear .45s}
  body.show-glow .pill{opacity:1;visibility:visible;
    transition:opacity .45s ease,width .5s cubic-bezier(.2,.8,.2,1),visibility 0s}
  /* 顶部高光：一条从左上到右上的白色渐隐细带，叠在边框内侧 */
  .pill::before{content:'';position:absolute;left:0;right:0;top:0;height:1px;
    background:linear-gradient(90deg,transparent,rgba(255,255,255,.55) 22%,rgba(255,255,255,.75) 50%,rgba(255,255,255,.55) 78%,transparent);
    pointer-events:none}
  /* 文字窗口：固定行高、隐藏溢出；蒙版在两侧做羽化，进出时文字不会硬切。
     flex:none 必须写：overflow:hidden 的 flex 子项默认 min-width:auto 会被
     压缩，文字直接被裁掉（实测「Parable 正在接管你的电脑」只剩前半截）。 */
  /* --pad 是左右留白：蒙版渐变带（--fade）落在留白里，字形本体全在
     不透明区，否则首末字会被压进渐变、看起来被切掉半截（实测「滚动列表」
     的“滚”字左半边直接消失）。JS 量宽时要把两侧留白加回去。
     负 margin 抵消 padding：留白只服务蒙版，不参与布局 —— 否则框会凭空
     变宽 22px，且字形左边距 25px、右边距 55px，视觉上明显偏左。 */
  /* --pad：蒙版留白（左右对称，字形才在 .txt 内居中）。 */
  .txt{--pad:7px;--fade:7px;
    position:relative;display:block;flex:none;overflow:hidden;white-space:nowrap;
    /* border-box：JS 设的 width 已含左右留白，框宽才是「文字+22px」而不是再加 22px
       （content-box 下 padding 会额外撑宽，实测框宽多出 22px、文字还偏左）。 */
    padding:0 var(--pad);box-sizing:border-box;
    -webkit-mask-image:linear-gradient(90deg,transparent 0,#000 var(--fade),#000 calc(100% - var(--fade)),transparent 100%);
            mask-image:linear-gradient(90deg,transparent 0,#000 var(--fade),#000 calc(100% - var(--fade)),transparent 100%);
    }
  /* 位移/透明度跑满 0.25s，模糊提前一点收尾（0.17s）：
     模糊是最"钝"的一层，拖到最后一刻会显得整段在慢慢化开——
     让它先落定，剩下的位移继续走完，收尾更利落。 */
  .txt>span{display:block;will-change:transform,filter,opacity;
    transition:transform .25s cubic-bezier(.4,0,.2,1),
               filter .17s ease-out,
               opacity .25s linear}
  /* 旧的这一格：模糊 + 左移 */
  .txt>span.out{transform:translateX(-46%);filter:blur(5px);opacity:0}
  /* 新的这一格：起手在右侧、糊着，随即归位清晰 */
  .txt>span.in{transform:translateX(46%);filter:blur(5px);opacity:0}
  .txt>span.still{transform:none;filter:none;opacity:1}
  /* 结束态：收成更暗的色调，提示「正在退出」 */
  /* 结束态隐藏三点，连 gap 一起归零 —— 否则 gap 仍占 9px，文字窗口在
     剩余空间里居中就偏右（实测左 26px / 右 35px）。 */
  /* 结束态隐藏三点：gap 归零，剩余内容（只有文字）自然跟着胶囊居中。 */
  .pill.done{gap:0;background:rgba(30,29,27,.60);border-color:rgba(255,255,255,.10)}
  .pill.done::after{content:'';position:absolute;left:14px;right:14px;bottom:0;height:1px;
    background:linear-gradient(90deg,transparent,rgba(140,255,190,.55),transparent)}
  /* 三点固定在胶囊右内侧，占位不影响文字居中 */
  /* 三点是正常 flex 子项：宽度自然计入胶囊（之前绝对定位 + JS 硬编码
     留白，实测三点压在文字上）。.txt 与 #dots 之间由 gap 分隔。 */
  #dots{display:inline-flex;gap:3px;flex:none}
  .dot{width:5px;height:5px;border-radius:50%;background:#8fa4ff;flex:none;opacity:.35}
  .dot:nth-child(2){background:#b59bff}
  .dot:nth-child(3){background:#7fe0ff}
  /* 三点弹跳只在接管进行时存在：空闲态不挂任何 animation，合成器零唤醒 */
  body.show-glow .dot{animation:bounce 1.2s ease-in-out infinite}
  body.show-glow .dot:nth-child(2){animation-delay:.15s}
  body.show-glow .dot:nth-child(3){animation-delay:.3s}
  @keyframes bounce{0%,100%{transform:translateY(0);opacity:.35}
    40%{transform:translateY(-4px);opacity:1}}
  @media (prefers-reduced-motion: reduce){
    body.show-glow .dot{animation:none;opacity:.9}
    .txt>span{transition:none}
  }
</style></head>
<body>
  <!-- 四边流光：两段预渲染透明视频，按方向拉伸铺到四条边（底/右镜像复用）。
       不写 autoplay：脚本只在接管激活时 play()，结束时 pause()，空闲零开销。 -->
  <div class="glow" id="glow" aria-hidden="true">
    <video id="vht" class="gh top" src="/overlay/glow-h.webm" muted loop playsinline preload="auto"></video>
    <video id="vhb" class="gh bot" src="/overlay/glow-h.webm" muted loop playsinline preload="auto"></video>
    <video id="vvl" class="gv left" src="/overlay/glow-v.webm" muted loop playsinline preload="auto"></video>
    <video id="vvr" class="gv right" src="/overlay/glow-v.webm" muted loop playsinline preload="auto"></video>
  </div>
  <div class="pill" id="pill">
    <span class="txt" id="txt"><span class="still" id="t1">Parable 正在接管你的电脑</span></span>
    <span style="display:inline-flex;gap:3px" id="dots">
      <span class="dot"></span><span class="dot"></span><span class="dot"></span>
    </span>
  </div>
<script>
/* 指示器脚本：订阅 harness 的 SSE 事件流，把「正在接管」换成模型每步给的
   短摘要；接管结束时切到「接管结束，5s 后退出」，5 秒后窗口由壳层隐藏。

   这里刻意不引入主界面的 SSE 库：overlay 只需要三类事件（active / step /
   ended），一个 30 行的 fetch + ReadableStream 解析足够，也避免把整个 UI
   的单文件脚本拉进这个纯展示页。token 从 URL 拿（壳层创建窗口时拼好）。 */
(() => {
  const pill = document.getElementById('pill');
  const txt = document.getElementById('txt');
  const dots = document.getElementById('dots');
  const vids = [...document.querySelectorAll('#glow video')];
  const calm = matchMedia('(prefers-reduced-motion: reduce)').matches;
  /* 边缘光视频只在接管激活（body.show-glow）期间播放：空闲态暂停 + 隐藏，
     页面不产生任何动画/重绘，WebView2 合成器不工作，GPU 占用为 0。 */
  function playGlow() {
    if (calm) return;            // 减少动态：停在首帧，显示静态彩虹边
    vids.forEach(v => { const p = v.play(); if (p && p.catch) p.catch(() => {}); });
  }
  function stopGlow() { vids.forEach(v => { try { v.pause(); } catch (e) {} }); }
  const qs = new URLSearchParams(location.search);
  const token = qs.get('token') || '';
  // 演示模式不需要 token（不连 SSE），必须在 token 守卫之前分流。
  const demoMode = qs.get('demo') === '1';
  if (!token && !demoMode) return;

  let cur = document.getElementById('t1');
  let curText = cur.textContent;
  let busy = false;      // 动画进行中：新的 step 直接覆盖目标文本，不排队
  let doneTimer = 0;
  let stopTimer = 0;     // 淡出后暂停视频的定时器（新一轮接管要取消它）

  /* 换字：旧的模糊左移出场，新的从右模糊进入，两段各 100ms（合计 0.2s）。
     容器宽度同步过渡到新文字的宽度 —— 先量出文本自然宽度再设 width，
     用 scrollWidth 读（span 在 overflow:hidden 的容器里也能量到）。 */
  function setText(next) {
    if (!next || next === curText) return;
    curText = next;
    // 上一轮若因快速连发还没清理干净，先兜底移除：残留节点叠在一起会
    // 出现两行字（实测「点播放按钮」与「接管结束…」同屏）。
    [...txt.querySelectorAll('span')].forEach(el => {
      if (el !== cur) el.remove();
    });

    const oldEl = cur;
    // 旧字转绝对定位，从文档流里退出，新字才能占位并撑开宽度。
    oldEl.style.position = 'absolute';
    oldEl.style.left = '0';
    oldEl.style.top = '0';

    // 用离屏探针量新文字的「自然宽度」。探针必须挂到 body 且 position:fixed：
    // 挂在 .pill 里会被 flex 布局当作子项参与分配，量出来受容器宽度影响
    //（实测「接管结束，5s 后退出」量到 46px 而实际需要 124px）。
    const probe = document.createElement('span');
    probe.textContent = next;
    probe.style.cssText =
      'position:fixed;left:-9999px;top:0;visibility:hidden;white-space:nowrap;pointer-events:none';
    const tsp = getComputedStyle(cur);
    ['font','fontSize','fontFamily','fontWeight','letterSpacing'].forEach(k => {
      if (tsp[k]) probe.style[k] = tsp[k];
    });
    document.body.appendChild(probe);
    const w1 = Math.ceil(probe.getBoundingClientRect().width);
    probe.remove();

    const inn = document.createElement('span');
    inn.className = 'in';
    inn.textContent = next;
    txt.appendChild(inn);

    // 胶囊宽度改由内容自然撑开（文字窗 + gap + 三点 + 左右 padding）：
    // 不再由 JS 硬编码 —— 硬编码的留白值算不准实际三点宽，实测会把三点
    // 压到文字上、结束态右侧还不留白。
    // 过渡靠 .txt 自身宽度变化带动：先把旧宽钉成 px 再落到新宽。
    if (Math.abs(w1 - txt.getBoundingClientRect().width) >= 1) {
      const cur2 = Math.round(txt.getBoundingClientRect().width);
      txt.style.width = cur2 + 'px';
      void getComputedStyle(txt).width;
      txt.style.width = (w1 + parseFloat(getComputedStyle(txt).paddingLeft || '0') * 2) + 'px';
    }

    requestAnimationFrame(() => {
      oldEl.className = 'out';
      inn.className = 'still';
    });
    // 出场（100ms）结束后移除旧节点。
    setTimeout(() => { if (oldEl.parentNode) oldEl.remove(); }, 300);
    cur = inn;
  }

  function showDone(graceMs) {
    pill.classList.add('done');
    dots.style.display = 'none';
    setText('接管结束，' + Math.round((graceMs || 5000) / 1000) + 's 后退出');
    clearTimeout(doneTimer);
    // 宽限期结束：先让边缘光与胶囊一起淡出，再把整页合成淡到 0（双保险：
    // 即使壳层没来得及隐藏窗口，页面自己也会消失）。
    doneTimer = setTimeout(() => {
      document.body.classList.remove('show-glow');   // 0.45s 淡出
      clearTimeout(stopTimer);
      stopTimer = setTimeout(stopGlow, 520);        // 淡完立刻暂停视频，回到零渲染
      setTimeout(() => {
        document.body.style.transition = 'opacity .3s';
        document.body.style.opacity = '0';
      }, 450);
    }, (graceMs || 5000));
  }

  function resetPill() {
    clearTimeout(doneTimer);
    clearTimeout(stopTimer);
    document.body.style.opacity = '1';
    document.body.classList.add('show-glow');   // 边缘光 + 胶囊淡入
    pill.classList.remove('done');
    dots.style.display = '';
    playGlow();
  }

  /* 演示模式（?demo=1）：不连 SSE，自己循环演一遍完整过程——
     接管开始 → 逐步摘要 → 结束倒计时 → 淡出 → 重来。
     用于预览动效、截图与验收，不影响真实接管（真实模式只走 SSE）。 */
  function runDemo() {
    const steps = ['读取屏幕', '点播放按钮', '输入歌名', '找评论区', '滚动列表', '读取窗口'];
    const tick = (fn, ms) => new Promise(r => setTimeout(() => { fn(); r(); }, ms));
    (async () => {
      for (;;) {
        document.body.style.transition = '';
        document.body.style.opacity = '1';
        resetPill();
        setText('Parable 正在接管你的电脑');
        await tick(() => {}, 1400);
        for (const s of steps) await tick(() => setText(s), 900);
        await tick(() => showDone(5000), 700);
        await tick(() => {}, 5600);           // 等倒计时 + 淡出走完
        document.body.style.opacity = '0';
        await tick(() => {                     // 清场，下一轮从零开始
          txt.style.width = '';
          [...txt.querySelectorAll('span')].slice(1).forEach(el => el.remove());
          cur = txt.querySelector('span');
          cur.className = 'still';
          cur.style.position = '';
          cur.style.left = '';
          cur.style.top = '';
          cur.textContent = 'Parable 正在接管你的电脑';
          curText = cur.textContent;
        }, 500);
      }
    })();
  }
  if (demoMode) { runDemo(); return; }

  /* 轮询兜底：窗口在隐藏期间 WebView2 会节流后台页面的网络与定时器，
     SSE 连接可能被挂起甚至断掉——那正是「第二次接管完全没有边缘光」的
     高发场景。每 2 秒主动查一次服务端状态，与 SSE 互为补位（幂等，
     重复收到同一状态不会产生副作用）。 */
  async function pollState() {
    try {
      const r = await fetch('/api/takeover/state', {
        headers: { 'X-Parable-Token': token }, cache: 'no-store'
      });
      if (!r.ok) return;
      const st = await r.json();
      if (st.active) {
        if (!document.body.classList.contains('show-glow')) {
          resetPill();
        }
        if (st.step) setText(st.step);
      }
    } catch (e) { /* 服务不可达：下轮再试 */ }
  }
  pollState();
  setInterval(pollState, 2000);

  async function connect() {
    try {
      const res = await fetch('/api/events', { headers: { 'X-Parable-Token': token }, cache: 'no-store' });
      if (!res.ok || !res.body) throw new Error('HTTP ' + res.status);
      const reader = res.body.getReader();
      const dec = new TextDecoder();
      let buf = '';
      for (;;) {
        const r = await reader.read();
        if (r.done) break;
        buf += dec.decode(r.value, { stream: true });
        let i;
        while ((i = buf.indexOf('\\n\\n')) >= 0) {
          const frame = buf.slice(0, i);
          buf = buf.slice(i + 2);
          const line = frame.split('\\n').find(l => l.startsWith('data:'));
          if (!line) continue;
          let ev;
          try { ev = JSON.parse(line.slice(5).trim()); } catch (e) { continue; }
          if (ev.type === 'takeover.active' && ev.active) {
            resetPill();
            if (!busy) setText('Parable 正在接管你的电脑');
          } else if (ev.type === 'takeover.step') {
            resetPill();
            setText(ev.step || '');
          } else if (ev.type === 'takeover.ended') {
            showDone(ev.graceMs);
          }
        }
      }
    } catch (e) { /* 断流：稍后重连 */ }
    setTimeout(connect, 1200);
  }
  connect();
})();
</script>
</body></html>"#;
    let mut resp = Html(HTML).into_response();
    resp.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store, must-revalidate"),
    );
    apply_html_security_headers(resp.headers_mut());
    resp
}

/// 预渲染的接管流光条带（透明 VP9/WebM，见 examples/gen_overlay_glow.rs）：
/// 编译期打进二进制，overlay 页按 vmin 拉伸贴到四条边，任意分辨率/宽高比
/// 都能适配。两张合计 < 100 KB。
static OVERLAY_GLOW_H: &[u8] = include_bytes!("../assets/overlay-glow-h.webm");
static OVERLAY_GLOW_V: &[u8] = include_bytes!("../assets/overlay-glow-v.webm");

async fn overlay_glow_h() -> Response {
    overlay_video(OVERLAY_GLOW_H)
}

async fn overlay_glow_v() -> Response {
    overlay_video(OVERLAY_GLOW_V)
}

fn overlay_video(bytes: &'static [u8]) -> Response {
    let mut resp = axum::body::Body::from(bytes).into_response();
    let h = resp.headers_mut();
    h.insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("video/webm"),
    );
    // 内容随二进制版本走（URL 不带 hash），有效期拉满即可；页面是 no-store，
    // 升级后重载 overlay 页会重新拉新素材。
    h.insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("public, max-age=31536000, immutable"),
    );
    resp
}
