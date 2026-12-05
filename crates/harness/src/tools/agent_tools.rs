//! Model-facing agent tools: skills, model list, todos, ask_user.

use super::*;

/// 上下文窗口的短写法：128000 → 128k。
fn fmt_ctx(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.0}m", n as f64 / 1_000_000.0)
    } else if n >= 1000 {
        format!("{:.0}k", n as f64 / 1000.0)
    } else {
        n.to_string()
    }
}

impl Registry {
    pub(super) async fn read_skill(&self, a: &Value) -> Result<ToolOutcome, HarnessError> {
        let id = a["id"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| HarnessError::Tool("`id` is required".into()))?;
        let wanted_scope = a["scope"].as_str().map(|s| s.trim()).unwrap_or("");
        let scopes: Vec<&str> = match wanted_scope {
            "user" => vec!["user"],
            "project" => vec!["project"],
            _ => vec!["user", "project"],
        };
        for scope in scopes {
            if let Some(sk) = crate::skills::read_body(&self.workspace, scope, id) {
                let mut out = format!(
                    "# Skill: {}\nScope: {}\nPath: {}\n\n{}",
                    sk.name, sk.scope, sk.path, sk.body
                );
                if !sk.warnings.is_empty() {
                    out.push_str("\n\n(warnings: ");
                    out.push_str(&sk.warnings.join("; "));
                    out.push(')');
                }
                return Ok(ToolOutcome::text(
                    true,
                    format!("Loaded skill {}", sk.id),
                    out,
                ));
            }
        }
        // Give the model the menu so it can correct a typo instead of retrying
        // the same wrong id.
        let listing = crate::skills::list(&self.workspace, None);
        let available: Vec<String> = listing
            .skills
            .iter()
            .filter(|s| s.enabled)
            .map(|s| format!("{} — {}", s.id, s.description))
            .collect();
        Err(HarnessError::Tool(if available.is_empty() {
            format!("no skill named `{id}`; no skills are installed")
        } else {
            format!(
                "no skill named `{id}`. Installed skills:\n{}",
                available.join("\n")
            )
        }))
    }
    /// `list_models` —— 把用户配置里的模型清单摊开给模型看。
    ///
    /// 从配置读而不是从注册表读：模型清单属于用户数据（设置页里编辑的那份），
    /// 每个 turn 都可能变；读一次成本可忽略。
    pub(super) async fn list_models_tool(
        &self,
        _a: &Value,
        _ctx: &ToolCtx,
    ) -> Result<ToolOutcome, HarnessError> {
        let cfg = crate::config::Config::load();
        let current = cfg.model.clone();
        let mut lines = Vec::new();
        let mut n = 0usize;
        for p in cfg.providers.iter().filter(|p| p.enabled) {
            let usable = !p.key.is_empty() || p.api == "opencode-free";
            for m in p.models.iter().filter(|m| m.enabled) {
                n += 1;
                let sel = format!("{}/{}", p.id, m.id);
                let mut caps: Vec<String> = Vec::new();
                if m.thinking {
                    caps.push("thinking".to_string());
                }
                if m.vision {
                    caps.push("vision".to_string());
                }
                if m.context > 0 {
                    caps.push(format!("ctx {}", fmt_ctx(m.context)));
                }
                lines.push(format!(
                    "{mark} {name} [{sel}] · provider {prov}{key}\n    {caps}",
                    mark = if sel == current { "*" } else { "-" },
                    name = if m.name.is_empty() { m.id.as_str() } else { m.name.as_str() },
                    prov = p.name,
                    key = if usable { "" } else { " (no API key — unusable)" },
                    caps = if caps.is_empty() { "no extra capabilities".to_string() } else { caps.join(", ") },
                ));
            }
        }
        let body = if n == 0 {
            "No models are configured. Ask the user to add one in Settings → Model.".to_string()
        } else {
            format!(
                "{} model(s) across {} provider(s). `*` marks the current one.\n\n{}\n\n\
To switch, the user changes it in Settings → Model (or the model chip under the composer) — \
you cannot switch models yourself.",
                n,
                cfg.providers.iter().filter(|p| p.enabled && p.models.iter().any(|m| m.enabled)).count(),
                lines.join("\n")
            )
        };
        Ok(ToolOutcome {
            ok: true,
            title: format!("Listed {n} model(s)"),
            display: DisplayKind::Plain(body.clone()),
            for_model: body,
        })
    }
    pub(super) async fn todo_write(&self, a: &Value, _ctx: &ToolCtx) -> Result<ToolOutcome, HarnessError> {
        // 参数校验:todos 必须是数组(空数组=清空计划,允许);status 必须是
        // 三态之一,非法直接报工具错误,别让脏状态进前端。
        let arr = a["todos"].as_array().ok_or_else(|| {
            HarnessError::Tool("`todos` must be an array of {id, content, status}".into())
        })?;
        let mut items: Vec<TodoItem> = Vec::with_capacity(arr.len());
        for t in arr {
            let status = t["status"].as_str().unwrap_or("pending");
            if !matches!(status, "pending" | "in_progress" | "completed") {
                return Err(HarnessError::Tool(format!(
                    "invalid todo status `{status}`: must be pending | in_progress | completed"
                )));
            }
            items.push(TodoItem {
                id: t["id"].as_str().unwrap_or("").to_string(),
                content: t["content"].as_str().unwrap_or("").to_string(),
                status: status.to_string(),
            });
        }
        let n = items.len();
        Ok(ToolOutcome {
            ok: true,
            title: format!("Updated plan · {n} items"),
            display: DisplayKind::Todo(items.clone()),
            for_model: format!(
                "Plan updated:\n{}",
                items
                    .iter()
                    .map(|i| format!("[{}] {}", i.status, i.content))
                    .collect::<Vec<_>>()
                    .join("\n")
            ),
        })
    }
    pub(super) async fn ask_user(&self, a: &Value, ctx: &ToolCtx) -> Result<ToolOutcome, HarnessError> {
        let question = a["question"].as_str().unwrap_or("").trim().to_string();
        if question.is_empty() {
            return Err(HarnessError::Tool("question must not be empty".into()));
        }
        // Keep the UI bounded and deterministic: trim, drop blanks/duplicates,
        // and cap the number of suggested choices.
        let mut options: Vec<String> = Vec::new();
        if let Some(raw) = a["options"].as_array() {
            for o in raw.iter().filter_map(|x| x.as_str()) {
                let v = o.trim();
                if v.is_empty() || options.iter().any(|x| x == v) {
                    continue;
                }
                options.push(v.to_string());
                if options.len() >= 8 {
                    break;
                }
            }
        }

        ctx.hub.publish(
            &ctx.session_id,
            "question",
            json!({"callId": ctx.call_id, "question": question, "options": options.clone()}),
        );
        // 侧栏「待提问」小球（淡黄）：置起未读位，进会话消费。
        let _ = ctx
            .store
            .update_meta(&ctx.session_id, |m| m.dot = true)
            .await;

        // ask_timeout_ms > 0（设置 → Agent 行为 → 提问自动裁决）：超时自动选
        // 第一项；没有选项就用空串（仍算"已回答"，走既有 None/Some 语义）。
        let answer = if ctx.ask_timeout_ms > 0 {
            match tokio::time::timeout(
                std::time::Duration::from_millis(ctx.ask_timeout_ms),
                ctx.questions.ask(&ctx.call_id, &ctx.session_id),
            )
            .await
            {
                Ok(a) => a,
                Err(_) => {
                    let auto = options.first().cloned().unwrap_or_default();
                    ctx.hub.publish(
                        &ctx.session_id,
                        "question.resolved",
                        json!({"callId": ctx.call_id, "answer": auto, "auto": true}),
                    );
                    Some(auto)
                }
            }
        } else {
            ctx.questions.ask(&ctx.call_id, &ctx.session_id).await
        };
        // `None` = timed out / interrupted; `Some("")` = the user submitted
        // an empty answer, which is still an explicit answer.
        let answered = answer.is_some();
        let answer = answer.map(|s| s.trim().to_string());
        let for_model = match &answer {
            Some(a) if !a.is_empty() => format!("The user answered: {a}"),
            Some(_) => "The user answered with an empty response.".to_string(),
            None => "The user did not answer the question (it timed out or the turn was interrupted).".to_string(),
        };

        Ok(ToolOutcome {
            ok: true,
            title: if answered {
                format!("Asked the user: {}", truncate(&question, 60))
            } else {
                format!("Asked the user (no answer): {}", truncate(&question, 60))
            },
            display: DisplayKind::Ask {
                question,
                options,
                answer,
            },
            for_model,
        })
    }
}
