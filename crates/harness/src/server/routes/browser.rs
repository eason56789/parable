//! 本模块由 `server.rs` 拆分而来：只放 HTTP handler 与它们的请求/响应类型。
//! 鉴权已由 `crate::server::auth_guard` 在路由层统一完成，这里不再各自校验 token。

use crate::server::*;


#[derive(Debug, Deserialize, Default)]
pub(crate) struct BrowserActiveReq {
    /// 桌面壳子 webview 标签 label（如 `browser` / `browser-2`）；空串清除。
    #[serde(default)]
    tab: Option<String>,
}

/// POST /api/browser/active — 切换侧栏当前激活的浏览器标签（多子 WebView 模式）。
/// 后续 `/browser/*` 操作与 agent 浏览器工具都作用在该标签对应的 page target 上。
pub(crate) async fn browser_active(
    State(state): State<SharedState>,
    Json(r): Json<BrowserActiveReq>,
) -> Response {
    match state.agent.computer.set_active_tab(r.tab).await {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => server_error(e),
    }
}

/// GET /api/browser/state — the controlled browser's current page.
pub(crate) async fn browser_history_go<const DELTA: i32>(
    State(state): State<SharedState>,
) -> Response {
    match state.agent.computer.history_go(DELTA).await {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => server_error(e),
    }
}

#[derive(Debug, Deserialize, Default)]
pub(crate) struct BrowserReloadQuery {
    /// 接受 `?hard=1` 与 `?hard=true` 两种写法；bool 反序列化只认 true/false，
    /// 侧栏 JS 用的是 1。
    #[serde(default)]
    hard: Option<String>,
}

pub(crate) async fn browser_reload(
    State(state): State<SharedState>,
    Query(q): Query<BrowserReloadQuery>,
) -> Response {
    let hard = q
        .hard
        .as_deref()
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
        .unwrap_or(false);
    let bridge = state.agent.computer.clone();
    let res = if hard {
        bridge.reload_hard().await
    } else {
        bridge.reload().await
    };
    match res {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => server_error(e),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct BrowserClickReq {
    x: f64,
    y: f64,
}

pub(crate) async fn browser_click(
    State(state): State<SharedState>,
    Json(r): Json<BrowserClickReq>,
) -> Response {
    match state.agent.computer.click_at(r.x, r.y).await {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => server_error(e),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct BrowserScrollReq {
    x: f64,
    y: f64,
    #[serde(default)]
    dx: f64,
    #[serde(default)]
    dy: f64,
}

pub(crate) async fn browser_scroll(
    State(state): State<SharedState>,
    Json(r): Json<BrowserScrollReq>,
) -> Response {
    // 页面坐标防越界：侧栏换算后可能因图片取整多出 0.5px。
    let x = r.x.clamp(0.0, 100_000.0);
    let y = r.y.clamp(0.0, 100_000.0);
    let dx = r.dx.clamp(-5000.0, 5000.0);
    let dy = r.dy.clamp(-5000.0, 5000.0);
    if dx == 0.0 && dy == 0.0 {
        return Json(json!({"ok": true})).into_response();
    }
    match state.agent.computer.scroll_at(x, y, dx, dy).await {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => server_error(e),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct BrowserInputReq {
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    key: Option<String>,
}

pub(crate) async fn browser_input(
    State(state): State<SharedState>,
    Json(r): Json<BrowserInputReq>,
) -> Response {
    let bridge = state.agent.computer.clone();
    let res = if let Some(key) = r.key.as_deref().filter(|k| !k.is_empty()) {
        bridge.press_key_combo(key).await
    } else if let Some(text) = r.text.as_deref() {
        if text.chars().count() > 4096 {
            return bad_request("一次输入的文本过长");
        }
        bridge.insert_text(text).await
    } else {
        return bad_request("text 或 key 必填");
    };
    match res {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => server_error(e),
    }
}

#[derive(Debug, Deserialize, Default)]
pub(crate) struct BrowserViewportReq {
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    height: Option<u32>,
}

pub(crate) async fn browser_viewport(
    State(state): State<SharedState>,
    Json(r): Json<BrowserViewportReq>,
) -> Response {
    let bridge = state.agent.computer.clone();
    let (w, h) = match (r.width, r.height) {
        (Some(w), Some(h)) if w > 0 && h > 0 => (w, h),
        _ => {
            return match bridge.clear_viewport().await {
                Ok(()) => Json(json!({"ok": true, "viewport": null})).into_response(),
                Err(e) => server_error(e),
            };
        }
    };
    if !(320..=3840).contains(&w) || !(240..=2160).contains(&h) {
        return bad_request("视口尺寸需在 320–3840 × 240–2160 之间");
    }
    match bridge.set_viewport(w, h).await {
        Ok(()) => Json(json!({"ok": true, "viewport": {"width": w, "height": h}}))
            .into_response(),
        Err(e) => server_error(e),
    }
}

pub(crate) async fn browser_stop(State(state): State<SharedState>) -> Response {
    match state.agent.computer.stop_loading().await {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => server_error(e),
    }
}

/// about:blank 会被 Chromium 无视而回退普通窗口。页面本身是惰性占位。
/// C-16：必须携带有效 token；此页禁止注入凭据/状态数据。
pub(crate) async fn browser_boot(
) -> Response {
    let mut resp = axum::response::Html(
        "<!doctype html><title>Parable Browser</title>         <body style=\"margin:0;display:grid;place-items:center;height:100vh;         background:#1f1e1d;color:#8a8a85;font:14px/1.6 system-ui\">         Parable Browser</body>",
    )
    .into_response();
    // 第二个 HTML 响应点：与 index() 同一套安全头（CSP 在无脚本的占位页上
    // 只关 'self' 之外的口子；frame-ancestors 是关键补充）。
    apply_html_security_headers(resp.headers_mut());
    resp
}

/// Browser 侧栏的公共元信息（不含截图，1s 轮询很轻）。
pub(crate) fn browser_meta_json(m: &crate::computer::BrowserUiMeta) -> Value {
    json!({
        "url": m.url,
        "title": m.title,
        "ready": m.ready,
        "canBack": m.can_back,
        "canForward": m.can_forward,
        "viewport": {"width": m.width, "height": m.height},
        "viewportLocked": m.viewport_locked,
    })
}

/// GET /api/browser/meta — URL / 标题 / 加载状态 / 历史按钮 / 视口。
pub(crate) async fn browser_meta(State(state): State<SharedState>) -> Response {
    let bridge = state.agent.computer.clone();
    Json(browser_meta_json(&bridge.ui_meta().await)).into_response()
}

/// GET /api/browser/state — 元信息 + 当前画面。
pub(crate) async fn browser_state(State(state): State<SharedState>) -> Response {
    let bridge = state.agent.computer.clone();
    let meta = bridge.ui_meta().await;
    // 截图失败（浏览器还没起来）不拖垮整个请求：侧栏仍能显示 URL 与标题。
    // 侧栏只做「实况」，用 JPEG（体积约为 PNG 的 1/10），见 ui_screenshot_jpeg。
    let screenshot = bridge.ui_screenshot_jpeg().await.ok();
    let mut v = browser_meta_json(&meta);
    v["screenshot"] = json!(screenshot);
    v["screenshotMime"] = json!("image/jpeg");
    Json(v).into_response()
}

/// POST /api/browser/restart — 换掉卡住的浏览器实例（侧栏菜单「重启浏览器」）。
pub(crate) async fn browser_restart(State(state): State<SharedState>) -> Response {
    let bridge = state.agent.computer.clone();
    match bridge.restart().await {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => server_error(e),
    }
}

/// GET /api/browser/text — 页面可见文本，只在用户展开「页面文本」时取。
pub(crate) async fn browser_text(State(state): State<SharedState>) -> Response {
    match state.agent.computer.page_text().await {
        Ok(text) => Json(json!({"text": text})).into_response(),
        Err(e) => server_error(e),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct BrowserNavigateReq {
    url: String,
    /// 旧版支持 `mode:"window"`（独立浏览器窗口）。那个窗口和侧栏浏览器抢
    /// 同一个受控页面（同一份 CDP 会话、同一张截图），是「浏览器卡死」的来源，
    /// 已整体删除；这里保留字段只为了旧前端/旧链接不报 400，值被忽略。
    #[serde(default)]
    mode: Option<String>,
}

/// POST /api/browser/navigate — point the controlled browser at a URL.
pub(crate) async fn browser_navigate(
    State(state): State<SharedState>,
    Json(r): Json<BrowserNavigateReq>,
) -> Response {
    let _ = &r.mode;
    let bridge = state.agent.computer.clone();
    match bridge.navigate_to(&r.url).await {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => bad_request(&e.to_string()),
    }
}

/// GET /api/browser/cookies/sources — 本机可导入的浏览器/配置清单。
pub(crate) async fn browser_cookie_sources() -> Response {
    let sources = crate::cookies::detect_sources();
    let jar = crate::cookies::CookieJar::load();
    Json(json!({
        "sources": sources,
        "jarCount": jar.cookies.len(),
        "jarUpdatedAt": jar.updated_at,
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
pub(crate) struct BrowserCookieImportReq {
    /// Source ids from `sources`, e.g. `["edge:Default", "firefox:xxx"]`.
    sources: Vec<String>,
    /// 允许为解锁 cookie 库临时关闭运行中的源浏览器（抽完自动重开并
    /// 恢复标签页）。前端对锁定来源先弹确认框再置位。
    #[serde(default)]
    close: bool,
}

/// POST /api/browser/cookies/import — 抽取所选浏览器的 cookie，合并进
/// 持久 jar，再注入内置浏览器。单个来源失败不拖垮整批。
pub(crate) async fn browser_cookie_import(
    State(state): State<SharedState>,
    Json(r): Json<BrowserCookieImportReq>,
) -> Response {
    if r.sources.is_empty() {
        return bad_request("没有选择导入来源");
    }
    let mut per: Vec<Value> = Vec::new();
    let mut extracted = 0usize;
    let mut incoming = Vec::new();
    let mut closed_any = false;
    let mut reopened_any = false;
    for id in &r.sources {
        match crate::cookies::extract_source_ex(id, r.close).await {
            Ok(rep) => {
                extracted += rep.cookies.len();
                closed_any |= rep.closed;
                reopened_any |= rep.reopened;
                per.push(json!({"id": id, "count": rep.cookies.len()}));
                incoming.extend(rep.cookies);
            }
            Err(e) => per.push(json!({"id": id, "error": e.to_string()})),
        }
    }
    let mut jar = crate::cookies::CookieJar::load();
    let total = jar.merge(incoming);
    let _ = jar.save();
    // 注入内置浏览器：只在真抽到东西时才动浏览器（全部来源失败时
    // jar 原样，浏览器保持现状）。浏览器起不来（机器上没有 Edge/Chrome）
    // 也不算导入失败——jar 已落盘，浏览器下次启动自动回放。
    let mut injected = 0usize;
    let mut inject_error = None;
    if extracted > 0 {
        match state.agent.computer.import_cookies(&jar.cookies).await {
            Ok((ok, _fail)) => injected = ok,
            Err(e) => inject_error = Some(e.to_string()),
        }
    }
    let mut body = json!({
        "ok": true,
        "extracted": extracted,
        "jarTotal": total,
        "injected": injected,
        "closed": closed_any,
        "reopened": reopened_any,
        "sources": per,
    });
    if let Some(e) = inject_error {
        body["injectError"] = json!(e);
    }
    Json(body).into_response()
}

/// POST /api/browser/cookies/clear — 清空持久 jar 与内置浏览器 cookie。
pub(crate) async fn browser_cookie_clear(State(state): State<SharedState>) -> Response {
    let mut jar = crate::cookies::CookieJar::load();
    jar.clear();
    let _ = jar.save();
    // 浏览器没起时无需拉起——没有 cookie 可清。
    let _ = state.agent.computer.clear_cookies().await;
    Json(json!({"ok": true})).into_response()
}

#[derive(Debug, Deserialize)]
pub(crate) struct BrowserCookiePasteReq {
    /// `document.cookie` 原文（`a=1; b=2`）或 EditThisCookie 导出的 JSON。
    text: String,
    /// 这些 cookie 归属的域名，如 `.bilibili.com`。
    domain: String,
}

/// POST /api/browser/cookies/paste — 手动粘贴导入。
///
/// ABE（App-Bound Encryption，Chrome/Edge 127+ 默认）使大部分加密 cookie
/// 无法从其他浏览器还原，这条路径是用户的可靠兜底。
pub(crate) async fn browser_cookie_paste(
    State(state): State<SharedState>,
    Json(r): Json<BrowserCookiePasteReq>,
) -> Response {
    let (entries, skipped) = match crate::cookies::parse_pasted(&r.text, &r.domain) {
        Ok(e) => e,
        Err(e) => return bad_request(&e.to_string()),
    };
    let n = entries.len();
    let mut jar = crate::cookies::CookieJar::load();
    let total = jar.merge(entries);
    let _ = jar.save();
    let mut injected = 0usize;
    let mut inject_error = None;
    match state.agent.computer.import_cookies(&jar.cookies).await {
        Ok((ok, _)) => injected = ok,
        Err(e) => inject_error = Some(e.to_string()),
    }
    let mut body = json!({"ok": true, "parsed": n, "jarTotal": total, "injected": injected, "skipped": skipped});
    if let Some(e) = inject_error {
        body["injectError"] = json!(e);
    }
    Json(body).into_response()
}

#[derive(Debug, Deserialize)]
pub(crate) struct TermExecReq {
    command: String,
    /// Optional client-chosen id for this invocation. The client needs the id
    /// *before* the command finishes in order to filter the streamed
    /// `tool.progress` events, so it may supply one; otherwise the server
    /// generates it.
    #[serde(default)]
    call_id: String,
}

/// POST /api/term/exec — run one command in the workspace.
///
/// This deliberately does *not* go through the model's permission gateway:
/// the command was typed by the user in the side pane, not proposed by a
/// model, and asking for approval on your own keystrokes would be noise.
/// The command still runs with the workspace as its root.
pub(crate) async fn term_exec(
    State(state): State<SharedState>,
    Json(r): Json<TermExecReq>,
) -> Response {
    let command = r.command.trim().to_string();
    if command.is_empty() {
        return bad_request("command is required");
    }
    let ws = workspace_root(&state).await;
    // The call id ties the streamed `tool.progress` events to this command.
    let call_id = if r.call_id.trim().is_empty() {
        format!("term_{}", &uuid::Uuid::new_v4().simple().to_string()[..10])
    } else {
        r.call_id.trim().to_string()
    };
    // The session id is empty so the progress events broadcast to every
    // connected client; the client filters by `callId`.
    let result = crate::tools::shell::bash(
        &command,
        &ws,
        120_000,
        &state.hub,
        "",
        &call_id,
        "",
    )
    .await;
    match result {
        Ok(out) => {
            let stdout = match &out.display {
                crate::tools::DisplayKind::Shell { stdout, .. } => stdout.clone(),
                _ => out.for_model.clone(),
            };
            let exit = match &out.display {
                crate::tools::DisplayKind::Shell { exit, .. } => *exit,
                _ => 0,
            };
            Json(json!({"callId": call_id, "stdout": stdout, "exit": exit}))
                .into_response()
        }
        Err(e) => Json(json!({"callId": call_id, "error": e.to_string()})).into_response(),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct TermStartReq {
    command: String,
    #[serde(default)]
    cwd: String,
}

/// POST /api/term/start — 启动一个后台终端会话，立刻返回。
///
/// 与 `/term/exec` 的区别：exec 会一直等到命令结束才响应，悬浮窗需要的是
/// 「启动即可见、输出边跑边看、随时能杀」的常驻会话。
pub(crate) async fn term_start(
    State(state): State<SharedState>,
    Json(r): Json<TermStartReq>,
) -> Response {
    let command = r.command.trim().to_string();
    if command.is_empty() {
        return bad_request("command is required");
    }
    let root = workspace_root(&state).await;
    let cwd = if r.cwd.trim().is_empty() {
        root.clone()
    } else {
        match crate::tools::fs::resolve_within(&root, &r.cwd) {
            Ok(p) if p.is_dir() => p,
            Ok(_) => return bad_request("cwd is not a directory"),
            Err(e) => return bad_request(&e.to_string()),
        }
    };
    let job = match state.terms.start(state.hub.clone(), cwd, command).await {
        Ok(j) => j,
        Err(e) => return bad_request(&e.to_string()),
    };
    Json(json!({ "job": job })).into_response()
}

/// GET /api/term/list — 列出全部后台终端（含已结束的尾部输出）。
pub(crate) async fn term_list(
    State(state): State<SharedState>,
) -> Response {
    let jobs = state.terms.list().await;
    Json(json!({ "jobs": jobs, "running": jobs.iter().filter(|j| j.status == "running").count() }))
        .into_response()
}

#[derive(Debug, Deserialize)]
pub(crate) struct TermKillReq {
    id: String,
}

/// POST /api/term/kill — 终止一个正在跑的后台终端。
pub(crate) async fn term_kill(
    State(state): State<SharedState>,
    Json(r): Json<TermKillReq>,
) -> Response {
    let killed = state.terms.kill(&state.hub, r.id.trim()).await;
    Json(json!({ "killed": killed })).into_response()
}

/// POST /api/term/clear — 清掉已结束的后台终端，运行中的保留。
pub(crate) async fn term_clear(
    State(state): State<SharedState>,
) -> Response {
    state.terms.clear().await;
    Json(json!({ "ok": true })).into_response()
}

