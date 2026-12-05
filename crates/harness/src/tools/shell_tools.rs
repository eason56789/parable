//! Shell execution tools: foreground bash, background list and kill.

use super::*;

impl Registry {
    pub(super) async fn bash(&self, a: &Value, ctx: &ToolCtx) -> Result<ToolOutcome, HarnessError> {
        let command = a["command"].as_str().ok_or_else(|| {
            HarnessError::Tool("`command` is required".into())
        })?;
        let cwd = match a["cwd"].as_str() {
            Some(c) if !c.is_empty() && c != "." => self.resolve(c)?,
            _ => self.workspace.clone(),
        };
        // P3 资源上限：timeout 与后台终端的 TERM_TIMEOUT_MS（600s）对齐，
        // 模型传任意大值也不能把前台命令变成无限期占位。
        let timeout = a["timeout_ms"].as_u64().unwrap_or(120_000).min(600_000);
        // 模型写的调用意图（可选）：进工具卡标题与 hooks 载荷。
        let description = a["description"].as_str().unwrap_or_default();

        // 阶段四·沙箱 v1：默认 off，与改前行为完全一致；enforce 越权直接结构化
        // 拒绝（不弹审批）；warn 只在结果里标注。检查基于命令前置声明的 cwd +
        // 显式绝对路径/联网主机，不做脆弱的命令正则拆解。
        let policy = match ctx.config.as_ref() {
            Some(c) => crate::permission::SandboxPolicy::from_config(&*c.read().await),
            None => crate::permission::SandboxPolicy::off(),
        };
        let mut sandbox_notes: Vec<String> = Vec::new();
        for verdict in [
            policy.check_cwd(&self.workspace, &self.extra_dirs, &cwd),
            policy.check_command_paths(&self.workspace, &self.extra_dirs, command),
            policy.check_network_command(command),
        ] {
            match verdict {
                crate::permission::SandboxVerdict::Deny { code, message, suggestion } => {
                    return Err(HarnessError::PermissionDenied(format!(
                        "[{code}] {message}\n建议：{suggestion}"
                    )));
                }
                crate::permission::SandboxVerdict::Warn { notes } => sandbox_notes.extend(notes),
                crate::permission::SandboxVerdict::Allow => {}
            }
        }

        // 命令原文进权限链:面板上能看到真正要执行的命令,Always 规则按命令精确匹配
        ctx.authorize_shell("bash", &cwd.to_string_lossy(), Risk::Shell, command)
            .await?;
        // background: 交给后台终端托管，立即返回 job id，输出继续在
        // 「后台终端」面板里流。适合 dev server、watch 任务、长构建——
        // 它们本来就要跑几分钟，挡在前台只会让整轮卡住。
        if a["background"].as_bool().unwrap_or(false) {
            let Some(terms) = ctx.terms.as_ref() else {
                return Err(HarnessError::Tool(
                    "background execution is not available in this context; run the command in the foreground instead"
                        .into(),
                ));
            };
            let job = terms
                .start(ctx.hub.clone(), cwd.clone(), command.to_string())
                .await?;
            let mut body = format!(
                "Started in the background as job `{id}`.\n\
Command: {command}\n\
Working directory: {cwd}\n\n\
It keeps running after this turn. The user can watch and stop it in the 后台终端 panel. \
Poll `background_list` to check status/output, or `background_kill` to stop it.",
                id = job.id,
                command = command,
                cwd = cwd.display(),
            );
            if !sandbox_notes.is_empty() {
                body.push_str("\n[沙箱提示] ");
                body.push_str(&sandbox_notes.join("；"));
            }
            return Ok(ToolOutcome {
                ok: true,
                title: format!("Started in background · {}", truncate(if description.trim().is_empty() { command } else { description }, 60)),
                display: DisplayKind::Plain(body.clone()),
                for_model: body,
            });
        }
        let mut outcome = shell::bash(
            command,
            &cwd,
            timeout,
            &ctx.hub,
            &ctx.session_id,
            &ctx.call_id,
            description,
        )
        .await?;
        if !sandbox_notes.is_empty() {
            let note = format!("[沙箱提示] {}", sandbox_notes.join("；"));
            outcome.for_model = format!("{note}\n{}", outcome.for_model);
        }
        Ok(outcome)
    }
    /// `background_list` —— 看后台 job 的状态与输出尾巴。
    pub(super) async fn background_list(
        &self,
        a: &Value,
        ctx: &ToolCtx,
    ) -> Result<ToolOutcome, HarnessError> {
        let Some(terms) = ctx.terms.as_ref() else {
            return Err(HarnessError::Tool("background jobs are not mounted".into()));
        };
        let only = a["id"].as_str().unwrap_or("").trim();
        let jobs = terms.list().await;
        let picked: Vec<_> = jobs
            .iter()
            .filter(|j| only.is_empty() || j.id == only)
            .collect();
        if picked.is_empty() {
            let body = if only.is_empty() {
                "No background jobs.".to_string()
            } else {
                format!("No background job with id `{only}`.")
            };
            return Ok(ToolOutcome {
                ok: true,
                title: "Background jobs".into(),
                display: DisplayKind::Plain(body.clone()),
                for_model: body,
            });
        }
        let mut body = String::new();
        for j in &picked {
            body.push_str(&format!(
                "`{}` [{}] exit={} · {}\n  cwd: {}\n  output (tail):\n{}\n\n",
                j.id,
                j.status,
                j.exit.map(|e| e.to_string()).unwrap_or_else(|| "-".into()),
                truncate(&j.command, 120),
                j.cwd,
                if j.output.trim().is_empty() { "  (no output yet)" } else { j.output.trim_end() }
            ));
        }
        Ok(ToolOutcome {
            ok: true,
            title: format!("{} background job(s)", picked.len()),
            display: DisplayKind::Plain(body.clone()),
            for_model: body,
        })
    }
    /// `background_kill` —— 停掉一个后台 job（整棵进程树）。
    pub(super) async fn background_kill(
        &self,
        a: &Value,
        ctx: &ToolCtx,
    ) -> Result<ToolOutcome, HarnessError> {
        let Some(terms) = ctx.terms.as_ref() else {
            return Err(HarnessError::Tool("background jobs are not mounted".into()));
        };
        let id = a["id"].as_str().unwrap_or("").trim();
        if id.is_empty() {
            return Err(HarnessError::Tool("`id` is required".into()));
        }
        ctx.authorize("background_kill", id, Risk::Shell).await?;
        let ok = terms.kill(&ctx.hub, id).await;
        let body = if ok {
            format!("Killed background job `{id}` (whole process tree).")
        } else {
            format!("No running background job with id `{id}`.")
        };
        Ok(ToolOutcome {
            ok,
            title: if ok { format!("Killed {id}") } else { format!("No job {id}") },
            display: DisplayKind::Plain(body.clone()),
            for_model: body,
        })
    }
}
