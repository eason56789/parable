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
    let opts = TurnOptions {
        model_sel: req.model.clone(),
        permission_mode: mode,
        // 前端永远发送 0-3:0=显式关闭,不再把 0 当"未指定"回退配置值
        thinking_level: req.thinking_level.min(3),
        plan_mode: req.plan_mode,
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
    Json(json!({"pending": state.agent.pending_inputs(&id).await})).into_response()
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

