//! 本模块由 `server.rs` 拆分而来：只放 HTTP handler 与它们的请求/响应类型。
//! 鉴权已由 `crate::server::auth_guard` 在路由层统一完成，这里不再各自校验 token。

use crate::server::*;


pub(crate) async fn list_plugins(
) -> Response {
    let store = crate::plugin::PluginStore::new();
    let mut plugins = store.scan();
    // 命令名白名单：`^[a-zA-Z][a-zA-Z0-9_-]{0,63}$`。插件清单是磁盘内容，
    // 不合规的名字可能被当成斜杠命令解析出意外语义，读取侧统一过滤。
    for p in &mut plugins {
        if p.commands.is_empty() {
            continue;
        }
        p.commands.retain(|c| {
            let ok = valid_plugin_command_name(&c.name);
            if !ok {
                tracing::warn!(
                    "plugin `{}` command name `{}` 不符合 ^[a-zA-Z][a-zA-Z0-9_-]{{0,63}}$，已过滤",
                    p.id,
                    c.name
                );
            }
            ok
        });
    }
    Json(json!({"plugins": plugins})).into_response()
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

/// GET /api/plugins/{id}/settings —— 已保存的设置值（缺省项由列表接口补默认）。
pub(crate) async fn get_plugin_settings(Path(id): Path<String>) -> Response {
    let store = crate::plugin::PluginStore::new();
    // 插件必须真实存在：否则这里就是一条任意读文件名的入口。
    if !store.scan().iter().any(|p| p.id == id) {
        return not_found(&format!("plugin {id}"));
    }
    Json(json!({"values": store.read_settings(&id)})).into_response()
}

/// POST /api/plugins/{id}/settings —— 覆盖保存设置值。
pub(crate) async fn put_plugin_settings(
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let store = crate::plugin::PluginStore::new();
    if !store.scan().iter().any(|p| p.id == id) {
        return not_found(&format!("plugin {id}"));
    }
    let values = body.get("values").cloned().unwrap_or(body);
    match store.write_settings(&id, &values) {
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
    // GET 回显与 /api/config 同口径：env/headers 的 value 常含令牌，一律用
    // mask_key 打码；前端原样保存回来时由 mcp_save 按 key 还原真值。
    let mut servers_json = serde_json::to_value(&servers).unwrap_or_else(|_| json!([]));
    if let Some(arr) = servers_json.as_array_mut() {
        for s in arr {
            for field in ["env", "headers"] {
                if let Some(pairs) = s.get_mut(field).and_then(|x| x.as_array_mut()) {
                    for pair in pairs.iter_mut() {
                        if let Some(val) = pair.get(1).and_then(|x| x.as_str()) {
                            pair[1] = json!(crate::config::mask_key(val));
                        }
                    }
                }
            }
        }
    }
    Json(json!({"servers": servers_json, "status": status})).into_response()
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
    let servers = {
        let mut cfg = state.config.write().await;
        cfg.refresh_from_disk();
        // GET /api/mcp 的回显是打码过的（mask_key 的 `…`/`•`）。含掩码标记
        // 的 env/headers 值不覆盖已存的真值——与 provider key / search key 同
        // 一条规则，防止 UI 原样保存回来时把真机密换成掩码串。
        let mut servers = r.servers.clone();
        for s in &mut servers {
            if let Some(old) = cfg.mcp_servers.iter().find(|x| x.id == s.id) {
                crate::config::restore_masked_pairs(&mut s.env, &old.env);
                crate::config::restore_masked_pairs(&mut s.headers, &old.headers);
            }
        }
        if let Err(e) = crate::mcp::normalize_mcp_servers(&mut servers) {
            return bad_request(&e);
        }
        cfg.mcp_servers = servers.clone();
        if let Err(e) = cfg.save() {
            return server_error(e);
        }
        servers
    };
    // 关键修复：此前把原始 `r.servers`（含掩码串）传给 manager，导致保存后
    // 连接实际拿到的是 `abcd…wxyz` 假密钥；必须传已还原真值并规范化的列表。
    state.agent.mcp.set_servers(servers).await;
    let _ = crate::tools::refresh_mcp_cache(&state.agent.mcp).await;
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
    let _ = crate::tools::refresh_mcp_cache(&state.agent.mcp).await;
    let status = state.agent.mcp.list_status().await;
    Json(json!({"ok": true, "status": status})).into_response()
}

pub(crate) async fn list_tasks(State(state): State<SharedState>) -> Response {
    let store = state.schedule.store();
    let tasks = store.list().await;
    // 最近一次运行的结果：前端用来标"上次跑成功/失败"，没有历史时为 null。
    let last = store.last_runs().await;
    let items: Vec<Value> = tasks
        .iter()
        .map(|t| {
            let mut v = serde_json::to_value(t).unwrap_or(Value::Null);
            let lr = last.get(&t.id);
            if let Some(obj) = v.as_object_mut() {
                // lastRunOk：最近一次运行是否成功；没有运行历史时为 null。
                obj.insert(
                    "lastRunOk".into(),
                    match lr {
                        Some(r) => Value::Bool(r.ok),
                        None => Value::Null,
                    },
                );
                // lastRunAt：任务自带字段（触发时刻）优先；没有则回退到
                // 运行记录的开始时刻，保证两者不打架。
                if t.last_run_at.is_none() {
                    obj.insert(
                        "lastRunAt".into(),
                        match lr {
                            Some(r) => Value::String(r.started_at.clone()),
                            None => Value::Null,
                        },
                    );
                }
            }
            v
        })
        .collect();
    Json(json!({"tasks": items})).into_response()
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
    /// 改触发规则；改动后会重新提交下一次触发。
    #[serde(default)]
    timing: Option<crate::schedule::Timing>,
    /// 动作：老接口塞的是字符串（`pause` / `resume` / `delete`），
    /// 也接受 `{"kind":"agent"}` / `{"kind":"shell","command":"…"}` 标签形式
    /// （与 `create_task` 的 `parse_action` 同口径）。
    #[serde(default)]
    action: Option<Value>,
    /// 改用哪个模型（`provider/model`）；空串 = 跟随全局模型。
    #[serde(default)]
    model: Option<String>,
    /// 改投递目标，解析规则同 `parse_target`。
    #[serde(default)]
    target: Option<Value>,
    /// `active` / `paused` / `ended`。
    #[serde(default)]
    status: Option<String>,
    /// shell 动作的命令（配合 action 一起改）。
    #[serde(default)]
    command: Option<String>,
}

pub(crate) async fn edit_task(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    Json(r): Json<EditTaskReq>,
) -> Response {
    // action 可能是字符串（pause/resume/delete）或标签对象。
    let action_str = r.action.as_ref().and_then(|v| v.as_str()).map(|s| s.to_string());
    let action_obj = r.action.as_ref().filter(|v| v.is_object()).cloned();
    if action_str.as_deref() == Some("delete") {
        return match state.schedule.store().delete(&id).await {
            Ok(()) => Json(json!({"ok": true})).into_response(),
            Err(e) => server_error(e),
        };
    }
    // 改 timing 前先校验：不合法就直接拒绝，别把任务改成永远不触发的状态。
    if let Some(tm) = &r.timing {
        if let Err(e) = tm.validate() {
            return bad_request(&e.to_string());
        }
    }
    // action / status 互相冲突时以 status 为准（status 更明确）。
    let status = r
        .status
        .as_deref()
        .and_then(parse_status)
        .or_else(|| match action_str.as_deref() {
            Some("pause") => Some(crate::schedule::TaskStatus::Paused),
            Some("resume") => Some(crate::schedule::TaskStatus::Active),
            _ => None,
        });
    if let Some(s) = r.status.as_deref() {
        if s.trim().is_empty() || parse_status(s).is_none() {
            return bad_request("status must be one of: active, paused, ended");
        }
    }
    let now = chrono::Utc::now();
    // 目标在闭包外解析：解析结果要先校验（existing 必须带会话 id）。
    let new_target = r.target.as_ref().map(|tv| parse_target(Some(tv), ""));
    if let Some(crate::schedule::Target::Existing { session_id }) = &new_target {
        if session_id.trim().is_empty() {
            return bad_request("target `existing` requires a session_id");
        }
    }
    // 标签形式的 action → 新的 TaskAction（shell 时命令取对象里的 command）。
    let new_action = action_obj.as_ref().map(|v| {
        let mut a = parse_action(Some(v));
        if let (crate::schedule::TaskAction::Shell { command }, Some(cmd)) = (&mut a, &r.command) {
            if !cmd.trim().is_empty() {
                *command = cmd.clone();
            }
        }
        a
    });
    let out = match state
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
            if let Some(m) = &r.model {
                t.model_sel = m.clone();
            }
            if let Some(tv) = &new_target {
                // 目标变了：旧的绑定会话不再适用，清掉让下次触发重新绑定。
                t.target = tv.clone();
                t.bound_session_id = None;
            }
            if let Some(a) = &new_action {
                t.action = a.clone();
            }
            // 只给了 command（没给 action）：切到 shell 动作并换命令。
            if let Some(cmd) = &r.command {
                if !cmd.trim().is_empty() && new_action.is_none() {
                    t.action = crate::schedule::TaskAction::Shell {
                        command: cmd.clone(),
                    };
                }
            }
            // 先记下旧状态：判断"是否从暂停恢复"要用改之前的值。
            let was_paused = matches!(t.status, crate::schedule::TaskStatus::Paused);
            if let Some(s) = status {
                t.status = s;
            }
            // timing 变了要重新提交下一次触发（否则卡在旧时间点上）。
            let timing_changed = if let Some(tm) = &r.timing {
                t.timing = tm.clone();
                true
            } else {
                false
            };
            // 从 paused 恢复成 active：同样要重新提交下一次触发，
            // 但保留 anchor（every 的相位不因暂停而整体平移）。
            // 只在"确实是从暂停恢复"时重算——已经 active 的任务改别的东西
            // 不该动它的下一次触发时刻。
            if timing_changed {
                t.recompute_next(now);
            } else if was_paused
                && matches!(status, Some(crate::schedule::TaskStatus::Active))
            {
                t.resume_next(now);
            }
        })
        .await
    {
        Ok(t) => t,
        Err(e) => return server_error(e),
    };
    // 任务状态变了，推一次事件让前端刷新。
    state.schedule.publish_task(&out);
    Json(json!(out)).into_response()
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
    let store = state.schedule.store();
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
            Err(e) => {
                // 启动失败也算一次运行（失败）。
                let mut rec = crate::schedule::RunRecord::new(&task.id, &task.name);
                rec.ok = false;
                rec.finished_at = Some(now_iso());
                rec.error = Some(e.to_string());
                store.record_run(rec).await;
                return bad_request(&e.to_string());
            }
        };
        let label = format!("{} · {}", task.name, job.id);
        let now_iso = now_iso();
        if let Err(e) = store
            .update(&id, |t| {
                t.last_run_at = Some(now_iso.clone());
                t.run_count += 1;
            })
            .await
        {
            tracing::warn!("recording manual run failed for {id}: {e}");
        }
        // 运行历史：先落一条"已启动"，命令结束后由后台轮询回填退出码与输出。
        let mut rec = crate::schedule::RunRecord::new(&task.id, &task.name);
        rec.ok = true;
        rec.output = format!("started in background terminal {}", job.id);
        store.record_run(rec.clone()).await;
        spawn_term_run_watch(state.clone(), store.clone(), job.id.clone(), rec.id.clone());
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
            // 手动触发也算一次运行：推进 last_run_at / run_count（与 shell 分支一致）。
            let stamp = now_iso();
            if let Err(e) = store
                .update(&id, |t| {
                    t.last_run_at = Some(stamp.clone());
                    t.run_count += 1;
                })
                .await
            {
                tracing::warn!("recording manual run failed for {id}: {e}");
            }
            match state.agent.start_turn(&sid, &prompt, Vec::new(), opts).await {
                Ok(turn) => {
                    // 投递成功：落一条运行记录（模型还在跑，finished_at 暂空）。
                    let mut rec = crate::schedule::RunRecord::new(&task.id, &task.name);
                    rec.ok = true;
                    rec.session_id = Some(sid.clone());
                    rec.output = format!("turn started: {turn}");
                    store.record_run(rec).await;
                    Json(json!({"sessionId": sid, "turnId": turn})).into_response()
                }
                Err(e) => {
                    let mut rec = crate::schedule::RunRecord::new(&task.id, &task.name);
                    rec.ok = false;
                    rec.finished_at = Some(now_iso());
                    rec.error = Some(e.to_string());
                    rec.session_id = Some(sid.clone());
                    store.record_run(rec).await;
                    (StatusCode::CONFLICT, Json(json!({"error": e.to_string()}))).into_response()
                }
            }
        }
        Err(e) => {
            // 目标解析失败（会话不存在/已归档）也算一次失败运行。
            let mut rec = crate::schedule::RunRecord::new(&task.id, &task.name);
            rec.ok = false;
            rec.finished_at = Some(now_iso());
            rec.error = Some(e.to_string());
            store.record_run(rec).await;
            server_error(e)
        }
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

/// `POST /api/skills/import`
///
/// 支持三种来源，统一落到「装进 skills 目录的若干 skill」：
///   - `{"source":"url","value":"https://github.com/o/r"}` 仓库地址
///   - `{"source":"zip","value":"C:\\…\\toolkit.zip"}`     本地 zip 包
///   - `{"source":"dir","value":"C:\\…\\my-skill"}`        本地文件夹
pub(crate) async fn import_skill(
    State(state): State<SharedState>,
    Json(v): Json<Value>,
) -> Response {
    let ws = workspace_of(&state).await;
    let scope = v
        .get("scope")
        .and_then(|x| x.as_str())
        .unwrap_or("user")
        .to_string();
    let source = v
        .get("source")
        .and_then(|x| x.as_str())
        .unwrap_or("url")
        .to_string();
    let value = v
        .get("value")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        // Windows「复制文件地址」会带一对引号；路径导入时先剥掉，避免
        // std::fs::read 报「系统找不到指定的文件」。
        .trim_matches('"')
        .trim()
        .to_string();
    if value.is_empty() {
        return bad_request("导入来源不能为空（仓库地址或本地路径）");
    }
    let res = match source.as_str() {
        "url" => crate::skills::install_from_repo(&value, &scope, &ws).await,
        "zip" => crate::skills::install_zip_file(std::path::Path::new(&value), &scope, &ws),
        "dir" => crate::skills::install_dir(std::path::Path::new(&value), &scope, &ws),
        other => Err(crate::HarnessError::Config(format!(
            "不认识的导入来源 `{other}`（只支持 url / zip / dir）"
        ))),
    };
    match res {
        Ok(skills) => Json(json!({
            "ok": true,
            "count": skills.len(),
            "skills": skills,
        }))
        .into_response(),
        Err(e) => bad_request(&e.to_string()),
    }
}

/// `POST /api/skills/pick-zip` —— 弹系统文件对话框选一个 zip 包。
pub(crate) async fn pick_skill_zip() -> Response {
    if !crate::pick_file::available() {
        return Json(json!({"ok": false, "unsupported": true})).into_response();
    }
    match tokio::task::spawn_blocking(|| {
        crate::pick_file::pick_file("SKILL 压缩包 (*.zip)", "*.zip;*.skill", None)
    })
    .await
    {
        Ok(Ok(Some(path))) => Json(json!({"ok": true, "path": path})).into_response(),
        Ok(Ok(None)) => Json(json!({"ok": false, "cancelled": true})).into_response(),
        Ok(Err(e)) => bad_request(&e.to_string()),
        Err(e) => server_error(crate::HarnessError::Other(format!("对话框线程失败: {e}"))),
    }
}



// ===== ported from main (restored during 2026-12-05 merge repair) =====

/// GET /api/schedule/runs?task=<id> —— 运行历史。
///
/// 不带 `task` 参数返回全部记录；带 `task` 只返回该任务的记录。
/// 按开始时间倒序（最新在前）。
pub(crate) async fn list_run_records(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    if !check_auth(&headers, None, &state) {
        return unauthorized();
    }
    let task = q.get("task").map(|s| s.trim()).filter(|s| !s.is_empty());
    let runs = state.schedule.store().runs_for(task).await;
    Json(json!({"runs": runs})).into_response()
}

/// 把请求里的 status 解析成 `TaskStatus`；不认识的取值返回 None。
pub(crate) fn parse_status(v: &str) -> Option<crate::schedule::TaskStatus> {
    use crate::schedule::TaskStatus;
    match v.trim().to_ascii_lowercase().as_str() {
        "active" | "resume" | "running" => Some(TaskStatus::Active),
        "paused" | "pause" => Some(TaskStatus::Paused),
        "ended" | "end" => Some(TaskStatus::Ended),
        _ => None,
    }
}

/// 当前 UTC 时刻（RFC 3339，毫秒精度）——运行历史的时间戳统一用它。
pub(crate) fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// 轮询后台终端，等命令结束后回填运行历史的退出码与输出。
///
/// 后台终端是异步的（`terms.start` 立即返回 job id），这里用一个轻量
/// 轮询把它和运行历史对上；超时（10 分钟）仍未结束，或 watcher 自身
/// panic，都会回填一条失败终态，避免运行记录永久停留"进行中"（CONC-10）。
pub(crate) fn spawn_term_run_watch(
    state: SharedState,
    store: Arc<crate::schedule::ScheduleStore>,
    job_id: String,
    run_id: String,
) {
    // panic / 超时回填分支需要这些句柄，先在外层留副本。
    let store_p = store.clone();
    let run_id_p = run_id.clone();
    let job_id_p = job_id.clone();
    tokio::spawn(async move {
        let body = async move {
            for _ in 0..600 {
                tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
                let jobs = state.terms.list().await;
                let Some(j) = jobs.into_iter().find(|j| j.id == job_id) else {
                    // 终端记录已被清理：收尾为"未知结果"。
                    if !store
                        .update_run(&run_id, |r| {
                            r.finished_at = Some(now_iso());
                            r.error = Some("terminal job record was pruned".into());
                        })
                        .await
                    {
                        tracing::warn!("运行记录 {run_id} 未找到，清理回填被跳过");
                    }
                    return;
                };
                if j.status == "running" {
                    continue;
                }
                let exit = j.exit;
                if !store
                    .update_run(&run_id, |r| {
                        r.finished_at = Some(now_iso());
                        r.exit_code = exit;
                        r.ok = exit == Some(0);
                        r.output = crate::schedule::tail_output(&j.output);
                        if !r.ok {
                            r.error = Some(match exit {
                                Some(c) => format!("command exited with code {c}"),
                                None => "command was killed".into(),
                            });
                        }
                    })
                    .await
                {
                    tracing::warn!("运行记录 {run_id} 未找到，结束回填被跳过");
                }
                return;
            }
            // 10 分钟还没结束：回填失败终态（ok=false + 超时备注），不再保留
            // "进行中"——否则这条记录在 /api/schedule/runs 里永久转圈。
            if !store
                .update_run(&run_id, |r| {
                    r.finished_at = Some(now_iso());
                    r.ok = false;
                    r.error = Some("background terminal timed out after 10 minutes".into());
                })
                .await
            {
                tracing::warn!("运行记录 {run_id} 未找到，超时回填被跳过");
            }
        };
        // CONC-10：watcher 体内任何轮询/回填 panic 都不再留下 started 记录——
        // panic 分支同样回填失败终态。
        match futures::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(body)).await {
            Ok(()) => {}
            Err(panic) => {
                let msg = match panic.downcast_ref::<&'static str>() {
                    Some(s) => (*s).to_string(),
                    None => match panic.downcast_ref::<String>() {
                        Some(s) => s.clone(),
                        None => "unknown panic".to_string(),
                    },
                };
                tracing::error!(
                    "term run watcher (job {job_id_p}, run {run_id_p}) panicked: {msg}"
                );
                if !store_p
                    .update_run(&run_id_p, |r| {
                        r.finished_at = Some(now_iso());
                        r.ok = false;
                        r.error = Some(format!("watcher panicked: {msg}"));
                    })
                    .await
                {
                    tracing::warn!("运行记录 {run_id_p} 未找到，panic 回填被跳过");
                }
            }
        }
    });
}


/// 插件命令/斜杠命令名的服务端白名单：字母开头，后接字母数字、`-` 或 `_`，
/// ≤64 字符。前端按这个名字渲染 `/<name>` 斜杠命令，恶意插件包把 `<script>`
/// 之类塞进 name 时，响应侧直接过滤（与前端 XSS 修复构成纵深防御）。
pub(crate) fn valid_plugin_command_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() => {}
        _ => return false,
    }
    name.len() <= 64
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}
