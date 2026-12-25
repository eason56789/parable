//! 本模块由 `server.rs` 拆分而来：只放 HTTP handler 与它们的请求/响应类型。
//! 鉴权已由 `crate::server::auth_guard` 在路由层统一完成，这里不再各自校验 token。

use crate::server::*;


#[derive(Debug, Deserialize)]
pub(crate) struct ChatReq {
    #[serde(default)]
    session_id: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    attachments: Vec<Attachment>,
    #[serde(default)]
    model: String,
    #[serde(default)]
    permission_mode: String,
    #[serde(default)]
    thinking_level: u32,
    #[serde(default)]
    plan_mode: bool,
    /// Explicit mode for this message while busy: "queue" | "steer". Empty
    /// falls back to the persisted followup_mode setting.
    #[serde(default)]
    delivery: String,
    /// Re-run the model on the current history without appending a new user
    /// message — the "regenerate" path after the client truncated the old
    /// assistant reply.
    #[serde(default)]
    retry: bool,
    /// 客户端给这一条提示词起的 id。
    ///
    /// dsh-Go（以及说它那套协议的任何前端）先本地画一条"发送中"的气泡，
    /// 收到带同一个 id 的落库消息才把它消掉。这里把 id 记进 user 消息的
    /// `rpcId`；不带就只是少一个回显，消息本身照常落库。
    #[serde(default, alias = "request_id")]
    rpc_id: String,
    /// 极简模式：会话级开关。
    ///
    /// `Some(v)`：本轮按 v 走，并把 v 写回会话元数据；`None`（调用方未携带，
    /// 如侧聊/自动化/其他客户端）：沿用会话已存元数据，读不到按 false，不覆盖存储。
    #[serde(default)]
    minimal_mode: Option<bool>,
}

pub(crate) async fn chat(
    State(state): State<SharedState>,
    Json(req): Json<ChatReq>,
) -> Response {
    if req.retry {
        if req.session_id.is_empty() {
            return bad_request("retry requires an existing session_id");
        }
    } else if req.text.trim().is_empty() && req.attachments.is_empty() {
        return bad_request("text or attachments is required");
    }
    // permission_mode 白名单:只接受 ask|ws|full,空串=沿用配置默认。
    if !req.permission_mode.is_empty()
        && !crate::config::PERMISSION_MODES.contains(&req.permission_mode.as_str())
    {
        return bad_request("permission_mode must be ask|ws|full");
    }

    // 在创建会话之前先确认模型可用：没有 provider/API Key 时直接 409，
    // 前端能在发送请求的 catch 里立刻显示原因，不会留下空会话和停在
    // 「工作中」的假运行状态。
    if let Err(e) = state.agent.validate_model(&req.model).await {
        return (StatusCode::CONFLICT, Json(json!({"error": e.to_string()}))).into_response();
    }

    let sid = if req.session_id.is_empty() {
        let cfg = state.config.read().await;
        let ws = cfg.workspace.clone();
        let s = state.store.create(&ws, &title_from(&req.text)).await;
        state.hub.publish(&s.meta.id, "session.start", json!({
            "sessionId": s.meta.id,
            "title": s.meta.title,
            "workspace": s.meta.workspace,
        }));
        s.meta.id
    } else {
        req.session_id.clone()
    };

    let mode = if req.permission_mode.is_empty() {
        state.config.read().await.permission_mode.clone()
    } else {
        req.permission_mode.clone()
    };
    // 极简模式：Some(v) 落进会话元数据并用于本轮；None（未携带字段，如侧聊/
    // 自动化/其他客户端）沿用会话已存元数据，读不到按 false，不覆盖存储。
    let minimal = match req.minimal_mode {
        Some(v) => {
            let _ = state
                .store
                .update_meta(&sid, |m| m.minimal_mode = v)
                .await;
            v
        }
        None => state
            .store
            .load_readonly(&sid)
            .await
            .map(|s| s.meta.minimal_mode)
            .unwrap_or(false),
    };
    let opts = TurnOptions {
        model_sel: req.model.clone(),
        permission_mode: mode,
        // 前端永远发送 0-3:0=显式关闭,不再把 0 当"未指定"回退配置值
        thinking_level: req.thinking_level.min(3),
        plan_mode: req.plan_mode,
        rpc_id: req.rpc_id.clone(),
        minimal_mode: minimal,
        ..TurnOptions::default()
    };

    // Regenerate never enqueues: it is meaningless without the running history
    // that the truncate path just wrote.
    if req.retry {
        return match state
            .agent
            .start_turn(&sid, "", req.attachments.clone(), opts.clone())
            .await
        {
            Ok(turn_id) => Json(json!({"sessionId": sid, "turnId": turn_id})).into_response(),
            Err(e) => (StatusCode::CONFLICT, Json(json!({"error": e.to_string()}))).into_response(),
        };
    }

    let default_mode = state.config.read().await.followup_mode.clone();
    let requested = match req.delivery.as_str() {
        "queue" | "steer" => req.delivery.clone(),
        _ => default_mode,
    };

    if state.agent.is_running(&sid).await {
        return enqueue_busy(&state, &sid, &req, opts, &requested).await;
    }

    match state
        .agent
        .start_turn(&sid, &req.text, req.attachments.clone(), opts.clone())
        .await
    {
        Ok(turn_id) => Json(json!({"sessionId": sid, "turnId": turn_id})).into_response(),
        Err(e) => {
            // A turn may have started between the check and start_turn. In that
            // case the correct behavior is the configured busy path, not a 409.
            if state.agent.is_running(&sid).await {
                enqueue_busy(&state, &sid, &req, opts, &requested).await
            } else {
                (StatusCode::CONFLICT, Json(json!({"error": e.to_string()}))).into_response()
            }
        }
    }
}

pub(crate) async fn enqueue_busy(
    state: &SharedState,
    sid: &str,
    req: &ChatReq,
    opts: TurnOptions,
    requested: &str,
) -> Response {
    match state
        .agent
        .enqueue_input(
            sid,
            &req.text,
            req.attachments.clone(),
            opts,
            requested,
        )
        .await
    {
        Ok(item) => Json(json!({
            "sessionId": sid,
            "queued": true,
            "pendingId": item.id,
            "mode": item.kind,
            "fallbackReason": item.fallback_reason,
        }))
        .into_response(),
        Err(e) => (StatusCode::CONFLICT, Json(json!({"error": e.to_string()}))).into_response(),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct PendingEditReq {
    #[serde(default)]
    text: String,
}

pub(crate) async fn list_pending(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Response {
    let pending = state.agent.pending_inputs(&id).await;
    let auto_drain = state.agent.pending_auto_drain(&id).await;
    Json(json!({"pending": pending, "autoDrain": auto_drain})).into_response()
}

#[derive(Debug, Deserialize)]
pub(crate) struct PendingReorderReq {
    #[serde(default, rename = "beforeId", alias = "before_id")]
    before_id: Option<String>,
}

pub(crate) async fn clear_pending_queue(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Response {
    let cleared = state.agent.clear_pending_queue(&id).await;
    Json(json!({"ok": true, "cleared": cleared})).into_response()
}

pub(crate) async fn reorder_pending(
    State(state): State<SharedState>,
    Path((id, pending_id)): Path<(String, String)>,
    Json(req): Json<PendingReorderReq>,
) -> Response {
    let before = req.before_id.as_deref();
    if state
        .agent
        .reorder_pending_input(&id, &pending_id, before)
        .await
    {
        Json(json!({"ok": true})).into_response()
    } else {
        bad_request("cannot reorder that pending message")
    }
}

pub(crate) async fn send_pending_now(
    State(state): State<SharedState>,
    Path((id, pending_id)): Path<(String, String)>,
) -> Response {
    match state.agent.send_pending_now(&id, &pending_id).await {
        Ok(status) => Json(json!({"ok": true, "status": status})).into_response(),
        Err(e) => (StatusCode::CONFLICT, Json(json!({"error": e.to_string()}))).into_response(),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct PendingAutoDrainReq {
    #[serde(default, rename = "autoDrain", alias = "auto_drain")]
    auto_drain: Option<bool>,
    #[serde(default)]
    on: Option<bool>,
}

pub(crate) async fn set_pending_auto_drain(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    Json(req): Json<PendingAutoDrainReq>,
) -> Response {
    let on = req.auto_drain.or(req.on).unwrap_or(true);
    if state.agent.set_queue_auto_drain(&id, on).await {
        Json(json!({"ok": true, "autoDrain": on})).into_response()
    } else {
        not_found("session")
    }
}

pub(crate) async fn lock_pending_edit(
    State(state): State<SharedState>,
    Path((id, pending_id)): Path<(String, String)>,
) -> Response {
    if state.agent.lock_pending_edit(&id, &pending_id).await {
        Json(json!({"ok": true})).into_response()
    } else {
        not_found("pending message")
    }
}

pub(crate) async fn unlock_pending_edit(
    State(state): State<SharedState>,
    Path((id, _pending_id)): Path<(String, String)>,
) -> Response {
    state.agent.unlock_pending_edit(&id).await;
    Json(json!({"ok": true})).into_response()
}

pub(crate) async fn edit_pending(
    State(state): State<SharedState>,
    Path((id, pending_id)): Path<(String, String)>,
    Json(req): Json<PendingEditReq>,
) -> Response {
    if req.text.trim().is_empty() {
        return bad_request("pending text is required");
    }
    match state
        .agent
        .update_pending_input(&id, &pending_id, &req.text)
        .await
    {
        Some(item) => Json(json!({"ok": true, "pending": item})).into_response(),
        None => not_found("pending message"),
    }
}

pub(crate) async fn delete_pending(
    State(state): State<SharedState>,
    Path((id, pending_id)): Path<(String, String)>,
) -> Response {
    match state.agent.remove_pending_input(&id, &pending_id).await {
        Some(item) => Json(json!({"ok": true, "pending": item})).into_response(),
        None => not_found("pending message"),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct SessionRef {
    #[serde(default)]
    session_id: String,
}

pub(crate) async fn interrupt(
    State(state): State<SharedState>,
    Json(r): Json<SessionRef>,
) -> Response {
    let ok = state.agent.interrupt(&r.session_id).await;
    Json(json!({"interrupted": ok})).into_response()
}

#[derive(Debug, Deserialize)]
pub(crate) struct PermReq {
    call_id: String,
    decision: String,
}

pub(crate) async fn permission(
    State(state): State<SharedState>,
    Json(r): Json<PermReq>,
) -> Response {
    let Some(d) = Decision::from_str(&r.decision) else {
        return bad_request("decision must be once|always|deny");
    };
    let ok = state.broker.resolve(&r.call_id, d).await;
    Json(json!({"resolved": ok})).into_response()
}

#[derive(Debug, Deserialize)]
pub(crate) struct AnswerReq {
    call_id: String,
    answer: String,
}

pub(crate) async fn answer(
    State(state): State<SharedState>,
    Json(r): Json<AnswerReq>,
) -> Response {
    let ok = state.questions.answer(&r.call_id, &r.answer).await;
    Json(json!({"answered": ok})).into_response()
}

/// GET /api/pending:当前挂起的权限请求。前端断线重连后用它恢复面板,
/// 字段形状与 permission.request 事件一致(`id` 即事件里的 `callId`)。
pub(crate) async fn pending_permissions(State(state): State<SharedState>) -> Response {
    let list = state.broker.pending_list().await;
    Json(json!({"permissions": list})).into_response()
}

/// GET /api/turn/running?session=<id> —— 该会话是否还有 turn 在跑。
///
/// 前端用它做自愈核对：如果 UI 认为正在生成、而服务端说没有在跑，说明
/// `turn.end` 事件丢了（慢客户端被 broadcast 缓冲甩掉），UI 必须复位。
pub(crate) async fn turn_running(
    State(state): State<SharedState>,
    Query(q): Query<SessionQuery>,
) -> Response {
    let sid = q.session.unwrap_or_default();
    let running = if sid.is_empty() {
        false
    } else {
        state.agent.is_running(&sid).await
    };
    Json(json!({"running": running})).into_response()
}



// ===== ported from main (restored during 2026-12-05 merge repair) =====

/// GET /api/img-proxy?url=… — fetch a remote image for the chat renderer.
///
/// Markdown written by a model routinely embeds `![](https://…)`. Loading that
/// directly in the page would leak the reader's IP to arbitrary hosts and is
/// blocked by the page CSP (`img-src 'self' data: blob:`). Proxying it through
/// the local server keeps the CSP tight; the outbound request reuses the same
/// DNS-rebinding/SSRF guard as `web_fetch` (resolve → verify → pin).
pub(crate) async fn img_proxy(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    if !check_auth(&headers, None, &state) {
        return unauthorized();
    }
    let url = q.get("url").cloned().unwrap_or_default();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return bad_request("only http/https image URLs are supported");
    }
    match crate::tools::web::fetch_image(&url).await {
        Ok((bytes, mime)) => {
            let mut resp = bytes.into_response();
            let h = resp.headers_mut();
            h.insert(
                axum::http::header::CONTENT_TYPE,
                HeaderValue::from_str(&mime)
                    .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
            );
            h.insert(
                axum::http::header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            );
            h.insert(
                axum::http::header::CACHE_CONTROL,
                HeaderValue::from_static("private, max-age=300"),
            );
            resp
        }
        Err(e) => ws_error(&e),
    }
}

/// POST /api/takeover 的请求体。
#[derive(Debug, serde::Deserialize)]
pub(crate) struct TakeoverReq {
    pub(crate) call_id: String,
    /// "allow" = 仅本轮放行；"remember" = 本轮放行并永久写入配置（等同
    /// 设置里开「默认允许」）；"deny" = 拒绝。
    pub(crate) decision: String,
}

/// POST /api/takeover — 接管确认框的应答（takeover.rs 的 TakeoverGate）。
pub(crate) async fn takeover_answer(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Json(r): Json<TakeoverReq>,
) -> Response {
    if !check_auth(&headers, None, &state) {
        return unauthorized();
    }
    if !matches!(r.decision.as_str(), "allow" | "remember" | "deny") {
        return bad_request("decision must be allow|remember|deny");
    }
    if r.decision == "remember" {
        // 「记住我的选择」：写 desktop_takeover_allowed 并持久化。先落盘
        // 再唤醒等待者，保证下一个 desktop 调用读到的就是已允许。
        crate::takeover::persist_remember(&state.config).await;
    }
    let gate = &state.agent.desktop.takeover;
    let ok = gate.answer(&r.call_id, &r.decision);
    Json(json!({"resolved": ok})).into_response()
}

/// GET /api/takeover/state — 当前接管状态（overlay 页轮询兜底用）。
pub(crate) async fn takeover_state(State(state): State<SharedState>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, None, &state) {
        return unauthorized();
    }
    let gate = &state.agent.desktop.takeover;
    let active = gate.is_active();
    // 轮询也算「在场证明」：窗口若被 hide() 掉了（上一轮收尾、WebView2
    // 合成器失步），overlay 页自己是看不见的，页面内的类名再怎么设也没用。
    // 这里把 active 重新发一遍 takeover.active，壳层收到就会 show()。
    // 只在实际 active 时发，且是幂等的（壳层 show 一个已可见窗口无害）。
    if active {
        state
            .hub
            .publish("", "takeover.active", json!({"active": true}));
    }
    Json(json!({
        "active": active,
        "step": gate.current_step(),
    }))
    .into_response()
}
