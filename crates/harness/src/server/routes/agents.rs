//! 本模块由 `server.rs` 拆分而来：只放 HTTP handler 与它们的请求/响应类型。
//! 鉴权已由 `crate::server::auth_guard` 在路由层统一完成，这里不再各自校验 token。

use crate::server::*;


pub(crate) async fn list_agent_defs(
    State(state): State<SharedState>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let ws = workspace_of(&state).await;
    let scope = q.get("scope").map(|s| s.as_str());
    let listing = crate::agents::list(&ws, scope);
    Json(json!({
        "agents": listing.agents,
        "problems": listing.problems,
        "roots": {
            "user": crate::agents::user_dir().display().to_string(),
            "project": crate::agents::project_dir(&ws).display().to_string(),
        }
    }))
    .into_response()
}

pub(crate) async fn save_agent_def(
    State(state): State<SharedState>,
    Json(input): Json<crate::agents::AgentInput>,
) -> Response {
    let ws = workspace_of(&state).await;
    match crate::agents::save(&ws, &input) {
        Ok(d) => Json(json!({"ok": true, "agent": d})).into_response(),
        Err(e) => bad_request(&e.to_string()),
    }
}

pub(crate) async fn delete_agent_def(
    State(state): State<SharedState>,
    axum::extract::Path((scope, id)): axum::extract::Path<(String, String)>,
) -> Response {
    let ws = workspace_of(&state).await;
    match crate::agents::remove(&ws, &scope, &id) {
        Ok(removed) => Json(json!({"ok": true, "removed": removed})).into_response(),
        Err(e) => bad_request(&e.to_string()),
    }
}

pub(crate) async fn toggle_agent_def(
    State(state): State<SharedState>,
    axum::extract::Path((scope, id)): axum::extract::Path<(String, String)>,
    Json(v): Json<Value>,
) -> Response {
    let enabled = v.get("enabled").and_then(|x| x.as_bool()).unwrap_or(true);
    let ws = workspace_of(&state).await;
    match crate::agents::set_enabled(&ws, &scope, &id, enabled) {
        Ok(ok) => Json(json!({"ok": ok})).into_response(),
        Err(crate::HarnessError::NotFound(_)) => not_found(&format!("agent {id}")),
        Err(e) => bad_request(&e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct AgentRunReq {
    session_id: String,
    /// Profile id or name (智能体库).
    name: String,
    /// The task the launched child should carry out.
    task: String,
}

/// Launch a saved agent profile directly from the team page: spawn a child on
/// the given session's tree wearing the profile's name/persona/model/tools.
pub(crate) async fn run_agent_def(
    State(state): State<SharedState>,
    Json(r): Json<AgentRunReq>,
) -> Response {
    if r.task.trim().is_empty() {
        return bad_request("task must not be empty");
    }
    let ws = workspace_of(&state).await;
    let Some(def) = crate::agents::find(&ws, &r.name) else {
        return not_found(&format!("agent {}", r.name));
    };
    if !def.enabled {
        return bad_request(&format!("agent {} is disabled", def.name));
    }
    let starter: std::sync::Arc<dyn crate::tools::TurnStarter> =
        std::sync::Arc::new(state.agent.clone());
    let req = crate::subagent::SpawnRequest {
        label: def.name.clone(),
        name: Some(def.name.clone()),
        task: r.task,
        cwd: None,
        seed_history: false,
        model: def.model.clone(),
        system_prompt: def.system_prompt.clone(),
        tools: def.tools.clone(),
        delivery: Some(crate::subagent::Delivery::Parent),
    };
    match state
        .subagents
        .spawn(starter, &r.session_id, &ws.to_string_lossy(), req)
        .await
    {
        Ok(id) => Json(json!({"ok": true, "agentId": id, "name": def.name})).into_response(),
        Err(e) => server_error(e),
    }
}

/// The workspace the agent is working in, resolved fresh each call so a
/// workspace switch is picked up without a restart.
pub(crate) async fn workspace_of(state: &SharedState) -> std::path::PathBuf {
    let w = state.config.read().await.workspace.clone();
    if w.trim().is_empty() {
        std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."))
    } else {
        std::path::PathBuf::from(w)
    }
}

/// C-21：规范化并校验会话工作区。相对路径按当前目录解析；不存在/不可读则回退默认工作区，
/// 避免把一个拼错或已删除的路径串写进会话元数据，导致后续工具在错误根目录下运行。
pub(crate) fn resolve_requested_workspace(requested: &str, fallback: &str) -> String {
    let raw = requested.trim();
    if raw.is_empty() {
        return fallback.to_string();
    }
    let p = std::path::PathBuf::from(raw);
    let abs = if p.is_absolute() {
        p
    } else {
        std::env::current_dir().unwrap_or_default().join(p)
    };
    match abs.canonicalize() {
        Ok(real) if real.is_dir() => {
            crate::config::strip_verbatim_prefix(&real.to_string_lossy())
        }
        _ => {
            tracing::warn!("workspace `{raw}` 不存在或不可读，回退默认工作区");
            fallback.to_string()
        }
    }
}

///
/// `?session=<id>` scopes the listing to that session's tree. Without it the
/// whole process-wide catalogue is returned — the old behaviour, which leaked
/// other conversations' subagents into this one.
pub(crate) async fn list_agents(
    State(state): State<SharedState>,
    Query(q): Query<SessionQuery>,
) -> Response {
    let kids = match q.session {
        Some(sid) if !sid.is_empty() => {
            let root = root_of(&state, &sid).await;
            state.subagents.tree(&root).await
        }
        _ => state.subagents.list().await,
    };
    Json(json!({"agents": kids})).into_response()
}

/// The root session of the tree `session_id` belongs to.
pub(crate) async fn root_of(state: &SharedState, session_id: &str) -> String {
    match state.subagents.catalog.find_by_session(session_id).await {
        Some(child) => child.root_session,
        None => session_id.to_string(),
    }
}

pub(crate) async fn interrupt_agent(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Response {
    // 面板请求不带调用方会话：先查出子代理所属根，再在其子树内中断。
    let root = state
        .subagents
        .resolve_any(&id)
        .await
        .map(|c| c.root_session)
        .unwrap_or_else(|| id.clone());
    let ok = state.subagents.interrupt(&root, &id).await;
    Json(json!({"interrupted": ok})).into_response()
}

#[derive(Debug, Deserialize)]
pub(crate) struct AgentSayReq {
    text: String,
    #[serde(default)]
    attachments: Vec<crate::agent::Attachment>,
    /// 与 /api/chat 的字段一致：空则按全局配置。
    #[serde(default)]
    model: String,
    #[serde(default)]
    permission_mode: String,
    #[serde(default)]
    thinking_level: Option<u32>,
    #[serde(default)]
    plan_mode: bool,
}

/// POST /api/agents/{id}/say — 向子代理发消息。uid=197610(eason) gid=197121 groups=197121 接受子代理 id 或其
/// 子会话 id（前端面板手头只有会话 id）。运行中注入 steering，已收尾
/// 则续开新轮（子会话历史完整保留）。
pub(crate) async fn agent_say(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    Json(r): Json<AgentSayReq>,
) -> Response {
    // C-11：与 /api/chat 同一套 permission_mode 白名单，非法值直接 400。
    if !r.permission_mode.is_empty()
        && !crate::config::PERMISSION_MODES.contains(&r.permission_mode.as_str())
    {
        return bad_request("permission_mode must be ask|ws|full");
    }
    let mut opts = TurnOptions::default();
    if !r.model.is_empty() {
        opts.model_sel = r.model.clone();
    }
    if !r.permission_mode.is_empty() {
        opts.permission_mode = r.permission_mode.clone();
    }
    if let Some(l) = r.thinking_level {
        opts.thinking_level = l;
    }
    opts.plan_mode = r.plan_mode;
    // 面板请求不带调用方会话：先查出子代理所属根，再在其子树内投递消息。
    let root = state
        .subagents
        .resolve_any(&id)
        .await
        .map(|c| c.root_session)
        .unwrap_or_else(|| id.clone());
    match state.subagents.say(&root, &id, &r.text, r.attachments, opts).await {
        Ok((agent_id, session_id, delivered)) => Json(json!({
            "ok": true, "agentId": agent_id, "sessionId": session_id, "delivered": delivered,
        }))
        .into_response(),
        Err(e) => server_error(e),
    }
}

/// The board and roster of one agent tree.
pub(crate) async fn get_team(
    State(state): State<SharedState>,
    Query(q): Query<SessionQuery>,
) -> Response {
    let sid = match q.session {
        Some(s) if !s.is_empty() => s,
        _ => return bad_request("`session` query parameter is required"),
    };
    let root = root_of(&state, &sid).await;
    let board = state.store.get_team(&root).await;
    let members = state.subagents.tree(&root).await;
    Json(json!({
        "root": root,
        "enabled": board.as_ref().map(|b| b.enabled).unwrap_or(false),
        "tasks": board.as_ref().map(crate::team::board_view).unwrap_or_default(),
        "members": members,
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
pub(crate) struct TeamModeReq {
    session_id: String,
    enabled: bool,
}

/// Turn team mode on or off for the tree rooted at `session_id`.
///
/// Only the root may change it: a member's mode would be a second, divergent
/// copy of the same decision.
pub(crate) async fn set_team_mode(
    State(state): State<SharedState>,
    Json(r): Json<TeamModeReq>,
) -> Response {
    let root = root_of(&state, &r.session_id).await;
    if root != r.session_id {
        return bad_request("team mode can only be changed from the root session");
    }
    let mut board = state
        .store
        .get_team(&root)
        .await
        .unwrap_or_else(crate::team::TeamState::new);
    board.enabled = r.enabled;
    if let Err(e) = state.store.set_team(&root, Some(board)).await {
        return server_error(e);
    }
    state.hub.publish(
        &root,
        "team.mode",
        json!({"enabled": r.enabled}),
    );
    Json(json!({"enabled": r.enabled})).into_response()
}

#[derive(Debug, Deserialize)]
pub(crate) struct TeamTaskReq {
    session_id: String,
    subject: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    blocked_by: Vec<String>,
    #[serde(default)]
    write_scopes: Vec<String>,
}

/// Create one task on the shared board.
pub(crate) async fn create_team_task(
    State(state): State<SharedState>,
    Json(r): Json<TeamTaskReq>,
) -> Response {
    let root = root_of(&state, &r.session_id).await;
    // T-01：整板读-改-写放在 per-root 锁内，并发 create/update 不互相覆盖。
    let board_lock = state.store.team_lock(&root).await;
    let _board_guard = board_lock.lock().await;
    let mut board = match state.store.get_team(&root).await {
        Some(b) if b.enabled => b,
        _ => return bad_request("agent teams are not enabled for this session"),
    };
    let caller = crate::team::Caller {
        session_id: r.session_id.clone(),
        name: state
            .subagents
            .catalog
            .find_by_session(&r.session_id)
            .await
            .map(|c| c.name)
            .unwrap_or_else(|| "lead".to_string()),
        root_id: root.clone(),
        is_lead: r.session_id == root,
    };
    let req = crate::team::CreateTask {
        subject: r.subject,
        description: r.description,
        blocked_by: r.blocked_by,
        write_scopes: r.write_scopes,
    };
    let view = match crate::team::create_task(&mut board, &caller, &req) {
        Ok(v) => v,
        Err(e) => return bad_request(&e.to_string()),
    };
    if let Err(e) = state.store.set_team(&root, Some(board)).await {
        return server_error(e);
    }
    state.hub.publish(
        &root,
        "team.task",
        json!({"taskId": view.id, "status": view.status.as_str(), "revision": view.revision}),
    );
    Json(json!({"task": view})).into_response()
}

#[derive(Debug, Deserialize)]
pub(crate) struct TeamTaskUpdateReq {
    session_id: String,
    expected_revision: u64,
    action: String,
    #[serde(default)]
    subject: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    blocked_by: Option<Vec<String>>,
    #[serde(default)]
    write_scopes: Option<Vec<String>>,
    #[serde(default)]
    owner: Option<String>,
}

/// Apply one compare-and-set transition to a shared task.
pub(crate) async fn update_team_task(
    State(state): State<SharedState>,
    Path(task_id): Path<String>,
    Json(r): Json<TeamTaskUpdateReq>,
) -> Response {
    let action = match crate::team::TaskAction::parse(&r.action) {
        Some(a) => a,
        None => return bad_request("unknown action; expected claim | release | edit | set_dependencies | complete | reopen | reassign | delete"),
    };
    let root = root_of(&state, &r.session_id).await;
    // T-01：整板读-改-写放在 per-root 锁内，并发 create/update 不互相覆盖。
    let board_lock = state.store.team_lock(&root).await;
    let _board_guard = board_lock.lock().await;
    let mut board = match state.store.get_team(&root).await {
        Some(b) if b.enabled => b,
        _ => return bad_request("agent teams are not enabled for this session"),
    };
    // The owner is named; resolve it to a session id inside this tree.
    let (owner_id, owner_name) = match r.owner.as_deref() {
        Some(name) if !name.is_empty() => match state
            .subagents
            .tree(&root)
            .await
            .into_iter()
            .find(|c| c.name == name || c.id == name)
        {
            Some(c) => (Some(c.session_id), Some(c.name)),
            None => return bad_request(&format!("no agent named `{name}` in this team")),
        },
        _ => (None, None),
    };
    let caller = crate::team::Caller {
        session_id: r.session_id.clone(),
        name: state
            .subagents
            .catalog
            .find_by_session(&r.session_id)
            .await
            .map(|c| c.name)
            .unwrap_or_else(|| "lead".to_string()),
        root_id: root.clone(),
        is_lead: r.session_id == root,
    };
    let req = crate::team::UpdateTask {
        task_id,
        expected_revision: r.expected_revision,
        action,
        subject: r.subject,
        description: r.description,
        blocked_by: r.blocked_by,
        write_scopes: r.write_scopes,
        owner: owner_id,
        owner_name,
    };
    let view = match crate::team::update_task(&mut board, &caller, &req) {
        Ok(v) => v,
        Err(e) => return bad_request(&e.to_string()),
    };
    if let Err(e) = state.store.set_team(&root, Some(board)).await {
        return server_error(e);
    }
    state.hub.publish(
        &root,
        "team.task",
        json!({"taskId": view.id, "status": view.status.as_str(), "revision": view.revision}),
    );
    Json(json!({"task": view})).into_response()
}



// ===== ported from main (restored during 2026-12-05 merge repair) =====
// restore_masked_pairs 已上移到 crate::config（automation.rs 与 tools/mod.rs 共用）。

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requested_workspace_drops_windows_verbatim_prefix() {
        let dir = std::env::temp_dir();
        let got = resolve_requested_workspace(&dir.to_string_lossy(), "");
        assert!(!got.starts_with(r"\\?\"), "verbatim prefix leaked: {got}");
        let canon = std::fs::canonicalize(&dir).unwrap();
        assert_eq!(
            got,
            crate::config::strip_verbatim_prefix(&canon.to_string_lossy())
        );
    }
}
