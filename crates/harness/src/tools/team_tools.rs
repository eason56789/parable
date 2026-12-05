//! Schedules, subagents and the shared task board.

use super::*;

impl Registry {
    pub(super) async fn schedule_tool(
        &self,
        name: &str,
        a: &Value,
        ctx: &ToolCtx,
    ) -> Result<ToolOutcome, HarnessError> {
        let Some(svc) = ctx.schedule.clone() else {
            return Err(HarnessError::Tool("scheduled tasks are not mounted".into()));
        };
        match name {
            "schedule_create" => {
                let timing: crate::schedule::Timing = serde_json::from_value(
                    a["timing"].clone(),
                )
                .map_err(|e| HarnessError::Tool(format!("invalid `timing`: {e}")))?;
                let target = match a["target"].as_str().unwrap_or("reuse") {
                    "existing" => crate::schedule::Target::Existing {
                        session_id: a["session_id"]
                            .as_str()
                            .unwrap_or(&ctx.session_id)
                            .to_string(),
                    },
                    "new" => crate::schedule::Target::NewEachTime,
                    _ => crate::schedule::Target::Reuse,
                };
                let label = a["name"].as_str().unwrap_or("task");
                // 动作：默认投递提示词；给了 command 就按 shell 任务处理。
                let action = match a["command"].as_str() {
                    Some(c) if !c.trim().is_empty() => crate::schedule::TaskAction::Shell {
                        command: c.to_string(),
                    },
                    _ => crate::schedule::TaskAction::Agent,
                };
                // C-01：shell 动作按 Shell 风险走权限网关，命令原文进审批理由；
                // 不再只按 Write 审批就把一条可反复执行的命令挂进定时任务。
                match &action {
                    crate::schedule::TaskAction::Shell { command } => {
                        ctx.authorize_shell("schedule_create", label, Risk::Shell, command)
                            .await?;
                    }
                    crate::schedule::TaskAction::Agent => {
                        ctx.authorize("schedule_create", label, Risk::Write).await?;
                    }
                }
                let t = svc
                    .create(
                        a["name"].as_str().unwrap_or("task").to_string(),
                        a["prompt"].as_str().unwrap_or("").to_string(),
                        action,
                        a["model"].as_str().unwrap_or("").to_string(),
                        timing,
                        target,
                    )
                    .await?;
                Ok(ToolOutcome {
                    ok: true,
                    title: format!("Scheduled `{}`", t.name),
                    display: DisplayKind::Plain(format!(
                        "task {} `{}`\nrule: {}\nnext: {}\nstatus: {:?}",
                        t.id,
                        t.name,
                        t.timing.label(),
                        t.scheduled_at.as_deref().unwrap_or("(none)"),
                        t.status
                    )),
                    for_model: format!(
                        "Created scheduled task `{}` (id {}), rule {}, next run {}.",
                        t.name,
                        t.id,
                        t.timing.label(),
                        t.scheduled_at.as_deref().unwrap_or("(none)")
                    ),
                })
            }

            "schedule_list" => {
                let tasks = svc.store().list().await;
                let mut body = format!("{} scheduled task(s):\n", tasks.len());
                for t in &tasks {
                    body.push_str(&format!(
                        "  [{}] {} — rule {} — next {} — {:?} — run {} time(s)\n",
                        t.id, t.name, t.timing.label(),
                        t.scheduled_at.as_deref().unwrap_or("(none)"),
                        t.status, t.run_count
                    ));
                }
                if tasks.is_empty() {
                    body = "No scheduled tasks yet.".into();
                }
                Ok(ToolOutcome {
                    ok: true,
                    title: format!("Listed {} task(s)", tasks.len()),
                    display: DisplayKind::Plain(body.clone()),
                    for_model: body,
                })
            }

            "schedule_view" => {
                let id = a["id"].as_str().unwrap_or("");
                let t = svc
                    .store()
                    .get(id)
                    .await
                    .ok_or_else(|| HarnessError::NotFound(format!("task {id}")))?;
                let body = format!(
                    "id: {}\nname: {}\nrule: {}\ntiming: {}\ntarget: {:?}\nstatus: {:?}\nnext: {}\nlast run: {}\nrun count: {}\nprompt:\n{}",
                    t.id, t.name, t.timing.label(),
                    serde_json::to_string_pretty(&t.timing).unwrap_or_default(),
                    t.target, t.status,
                    t.scheduled_at.as_deref().unwrap_or("(none)"),
                    t.last_run_at.as_deref().unwrap_or("(never)"),
                    t.run_count, t.prompt
                );
                Ok(ToolOutcome {
                    ok: true,
                    title: format!("Task `{}`", t.name),
                    display: DisplayKind::Plain(body.clone()),
                    for_model: body,
                })
            }

            "schedule_edit" => {
                let id = a["id"].as_str().unwrap_or("");
                let action = a["action"].as_str().unwrap_or("");
                if action == "delete" {
                    // 删除是持久任务的一次性毁灭,按破坏性对待
                    ctx.authorize("schedule_edit", id, Risk::Destructive).await?;
                    svc.store().delete(id).await?;
                    return Ok(ToolOutcome::text(
                        true,
                        format!("Deleted task {id}"),
                        format!("Deleted scheduled task {id}."),
                    ));
                }
                ctx.authorize("schedule_edit", id, Risk::Write).await?;
                let t = svc
                    .store()
                    .update(id, |t| {
                        if let Some(n) = a["name"].as_str() {
                            if !n.is_empty() {
                                t.name = n.to_string();
                            }
                        }
                        if let Some(p) = a["prompt"].as_str() {
                            if !p.is_empty() {
                                t.prompt = p.to_string();
                            }
                        }
                        if !a["timing"].is_null() {
                            if let Ok(tm) =
                                serde_json::from_value::<crate::schedule::Timing>(a["timing"].clone())
                            {
                                t.timing = tm;
                                t.scheduled_at = None; // recompute on next tick
                            }
                        }
                        match action {
                            "pause" => t.status = crate::schedule::TaskStatus::Paused,
                            "resume" => {
                                t.status = crate::schedule::TaskStatus::Active;
                                t.scheduled_at = None;
                            }
                            _ => {}
                        }
                    })
                    .await?;
                Ok(ToolOutcome::text(
                    true,
                    format!("Updated `{}`", t.name),
                    format!(
                        "Updated scheduled task {} (`{}`), status {:?}, rule {}.",
                        t.id, t.name, t.status, t.timing.label()
                    ),
                ))
            }

            other => Err(HarnessError::Tool(format!("unknown schedule tool: {other}"))),
        }
    }
    /// The root session of the tree the caller belongs to.
    ///
    /// A caller that is itself a child continues its parent's tree; anything
    /// else is the root of its own tree. This is the same rule the subagent
    /// service uses when it spawns, so both agree on the team's identity.
    async fn team_root(&self, sub: &crate::subagent::SharedSubagents, session: &str) -> String {
        match sub.catalog.find_by_session(session).await {
            Some(child) => child.root_session,
            None => session.to_string(),
        }
    }
    pub(super) async fn agent_tool(
        &self,
        name: &str,
        a: &Value,
        ctx: &ToolCtx,
    ) -> Result<ToolOutcome, HarnessError> {
        let Some(sub) = ctx.subagents.clone() else {
            return Err(HarnessError::Tool("subagents are not mounted".into()));
        };
        match name {
            "spawn_agent" => {
                let runtime = ctx.runtime.clone().ok_or_else(|| {
                    HarnessError::Tool("agent runtime not available".into())
                })?;
                let label = a["label"].as_str().unwrap_or("task");
                // 拉起子 agent 等于委托一批不可预知的操作:按 shell 级送确认
                // (plan 模式下也会被 authorize 拒掉)。
                ctx.authorize("spawn_agent", label, Risk::Shell).await?;
                // 智能体库 profile：按名（或 id）解析。命中则人设/模型/工具
                // 白名单落到子轮上；名字与模型仍以显式传参优先。
                let mut system_prompt = String::new();
                let mut tools_filter: Vec<String> = Vec::new();
                let mut model = a["model"].as_str().unwrap_or("").to_string();
                if let Some(an) = a["agent"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    match crate::agents::find(&self.workspace, an) {
                        Some(p) => {
                            if model.is_empty() {
                                model = p.model.clone();
                            }
                            system_prompt = p.system_prompt;
                            tools_filter = p.tools;
                        }
                        None => {
                            return Err(HarnessError::Tool(format!(
                                "no saved agent named `{an}` (智能体库); check the Saved agents section of your system prompt"
                            )));
                        }
                    }
                }
                let req = crate::subagent::SpawnRequest {
                    label: a["label"].as_str().unwrap_or("task").to_string(),
                    name: a["name"].as_str().map(String::from),
                    task: a["task"].as_str().unwrap_or("").to_string(),
                    cwd: a["cwd"].as_str().map(String::from),
                    seed_history: a["seed_history"].as_bool().unwrap_or(false),
                    model,
                    system_prompt,
                    tools: tools_filter,
                    delivery: Some(crate::subagent::Delivery::Parent),
                };
                let id = sub
                    .spawn(runtime, &ctx.session_id, &self.workspace.to_string_lossy(), req)
                    .await?;
                let cname = sub
                    .catalog
                    .get(&id)
                    .await
                    .map(|c| c.name)
                    .unwrap_or_default();
                Ok(ToolOutcome::text(
                    true,
                    format!("Spawned agent {cname} ({id})"),
                    format!(
                        "Spawned child agent `{cname}` (id `{id}`). It runs in the background; call agent_wait with this id or name to collect its result."
                    ),
                ))
            }

            "agent_list" => {
                // 只列自己这棵树里的成员——进程级的全局目录会把别的会话的
                // 子代理也倒给模型，既噪音又是信息泄漏。
                let root = self.team_root(&sub, &ctx.session_id).await;
                let kids = sub.tree(&root).await;
                let mut body = format!("{} child agent(s) in this team:\n", kids.len());
                for k in &kids {
                    body.push_str(&format!(
                        "  [{}] {} ({}) — depth {} {:?}{}\n",
                        k.id,
                        k.name,
                        k.label,
                        k.depth,
                        k.status,
                        k.result
                            .as_ref()
                            .map(|r| format!(" — {}", truncate(r, 80)))
                            .unwrap_or_default()
                    ));
                }
                if kids.is_empty() {
                    body = "No child agents yet.".into();
                }
                Ok(ToolOutcome {
                    ok: true,
                    title: format!("Listed {} child agent(s)", kids.len()),
                    display: DisplayKind::Plain(body.clone()),
                    for_model: body,
                })
            }

            "agent_wait" => {
                let target = a["agent"].as_str().unwrap_or("").trim();
                if target.is_empty() {
                    return Err(HarnessError::Tool("`agent` must not be empty".into()));
                }
                let root = self.team_root(&sub, &ctx.session_id).await;
                let child = sub.resolve_child(&root, target).await.ok_or_else(|| {
                    HarnessError::Tool(format!(
                        "no agent `{target}` in this team; use agent_list to see the members"
                    ))
                })?;
                // 等自己会死锁：调用方就是那个子代理。
                if child.session_id == ctx.session_id {
                    return Err(HarnessError::Tool(
                        "an agent cannot wait for itself".into(),
                    ));
                }
                let secs = a["timeout_seconds"].as_u64().unwrap_or(300).clamp(1, 1800);
                let outcome = sub
                    .wait_for(&child.id, std::time::Duration::from_secs(secs))
                    .await;
                let body = match outcome {
                    Some(o) => match o.status {
                        crate::subagent::ChildStatus::Done => {
                            format!("Agent `{}` finished:\n\n{}", child.name, o.result)
                        }
                        crate::subagent::ChildStatus::Failed => format!(
                            "Agent `{}` failed: {}",
                            child.name,
                            o.error.unwrap_or_else(|| "unknown error".into())
                        ),
                        crate::subagent::ChildStatus::Cancelled => {
                            format!("Agent `{}` was cancelled.", child.name)
                        }
                        crate::subagent::ChildStatus::Running => {
                            format!("Agent `{}` is still running.", child.name)
                        }
                    },
                    None => format!(
                        "Agent `{}` did not finish within {secs}s; it may still be running. Check agent_list.",
                        child.name
                    ),
                };
                Ok(ToolOutcome {
                    ok: true,
                    title: format!("Waited for {}", child.name),
                    display: DisplayKind::Plain(body.clone()),
                    for_model: body,
                })
            }

            "agent_interrupt" => {
                let id = a["id"].as_str().unwrap_or("");
                let root = self.team_root(&sub, &ctx.session_id).await;
                let ok = sub.interrupt(&root, id).await;
                Ok(ToolOutcome::text(
                    ok,
                    if ok { format!("Stopped {id}") } else { format!("{id} is not running") },
                    if ok {
                        format!("Stopped child agent {id}.")
                    } else {
                        format!("Child agent {id} is not running.")
                    },
                ))
            }

            other => Err(HarnessError::Tool(format!("unknown agent tool: {other}"))),
        }
    }
    /// The shared team board of the tree the caller belongs to.
    ///
    /// Reads through to the root session's own board: children never keep a
    /// second copy, so the whole team sees one state.
    async fn team_board(
        &self,
        sub: &crate::subagent::SharedSubagents,
        ctx: &ToolCtx,
    ) -> Result<(String, crate::team::TeamState), HarnessError> {
        let root = self.team_root(sub, &ctx.session_id).await;
        let state = ctx
            .store
            .get_team(&root)
            .await
            .ok_or_else(|| HarnessError::Other("agent teams are not enabled for this session".into()))?;
        Ok((root, state))
    }
    /// Who is asking, in what capacity, for the team board.
    async fn team_caller(
        &self,
        sub: &crate::subagent::SharedSubagents,
        ctx: &ToolCtx,
        root: &str,
    ) -> crate::team::Caller {
        // A member's name comes from the catalogue; the root has no entry.
        let name = sub
            .catalog
            .find_by_session(&ctx.session_id)
            .await
            .map(|c| c.name)
            .unwrap_or_else(|| "lead".to_string());
        crate::team::Caller {
            session_id: ctx.session_id.clone(),
            name,
            root_id: root.to_string(),
            is_lead: ctx.session_id == root,
        }
    }
    pub(super) async fn team_tool(
        &self,
        name: &str,
        a: &Value,
        ctx: &ToolCtx,
    ) -> Result<ToolOutcome, HarnessError> {
        let Some(sub) = ctx.subagents.clone() else {
            return Err(HarnessError::Tool("subagents are not mounted".into()));
        };
        match name {
            "team_task_create" => {
                let root = self.team_root(&sub, &ctx.session_id).await;
                // T-01：整板读-改-写放在 per-root 锁内。
                let board_lock = ctx.store.team_lock(&root).await;
                let _guard = board_lock.lock().await;
                let mut state = ctx
                    .store
                    .get_team(&root)
                    .await
                    .ok_or_else(|| HarnessError::Other("agent teams are not enabled for this session".into()))?;
                ctx.authorize("team_task_create", &root, Risk::Write).await?;
                let caller = self.team_caller(&sub, ctx, &root).await;
                let req = crate::team::CreateTask {
                    subject: a["subject"].as_str().unwrap_or("").to_string(),
                    description: a["description"].as_str().unwrap_or("").to_string(),
                    blocked_by: string_array(a, "blocked_by"),
                    write_scopes: string_array(a, "write_scopes"),
                };
                let view = crate::team::create_task(&mut state, &caller, &req)?;
                ctx.store.set_team(&root, Some(state)).await?;
                self.publish_team_event(&ctx.hub, &root, &view);
                Ok(ToolOutcome {
                    ok: true,
                    title: format!("Created task {}", view.id),
                    display: DisplayKind::Plain(format!("{}", view.subject)),
                    for_model: format!(
                        "Created task {} (revision {}): {}",
                        view.id, view.revision, view.subject
                    ),
                })
            }

            "team_task_list" => {
                let (_root, state) = self.team_board(&sub, ctx).await?;
                let owner = a["owner"].as_str();
                let tasks: Vec<crate::team::TaskView> = crate::team::board_view(&state)
                    .into_iter()
                    .filter(|t| {
                        a["status"].as_str().map(|s| t.status.as_str() == s).unwrap_or(true)
                            && owner
                                .map(|o| {
                                    t.owner_name.as_deref() == Some(o)
                                        || t.owner_id.as_deref() == Some(o)
                                })
                                .unwrap_or(true)
                            && a["unowned"]
                                .as_bool()
                                .map(|u| t.owner_id.is_none() == u)
                                .unwrap_or(true)
                            && a["ready"].as_bool().map(|r| t.ready == r).unwrap_or(true)
                    })
                    .collect();
                let body = if tasks.is_empty() {
                    "No shared tasks.".to_string()
                } else {
                    tasks
                        .iter()
                        .map(|t| {
                            format!(
                                "{} [{}] rev{} {} — owner: {}{}{}",
                                t.id,
                                t.status.as_str(),
                                t.revision,
                                t.subject,
                                t.owner_name
                                    .as_deref()
                                    .or(t.owner_id.as_deref())
                                    .unwrap_or("unowned"),
                                if t.ready { ", ready" } else { "" },
                                if t.blocked_by.is_empty() {
                                    String::new()
                                } else {
                                    format!(", blocked by {}", t.blocked_by.join(", "))
                                }
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                };
                Ok(ToolOutcome {
                    ok: true,
                    title: format!("Listed {} team task(s)", tasks.len()),
                    display: DisplayKind::Plain(body.clone()),
                    for_model: body,
                })
            }

            "team_task_get" => {
                let (_root, state) = self.team_board(&sub, ctx).await?;
                let id = a["task_id"].as_str().unwrap_or("");
                let task = state
                    .find(id)
                    .ok_or_else(|| HarnessError::NotFound(format!("team task `{id}`")))?;
                let view = crate::team::project_task_view(&state, task);
                let blockers = if view.blocked_by.is_empty() {
                    "-".to_string()
                } else {
                    view.blocked_by.join(", ")
                };
                let scopes = if view.write_scopes.is_empty() {
                    "-".to_string()
                } else {
                    view.write_scopes.join(", ")
                };
                let body = format!(
                    "{} (rev {}) [{}] {}\n{}\nowner: {}\nblocked by: {}\nwrite scopes: {}\nready: {}{}",
                    view.id,
                    view.revision,
                    view.status.as_str(),
                    view.subject,
                    view.description,
                    view.owner_name
                        .as_deref()
                        .or(view.owner_id.as_deref())
                        .unwrap_or("unowned"),
                    blockers,
                    scopes,
                    view.ready,
                    if view.write_scope_warnings.is_empty() {
                        String::new()
                    } else {
                        format!("\nwarnings: {}", view.write_scope_warnings.join("; "))
                    }
                );
                Ok(ToolOutcome {
                    ok: true,
                    title: format!("Read task {}", view.id),
                    display: DisplayKind::Plain(body.clone()),
                    for_model: body,
                })
            }

            "team_task_update" => {
                let root = self.team_root(&sub, &ctx.session_id).await;
                // T-01：整板读-改-写放在 per-root 锁内。
                let board_lock = ctx.store.team_lock(&root).await;
                let _guard = board_lock.lock().await;
                let mut state = ctx
                    .store
                    .get_team(&root)
                    .await
                    .ok_or_else(|| HarnessError::Other("agent teams are not enabled for this session".into()))?;
                ctx.authorize("team_task_update", &root, Risk::Write).await?;
                let caller = self.team_caller(&sub, ctx, &root).await;
                let action = a["action"].as_str().unwrap_or("");
                let action = crate::team::TaskAction::parse(action).ok_or_else(|| {
                    HarnessError::Tool(format!(
                        "unknown task action `{action}`; expected claim | release | edit | set_dependencies | complete | reopen | reassign | delete"
                    ))
                })?;
                // `owner` is a name; resolve it to a session id in this tree.
                let owner = match a["owner"].as_str() {
                    Some(name) if !name.is_empty() => {
                        let child = sub
                            .tree(&root)
                            .await
                            .into_iter()
                            .find(|c| c.name == name || c.id == name)
                            .ok_or_else(|| {
                                HarnessError::Tool(format!(
                                    "no agent named `{name}` in this team; use agent_list to see the members"
                                ))
                            })?;
                        Some((child.session_id.clone(), child.name.clone()))
                    }
                    _ => None,
                };
                let req = crate::team::UpdateTask {
                    task_id: a["task_id"].as_str().unwrap_or("").to_string(),
                    expected_revision: a["expected_revision"].as_u64().unwrap_or(0),
                    action,
                    subject: a["subject"].as_str().map(String::from),
                    description: a["description"].as_str().map(String::from),
                    blocked_by: a.get("blocked_by").and_then(|v| v.as_array()).map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(String::from))
                            .collect()
                    }),
                    write_scopes: a.get("write_scopes").and_then(|v| v.as_array()).map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(String::from))
                            .collect()
                    }),
                    owner: owner.as_ref().map(|(id, _)| id.clone()),
                    owner_name: owner.map(|(_, name)| name),
                };
                let view = crate::team::update_task(&mut state, &caller, &req)?;
                ctx.store.set_team(&root, Some(state)).await?;
                self.publish_team_event(&ctx.hub, &root, &view);
                Ok(ToolOutcome {
                    ok: true,
                    title: format!("{} task {}", req.action.as_str(), view.id),
                    display: DisplayKind::Plain(format!("{}", view.subject)),
                    for_model: format!(
                        "Task {} is now {} (revision {}).",
                        view.id,
                        view.status.as_str(),
                        view.revision
                    ),
                })
            }

            other => Err(HarnessError::Tool(format!("unknown team tool: {other}"))),
        }
    }
    /// Tell the UI the board changed. Published to the root session so the
    /// team panel sees it while that conversation is open.
    fn publish_team_event(
        &self,
        hub: &crate::event::EventHub,
        root: &str,
        view: &crate::team::TaskView,
    ) {
        hub.publish(
            root,
            "team.task",
            serde_json::json!({
                "taskId": view.id,
                "status": view.status.as_str(),
                "revision": view.revision,
                "subject": view.subject,
                "owner": view.owner_name.clone().or(view.owner_id.clone()),
            }),
        );
    }
}

/// Read a JSON array of strings, ignoring non-string entries.
fn string_array(a: &Value, key: &str) -> Vec<String> {
    a.get(key)
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn team_tools_are_declared() {
        let specs = Registry::new(std::path::PathBuf::from(".")).specs();
        let names: Vec<&str> = specs.iter().map(|s| s.name.as_str()).collect();
        for want in [
            "team_task_create",
            "team_task_list",
            "team_task_get",
            "team_task_update",
            "agent_wait",
        ] {
            assert!(names.contains(&want), "{want} must be declared");
        }
    }

    #[test]
    fn string_array_ignores_non_strings() {
        let v = serde_json::json!(["a", 1, "b", null]);
        assert_eq!(string_array(&v, "x").len(), 0, "not an array at that key");
        assert_eq!(
            string_array(&serde_json::json!({"k": ["a", 1, "b"]}), "k"),
            vec!["a".to_string(), "b".to_string()]
        );
    }
}
