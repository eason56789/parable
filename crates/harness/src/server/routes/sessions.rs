//! 本模块由 `server.rs` 拆分而来：只放 HTTP handler 与它们的请求/响应类型。
//! 鉴权已由 `crate::server::auth_guard` 在路由层统一完成，这里不再各自校验 token。

use crate::server::*;


pub(crate) fn title_from(text: &str) -> String {
    let t = text.trim();
    if t.is_empty() {
        return "New chat".into();
    }
    let mut out = String::new();
    for (i, ch) in t.chars().enumerate() {
        if i >= 32 {
            out.push('…');
            break;
        }
        if ch == '\n' {
            break;
        }
        out.push(ch);
    }
    out
}

pub(crate) async fn list_sessions(
    State(state): State<SharedState>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let query = q.get("q").cloned().unwrap_or_default();
    let mut list = state.store.list(&query).await;
    // The sidebar renders every entry it gets. With thousands of sessions
    // that is a multi-second DOM build — the page appears frozen. Cap the
    // default page and let the client ask for more.
    let limit: usize = q
        .get("limit")
        .and_then(|v| v.parse().ok())
        .unwrap_or(200)
        .clamp(1, 1000);
    let total = list.len();
    list.truncate(limit);
    // 侧栏状态小球：待提问（淡黄）> 运行中（转圈）> 最近一轮结局
    // （失败红 / 完成蓝）。state 是按会话实时算的，不在存储里。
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

/// GET /api/search/messages?q=… —— 全文搜索所有会话里的消息正文。
pub(crate) async fn search_messages(
    State(state): State<SharedState>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let query = q.get("q").cloned().unwrap_or_default();
    if query.trim().is_empty() {
        return Json(json!({"hits": []})).into_response();
    }
    let hits = state.store.search_messages(&query, 40).await;
    Json(json!({"hits": hits})).into_response()
}

#[derive(Debug, Deserialize)]
pub(crate) struct NewSessionReq {
    #[serde(default)]
    workspace: String,
    #[serde(default)]
    title: String,
    /// 侧聊（辅助对话）专用会话：只服务右侧面板，主对话区不得认领它。
    #[serde(default)]
    side: bool,
}

pub(crate) async fn new_session(
    State(state): State<SharedState>,
    Json(r): Json<NewSessionReq>,
) -> Response {
    let fallback_ws = state.config.read().await.workspace.clone();
    let ws = if r.workspace.is_empty() {
        fallback_ws.clone()
    } else {
        resolve_requested_workspace(&r.workspace, &fallback_ws)
    };
    let s = state.store.create(&ws, &r.title).await;
    state.hub.publish(&s.meta.id, "session.start", json!({
        "sessionId": s.meta.id,
        "title": s.meta.title,
        "workspace": s.meta.workspace,
        "side": r.side,
    }));
    Json(json!({"session": s.meta})).into_response()
}

#[derive(Debug, Deserialize)]
pub(crate) struct ForkSessionReq {
    /// 源会话（通常是主对话当前那个）。
    session_id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    side: bool,
    /// 排他截断下标：只复制源会话 `messages[..at]`；缺省（None）复制全部历史。
    /// 越界由 store 侧夹到源会话长度。
    #[serde(default)]
    at: Option<usize>,
    /// 覆盖 fork 目标工作区；缺省 / 空白 ⇒ 沿用源会话的工作区
    /// （由 store 侧空串回退实现，分支留在源项目下）。
    #[serde(default)]
    workspace: Option<String>,
}

/// 取请求里的非空（trim 后）工作区；空白 / 缺省返回 `None`，由调用侧回退。
fn fork_workspace_override(raw: &Option<String>) -> Option<&str> {
    match raw {
        Some(s) if !s.trim().is_empty() => Some(s.trim()),
        _ => None,
    }
}

/// 解析 fork 目标工作区：显式非空 override → 规范化后的覆盖值；
/// 缺省 / 空白 → 空串，交给 store 回退到源会话的工作区（分支留在源项目下）。
fn fork_target_workspace(
    raw: &Option<String>,
    fallback_ws: &str,
) -> String {
    match fork_workspace_override(raw) {
        Some(v) => resolve_requested_workspace(v, fallback_ws),
        None => String::new(),
    }
}

/// 标题缺省规则：与旧行为一致——空串统一记为 `"Side chat"`，非空原样保留。
fn fork_title(title: &str) -> String {
    if title.is_empty() { "Side chat".to_string() } else { title.to_string() }
}

/// POST /session/fork —— 复制一个会话给侧聊用：历史全带走，主对话不受影响。
pub(crate) async fn fork_session(
    State(state): State<SharedState>,
    Json(r): Json<ForkSessionReq>,
) -> Response {
    let fallback_ws = state.config.read().await.workspace.clone();
    // 不指定工作区时传空串：store 会沿用源会话的工作区，分支留在源项目下。
    let ws = fork_target_workspace(&r.workspace, &fallback_ws);
    let title = fork_title(&r.title);
    let (s, forked_at) = match state.store.fork(&r.session_id, &ws, &title, r.at).await {
        Some(v) => v,
        None => return server_error(format!("fork: source session {} not found", r.session_id)),
    };
    state.hub.publish(&s.meta.id, "session.start", json!({
        "sessionId": s.meta.id,
        "title": s.meta.title,
        "workspace": s.meta.workspace,
        "side": r.side,
        "forkedFrom": r.session_id,
    }));
    Json(json!({
        "session": s.meta,
        "forked_at": forked_at,
    })).into_response()
}

#[derive(Debug, Deserialize, Default)]
pub(crate) struct ToolEditReq {
    id: String,
    #[serde(default)]
    step: Option<usize>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    args: Option<serde_json::Value>,
    #[serde(default)]
    result: Option<String>,
    #[serde(default)]
    is_error: Option<bool>,
}

#[derive(Debug, Deserialize, Default)]
pub(crate) struct EditMessageReq {
    #[serde(default)]
    text: Option<String>,
    /// 结构化编辑：一次气泡里的工具调用 / 工具返回。缺省表示只改正文。
    #[serde(default)]
    tools: Option<Vec<ToolEditReq>>,
    /// Exclusive end of the edited range. Omitted = single message. The
    /// frontend sends the whole assistant-bubble group so its concatenated
    /// text folds into one blob (thinking / tool parts are preserved).
    #[serde(default)]
    to: Option<usize>,
}

/// POST /api/sessions/{id}/messages/{idx}/retry — 重新生成一条用户提问的回答。
///
/// 语义：**替换**，不是追加。删掉这条提问之后的整段（含后续轮次），让历史
/// 重新以这条提问收尾，再以空 prompt 重跑模型 —— 新回答落在原来的位置，
/// 不会在会话末尾凭空多出一条。idx 为存储下标。
pub(crate) async fn retry_message(
    State(state): State<SharedState>,
    Path((id, idx)): Path<(String, usize)>,
) -> Response {
    let msgs = state.store.messages(&id).await;
    let Some(m) = msgs.get(idx) else {
        return bad_request(&format!("message {idx} not found"));
    };
    if m.role != "user" {
        return bad_request("retry targets a user message");
    }
    let Some(q) = crate::session::message_text(&m.parts) else {
        return bad_request("message has no text to retry");
    };
    if q.trim().is_empty() {
        return bad_request("message has no text to retry");
    }
    // 截断这条提问之后的一切：留下「以提问收尾」的历史，模型自然会作答。
    // 旧实现是追加一条 hidden 指令 + 末尾再生成一条回答，看起来像凭空多
    // 出来一条 agent 消息，且原回答还留在上面。
    if let Err(e) = state
        .store
        .delete_range(&id, idx + 1, Some(msgs.len()))
        .await
    {
        return bad_request(&e.to_string());
    }
    // 权限模式沿用全局配置（与 /api/chat 无显式模式时一致），而不是
    // current_turn_options —— 唤醒/重试链会残留上一轮的 ask，把本该
    // 自动执行的工具卡进确认门。极简模式沿用会话自身保存的开关。
    let mode = state.config.read().await.permission_mode.clone();
    let minimal = state
        .store
        .load_readonly(&id)
        .await
        .map(|s| s.meta.minimal_mode)
        .unwrap_or(false);
    let opts = TurnOptions {
        permission_mode: mode,
        minimal_mode: minimal,
        ..TurnOptions::default()
    };
    match state.agent.start_turn(&id, "", Vec::new(), opts).await {
        Ok(turn_id) => Json(json!({"ok": true, "turnId": turn_id})).into_response(),
        Err(e) => bad_request(&e.to_string()),
    }
}

pub(crate) async fn edit_message(
    State(state): State<SharedState>,
    Path((id, idx)): Path<(String, usize)>,
    Json(r): Json<EditMessageReq>,
) -> Response {
    let res = match r.tools {
        None => {
            state
                .store
                .edit_message_text(&id, idx, r.to, r.text.as_deref().unwrap_or(""))
                .await
        }
        Some(list) => {
            let tools: Vec<crate::session::ToolEdit> = list
                .into_iter()
                .map(|t| crate::session::ToolEdit {
                    id: t.id,
                    step: t.step,
                    name: t.name,
                    args: t.args,
                    result: t.result,
                    is_error: t.is_error,
                })
                .collect();
            state
                .store
                .edit_message_parts(&id, idx, r.to, r.text.as_deref(), &tools)
                .await
        }
    };
    match res {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => bad_request(&e.to_string()),
    }
}

pub(crate) async fn delete_message(
    State(state): State<SharedState>,
    Path((id, idx)): Path<(String, usize)>,
) -> Response {
    match state.store.delete_message(&id, idx).await {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => bad_request(&e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct TruncateReq {
    #[serde(default)]
    from: usize,
    /// Exclusive end of the deleted range. Omitted = truncate to the end.
    #[serde(default)]
    to: Option<usize>,
}

pub(crate) async fn truncate_messages(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    Json(r): Json<TruncateReq>,
) -> Response {
    match state.store.delete_range(&id, r.from, r.to).await {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => bad_request(&e.to_string()),
    }
}

pub(crate) async fn session_messages(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    // `limit` 只取最近的消息（手机端首屏用）：一段对话里可能攒着几十 MB 的
    // 工具输出与内嵌图片，全量下发会让打开会话要好几秒。
    let limit: Option<usize> = q.get("limit").and_then(|v| v.parse().ok());
    let ui = q.get("ui").map(|v| v == "1" || v == "true").unwrap_or(false);
    let mut stored = state.store.messages(&id).await;
    if let Some(limit) = limit {
        if stored.len() > limit {
            stored = stored.split_off(stored.len() - limit);
        }
    }
    let turn_stats = state.store.turn_stats(&id).await;
    // 桌面 UI 重放时只需要 `messages`（含 displays），不需要 `neutral`；并且
    // 存储里的 Image 部件与 displays.data 是同一张截图的重复副本，UI 的
    // normParts 也根本不消费 Image。会话大到几十 MB 时，这两份重复内容会让
    // WebView 的 JSON 解析直接 OOM；`?ui=1` 专供界面使用，其他客户端仍走原格式。
    if ui {
        let snapshot = state.store.load_readonly(&id).await;
        let workspace = snapshot.as_ref().map(|s| s.meta.workspace.as_str()).unwrap_or_default();
        let minimal = snapshot.as_ref().map(|s| s.meta.minimal_mode).unwrap_or(false);
        let messages = stored.into_iter().map(compact_message_for_ui).collect::<Vec<_>>();
        // 压缩归档只下发元数据（id/created_at/folded/manual/summary），正文按需走
        // GET /api/sessions/{id}/compactions/{cid} 懒取——避免每次打开会话把全部
        // 归档正文塞进主 messages 响应（OOM 老问题）。
        let compactions = state.store.compaction_meta(&id).await;
        return Json(json!({"messages": messages, "turnStats": turn_stats,
            "compactions": compactions, "workspace": workspace, "minimalMode": minimal})).into_response();
    }
    // `neutral` 必须由已经裁过的 `stored` 来算：让 store 自己再读一遍全文
    // 会把刚省下的几十 MB 又发一次。
    let msgs = stored
        .iter()
        .filter_map(|m| match serde_json::from_value::<crate::provider::Msg>(m.parts.clone()) {
            Ok(msg) => Some(msg),
            Err(e) => {
                tracing::warn!("session {id}: dropping unparseable message (role {}): {e}", m.role);
                None
            }
        })
        .collect::<Vec<_>>();
    Json(json!({"messages": stored, "neutral": msgs, "turnStats": turn_stats})).into_response()
}

/// 读取某次上下文压缩的归档原文：`GET /api/sessions/{id}/compactions/{cid}`。
/// 返回被折叠的原始消息（走 compact_message_for_ui 瘦身，保留 displays 供 UI 原样
/// 重放思考 / 工具卡 / 附件）。归档不存在 → 404。
pub(crate) async fn session_compaction(
    State(state): State<SharedState>,
    Path((id, cid)): Path<(String, String)>,
) -> Response {
    match state.store.compaction_archive(&id, &cid).await {
        Some(mut a) => {
            a.messages = a.messages.into_iter().map(compact_message_for_ui).collect();
            Json(json!({"archive": a})).into_response()
        }
        None => (
            axum::http::StatusCode::NOT_FOUND,
            Json(json!({"error": format!("compaction archive {cid} not found in session {id}")})),
        )
            .into_response(),
    }
}

/// UI 专用消息瘦身：去掉 UI 忽略的 Image 部件（与 displays.data 重复），以及在
/// 已有 display 的情况下清空 ToolResult.content（full text 已包含在 display 里）。
fn compact_message_for_ui(mut m: crate::session::StoredMessage) -> crate::session::StoredMessage {
    let disp_has: Vec<bool> = m.displays.iter().map(|d| d.is_object()).collect();
    for key in ["User", "Assistant"] {
        let Some(arr) = m.parts.get_mut(key).and_then(|v| v.as_array_mut()) else { continue };
        arr.retain(|p| p.get("Image").is_none());
        if key != "User" || disp_has.is_empty() {
            continue;
        }
        let mut ri = 0usize;
        for p in arr.iter_mut() {
            let Some(tr) = p.get_mut("ToolResult") else { continue };
            if disp_has.get(ri).copied().unwrap_or(false) {
                if let Some(obj) = tr.as_object_mut() {
                    obj.insert("content".into(), serde_json::Value::String(String::new()));
                }
            }
            ri += 1;
        }
    }
    m
}

#[cfg(test)]
mod compact_ui_tests {
    use super::compact_message_for_ui;
    use crate::session::StoredMessage;
    use serde_json::json;

    fn compact(v: serde_json::Value) -> serde_json::Value {
        let m: StoredMessage = serde_json::from_value(v).unwrap();
        serde_json::to_value(compact_message_for_ui(m)).unwrap()
    }

    #[test]
    fn ui_payload_drops_duplicate_image_and_tool_text() {
        let out = compact(json!({
            "role": "user",
            "parts": { "User": [
                { "ToolResult": { "id": "c1", "content": "huge text", "is_error": false } },
                { "Image": { "media_type": "image/png", "data": "AAAA" } }
            ] },
            "displays": [{ "kind": "image", "media_type": "image/png", "data": "AAAA" }]
        }));
        let arr = out["parts"]["User"].as_array().unwrap();
        assert_eq!(arr.len(), 1, "duplicate Image part removed");
        assert_eq!(arr[0]["ToolResult"]["content"], "", "text moved to displays");
        assert_eq!(out["displays"][0]["data"], "AAAA", "display payload kept for UI");
    }

    #[test]
    fn ui_payload_keeps_tool_text_without_display() {
        let out = compact(json!({
            "role": "user",
            "parts": { "User": [
                { "ToolResult": { "id": "c1", "content": "keep me", "is_error": false } }
            ] },
            "displays": []
        }));
        assert_eq!(out["parts"]["User"][0]["ToolResult"]["content"], "keep me");
    }
}

#[cfg(test)]
mod fork_req_tests {
    use super::{fork_target_workspace, fork_title, fork_workspace_override, ForkSessionReq};
    use serde_json::json;

    #[test]
    fn fork_target_workspace_defaults_to_empty_for_store_inherit() {
        // 缺省 / 空白 override ⇒ 空串交给 store，由 store 沿用源会话工作区。
        assert_eq!(fork_target_workspace(&None, "C:\\cfg"), "");
        assert_eq!(fork_target_workspace(&Some("  ".into()), "C:\\cfg"), "");
        // 显式 override 仍走 resolve（不存在的路径回退到 fallback 配置工作区）。
        assert_eq!(
            fork_target_workspace(&Some("C:\\definitely-missing-dir-xyz".into()), "CFG"),
            "CFG"
        );
    }

    #[test]
    fn legacy_payload_parses_with_new_fields_defaulting_to_none() {
        // 旧客户端不带 `at` / `workspace`，必须仍能反序列化。
        let req: ForkSessionReq = serde_json::from_value(json!({
            "session_id": "s_legacy",
            "title": "",
            "side": true
        }))
        .unwrap();
        assert_eq!(req.session_id, "s_legacy");
        assert_eq!(req.title, "");
        assert!(req.side);
        assert!(req.at.is_none(), "at defaults to None");
        assert!(req.workspace.is_none(), "workspace defaults to None");
    }

    #[test]
    fn new_payload_keeps_at_and_workspace() {
        let req: ForkSessionReq = serde_json::from_value(json!({
            "session_id": "s_new",
            "title": "Notes",
            "side": false,
            "at": 2,
            "workspace": "C:\\repo"
        }))
        .unwrap();
        assert_eq!(req.at, Some(2));
        assert_eq!(req.workspace.as_deref(), Some("C:\\repo"));
    }

    #[test]
    fn workspace_override_ignores_blank_and_missing() {
        assert_eq!(fork_workspace_override(&None), None);
        assert_eq!(fork_workspace_override(&Some("   ".into())), None);
        assert_eq!(fork_workspace_override(&Some("".into())), None);
        assert_eq!(fork_workspace_override(&Some("  C:\\repo  ".into())), Some("C:\\repo"));
    }

    #[test]
    fn title_fallback_matches_legacy_side_chat_default() {
        assert_eq!(fork_title(""), "Side chat");
        assert_eq!(fork_title("My fork"), "My fork");
    }
}

pub(crate) async fn compact_session(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Response {
    let model = state.config.read().await.model.clone();
    match state.agent.compact_now(&id, &model).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => bad_request(&e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct GoalReq {
    /// "show" | "set" (default when objective is given) | "pause" | "resume" | "clear"
    #[serde(default)]
    action: String,
    #[serde(default)]
    objective: String,
}

pub(crate) async fn get_goal(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Response {
    let goal = state.store.get_goal(&id).await;
    Json(json!({"goal": goal})).into_response()
}

/// Debug endpoint: the exact `system` string the next turn on this session will
/// send to the provider (raw override / built-in + goal + plugin sections).
pub(crate) async fn session_prompt(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Response {
    let system = state.agent.system_preview(&id).await;
    let builtin = state
        .config
        .read()
        .await
        .system_prompt_raw
        .trim()
        .is_empty();
    Json(json!({"system": system, "builtin": builtin})).into_response()
}

pub(crate) async fn post_goal(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    Json(r): Json<GoalReq>,
) -> Response {
    if state.store.load(&id).await.is_none() {
        return bad_request("session not found");
    }
    let act = if r.action.is_empty() {
        if r.objective.trim().is_empty() {
            "show"
        } else {
            "set"
        }
    } else {
        r.action.as_str()
    };
    match act {
        "show" => {}
        "clear" => {
            let _ = state.store.set_goal(&id, None).await;
        }
        "pause" | "resume" => {
            match state.store.get_goal(&id).await {
                Some(mut g) => {
                    g.status = if act == "pause" { "paused" } else { "active" }.into();
                    if act == "resume" {
                        g.stalls = 0;
                    }
                    g.updated_at = crate::event::now_ms();
                    let _ = state.store.set_goal(&id, Some(g)).await;
                }
                None => return bad_request("no goal set"),
            }
        }
        _ => {
            let obj = r.objective.trim();
            if obj.is_empty() {
                return bad_request("objective is required");
            }
            if obj.len() > 4000 {
                return bad_request("objective too long (max 4000 chars)");
            }
            let _ = state
                .store
                .set_goal(&id, Some(crate::session::GoalState::new(obj)))
                .await;
        }
    }
    let goal = state.store.get_goal(&id).await;
    state.hub.publish(&id, "goal", json!({"goal": goal}));
    Json(json!({"goal": goal})).into_response()
}

// ------------------------------------------------------------------ plan mode

/// GET /api/sessions/{id}/plan — 当前计划草稿与全部历史版本。
pub(crate) async fn get_plan(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Response {
    let plan = state.store.get_plan(&id).await;
    Json(json!({"plan": plan})).into_response()
}

#[derive(Debug, Deserialize)]
pub(crate) struct PlanFeedbackReq {
    #[serde(default)]
    feedback: String,
}

/// POST /api/sessions/{id}/plan/approve — 批准当前版本，退出计划模式，
/// 后端内部自动发起一轮执行（把已批准计划作为上下文交给 agent）。
pub(crate) async fn post_plan_approve(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Response {
    if state.store.load(&id).await.is_none() {
        return bad_request("session not found");
    }
    let mut plan = state.store.get_plan(&id).await.unwrap_or_default();
    let Some(cur) = plan.current_version() else {
        return bad_request("no plan submitted yet");
    };
    if cur.status != "pending" {
        return bad_request("current plan is not pending approval");
    }
    let markdown = cur.markdown.clone();
    let version = cur.version;
    plan.active = false;
    if let Some(cur) = plan.versions.get_mut(plan.current) {
        cur.status = "approved".into();
        cur.updated_at = crate::event::now_ms();
    }
    let _ = state.store.set_plan(&id, Some(plan.clone())).await;
    state.hub.publish(&id, "plan.update", json!({"plan": plan, "version": version}));

    if state.agent.is_running(&id).await {
        return (
            StatusCode::CONFLICT,
            Json(json!({"error": "session busy", "plan": plan})),
        )
            .into_response();
    }
    let prompt = format!(
        "用户已批准以下计划（v{version}）。请按计划开始执行：\n\n{markdown}"
    );
    let mut opts = TurnOptions::default();
    opts.plan_mode = false;
    match state.agent.start_turn(&id, &prompt, Vec::new(), opts).await {
        Ok(turn_id) => Json(json!({"plan": plan, "turnId": turn_id})).into_response(),
        Err(e) => (StatusCode::CONFLICT, Json(json!({"error": e.to_string()}))).into_response(),
    }
}

/// POST /api/sessions/{id}/plan/changes — 用户要求修改计划：把反馈回传 agent，
/// 修订轮仍在计划模式内；新版本由 agent 经 submit_plan 提交。
pub(crate) async fn post_plan_changes(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    Json(r): Json<PlanFeedbackReq>,
) -> Response {
    let feedback = r.feedback.trim().to_string();
    if feedback.is_empty() {
        return bad_request("feedback is required");
    }
    if feedback.len() > 4000 {
        return bad_request("feedback too long (max 4000 chars)");
    }
    if state.store.load(&id).await.is_none() {
        return bad_request("session not found");
    }
    let mut plan = state.store.get_plan(&id).await.unwrap_or_default();
    let Some(cur) = plan.current_version() else {
        return bad_request("no plan submitted yet");
    };
    if cur.status != "pending" {
        return bad_request("current plan is not pending approval");
    }
    plan.active = true;
    if let Some(cur) = plan.versions.get_mut(plan.current) {
        cur.status = "changes_requested".into();
        cur.feedback = feedback.clone();
        cur.updated_at = crate::event::now_ms();
    }
    let _ = state.store.set_plan(&id, Some(plan.clone())).await;
    state.hub.publish(&id, "plan.update", json!({"plan": plan}));

    if state.agent.is_running(&id).await {
        return (
            StatusCode::CONFLICT,
            Json(json!({"error": "session busy", "plan": plan})),
        )
            .into_response();
    }
    let prompt = format!(
        "用户对你提交的计划提出了修改意见：\n\n{feedback}\n\n请在计划模式内重新探索并修订计划，完成后用 submit_plan 提交新版本。"
    );
    let mut opts = TurnOptions::default();
    opts.plan_mode = true;
    match state.agent.start_turn(&id, &prompt, Vec::new(), opts).await {
        Ok(turn_id) => Json(json!({"plan": plan, "turnId": turn_id})).into_response(),
        Err(e) => (StatusCode::CONFLICT, Json(json!({"error": e.to_string()}))).into_response(),
    }
}

/// POST /api/sessions/{id}/plan/exit — 退出计划模式（不批准当前计划）。
/// 历史版本保留，前端可继续查看。
pub(crate) async fn post_plan_exit(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Response {
    if state.store.load(&id).await.is_none() {
        return bad_request("session not found");
    }
    let mut plan = state.store.get_plan(&id).await.unwrap_or_default();
    plan.active = false;
    let _ = state.store.set_plan(&id, Some(plan.clone())).await;
    state.hub.publish(&id, "plan.update", json!({"plan": plan}));
    Json(json!({"plan": plan})).into_response()
}

#[derive(Debug, Deserialize)]
pub(crate) struct PatchSession {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    pinned: Option<bool>,
    #[serde(default)]
    archived: Option<bool>,
    #[serde(default)]
    group: Option<String>,
    /// 侧栏状态小球的「未读」位：进会话时前端 PATCH false 消费。
    #[serde(default)]
    dot: Option<bool>,
    /// 极简模式开关（会话级）。
    #[serde(default)]
    minimal_mode: Option<bool>,
}

pub(crate) async fn patch_session(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    Json(r): Json<PatchSession>,
) -> Response {
    let res = state
        .store
        .update_meta(&id, |m| {
            if let Some(t) = &r.title {
                if !t.is_empty() {
                    m.title = t.clone();
                }
            }
            if let Some(p) = r.pinned {
                m.pinned = p;
            }
            if let Some(a) = r.archived {
                m.archived = a;
            }
            if let Some(g) = &r.group {
                m.group = g.clone();
            }
            if let Some(d) = r.dot {
                m.dot = d;
            }
            if let Some(mn) = r.minimal_mode {
                m.minimal_mode = mn;
            }
        })
        .await;
    match res {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => server_error(e),
    }
}

pub(crate) async fn delete_session(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Response {
    match state.store.delete(&id).await {
        Ok(()) => {
            state.agent.forget_stats(&id).await;
            Json(json!({"ok": true})).into_response()
        }
        Err(e) => server_error(e),
    }
}

/// GET /api/sessions/export — 全部会话打包为单个 JSON（备份/迁移用）。
pub(crate) async fn export_sessions(State(state): State<SharedState>) -> Response {
    use axum::http::header;
    let mut out: Vec<Value> = Vec::new();
    for s in state.store.list("").await {
        // 导出是批量只读路径：走 load_readonly，不把全部会话常驻进内存。
        if let Some(full) = state.store.load_readonly(&s.id).await {
            if let Ok(v) = serde_json::to_value(&full) {
                out.push(v);
            }
        }
    }
    let body = serde_json::to_vec(&json!({
        "app": "Parable",
        "exported_at": crate::event::now_ms(),
        "count": out.len(),
        "sessions": out,
    }))
    .unwrap_or_else(|_| b"{}".to_vec());
    let filename = format!(
        "parable-sessions-{}.json",
        chrono::Local::now().format("%Y%m%d-%H%M%S")
    );
    // HeaderValue::from_str 代替 Box::leak：此前为满足 &'static 约束把
    // Content-Disposition 泄漏进进程终身堆，每次导出漏一份，改 owned 值即消。
    let disposition = HeaderValue::from_str(&format!("attachment; filename=\"{filename}\""))
        .unwrap_or_else(|_| HeaderValue::from_static("attachment"));
    (
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("application/json; charset=utf-8")),
            (header::CONTENT_DISPOSITION, disposition),
        ],
        body,
    )
        .into_response()
}

/// POST /api/sessions/import —— 导入导出文件里的会话。
///
/// 与 `/sessions/export` 对称：接受同一个 `{app, sessions:[…]}` 信封，
/// 也接受裸数组与单个会话对象（用户手改过的文件、别的版本导出的文件）。
///
/// 三条规则，都是为了「导入不能破坏现有数据」：
///  1. **ID 冲突就换新 ID**，不覆盖本地已有会话（`rename: true` 开关）；
///  2. **跳过而不是中止**：一条会话坏了，其余照常导入，最后一次性报告
///     成功几条、跳过几条以及每条的原因；
///  3. **消息逐条做结构校验**，缺 `role`/`parts` 的条目丢弃，不让坏消息
///     进存储——它会一直卡在重放与模型历史里。
pub(crate) async fn import_sessions(
    State(state): State<SharedState>,
    Json(body): Json<Value>,
) -> Response {
    // 三种可接受形状 → 统一的 Vec<Value>
    let raw_sessions: Vec<Value> = if let Some(arr) = body.get("sessions").and_then(|s| s.as_array()) {
        arr.clone()
    } else if let Some(arr) = body.as_array() {
        arr.clone()
    } else if body.get("messages").is_some() || body.get("id").is_some() {
        vec![body.clone()]
    } else {
        return bad_request(
            "expected an export envelope (`sessions: [...]`), an array of sessions, or one session object",
        );
    };
    if raw_sessions.is_empty() {
        return bad_request("the file contains no sessions");
    }

    let existing: std::collections::HashSet<String> =
        state.store.list("").await.into_iter().map(|s| s.id).collect();
    let mut imported = 0usize;
    let mut renamed = 0usize;
    let mut skipped: Vec<String> = Vec::new();
    let mut used: std::collections::HashSet<String> = existing.clone();
    let mut ids_out: Vec<String> = Vec::new();

    for (i, raw) in raw_sessions.iter().enumerate() {
        // 反序列化成 Session；旧版本缺字段靠 serde default 补齐。
        let mut s: crate::session::Session = match serde_json::from_value(raw.clone()) {
            Ok(v) => v,
            Err(e) => {
                skipped.push(format!("#{}: not a valid session ({e})", i + 1));
                continue;
            }
        };
        // 消息级校验：role 必须存在且非空，parts 必须是对象/数组。
        let before = s.messages.len();
        s.messages.retain(|m| {
            !m.role.trim().is_empty()
                && (m.parts.is_object() || m.parts.is_array() || !m.parts.is_null())
        });
        let dropped = before - s.messages.len();
        if s.messages.is_empty() && before > 0 {
            skipped.push(format!("#{}: every message was malformed", i + 1));
            continue;
        }

        // ID 冲突或含路径穿越字符 → 重新生成一个，绝不覆盖本地会话。
        // C-06：id 只允许字母数字 `-_`，防 `../` 经 path_for 写出 sessions 根目录。
        let mut id = s.meta.id.trim().to_string();
        if id.is_empty() || !valid_session_id(&id) || used.contains(&id) {
            let fresh = format!(
                "s_{}",
                &uuid::Uuid::new_v4().simple().to_string()[..12]
            );
            if !id.is_empty() {
                renamed += 1;
            }
            id = fresh;
        }
        used.insert(id.clone());
        s.meta.id = id.clone();
        // 归档/置顶状态不随导入带进来：用户导入的是内容，不是本地视图状态。
        s.meta.archived = false;
        s.meta.pinned = false;
        // 运行中的 pending 队列是瞬态，导入后不应自动开跑。
        s.pending.clear();
        if s.meta.title.trim().is_empty() {
            s.meta.title = "Imported chat".into();
        }

        match state.store.insert_full(s.clone()).await {
            Ok(()) => {
                imported += 1;
                ids_out.push(id);
                let mut note = format!("imported `{}` ({} messages)", s.meta.title, s.messages.len());
                if dropped > 0 {
                    note.push_str(&format!(", dropped {dropped} malformed message(s)"));
                }
                tracing::info!("session import: {note}");
            }
            Err(e) => skipped.push(format!("#{}: {e}", i + 1)),
        }
    }

    Json(json!({
        "ok": true,
        "imported": imported,
        "renamed": renamed,
        "skipped": skipped,
        "sessionIds": ids_out,
    }))
    .into_response()
}

/// POST /api/sessions/clear-all — 删除全部会话（危险区，前端二次确认）。
pub(crate) async fn clear_all_sessions(State(state): State<SharedState>) -> Response {
    let list = state.store.list("").await;
    let mut n = 0usize;
    for s in &list {
        if state.store.delete(&s.id).await.is_ok() {
            state.agent.forget_stats(&s.id).await;
            n += 1;
        }
    }
    Json(json!({"ok": true, "deleted": n})).into_response()
}

/// GET /api/sessions/{id}/checkpoints — 该会话的全部文件检查点（带逐文件
/// 状态与增删统计；已回退的 turn 盘上内容等于快照，状态为 unchanged）。
pub(crate) async fn list_checkpoints(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Response {
    let list = state.agent.checkpoints.list_detail(&id).await;
    Json(json!({"checkpoints": list})).into_response()
}

/// GET /api/sessions/{id}/checkpoint-diff?turn=&path= — 单文件的审查 diff
/// （快照 vs 当前盘上内容，行级、长段未变更区已折叠）。
pub(crate) async fn checkpoint_diff(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let Some(turn) = q.get("turn").cloned() else {
        return server_error("checkpoint-diff: missing turn");
    };
    let Some(path) = q.get("path").cloned() else {
        return server_error("checkpoint-diff: missing path");
    };
    // full=1：不折叠未变更区，改动审查侧栏展示完整文件 + 增减行标记
    let full = q.get("full").map(|v| v == "1" || v == "true").unwrap_or(false);
    match state.agent.checkpoints.diff_for(&id, &turn, &path, full).await {
        Some((status, added, removed, lines)) => {
            Json(json!({"status": status, "added": added, "removed": removed, "lines": lines}))
                .into_response()
        }
        None => server_error("checkpoint-diff: no checkpoint for this turn/path"),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct RewindReq {
    turn: String,
}

/// POST /api/sessions/{id}/rewind — 回退某 turn 的文件改动。
pub(crate) async fn rewind_session(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    Json(r): Json<RewindReq>,
) -> Response {
    match state.agent.checkpoints.restore(&id, &r.turn).await {
        Ok(files) => Json(json!({"ok": true, "files": files})).into_response(),
        Err(e) => server_error(e),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct ArchiveReq {
    /// Stop a running turn before archiving (dsh's `stopActivity`).
    #[serde(default)]
    stop: bool,
}

pub(crate) async fn archive_session(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    Json(r): Json<ArchiveReq>,
) -> Response {
    match state.agent.archive_session(&id, r.stop).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => server_error(e),
    }
}

pub(crate) async fn unarchive_session(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Response {
    match state.agent.unarchive_session(&id).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => server_error(e),
    }
}

