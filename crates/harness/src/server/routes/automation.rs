//! 本模块由 `server.rs` 拆分而来：只放 HTTP handler 与它们的请求/响应类型。
//! 鉴权已由 `crate::server::auth_guard` 在路由层统一完成，这里不再各自校验 token。

use crate::server::*;


pub(crate) async fn list_plugins(
) -> Response {
    let store = crate::plugin::PluginStore::new();
    Json(json!({"plugins": store.scan()})).into_response()
}

pub(crate) async fn toggle_plugin(
    Path(id): Path<String>,
) -> Response {
    let store = crate::plugin::PluginStore::new();
    match store.toggle(&id) {
        Ok(enabled) => Json(json!({"ok": true, "enabled": enabled})).into_response(),
        Err(e) => bad_request(&e.to_string()),
    }
}

pub(crate) async fn delete_plugin(
    Path(id): Path<String>,
) -> Response {
    let store = crate::plugin::PluginStore::new();
    match store.delete(&id) {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => bad_request(&e.to_string()),
    }
}

/// GET /api/mcp — 配置 + 各服务器实时状态。
pub(crate) async fn mcp_state(State(state): State<SharedState>) -> Response {
    let cfg = state.config.read().await;
    let servers = cfg.mcp_servers.clone();
    drop(cfg);
    let status = state.agent.mcp.list_status().await;
    Json(json!({"servers": servers, "status": status})).into_response()
}

#[derive(Debug, Deserialize)]
pub(crate) struct McpSaveReq {
    servers: Vec<crate::mcp::McpServerConfig>,
}

/// POST /api/mcp — 保存服务器清单并应用到管理器（移除的杀进程）。
pub(crate) async fn mcp_save(
    State(state): State<SharedState>,
    Json(r): Json<McpSaveReq>,
) -> Response {
    {
        let mut cfg = state.config.write().await;
        cfg.refresh_from_disk();
        cfg.mcp_servers = r.servers.clone();
        if let Err(e) = cfg.save() {
            return server_error(e);
        }
    }
    state.agent.mcp.set_servers(r.servers).await;
    let status = state.agent.mcp.list_status().await;
    Json(json!({"ok": true, "status": status})).into_response()
}

#[derive(Debug, Deserialize)]
pub(crate) struct McpConnectReq {
    id: String,
}

/// POST /api/mcp/connect — 显式连接一台服务器并拉工具清单。
pub(crate) async fn mcp_connect(
    State(state): State<SharedState>,
    Json(r): Json<McpConnectReq>,
) -> Response {
    if let Err(e) = state.agent.mcp.connect(&r.id).await {
        return server_error(e);
    }
    let status = state.agent.mcp.list_status().await;
    Json(json!({"ok": true, "status": status})).into_response()
}

pub(crate) async fn list_tasks(State(state): State<SharedState>) -> Response {
    let tasks = state.schedule.store().list().await;
    Json(json!({"tasks": tasks})).into_response()
}

#[derive(Debug, Deserialize)]
pub(crate) struct CreateTaskReq {
    name: String,
    #[serde(default)]
    prompt: String,
    /// `{"kind":"agent"}`（默认）或 `{"kind":"shell","command":"…"}`。
    #[serde(default)]
    action: Option<Value>,
    /// 触发时用哪个模型（`provider/model`）；空 = 跟随全局。
    #[serde(default)]
    model: String,
    timing: crate::schedule::Timing,
    /// Either the plain string `existing` / `reuse` / `new`, or the tagged form
    /// `{"kind":"existing","session_id":"..."}`.
    #[serde(default)]
    target: Option<Value>,
    #[serde(default)]
    session_id: String,
}

/// 把请求里的 action 解析成 `TaskAction`；缺省 = 投递提示词（老客户端不变）。
pub(crate) fn parse_action(v: Option<&Value>) -> crate::schedule::TaskAction {
    use crate::schedule::TaskAction;
    let Some(obj) = v.and_then(|x| x.as_object()) else {
        return TaskAction::Agent;
    };
    match obj.get("kind").and_then(|k| k.as_str()) {
        Some("shell") => TaskAction::Shell {
            command: obj
                .get("command")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string(),
        },
        _ => TaskAction::Agent,
    }
}

pub(crate) fn parse_target(v: Option<&Value>, fallback_session: &str) -> crate::schedule::Target {
    use crate::schedule::Target;
    match v {
        Some(Value::String(s)) => match s.as_str() {
            "existing" => Target::Existing {
                session_id: fallback_session.to_string(),
            },
            "new" => Target::NewEachTime,
            _ => Target::Reuse,
        },
        Some(obj) => {
            if obj.get("kind").and_then(|k| k.as_str()) == Some("existing") {
                Target::Existing {
                    session_id: obj
                        .get("session_id")
                        .and_then(|x| x.as_str())
                        .unwrap_or(fallback_session)
                        .to_string(),
                }
            } else if obj.get("kind").and_then(|k| k.as_str()) == Some("new_each_time") {
                Target::NewEachTime
            } else {
                Target::Reuse
            }
        }
        None => {
            if fallback_session.is_empty() {
                Target::Reuse
            } else {
                Target::Existing {
                    session_id: fallback_session.to_string(),
                }
            }
        }
    }
}

pub(crate) async fn create_task(
    State(state): State<SharedState>,
    Json(r): Json<CreateTaskReq>,
) -> Response {
    let target = parse_target(r.target.as_ref(), &r.session_id);
    let action = parse_action(r.action.as_ref());
    match state
        .schedule
        .create(r.name, r.prompt, action, r.model, r.timing, target)
        .await
    {
        Ok(t) => Json(json!(t)).into_response(),
        Err(e) => bad_request(&e.to_string()),
    }
}

pub(crate) async fn get_task(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Response {
    match state.schedule.store().get(&id).await {
        Some(t) => Json(json!(t)).into_response(),
        None => bad_request("unknown task"),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct EditTaskReq {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    timing: Option<crate::schedule::Timing>,
    #[serde(default)]
    action: Option<String>,
}

pub(crate) async fn edit_task(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    Json(r): Json<EditTaskReq>,
) -> Response {
    if r.action.as_deref() == Some("delete") {
        return match state.schedule.store().delete(&id).await {
            Ok(()) => Json(json!({"ok": true})).into_response(),
            Err(e) => server_error(e),
        };
    }
    match state
        .schedule
        .store()
        .update(&id, |t| {
            if let Some(n) = &r.name {
                if !n.is_empty() {
                    t.name = n.clone();
                }
            }
            if let Some(p) = &r.prompt {
                if !p.is_empty() {
                    t.prompt = p.clone();
                }
            }
            if let Some(tm) = &r.timing {
                t.timing = tm.clone();
                t.scheduled_at = None;
            }
            match r.action.as_deref() {
                Some("pause") => t.status = crate::schedule::TaskStatus::Paused,
                Some("resume") => {
                    t.status = crate::schedule::TaskStatus::Active;
                    t.scheduled_at = None;
                }
                _ => {}
            }
        })
        .await
    {
        Ok(t) => Json(json!(t)).into_response(),
        Err(e) => server_error(e),
    }
}

pub(crate) async fn delete_task(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Response {
    match state.schedule.store().delete(&id).await {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => server_error(e),
    }
}

/// Run a task immediately, as the UI's "run now" affordance does.
pub(crate) async fn run_task_now(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Response {
    let Some(mut task) = state.schedule.store().get(&id).await else {
        return bad_request("unknown task");
    };
    // shell 任务「立即运行」：直接执行，不建会话、不动模型。
    if let crate::schedule::TaskAction::Shell { command } = task.action.clone() {
        let cfg = state.config.read().await;
        let ws = if cfg.workspace.is_empty() {
            std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."))
        } else {
            std::path::PathBuf::from(&cfg.workspace)
        };
        drop(cfg);
        let job = match state.terms.start(state.hub.clone(), ws, command).await {
            Ok(j) => j,
            Err(e) => return bad_request(&e.to_string()),
        };
        let label = format!("{} · {}", task.name, job.id);
        let now_iso = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        if let Err(e) = state
            .schedule
            .store()
            .update(&id, |t| {
                t.last_run_at = Some(now_iso.clone());
                t.run_count += 1;
            })
            .await
        {
            tracing::warn!("recording manual run failed for {id}: {e}");
        }
        return Json(json!({"ok": true, "jobId": job.id, "label": label})).into_response();
    }
    match state.schedule.resolve_session(&mut task).await {
        Ok(sid) => {
            // 用用户自己的全局权限模式;选了 full 那是用户自己的选择,
            // 定时任务不再偷偷提权到 full。
            let mode = state.config.read().await.permission_mode.clone();
            let opts = crate::agent::TurnOptions {
                model_sel: String::new(),
                permission_mode: mode,
                thinking_level: 0,
                plan_mode: false,
                ..TurnOptions::default()
            };
            let prompt = format!(
                "[scheduled task `{}` run manually]\n\n{}",
                task.name, task.prompt
            );
            match state.agent.start_turn(&sid, &prompt, Vec::new(), opts).await {
                Ok(turn) => Json(json!({"sessionId": sid, "turnId": turn})).into_response(),
                Err(e) => (StatusCode::CONFLICT, Json(json!({"error": e.to_string()}))).into_response(),
            }
        }
        Err(e) => server_error(e),
    }
}

pub(crate) async fn list_memory(State(state): State<SharedState>) -> Response {
    let items = state.memory.list().await;
    Json(json!({"memories": items})).into_response()
}

pub(crate) async fn save_memory(
    State(state): State<SharedState>,
    Json(input): Json<crate::memory::MemoryInput>,
) -> Response {
    match state.memory.upsert(input).await {
        Ok(m) => Json(json!({"ok": true, "memory": m})).into_response(),
        Err(e) => bad_request(&e.to_string()),
    }
}

pub(crate) async fn update_memory(
    State(state): State<SharedState>,
    axum::extract::Path(id): axum::extract::Path<u64>,
    Json(mut input): Json<crate::memory::MemoryInput>,
) -> Response {
    input.id = Some(id);
    match state.memory.upsert(input).await {
        Ok(m) => Json(json!({"ok": true, "memory": m})).into_response(),
        Err(e) => bad_request(&e.to_string()),
    }
}

pub(crate) async fn delete_memory(
    State(state): State<SharedState>,
    axum::extract::Path(id): axum::extract::Path<u64>,
) -> Response {
    match state.memory.remove(id).await {
        Ok(removed) => Json(json!({"ok": true, "removed": removed})).into_response(),
        Err(e) => server_error(e),
    }
}

pub(crate) async fn clear_memory(State(state): State<SharedState>) -> Response {
    match state.memory.clear().await {
        Ok(n) => Json(json!({"ok": true, "cleared": n})).into_response(),
        Err(e) => server_error(e),
    }
}

/// `GET /api/skills?scope=user|project`
pub(crate) async fn list_skills(
    State(state): State<SharedState>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let ws = workspace_of(&state).await;
    let scope = q.get("scope").map(|s| s.as_str());
    let listing = crate::skills::list(&ws, scope);
    Json(json!({
        "skills": listing.skills,
        "problems": listing.problems,
        "roots": {
            "user": crate::skills::user_dir().display().to_string(),
            "project": crate::skills::project_dir(&ws).display().to_string(),
        }
    }))
    .into_response()
}

pub(crate) async fn get_skill(
    State(state): State<SharedState>,
    axum::extract::Path((scope, id)): axum::extract::Path<(String, String)>,
) -> Response {
    let ws = workspace_of(&state).await;
    match crate::skills::read_body(&ws, &scope, &id) {
        Some(s) => Json(json!(s)).into_response(),
        None => not_found(&format!("skill {id}")),
    }
}

pub(crate) async fn save_skill(
    State(state): State<SharedState>,
    Json(input): Json<crate::skills::SkillInput>,
) -> Response {
    let ws = workspace_of(&state).await;
    match crate::skills::save(&ws, &input) {
        Ok(s) => Json(json!({"ok": true, "skill": s})).into_response(),
        Err(e) => bad_request(&e.to_string()),
    }
}

pub(crate) async fn delete_skill(
    State(state): State<SharedState>,
    axum::extract::Path((scope, id)): axum::extract::Path<(String, String)>,
) -> Response {
    let ws = workspace_of(&state).await;
    match crate::skills::remove(&ws, &scope, &id) {
        Ok(removed) => Json(json!({"ok": true, "removed": removed})).into_response(),
        Err(e) => bad_request(&e.to_string()),
    }
}

pub(crate) async fn toggle_skill(
    State(state): State<SharedState>,
    axum::extract::Path((scope, id)): axum::extract::Path<(String, String)>,
    Json(v): Json<Value>,
) -> Response {
    let enabled = v.get("enabled").and_then(|x| x.as_bool()).unwrap_or(true);
    let ws = workspace_of(&state).await;
    match crate::skills::set_enabled(&ws, &scope, &id, enabled) {
        Ok(ok) => Json(json!({"ok": ok})).into_response(),
        Err(crate::HarnessError::NotFound(_)) => not_found(&format!("skill {id}")),
        Err(e) => bad_request(&e.to_string()),
    }
}

