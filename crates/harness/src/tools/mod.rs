//! The tool set the agent can call. Every tool returns a [`ToolOutcome`] which
//! carries three things at once: a collapsed-card title, a structured payload the
//! frontend renders, and the text the model actually reads.

pub mod fs;
pub mod shell;
pub mod search;
pub mod web;

use crate::config::Config;
use crate::error::HarnessError;
use crate::event::EventHub;
use crate::permission::{PermissionBroker, Risk};
use serde::Serialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

// ------------------------------------------------------------------ outputs

#[derive(Debug, Clone, Serialize)]
pub struct DiffLine {
    /// ` ` context, `+` added, `-` removed
    pub sign: char,
    pub old_no: Option<u64>,
    pub new_no: Option<u64>,
    pub text: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct TodoItem {
    pub id: String,
    pub content: String,
    pub status: String,
}

/// 一条结构化的网页搜索结果（给界面渲染卡片用）。
#[derive(Debug, Clone, serde::Serialize)]
pub struct SearchItem {
    pub title: String,
    pub url: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub date: String,
    #[serde(default)]
    pub snippet: String,
}

#[derive(Debug, Clone)]
pub enum DisplayKind {
    Plain(String),
    /// 统一搜索工具的结构化结果：界面按「来源/日期 · 标题 · 摘要」卡片排布。
    Search {
        query: String,
        provider: String,
        /// 搜索档位：`quick`（简单事实题轻量单搜）/ `deep`（复杂调研）。
        depth: String,
        items: Vec<SearchItem>,
    },
    FileRead {
        path: String,
        lines: Vec<(u64, String)>,
        total: u64,
    },
    FileDiff {
        path: String,
        lines: Vec<DiffLine>,
        added: usize,
        removed: usize,
    },
    Shell {
        command: String,
        stdout: String,
        stderr: String,
        exit: i32,
    },
    Ask {
        question: String,
        options: Vec<String>,
        /// `None` means the question was never answered (timeout/interrupt);
        /// `Some("")` is a real but empty response, which is still "answered".
        answer: Option<String>,
    },
    Todo(Vec<TodoItem>),
    /// Screenshot / computer-use image, base64 inline.
    Image {
        media_type: String,
        data: String,
    },
}

impl DisplayKind {
    /// Serialize into the shape the frontend `renderToolCard` expects.
    pub fn to_payload(&self) -> Value {
        match self {
            DisplayKind::Plain(s) => json!({"kind":"plain","text": s}),
            DisplayKind::FileRead { path, lines, total } => json!({
                "kind":"read","path": path,"total": total,
                "lines": lines.iter().map(|(n, t)| json!({"n": n, "text": t})).collect::<Vec<_>>()
            }),
            DisplayKind::FileDiff { path, lines, added, removed } => json!({
                "kind":"diff","path": path,"added": added,"removed": removed,
                "lines": lines.iter().map(|l| json!({"sign": l.sign.to_string(), "old": l.old_no, "new": l.new_no, "text": l.text})).collect::<Vec<_>>()
            }),
            DisplayKind::Shell { command, stdout, stderr, exit } => json!({
                "kind":"shell","command": command,"stdout": stdout,"stderr": stderr,"exit": exit
            }),
            DisplayKind::Ask { question, options, answer } => json!({
                "kind":"ask","question": question,"options": options,
                "answered": answer.is_some(),"answer": answer
            }),
            DisplayKind::Todo(items) => json!({
                "kind":"todo","todos": items
            }),
            DisplayKind::Search { query, provider, depth, items } => json!({
                "kind":"search","query": query,"provider": provider,"depth": depth,"items": items
            }),
            DisplayKind::Image { media_type, data } => json!({
                "kind":"image","media_type": media_type,"data": data
            }),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ToolOutcome {
    pub ok: bool,
    /// Short text for the collapsed card header, e.g. `Read src/main.rs · 214 lines`.
    pub title: String,
    pub display: DisplayKind,
    /// Text handed back to the model.
    pub for_model: String,
}

impl ToolOutcome {
    pub fn text(ok: bool, title: impl Into<String>, for_model: impl Into<String>) -> Self {
        let fm = for_model.into();
        Self {
            ok,
            title: title.into(),
            display: DisplayKind::Plain(fm.clone()),
            for_model: fm,
        }
    }
}

// ------------------------------------------------------------------ context

/// Type-erased handle used by `spawn_agent` to start a child turn.
///
/// This must be a trait object, not a concrete `AgentRuntime`: `AgentRuntime`'s
/// async methods return opaque futures whose type would otherwise close a cycle
/// through `ToolCtx`. Erasing the type here is what breaks it.
#[async_trait::async_trait]
pub trait TurnStarter: Send + Sync {
    async fn start_child(
        &self,
        session_id: &str,
        prompt: &str,
        model: &str,
    ) -> Result<String, HarnessError>;

    /// 带 TurnOptions 启动子轮（子代理继承父轮权限/思考档位用）。
    /// 同样必须经由 trait 对象调用：保持 future 类型擦除，避免
    /// `start_turn` 的 opaque future 经 tokio::spawn 的 Send 检查
    /// 递归套回自身（E0391 cycle）。
    async fn start_child_opts(
        &self,
        session_id: &str,
        prompt: &str,
        opts: crate::agent::TurnOptions,
    ) -> Result<String, HarnessError> {
        // 默认兜底：退化为无 opts 的路径（读全局配置）。
        self.start_child(session_id, prompt, &opts.model_sel).await
    }

    /// 在既有会话上启动一轮（DSH send_message 唤醒空闲的 lead 用）。
    /// 同样走 trait 对象擦除 future 类型，避免与 run_turn 形成 opaque cycle。
    async fn start_session(
        &self,
        _session_id: &str,
        _prompt: &str,
        _attachments: Vec<crate::agent::Attachment>,
        _opts: crate::agent::TurnOptions,
    ) -> Result<String, HarnessError> {
        Err(HarnessError::Other("start_session not supported".into()))
    }
}

pub struct ToolCtx {
    pub workspace: PathBuf,
    pub permission_mode: String,
    pub plan_mode: bool,
    pub broker: Arc<PermissionBroker>,
    pub questions: Arc<crate::agent::QuestionBroker>,
    pub hub: EventHub,
    pub session_id: String,
    pub call_id: String,
    /// Present when scheduled tasks are mounted; `schedule_*` tools need it.
    pub schedule: Option<Arc<crate::schedule::ScheduleService>>,
    /// Present when subagents are mounted; `agent_*` tools need it.
    pub subagents: Option<Arc<crate::subagent::SubagentService>>,
    /// Session store — the team board lives with the root session.
    pub store: crate::session::SharedStore,
    /// Agent runtime, so `spawn_agent` can start a child turn.
    pub runtime: Option<Arc<dyn TurnStarter>>,
    /// DeepSeek Search API key; empty disables `deepseek_search`.
    pub search_key: String,
    /// AnySearch API key; empty = anonymous (IP-rate-limited) `anysearch_search`.
    pub anysearch_key: String,
    /// User's preferred search source: "auto" | "deepseek" | "anysearch" | "multi".
    pub search_pref: String,
    /// 搜索供应商管理页里启用的 provider（顺序即优先级）："anysearch" | "deepseek" | "engines"。
    /// 空 = 全部可用。
    pub search_providers: Vec<String>,
    /// Computer-use bridge (CDP); present when the runtime mounts it.
    pub computer: Option<Arc<crate::computer::ComputerBridge>>,
    /// OS 级桌面桥（截屏 + UIA + SendInput；仅 Windows）。
    pub desktop: Option<Arc<crate::desktop::DesktopBridge>>,
    /// ask_user 自动裁决超时（毫秒；0 = 关闭，一直等用户）。
    pub ask_timeout_ms: u64,
    /// 生命周期 hooks（本 turn 快照）。
    pub hooks: Arc<Vec<crate::hooks::HookConfig>>,
    /// 文件检查点存储（写入前快照旧内容）。
    pub checkpoint: Option<Arc<crate::checkpoint::CheckpointStore>>,
    /// 当前 turn id（检查点分组键）。
    pub turn_id: String,
    /// MCP 管理器（mcp_* 工具的执行后端）。
    pub mcp: Option<Arc<crate::mcp::McpManager>>,
    /// 实时配置句柄：`settings_get` / `settings_set` 用它读写应用设置，
    /// 改完立即对后续 turn 生效（同一个 Arc 被 agent 与 server 共享）。
    pub config: Option<Arc<tokio::sync::RwLock<crate::config::Config>>>,
    /// 后台终端注册表：`bash(background:true)` 把命令交给它托管，
    /// 立即返回一个 job id，输出仍在「后台终端」面板里实时可见。
    pub terms: Option<crate::term::TerminalRegistry>,
}

impl ToolCtx {
    /// 所有权限入口的统一闸门:plan 模式白名单 → ~/.parable 硬拒 → 规则/模式
    /// 判定(auto_allow)→ 挂起等用户决策。保证每条路径都不漏检查与审计。
    async fn gate(
        &self,
        tool: &str,
        path: &str,
        risk: Risk,
        command: Option<&str>,
        reason: &str,
        preview: Option<&str>,
    ) -> Result<(), HarnessError> {
        if self.plan_mode
            && !matches!(
                tool,
                "read_file" | "glob" | "grep" | "list_dir" | "todo_write" | "ask_user"
                    | "read_skill" | "mcp_list" | "submit_plan"
            )
        {
            return Err(HarnessError::PermissionDenied(
                "plan mode is on: only read-only tools and planning are allowed".into(),
            ));
        }
        // ~/.parable 内部（config/permissions/sessions/logs/uploads）不再被
        // 只读工具硬拦：用户要 agent 直接查看自己的会话/日志/配置时，这条
        // 规则会让它连读都读不到。改动仍受权限链约束（写操作照常询问），
        // 凭据泄露风险由下面的权限提示与「提示词注入」系统规则兜底。
        // C-07：deny 规则是硬阻断，直接拒绝、不弹确认框（确认流里的「允许
        // 一次」不能覆盖 deny）。ask/allow/未命中交给下面的规则/模式判定。
        if self.broker.rule_denied(tool, path, command).await {
            self.broker.note_decision(&self.call_id, "deny").await;
            return Err(HarnessError::PermissionDenied(format!(
                "denied by rule: {tool} on {path}"
            )));
        }
        if self
            .broker
            .auto_allow(
                &self.permission_mode,
                tool,
                path,
                command,
                risk,
                &self.workspace,
            )
            .await
        {
            // 规则/模式放行同样留痕,decision 标 "auto"。
            self.broker.audit_auto(&self.call_id, tool, path, risk).await;
            self.broker.note_decision(&self.call_id, "auto").await;
            return Ok(());
        }
        let d = self
            .broker
            .request(
                &self.call_id,
                &self.session_id,
                tool,
                path,
                risk,
                reason,
                preview.map(|s| s.to_string()),
                command,
            )
            .await?;
        if d.allowed() {
            Ok(())
        } else {
            Err(HarnessError::PermissionDenied(format!(
                "user declined {tool} on {path}"
            )))
        }
    }

    pub async fn authorize(&self, tool: &str, path: &str, risk: Risk) -> Result<(), HarnessError> {
        self.gate(tool, path, risk, None, "", None).await
    }

    /// Like [`authorize`] but carries a diff preview into the permission panel.
    pub async fn authorize_with_preview(
        &self,
        tool: &str,
        path: &str,
        risk: Risk,
        preview: &str,
    ) -> Result<(), HarnessError> {
        self.gate(tool, path, risk, None, "", Some(preview)).await
    }

    /// shell 类工具(bash / 插件命令):渲染后的命令原文进入权限链——面板的
    /// reason 里能看到真正要执行的命令,Always 规则也按命令精确匹配。
    pub async fn authorize_shell(
        &self,
        tool: &str,
        path: &str,
        risk: Risk,
        command: &str,
    ) -> Result<(), HarnessError> {
        self.gate(
            tool,
            path,
            risk,
            Some(command),
            &format!("command: {command}"),
            None,
        )
        .await
    }

    /// 自定义 reason / 预览内容的权限请求(如插件 manifest 全文)。
    pub async fn authorize_with_reason(
        &self,
        tool: &str,
        path: &str,
        risk: Risk,
        reason: &str,
        preview: Option<&str>,
    ) -> Result<(), HarnessError> {
        self.gate(tool, path, risk, None, reason, preview).await
    }

    /// 工作区外写操作的专项确认：ws/ask 模式必须由用户在权限面板明确点
    /// 允许（reason 写明「工作区外路径」并附 diff 预览）；full 模式仍遵守
    /// deny/ask 规则，但未被规则拦住时按「完全访问」直接放行。plan 模式与
    /// deny 规则照旧硬拒。
    pub async fn authorize_outside_workspace(
        &self,
        tool: &str,
        path: &str,
        risk: Risk,
        preview: Option<&str>,
    ) -> Result<(), HarnessError> {
        if self.plan_mode {
            return Err(HarnessError::PermissionDenied(
                "plan mode is on: only read-only tools and planning are allowed".into(),
            ));
        }
        if self.broker.rule_denied(tool, path, None).await {
            self.broker.note_decision(&self.call_id, "deny").await;
            return Err(HarnessError::PermissionDenied(format!(
                "denied by rule: {tool} on {path}"
            )));
        }
        // full = 用户明确选择的全放行（UI 文案：「不再询问」）。显式 ask/deny
        // 规则仍由 auto_allow 拦截；没有规则时区外写入也不应再挂起等确认。
        if self.permission_mode == "full"
            && self
                .broker
                .auto_allow("full", tool, path, None, risk, &self.workspace)
                .await
        {
            self.broker.audit_auto(&self.call_id, tool, path, risk).await;
            self.broker.note_decision(&self.call_id, "auto").await;
            return Ok(());
        }
        let reason = "target path is outside the workspace — confirm to let the AI access this file";
        let d = self
            .broker
            .request(
                &self.call_id,
                &self.session_id,
                tool,
                path,
                risk,
                reason,
                preview.map(|s| s.to_string()),
                None,
            )
            .await?;
        if d.allowed() {
            Ok(())
        } else {
            Err(HarnessError::PermissionDenied(format!(
                "user declined {tool} on {path} (outside workspace)"
            )))
        }
    }

    /// 权限总闸收口（P1）：信息型/控制型工具的轻量闸门。
    ///
    /// `GATED_INFO_TOOLS` 里的工具此前从不调用 authorize——plan 模式白名单与
    /// permissions.toml 的 deny 规则对它们全部失效。这里统一补两道硬检查：
    /// - plan 模式：与 [`gate`] 同一份白名单口径，白名单外直接拒绝；
    /// - deny 规则：命中即硬拒（C-07 语义，不弹确认框）；
    /// 放行时落一条 ReadOnly 审计（audit_auto），保证审计链不再漏掉这些工具。
    ///
    /// 刻意不走完整 [`gate`]：这些工具没有真实路径主体，ws/ask 模式下
    /// auto_allow 必然落空，会把纯查询操作也送去弹确认框；而 ask_user /
    /// todo_write 本身参与提问/计划流程，authorize 里再挂起等确认会与
    /// 自己的面板互锁——所以本闸门只做拦截与审计，不挂起。
    /// 控制型动作 `agent_interrupt` 不在名单里：它单独走完整 [`gate`] 按
    /// Risk::Write 审批（见 execute_inner）。
    async fn gate_info(&self, tool: &str) -> Result<(), HarnessError> {
        if self.plan_mode
            && !matches!(
                tool,
                "read_file" | "glob" | "grep" | "list_dir" | "todo_write" | "ask_user"
                    | "read_skill" | "mcp_list" | "submit_plan"
            )
        {
            return Err(HarnessError::PermissionDenied(
                "plan mode is on: only read-only tools and planning are allowed".into(),
            ));
        }
        // deny 规则是硬阻断（C-07）；这些工具没有路径主体，path 传空串，
        // 只有 tool 维度（或 path=`*`）的规则才会命中。
        if self.broker.rule_denied(tool, "", None).await {
            self.broker.note_decision(&self.call_id, "deny").await;
            return Err(HarnessError::PermissionDenied(format!(
                "denied by rule: {tool}"
            )));
        }
        // 审计落痕（不挂起）：decision 标 "auto"，与 gate 放行路径同口径。
        self.broker
            .audit_auto(&self.call_id, tool, "", Risk::ReadOnly)
            .await;
        self.broker.note_decision(&self.call_id, "auto").await;
        Ok(())
    }
}

// ------------------------------------------------------------------ schema helpers

fn obj(props: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": props,
        "required": required,
        "additionalProperties": false
    })
}

/// 工具卡摘要的「调用意图」字段说明。做法照 ZCode：模型在工具入参里写一句
/// 人话说明这一步要干什么，界面摘要行展示它——用户读的是这句话，而且常常
/// 看不到命令/参数本身，所以禁止复述命令文本、参数或文件路径。关键词概括
/// （toolDesc）只做模型没填时的兜底。
const DESC_PROMPT_BASH: &str = "One-line description of what this command does, in the language the user is speaking. The user reads this line in the interface and often never sees the command itself: say what it does in plain words, active voice - never echo the command text, its flags, or file paths. Keep simple commands to a few words (ls -> \"List files in current directory\", git status -> \"Show working tree status\"). Give piped or obscure commands enough context (find . -name \"*.tmp\" -exec rm {} \\; -> \"Find and delete all .tmp files recursively\").";
const DESC_PROMPT_READ: &str =
    "One-line description of what you are looking for and why, in the language the user is speaking. Do not restate the file path - it is shown separately.";
const DESC_PROMPT_WRITE: &str = "One-line description of what this write achieves and why, in the language the user is speaking. Do not restate the path or the content.";
const DESC_PROMPT_EDIT: &str = "One-line description of what this edit changes and why, in the language the user is speaking. Do not restate the path or the old/new text.";

fn str_prop(desc: &str) -> Value {
    json!({"type":"string","description": desc})
}

fn int_prop(desc: &str) -> Value {
    json!({"type":"integer","description": desc})
}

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

// ---------------------------------------------------------------- live settings

/// 模型可以读写的设置键：(键, 当前值, 说明)。
///
/// 刻意不含 providers / model / key / proxy / mcp_servers / hooks：这些改错
/// 一次就能让应用不可用，只能由用户自己在设置里动。
fn settings_snapshot(cfg: &crate::config::Config) -> Vec<(String, String, String)> {
    let b = |x: bool| if x { "true" } else { "false" }.to_string();
    vec![
        ("theme".into(), cfg.theme.clone(), "light | dark | auto".into()),
        ("font".into(), cfg.font.clone(), "serif | sans | mono".into()),
        ("size".into(), cfg.size.to_string(), "chat font size 14-20".into()),
        ("ui_size".into(), cfg.ui_size.to_string(), "interface font size 11-18".into()),
        ("line_height".into(), format!("{}", cfg.line_height), "line height 1.2-2.4".into()),
        ("density".into(), cfg.density.clone(), "airy | cozy | compact".into()),
        ("width".into(), cfg.width.to_string(), "content width 600-960".into()),
        ("accent".into(), cfg.accent.clone(), "accent color, hex".into()),
        ("lang".into(), cfg.lang.clone(), "zh | en".into()),
        ("name".into(), cfg.name.clone(), "how the assistant addresses the user".into()),
        ("think".into(), b(cfg.think), "show reasoning blocks".into()),
        ("stream".into(), b(cfg.stream), "stream the answer as it is generated".into()),
        ("side".into(), b(cfg.side), "show the session sidebar".into()),
        ("thinking_level".into(), cfg.thinking_level.to_string(), "0-3, 0 = thinking off".into()),
        ("permission_mode".into(), cfg.permission_mode.clone(), "ask | ws | full".into()),
        ("followup_mode".into(), cfg.followup_mode.clone(), "queue | steer".into()),
        ("compaction_enabled".into(), b(cfg.compaction_enabled), "auto-compact long contexts".into()),
        ("compaction_pct".into(), cfg.compaction_pct.to_string(), "compact at this % of context (50-95)".into()),
        ("ctx_warn_pct".into(), cfg.ctx_warn_pct.to_string(), "context warning threshold (50-95)".into()),
        ("notify".into(), b(cfg.notify), "system notification when a turn ends".into()),
        ("notify_sound".into(), b(cfg.notify_sound), "play a sound with the notification".into()),
        ("ask_auto_resolve".into(), b(cfg.ask_auto_resolve), "auto-pick the first answer after 120s".into()),
        ("keep_awake".into(), b(cfg.keep_awake), "keep the machine awake during a turn".into()),
        ("auto_archive_days".into(), cfg.auto_archive_days.to_string(), "archive idle sessions after N days (0=off)".into()),
        ("code_line_numbers".into(), b(cfg.code_line_numbers), "line numbers in code blocks".into()),
        ("code_wrap".into(), b(cfg.code_wrap), "wrap long code lines".into()),
        ("link_target".into(), cfg.link_target.clone(), "where clicked links open: side | window | system".into()),
        ("prefs".into(), cfg.prefs.clone(), "free-form user preferences, injected into the prompt".into()),
    ]
}

fn settings_value(cfg: &crate::config::Config, key: &str) -> String {
    settings_snapshot(cfg)
        .into_iter()
        .find(|(k, _, _)| k == key)
        .map(|(_, v, _)| v)
        .unwrap_or_default()
}

/// 把一个外部值写进配置，校验规则与设置面板一致：越界即拒绝，不做静默截断。
fn apply_setting(
    cfg: &mut crate::config::Config,
    key: &str,
    v: &serde_json::Value,
) -> Result<(), String> {
    let as_str = || {
        v.as_str()
            .map(|s| s.to_string())
            .ok_or_else(|| "expected a string".to_string())
    };
    // 模型读到的当前值是字符串（settings_get 的文本形式），照着改回来时
    // 也常给字符串。数字/布尔键同时接受原生类型与字符串形式，省掉
    // 「类型不对」这种对模型毫无意义的报错。
    let as_bool = || match v {
        serde_json::Value::Bool(b) => Ok(*b),
        serde_json::Value::String(s) => match s.trim() {
            "true" => Ok(true),
            "false" => Ok(false),
            other => Err(format!("expected true/false, got `{other}`")),
        },
        _ => Err("expected true/false".to_string()),
    };
    let as_u32 = |lo: u32, hi: u32| -> Result<u32, String> {
        let n = match v {
            serde_json::Value::Number(n) => n
                .as_u64()
                .ok_or_else(|| "expected a whole number".to_string())? as u32,
            serde_json::Value::String(s) => s
                .trim()
                .parse::<u32>()
                .map_err(|_| format!("expected a whole number, got `{s}`"))?,
            _ => return Err("expected a number".to_string()),
        };
        if n < lo || n > hi {
            return Err(format!("must be between {lo} and {hi}"));
        }
        Ok(n)
    };
    let one_of = |opts: &[&str]| -> Result<String, String> {
        let s = as_str()?;
        if opts.contains(&s.as_str()) {
            Ok(s)
        } else {
            Err(format!("must be one of {}", opts.join(" | ")))
        }
    };
    match key {
        "theme" => cfg.theme = one_of(&["light", "dark", "auto"])?,
        "font" => cfg.font = one_of(&["serif", "sans", "mono"])?,
        "size" => cfg.size = as_u32(10, 32)?,
        "ui_size" => cfg.ui_size = as_u32(11, 18)?,
        "line_height" => {
            let n = match v {
                serde_json::Value::Number(n) => n.as_f64(),
                serde_json::Value::String(s) => s.trim().parse::<f64>().ok(),
                _ => None,
            }
            .ok_or_else(|| "expected a number".to_string())?;
            if !(1.2..=2.4).contains(&n) {
                return Err("must be between 1.2 and 2.4".into());
            }
            cfg.line_height = n as f32;
        }
        "density" => cfg.density = one_of(&["airy", "cozy", "compact"])?,
        "width" => cfg.width = as_u32(600, 960)?,
        "accent" => {
            let s = as_str()?;
            if !s.starts_with('#') || s.len() != 7 {
                return Err("must be a hex color like #d97757".into());
            }
            cfg.accent = s;
        }
        "lang" => cfg.lang = one_of(&["zh", "en"])?,
        "name" => cfg.name = as_str()?,
        "think" => cfg.think = as_bool()?,
        "stream" => cfg.stream = as_bool()?,
        "side" => cfg.side = as_bool()?,
        "thinking_level" => cfg.thinking_level = as_u32(0, 3)?,
        "permission_mode" => cfg.permission_mode = one_of(&["ask", "ws", "full"])?,
        "followup_mode" => cfg.followup_mode = one_of(&["queue", "steer"])?,
        "compaction_enabled" => cfg.compaction_enabled = as_bool()?,
        "compaction_pct" => cfg.compaction_pct = as_u32(50, 95)?,
        "ctx_warn_pct" => cfg.ctx_warn_pct = as_u32(50, 95)?,
        "notify" => cfg.notify = as_bool()?,
        "notify_sound" => cfg.notify_sound = as_bool()?,
        "ask_auto_resolve" => cfg.ask_auto_resolve = as_bool()?,
        "keep_awake" => cfg.keep_awake = as_bool()?,
        "auto_archive_days" => {
            let n = match v {
                serde_json::Value::Number(n) => n.as_u64(),
                serde_json::Value::String(s) => s.trim().parse::<u64>().ok(),
                _ => None,
            }
            .ok_or_else(|| "expected a number".to_string())? as u32;
            if n != 0 && !(1..=365).contains(&n) {
                return Err("must be 0 (off) or 1-365 days".into());
            }
            cfg.auto_archive_days = n;
        }
        "code_line_numbers" => cfg.code_line_numbers = as_bool()?,
        "code_wrap" => cfg.code_wrap = as_bool()?,
        "link_target" => cfg.link_target = one_of(&["side", "system"])?,
        "prefs" => cfg.prefs = as_str()?,
        other => return Err(format!("unknown setting key `{other}`")),
    }
    Ok(())
}

fn bool_prop(desc: &str) -> Value {
    json!({"type":"boolean","description": desc})
}

/// 递归导图节点 schema（`set_tree` / `mindmap_create.tree` 复用）。
/// Rust 侧递归生成 JSON Schema；深度封顶避免展开成无限大对象。
fn mindmap_tree_node_schema(depth: u32) -> Value {
    let children = if depth < 8 {
        json!({
            "type": "array",
            "description": "子节点数组（递归同结构）",
            "items": mindmap_tree_node_schema(depth + 1),
        })
    } else {
        json!({"type": "array", "items": {"type": "object"}})
    };
    json!({
        "type": "object",
        "description": "导图节点：text 必填；其余属性可选；children 为递归子节点",
        "properties": {
            "text": str_prop("节点文本（必填，1..4000 字符）"),
            "note": str_prop("备注（Markdown，可选）"),
            "icon": str_prop("emoji 或内置图标名（可选）"),
            "color": str_prop("调色板 key 或 #hex 颜色（可选）"),
            "status": str_prop("状态：none | todo | doing | done | blocked（可选）"),
            "priority": str_prop("优先级：none | low | medium | high | urgent（可选）"),
            "progress": int_prop("进度 0..100（可选）"),
            "tags": json!({"type":"array","items":{"type":"string"},"description":"标签数组（可选）"}),
            "children": children,
        },
        "required": ["text"],
    })
}

/// `mindmap_apply` 的单条 op schema（契约 §3；op 类型与字段见工具描述）。
fn mindmap_op_schema() -> Value {
    json!({
        "type": "object",
        "description": "单条思维导图操作（契约 §3）：顶层 op 字段标识类型，其余字段按类型填写",
        "properties": {
            "op": str_prop("操作类型：add_node | update_node | delete_node | move_node | set_position | clear_positions | add_edge | update_edge | delete_edge | update_map | set_tree"),
            "node_id": str_prop("待更新/删除/移动/定位的节点 id"),
            "new_parent_id": str_prop("move_node：新父节点 id"),
            "index": int_prop("同级插入位置（缺省末尾）"),
            "text": str_prop("节点文本"),
            "note": str_prop("备注（Markdown）"),
            "icon": str_prop("emoji 或图标名"),
            "color": str_prop("调色板 key 或 #hex"),
            "text_color": str_prop("文字色 #hex"),
            "shape": str_prop("rounded | pill | rect | underline | cloud | card"),
            "status": str_prop("none | todo | doing | done | blocked"),
            "priority": str_prop("none | low | medium | high | urgent"),
            "progress": int_prop("0..100"),
            "collapsed": bool_prop("是否折叠"),
            "tags": json!({"type":"array","items":{"type":"string"}}),
            "assignee": str_prop("负责人（成员名或 session id）"),
            "task_id": str_prop("关联的团队任务 id"),
            "link": str_prop("外部链接 URL"),
            "clear_fields": json!({"type":"array","items":{"type":"string"},"description":"要置空的可空字段：assignee|task_id|link|text_color|color|icon|note"}),
            "cascade": bool_prop("delete_node：true=级联删除后代；false=子节点提升到本节点父级"),
            "source": str_prop("add_edge：起点节点 id"),
            "target": str_prop("add_edge：终点节点 id"),
            "edge_id": str_prop("update_edge / delete_edge：边 id"),
            "label": str_prop("边标签"),
            "kind": str_prop("relation | dependency | flow"),
            "style": str_prop("solid | dashed | dotted"),
            "x": json!({"type":"number","description":"set_position：世界坐标 x"}),
            "y": json!({"type":"number","description":"set_position：世界坐标 y"}),
            "title": str_prop("update_map：导图标题"),
            "description": str_prop("update_map：导图描述"),
            "layout": str_prop("right | left | both | org | radial | fishbone"),
            "keep_root": bool_prop("set_tree：true=复用根节点 id"),
            "tree": mindmap_tree_node_schema(0),
        },
    })
}

/// `team_outline_apply` 的单条 op schema：字段按 `op` 类型填写。
fn team_outline_op_schema() -> Value {
    json!({
        "type": "object",
        "description": "单条团队结构操作；op 必填，其余字段按操作类型填写",
        "properties": {
            "op": str_prop("操作类型：create_team | update_team | delete_team | move_team | duplicate_team | add_agent | remove_agent | update_agent_node"),
            "id": str_prop("create_team：新队伍自定义 id（可选，缺省生成 team-<uuid>）；add_agent：新成员节点自定义 id（可选，缺省生成 node-<uuid>）"),
            "team_id": str_prop("目标队伍 id（也接受唯一队伍名）；别名 team。update_team/delete_team/move_team/duplicate_team/add_agent 必填；remove_agent/update_agent_node 可选（校验/移动到该队伍）"),
            "parent_id": str_prop("父队伍 id（create_team 缺省为顶层；move_team 缺省或空串移到顶层；duplicate_team 缺省复制为同级兄弟）；别名 parent"),
            "name": str_prop("队伍名称：create_team 必填；update_team/duplicate_team 可选"),
            "note": str_prop("队伍备注（最多 2000 字符）"),
            "collapsed": bool_prop("队伍是否折叠"),
            "index": int_prop("同级插入位置（0 起，缺省末尾/原位）"),
            "agent": str_prop("add_agent / update_agent_node：引用智能体库中的智能体（名称或 id，推荐直接用名称；会自动解析 scope 与 agent_id）"),
            "agent_id": str_prop("add_agent / update_agent_node：智能体在库里的 id（与 scope 搭配；也可改用 agent）"),
            "scope": str_prop("agent_id 所属作用域：user | project（缺省优先匹配已有配置）"),
            "node_id": str_prop("remove_agent / update_agent_node：队伍里的成员节点 id（从 team_outline_get 获取）"),
        },
        "required": ["op"],
    })
}

// ------------------------------------------------------------------ images

/// 扩展名 → 图片 MIME。只认常见的截图、网页图片格式。
fn image_mime(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "bmp" => Some("image/bmp"),
        _ => None,
    }
}

/// 魔数校验：扩展名说它是图，文件头也得像。防呆，不做完整解码。
fn magic_matches(bytes: &[u8], mime: &str) -> bool {
    match mime {
        "image/png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "image/jpeg" => bytes.starts_with(b"\xff\xd8\xff"),
        "image/gif" => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
        "image/webp" => bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP",
        "image/bmp" => bytes.starts_with(b"BM"),
        _ => false,
    }
}

/// 零依赖 base64（标准字母表 + padding），与项目"不引入编解码依赖"的取向一致。
fn base64_encode(data: &[u8]) -> String {
    const TBL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TBL[(n >> 18) as usize & 63] as char);
        out.push(TBL[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { TBL[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { TBL[n as usize & 63] as char } else { '=' });
    }
    out
}

/// 读取一张图片：base64 后以图像块回传，视觉模型直接看图。
/// 前端工具卡与视觉管线（与 browser_screenshot 相同）都已就绪。
fn read_image(path: &Path, mime: &str) -> Result<ToolOutcome, HarnessError> {
    const MAX_IMAGE: u64 = 5 * 1024 * 1024;
    let meta = std::fs::metadata(path)
        .map_err(|e| HarnessError::Tool(format!("cannot read {}: {e}", path.display())))?;
    if meta.len() > MAX_IMAGE {
        return Err(HarnessError::Tool(format!(
            "image too large: {} bytes (limit 5 MB); downscale or crop it first",
            meta.len()
        )));
    }
    let bytes = std::fs::read(path)
        .map_err(|e| HarnessError::Tool(format!("cannot read {}: {e}", path.display())))?;
    if !magic_matches(&bytes, mime) {
        return Err(HarnessError::Tool(format!(
            "{} does not look like a valid {} file (magic bytes mismatch)",
            path.display(),
            mime
        )));
    }
    let data = base64_encode(&bytes);
    let kb = (meta.len() + 1023) / 1024;
    Ok(ToolOutcome {
        ok: true,
        title: format!("Read image {} · {} KB", path.display(), kb),
        display: DisplayKind::Image { media_type: mime.to_string(), data: data.clone() },
        for_model: format!(
            "[image attached: {} ({}), {} KB — the picture is embedded in this tool result; describe or analyze it directly]",
            path.display(),
            mime,
            kb
        ),
    })
}

// ------------------------------------------------------------------ registry

/// 权限总闸收口（P1）：以下信息型/控制型工具的函数体从不调用
/// `ctx.authorize`，plan 模式白名单与 permissions.toml 的 deny 规则对它们
/// 失效。execute_inner 入口对名单内的工具统一补一次 [`ToolCtx::gate_info`]。
/// 新增此类工具时必须同步加进名单（测试 `gated_info_tools_stay_declared`
/// 只验证双向声明关系，拦不住漏登记）。
const GATED_INFO_TOOLS: &[&str] = &[
    "background_list",
    "agent_list",
    "list_agents",
    "schedule_list",
    "schedule_view",
    "team_task_list",
    "team_task_get",
    "team_outline_get",
    "mindmap_list",
    "mindmap_get",
    "settings_get",
    "list_models",
    "read_skill",
    "todo_write",
    "ask_user",
    "submit_plan",
];

/// Process-wide memo for the tool schema list. Keyed by everything the
/// schemas depend on (search preference, key presence, plugin count).
fn specs_cache() -> &'static std::sync::Mutex<
    Option<((String, bool, bool, String, usize, u64), std::sync::Arc<Vec<crate::provider::ToolSpec>>)>,
> {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<Option<((String, bool, bool, String, usize, u64), std::sync::Arc<Vec<crate::provider::ToolSpec>>)>>,
    > = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(None))
}

/// MCP 工具缓存：run_turn 每轮从 McpManager 拉一次写进这里，specs() 同步读。
/// 世代号进缓存键——工具集变化即失配重建。
static MCP_TOOLS: std::sync::RwLock<Vec<crate::provider::ToolSpec>> =
    std::sync::RwLock::new(Vec::new());
static MCP_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// FNV-1a 64 位哈希：仅用于 ETag 输入指纹，不引入新依赖。
fn fnv1a_64(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn same_tool_specs(a: &[crate::provider::ToolSpec], b: &[crate::provider::ToolSpec]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| {
            x.name == y.name
                && x.description == y.description
                && x.input_schema == y.input_schema
        })
}

/// run_turn 调用：刷新 MCP 工具缓存（仅在内容确实变化时 bump 世代）。
/// 内容没变就不 bump，specs() 的 Arc 缓存跨轮复用，请求体的工具前缀与
/// 上一轮逐字节一致，provider 的自动前缀缓存可以继续命中。
pub fn mcp_set_tools(specs: Vec<crate::provider::ToolSpec>) {
    let unchanged = MCP_TOOLS
        .read()
        .map(|g| same_tool_specs(&g, &specs))
        .unwrap_or(false);
    if unchanged {
        return;
    }
    if let Ok(mut g) = MCP_TOOLS.write() {
        *g = specs;
    }
    MCP_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

fn mcp_gen() -> u64 {
    MCP_GEN.load(std::sync::atomic::Ordering::Relaxed)
}

/// 从 McpManager 拉取当前已连接服务器的工具并刷新共享缓存（bump 世代号，
/// 下一步 `Registry::specs()` 立即看到新工具）。返回暴露的工具数量。
pub async fn refresh_mcp_cache(mcp: &crate::mcp::McpManager) -> usize {
    let (tools, complete) = mcp.all_tools_complete().await;
    // 握手瞬间的残缺快照不覆盖上一份完整缓存：否则工具列表短暂缺项会
    // 改变请求前缀，造成不必要的缓存 miss 与工具不可见。
    let cached_n = MCP_TOOLS.read().map(|g| g.len()).unwrap_or(0);
    if !complete && cached_n > 0 {
        return cached_n;
    }
    let n = tools.len();
    let mut specs: Vec<crate::provider::ToolSpec> = tools
        .into_iter()
        .map(|(name, description, input_schema)| crate::provider::ToolSpec {
            name,
            description,
            input_schema,
        })
        .collect();
    // 按暴露名排序：连接重建/配置顺序变化时前缀保持一致。
    specs.sort_by(|a, b| a.name.cmp(&b.name));
    mcp_set_tools(specs);
    n
}

pub struct Registry {
    pub workspace: PathBuf,
    /// 工作区之外追加的可访问目录（CLI `--add-dir` 并入配置）。
    pub extra_dirs: Vec<PathBuf>,
    /// External-command tools contributed by enabled plugins. Interior mutability
    /// lets a `plugin_create` in the middle of a turn reload them immediately.
    pub plugin_tools: std::sync::RwLock<Vec<crate::plugin::PluginTool>>,
    /// User's preferred search source: "auto" | "deepseek" | "anysearch" | "multi".
    /// Empty string behaves like "auto".
    pub search_pref: String,
    /// DeepSeek Search API key; empty means the `deepseek_search` tool is off.
    pub search_key: String,
    /// AnySearch API key; empty = `anysearch_search` falls back to anonymous
    /// (IP-rate-limited) calls where the preference exposes it.
    pub anysearch_key: String,
    /// 搜索供应商管理页里启用的 provider（顺序即优先级），空 = 三家全开。
    pub search_providers: Vec<String>,
}

impl Registry {
    pub fn new(workspace: PathBuf) -> Self {
        let plugin_tools = crate::plugin::PluginStore::new().runnable_tools();
        Self {
            workspace,
            extra_dirs: Vec::new(),
            plugin_tools: std::sync::RwLock::new(plugin_tools),
            search_pref: String::new(),
            search_key: String::new(),
            anysearch_key: String::new(),
            search_providers: Vec::new(),
        }
    }

    /// Attach the extra allowed directories from configuration / `--add-dir`.
    pub fn with_extra_dirs(mut self, dirs: Vec<PathBuf>) -> Self {
        self.extra_dirs = dirs;
        self
    }

    /// Re-read enabled plugins from disk and drop the schema memo. Called after
    /// any plugin mutation so an agent-authored tool becomes callable in the
    /// same turn instead of waiting for the next one.
    pub fn reload_plugins(&self) {
        let fresh = crate::plugin::PluginStore::new().runnable_tools();
        if let Ok(mut guard) = self.plugin_tools.write() {
            *guard = fresh;
        }
        let mut cache = specs_cache().lock().unwrap_or_else(|e| e.into_inner());
        *cache = None;
    }

    /// Attach the search preference + keys so `specs()` can tailor the search
    /// tools to what the user picked in Settings.
    pub fn with_search(mut self, pref: &str, key: &str, anysearch_key: &str) -> Self {
        self.search_pref = pref.to_string();
        self.search_key = key.to_string();
        self.anysearch_key = anysearch_key.to_string();
        self
    }

    /// 搜索供应商管理页里启用的 provider 列表（顺序即优先级）。
    pub fn with_search_providers(mut self, kinds: Vec<String>) -> Self {
        self.search_providers = kinds;
        self
    }

    /// 本次可用的 provider（空列表 = 默认三家全开）。
    fn available_search_providers(&self) -> Vec<String> {
        if self.search_providers.is_empty() {
            return vec!["anysearch".into(), "deepseek".into(), "engines".into()];
        }
        self.search_providers.clone()
    }

    /// JSON Schema list handed to the model.
    ///
    /// Building the 19 built-in schemas costs ~1ms and this runs once per
    /// agent *step* (the list is re-serialised into every request), so a
    /// 100-step turn would burn 100ms on schema building alone. The result
    /// only depends on the search preference, key presence and plugin set,
    /// so it is memoised process-wide under that key and handed out as an
    /// `Arc` — no clone per step.
    pub fn specs(&self) -> std::sync::Arc<Vec<crate::provider::ToolSpec>> {
        let cache_key = (
            self.search_pref.clone(),
            !self.search_key.trim().is_empty(),
            !self.anysearch_key.trim().is_empty(),
            self.available_search_providers().join(","),
            self.plugin_tools
                .read()
                .map(|g| g.len())
                .unwrap_or(0),
            mcp_gen(),
        );
        {
            let cache = specs_cache().lock().unwrap_or_else(|e| e.into_inner());
            if let Some((k, specs)) = cache.as_ref() {
                if *k == cache_key {
                    return std::sync::Arc::clone(specs);
                }
            }
        }
        let mut specs = self.build_specs();
        // MCP 工具（缓存由 run_turn 刷新）：每个暴露名为独立工具
        if let Ok(mcp) = MCP_TOOLS.read() {
            specs.extend(mcp.iter().cloned());
        }
        let specs = std::sync::Arc::new(specs);
        let mut cache = specs_cache().lock().unwrap_or_else(|e| e.into_inner());
        *cache = Some((cache_key, std::sync::Arc::clone(&specs)));
        specs
    }

    /// 阶段四·/api/tools 强 ETag：schema 版本 + 插件数量 + MCP 数量/世代 + search_pref。
    /// 任一输入变化 ETag 即变化；同参数二次请求可命中 304，不序列化 body。
    pub fn schema_etag(&self) -> String {
        const SCHEMA_VERSION: u64 = 1;
        let plugin_n = self.plugin_tools.read().map(|g| g.len()).unwrap_or(0);
        let mcp_n = MCP_TOOLS.read().map(|g| g.len()).unwrap_or(0);
        let mcp_gen = mcp_gen();
        let pref_sig = format!("{}|{}", self.search_pref, self.available_search_providers().join(","));
        let pref_hash = fnv1a_64(&pref_sig);
        format!("\"v{SCHEMA_VERSION}-p{plugin_n}-m{mcp_n}-g{mcp_gen}-{pref_hash:016x}\"")
    }

    fn build_specs(&self) -> Vec<crate::provider::ToolSpec> {
        use crate::provider::ToolSpec;
        let mut specs = vec![
            ToolSpec {
                name: "read_file".into(),
                description: "Read a file. Text files return numbered lines (use offset/limit for long files); image files (png/jpg/gif/webp/bmp) are detected by extension and returned as a picture you can look at directly — that picture is also shown to the user automatically.".into(),
                input_schema: obj(json!({
                    "path": str_prop("Absolute or workspace-relative file path"),
                    "offset": int_prop("1-based start line (optional, text files only)"),
                    "limit": int_prop("Max lines to return (optional, default 2000, text files only)"),
                    "description": str_prop(DESC_PROMPT_READ),
                }), &["path"]),
            },
            ToolSpec {
                name: "write_file".into(),
                description: "Create or overwrite a file with the given content. Creates parent directories.".into(),
                input_schema: obj(json!({
                    "path": str_prop("Absolute or workspace-relative file path"),
                    "content": str_prop("Full file content"),
                    "description": str_prop(DESC_PROMPT_WRITE),
                }), &["path", "content"]),
            },
            ToolSpec {
                name: "edit_file".into(),
                description: "Replace an exact substring in a file. old_string must appear exactly once unless replace_all is true.".into(),
                input_schema: obj(json!({
                    "path": str_prop("Absolute or workspace-relative file path"),
                    "old_string": str_prop("Exact text to find"),
                    "new_string": str_prop("Replacement text"),
                    "replace_all": bool_prop("Replace every occurrence (default false)"),
                    "description": str_prop(DESC_PROMPT_EDIT),
                }), &["path", "old_string", "new_string"]),
            },
            ToolSpec {
                name: "git_commit".into(),
                description: "Create a git commit in the workspace. With `add_all: true` every pending change is staged first (`git add -A`); with `add_all: false` only already-staged changes are committed. Use it ONLY when the user explicitly asked for a commit or clearly approved committing the set of changes you just finished — never commit on your own initiative. The message should be a concise summary in the user's language. Requires the workspace to be a git repository.".into(),
                input_schema: obj(json!({
                    "message": str_prop("Commit message (a concise summary of this group of changes)"),
                    "add_all": bool_prop("Stage every pending change first (git add -A) before committing (default false)"),
                }), &["message"]),
            },
            ToolSpec {
                name: "git_worktree".into(),
                description: "Manage git worktrees of the workspace repository. `action: \"list\"` shows every worktree (read-only). `action: \"add\"` creates an isolated checkout at `<repo root>/<name>` on a new branch — use it to run parallel tasks or try risky/experimental changes without polluting the main working tree; `branch` defaults to `name`. `action: \"remove\"` deletes a worktree you created earlier (the main worktree can never be removed). `name` must be a plain identifier (letters/digits/-/_). add/remove are destructive and require user approval. Requires the workspace to be a git repository.".into(),
                input_schema: obj(json!({
                    "action": str_prop("One of: list | add | remove"),
                    "name": str_prop("Worktree name (required for add/remove); the checkout lands at <repo root>/<name>"),
                    "branch": str_prop("Branch to create for add (optional; defaults to name)"),
                }), &["action"]),
            },
            ToolSpec {
                name: "list_dir".into(),
                description: "List a directory (non-recursive) with file sizes and types.".into(),
                input_schema: obj(json!({
                    "path": str_prop("Directory path (defaults to workspace root)"),
                }), &[]),
            },
            ToolSpec {
                name: "glob".into(),
                description: "Find files matching a glob pattern, e.g. **/*.rs. Returns matching paths.".into(),
                input_schema: obj(json!({
                    "pattern": str_prop("Glob pattern"),
                    "path": str_prop("Directory to search in (defaults to workspace root)"),
                }), &["pattern"]),
            },
            ToolSpec {
                name: "grep".into(),
                description: "Search file contents with a regular expression. Returns file:line:content matches. Respects .gitignore.".into(),
                input_schema: obj(json!({
                    "pattern": str_prop("Regular expression"),
                    "path": str_prop("Directory to search (defaults to workspace root)"),
                    "glob": str_prop("Only search files matching this glob, e.g. **/*.rs"),
                    "ignore_case": bool_prop("Case-insensitive (default false)"),
                    "max_results": int_prop("Cap on matches (default 200, max 2000)"),
                }), &["pattern"]),
            },
            ToolSpec {
                name: "bash".into(),
                description: "Run a shell command in the workspace and return stdout/stderr/exit code. Output is streamed and truncated if very long. Set `background: true` for long-running work (dev servers, watchers, multi-minute builds): the command keeps running after the turn and you get a job id back immediately.".into(),
                input_schema: obj(json!({
                    "command": str_prop("Command line to run"),
                    "cwd": str_prop("Working directory (defaults to workspace base)"),
                    "timeout_ms": int_prop("Timeout in milliseconds (default 120000, max 600000)"),
                    "background": bool_prop("Run in the background and return a job id immediately (default false) — use for long-running processes"),
                    "description": str_prop(DESC_PROMPT_BASH),
                }), &["command"]),
            },
            ToolSpec {
                name: "background_list".into(),
                description: "List background jobs started with `bash(background:true)`: status (running/exited/killed), exit code, and the tail of their output. Pass `id` to inspect one job.".into(),
                input_schema: obj(json!({
                    "id": str_prop("Optional job id; omit to list every job"),
                }), &[]),
            },
            ToolSpec {
                name: "background_kill".into(),
                description: "Stop a background job and its whole process tree.".into(),
                input_schema: obj(json!({
                    "id": str_prop("Job id returned by bash(background:true)"),
                }), &["id"]),
            },
            ToolSpec {
                name: "todo_write".into(),
                description: "Create or update the task plan shown to the user. Use it to track multi-step work.".into(),
                input_schema: obj(json!({
                    "todos": {
                        "type":"array",
                        "items": obj(json!({
                            "id": str_prop("Stable id like \"1\""),
                            "content": str_prop("What to do"),
                            "status": str_prop("pending | in_progress | completed"),
                        }), &["id","content","status"])
                    }
                }), &["todos"]),
            },
            ToolSpec {
                name: "ask_user".into(),
                description: "Ask the user a question and wait for the answer. Use when you are blocked on a decision only the user can make. Provide 2-8 short options when the choice is bounded; the user can also type a custom answer.".into(),
                input_schema: obj(json!({
                    "question": str_prop("One clear question"),
                    "options": json!({"type":"array","items": str_prop("Suggested answer"),"description":"Optional suggested answers (2-8 short choices)"}),
                }), &["question"]),
            },
            ToolSpec {
                name: "submit_plan".into(),
                description: "Submit your exploration findings and the proposed implementation plan as Markdown, then wait for the user to approve it. Only call this in plan mode, after you have read the relevant code/files. Once submitted, do NOT modify files or run commands until the user approves or asks for revisions. The plan is saved per session and reviewed in the plan side panel.".into(),
                input_schema: obj(json!({
                    "markdown": str_prop("The full plan in Markdown: goal, findings, proposed steps, files to touch, and risks/unknowns"),
                    "summary": str_prop("Optional one-line summary of the plan"),
                }), &["markdown"]),
            },
            ToolSpec {
                name: "settings_get".into(),
                description: "Read the app's live settings (theme, font size, permission mode, thinking level, notification prefs, compaction thresholds, work hours…). Returns the current values plus the list of keys you can change. Read-only.".into(),
                input_schema: obj(json!({
                    "keys": json!({"type":"array","items": str_prop("Setting key"), "description":"Optional subset of keys to read; omit for the common set"}),
                }), &[]),
            },
            ToolSpec {
                name: "settings_set".into(),
                description: "Change one or more app settings and apply them immediately (no restart, no confirmation dialog — the UI refreshes itself). Only the keys returned by settings_get are accepted; values are validated the same way the settings panel validates them, and an invalid value is rejected instead of silently clamped. Use when the user asks you to change how the app looks or behaves.".into(),
                input_schema: obj(json!({
                    "values": json!({"type":"object","description":"Map of setting key → new value","additionalProperties": true}),
                }), &["values"]),
            },
            ToolSpec {
                name: "list_models".into(),
                description: "List every model the user has configured (provider, model id, display name, context window, vision/thinking support, and which one is currently selected). Read-only. Use it when the user asks what models are available, wants to switch, or needs to know which model you are — then point them at Settings → Model to change it (you cannot switch models yourself).".into(),
                input_schema: obj(json!({}), &[]),
            },
            ToolSpec {
                name: "web_search".into(),
                description: {
                    let av = self.available_search_providers();
                    let list = av.join(", ");
                    let pref = match self.search_pref.as_str() {
                        "deepseek" => "deepseek",
                        "anysearch" => "anysearch",
                        "multi" => "engines",
                        _ => if !self.search_key.trim().is_empty() { "deepseek" } else { "anysearch" },
                    };
                    format!(
                        "Search the web. One tool, several providers — pass `provider` to pick one:\n\
                         - \"anysearch\": AnySearch aggregated API across 22+ verticals (general, finance, code, legal, academic …), structured title/URL/snippet, anonymous OK.\n\
                         - \"deepseek\": DeepSeek search engine, ranked results with rich summaries; supports site:/-site:/quoted phrases. Requires the DeepSeek API key (configured: {}).\n\
                         - \"engines\": scraping of Bing/Baidu/360/DuckDuckGo/Sogou, one block per engine (quick mode only queries Bing + DuckDuckGo).\n\
                         Omit `provider` (or pass \"auto\") to let the user's configured default decide (currently: {pref}). Providers enabled by the user: {list}.\n\
                         \n\
                         `depth` picks how big this search should be (default \"quick\"):\n\
                         - \"quick\": ONE lightweight search for a simple factual question (a date, a definition, a single fact — e.g. \"what happened in 1729\"). Returns only a few results (3 by default) with short snippets, single provider, no page content. Call it once, then answer directly from the results — do NOT escalate to more searches, more providers or deep unless the snippets really don't contain the answer.\n\
                         - \"deep\": for complex research that needs breadth (multi-fact investigations, comparisons, surveys). More results (8 by default), full multi-engine coverage, optional page content (`need_content`). In deep research, issue several `web_search` calls IN THE SAME REPLY (parallel tool calls: different sub-queries/angles and/or different providers) — they run concurrently; do not run them serially one reply at a time.\n\
                         Returns numbered results laid out as source · date / title / URL / snippet. Use this whenever a question needs current or factual information from the internet — prefer it over guessing.",
                        if self.search_key.trim().is_empty() { "no" } else { "yes" },
                    )
                },
                input_schema: obj(json!({
                    "query": str_prop("Search keywords (1-256 chars). DeepSeek also supports site:, -site:, and quoted phrases"),
                    "provider": str_prop("Which search provider to use: \"auto\" (default, follow the user's setting), \"anysearch\", \"deepseek\", or \"engines\""),
                    "depth": str_prop("Search depth: \"quick\" (default) = one lightweight search (3-5 results) and answer simple factual questions directly from it; \"deep\" = more results + full engine coverage for complex research (call web_search several times in parallel in one reply instead of one at a time)"),
                    "count": int_prop("Number of results: quick 1-4 for anysearch / 1-5 for deepseek (default 3); deep 1-10 for anysearch / 1-50 for deepseek (default 8)"),
                    "need_content": json!({"type":"boolean","description":"deep only: also return page content per result (heavier, default false; forced off in quick)"}),
                    "ori_question": str_prop("DeepSeek only: the user's original question (optional, aids ranking)"),
                    "tag": str_prop("AnySearch only: optional vertical tag, a {domain}.{sub_domain} pair like \"finance.quote\", \"code.snippet\", \"academic.paper\""),
                    "zone": str_prop("AnySearch only: \"cn\" or \"intl\""),
                    "language": str_prop("AnySearch only: language code like \"zh-CN\" or \"en\""),
                    "params": json!({"type":"object","description":"AnySearch tag-specific capability parameters","additionalProperties": true}),
                    "max_bytes": int_prop("Engines only: max characters per platform (deep default 3500, quick default 1200)"),
                }), &["query"]),
            },
            ToolSpec {
                name: "web_fetch".into(),
                description: "Fetch a URL and return its main text content as Markdown. Read-only network access.".into(),
                input_schema: obj(json!({
                    "url": str_prop("http(s) URL to fetch"),
                    "max_bytes": int_prop("Truncate output to this many bytes (default 20000)"),
                }), &["url"]),
            },
            ToolSpec {
                name: "read_skill".into(),
                description: "Load the full text of a skill (a reusable procedure the user installed). \
The system prompt lists installed skills by id and description; call this with that id when a \
skill matches the current request, then follow the steps it contains. Read-only.".into(),
                input_schema: obj(json!({
                    "id": str_prop("Skill id as listed in the Skills section of the system prompt"),
                    "scope": str_prop("Optional: \"user\" or \"project\". Omit to search both."),
                }), &["id"]),
            },
            ToolSpec {
                name: "schedule_create".into(),
                description: "Create a persistent scheduled task that survives restarts. Two action kinds: deliver a prompt to an agent turn (default), or run a shell command directly without any model call (`command`). Timing kinds: after | at | every | daily | weekly | cron.".into(),
                input_schema: obj(json!({
                    "name": str_prop("Short human label, e.g. \"daily build check\""),
                    "prompt": str_prop("The prompt to deliver when the task fires (not used for shell tasks)"),
                    "command": str_prop("Optional shell command to run instead of an agent turn — no model, no tokens"),
                    "model": str_prop("Optional provider/model to run this task with; omit to follow the current global model"),
                    "timing": {
                        "type":"object",
                        "description":"One of {kind:'after',after_seconds}, {kind:'at',at:RFC3339}, {kind:'every',every_seconds>=60}, {kind:'daily',time:'HH:MM',timeZone}, {kind:'weekly',time,timeZone,weekdays:[1-7]}, {kind:'cron',expression:'5-field',timeZone}",
                        "additionalProperties": true
                    },
                    "target": str_prop("existing | reuse | new  — where the prompt is delivered (agent tasks only)"),
                    "session_id": str_prop("Session id, only when target is `existing`"),
                }), &["name","timing"]),
            },
            ToolSpec {
                name: "schedule_list".into(),
                description: "List every scheduled task with its status and next run time.".into(),
                input_schema: obj(json!({}), &[]),
            },
            ToolSpec {
                name: "schedule_view".into(),
                description: "Show one scheduled task in full, including its recurrence rule and history.".into(),
                input_schema: obj(json!({"id": str_prop("Task id from schedule_list")}), &["id"]),
            },
            ToolSpec {
                name: "schedule_edit".into(),
                description: "Edit a scheduled task: rename, change its prompt or recurrence, pause/resume, or delete it.".into(),
                input_schema: obj(json!({
                    "id": str_prop("Task id"),
                    "name": str_prop("New name (optional)"),
                    "prompt": str_prop("New prompt (optional)"),
                    "timing": json!({"type":"object","description":"Replacement recurrence (optional)","additionalProperties":true}),
                    "action": str_prop("pause | resume | delete (optional)"),
                }), &["id"]),
            },
            // ---- subagents (reference: DeepSeek Harness `subagent`) ----
            ToolSpec {
                name: "spawn_agent".into(),
                description: "Delegate a task to an isolated child agent with its own context. Use for independent research or parallel work. Returns immediately; call agent_wait to collect the child's result. Pass `agent` to spawn a saved profile from the 智能体库 (see Saved agents in your system prompt) — its persona, model and tool allowlist then apply.".into(),
                input_schema: obj(json!({
                    "label": str_prop("Short task label for the catalogue"),
                    "task": str_prop("The task the child should carry out"),
                    "name": str_prop("REQUIRED. Give the child a fitting short Chinese name (≤32 chars), e.g. 文档整理师 / 测试跑腿 / 情报搜集员 — it is the agent's identity in the roster. Also accepts letters/digits/hyphens."),
                    "agent": str_prop("Name of a saved agent profile (智能体库). Its system prompt, model and tool allowlist apply to the child; `model` is ignored when the profile pins one."),
                    "cwd": str_prop("Initial working directory (defaults to the workspace)"),
                    "seed_history": bool_prop("Start the child with this conversation as context"),
                    "model": str_prop("Model selector for the child (defaults to the parent's)"),
                }), &["label","task","name"]),
            },
            ToolSpec {
                name: "agent_list".into(),
                description: "List every child agent in your team tree, running or finished, with its result.".into(),
                input_schema: obj(json!({}), &[]),
            },
            ToolSpec {
                name: "agent_wait".into(),
                description: "Wait for a child agent to finish and return its result. Blocks until the child settles or the timeout elapses. Use this to collect a spawned agent's answer.".into(),
                input_schema: obj(json!({
                    "agent": str_prop("Child agent id, name, or session id from agent_list"),
                    "timeout_seconds": int_prop("How long to wait, in seconds (default 300, max 1800)"),
                }), &["agent"]),
            },
            ToolSpec {
                name: "agent_interrupt".into(),
                description: "Stop a running child agent by id.".into(),
                input_schema: obj(json!({"id": str_prop("Child agent id from agent_list")}), &["id"]),
            },
            // ---- DSH-style collaboration controls: messaging, discovery, inbox wait, ancestor interrupt ----
            ToolSpec {
                name: "list_agents".into(),
                description: "List every agent in your collaboration tree (root `lead` plus all descendants) with full names, running/inactive status, descriptions, and subagent capacity.".into(),
                input_schema: obj(json!({}), &[]),
            },
            ToolSpec {
                name: "send_message".into(),
                description: "Message another agent in your collaboration tree. `agent` accepts a name from list_agents (`lead`, a teammate full name like reviewer/checker, an id, or a session id). A running target receives the message at its next step; an inactive target resumes a turn. Returns the accepted messageId without waiting for a reply.".into(),
                input_schema: obj(json!({
                    "agent": str_prop("Target agent name from list_agents (root is `lead`), full path, id, or session id"),
                    "message": str_prop("Message text to deliver"),
                }), &["agent", "message"]),
            },
            ToolSpec {
                name: "wait_agent".into(),
                description: "Wait for your own next inbox input (an agent message, a child completion notification, or a user steer). Returns {\"timedOut\": false} immediately when inbox input is already pending or arrives before timeout; {\"timedOut\": true} on timeout. It does not consume input and does not start agents; task board changes do not wake it.".into(),
                input_schema: obj(json!({
                    "timeout_ms": int_prop("Timeout in milliseconds (default 30000, range 10000..3600000)"),
                }), &[]),
            },
            ToolSpec {
                name: "interrupt_agent".into(),
                description: "Stop the current turn of a descendant agent addressed by name/path from list_agents. Only an ancestor (including the lead) may interrupt a descendant; already inactive targets are a successful no-op.".into(),
                input_schema: obj(json!({
                    "agent": str_prop("Descendant agent name, full path, id, or session id from list_agents"),
                }), &["agent"]),
            },
            // ---- agent teams (reference: DeepSeek Harness `tool-agent-team`) ----
            ToolSpec {
                name: "team_task_create".into(),
                description: "Create one unowned pending task on the shared team task board. Use it to split work across teammates.".into(),
                input_schema: obj(json!({
                    "subject": str_prop("Concise task title"),
                    "description": str_prop("Complete task details and acceptance criteria"),
                    "blocked_by": json!({"type":"array","items":{"type":"string"},"description":"Task ids that must complete first"}),
                    "write_scopes": json!({"type":"array","items":{"type":"string"},"description":"Advisory workspace-relative path prefixes this task expects to modify"}),
                }), &["subject","description"]),
            },
            ToolSpec {
                name: "team_task_list".into(),
                description: "List shared team tasks, including readiness, owner, revision, blockers, and write-scope warnings.".into(),
                input_schema: obj(json!({
                    "status": str_prop("Optional exact status filter: pending | in_progress | completed"),
                    "owner": str_prop("Optional owner agent name filter"),
                    "unowned": bool_prop("Filter tasks by whether they have no owner"),
                    "ready": bool_prop("Optional readiness filter"),
                }), &[]),
            },
            ToolSpec {
                name: "team_task_get".into(),
                description: "Read the complete latest value of one shared team task before changing or executing it.".into(),
                input_schema: obj(json!({"task_id": str_prop("Shared task id")}), &["task_id"]),
            },
            ToolSpec {
                name: "team_task_update".into(),
                description: "Compare-and-set a shared team task action using the latest revision from team_task_get or team_task_list.".into(),
                input_schema: obj(json!({
                    "task_id": str_prop("Shared task id"),
                    "expected_revision": int_prop("Current task revision used as the compare-and-set precondition"),
                    "action": str_prop("claim | release | edit | set_dependencies | complete | reopen | reassign | delete"),
                    "subject": str_prop("Replacement title for edit"),
                    "description": str_prop("Replacement details for edit"),
                    "blocked_by": json!({"type":"array","items":{"type":"string"},"description":"Complete blocker list for set_dependencies"}),
                    "write_scopes": json!({"type":"array","items":{"type":"string"},"description":"Replacement advisory write scopes for edit"}),
                    "owner": str_prop("Agent name of the root or any teammate for reassign; omit to unassign"),
                }), &["task_id","expected_revision","action"]),
            },
            // ---- 全局智能体团队结构（团队页 → 团队大纲：多级队伍 + 引用智能体库的成员节点）----
            ToolSpec {
                name: "team_outline_get".into(),
                description: "查看全局智能体团队结构（团队页的「团队大纲」）：多级队伍树（id、名称、备注、折叠状态、子队伍）与每个队伍挂载的智能体成员节点（节点 id、agentId、scope，并解析出名称/是否在库/是否启用），同时返回智能体库可用成员列表与 revision。只读；修改前先调用它拿到最新结构、节点 id 与版本号。".into(),
                input_schema: obj(json!({}), &[]),
            },
            ToolSpec {
                name: "team_outline_apply".into(),
                description: "原子应用一批全局智能体团队结构改动（团队大纲）。要么全部成功要么不改；返回每条操作结果（含新生成的队伍 id / 成员节点 id）和最新 revision。ops 支持：create_team{parent_id?,name,note?,collapsed?,index?,id?}；update_team{team_id,name?,note?,collapsed?}；delete_team{team_id}（级联删除子队伍与成员节点，不影响智能体库）；move_team{team_id,parent_id?,index?}（不能移入自身或后代）；duplicate_team{team_id,parent_id?,name?,index?}（深拷贝子队伍并为所有节点生成新 id）；add_agent{team_id,agent?|agent_id+scope,index?,id?}（从智能体库引用一个已存在的智能体，支持重复使用）；remove_agent{node_id,team_id?}；update_agent_node{node_id,agent?|agent_id+scope?,team_id?,index?}（改引用/改组/重排）。team_id 也可传唯一队伍名。建议带 expected_revision（来自 team_outline_get）作为 CAS 保护；缺省则基于最新版本应用。".into(),
                input_schema: obj(json!({
                    "expected_revision": int_prop("CAS 版本号（可选，建议来自最近一次 team_outline_get）：与当前版本不一致时拒绝并报 stale revision"),
                    "label": str_prop("本次改动的简短说明（可选）"),
                    "ops": json!({"type":"array","description":"操作数组（非空，单批最多 200 条）","items": team_outline_op_schema()}),
                }), &["ops"]),
            },
            // ---- 思维导图（团队页共享导图，契约 docs/design/team-mindmap.md §4.4）----
            ToolSpec {
                name: "mindmap_list".into(),
                description: "列出当前会话树中的思维导图（id、标题、版本、节点/边数量、布局、是否当前选中）。无导图时返回空列表，可再调用 mindmap_create。".into(),
                input_schema: obj(json!({}), &[]),
            },
            ToolSpec {
                name: "mindmap_get".into(),
                description: "读取一张思维导图。缺省读取当前选中导图；format=tree（默认）返回可直接继续编辑的递归大纲（含节点 id、parentId、文本、备注、状态、优先级、进度、标签、任务、负责人及 children），format=full 返回完整导图 JSON。".into(),
                input_schema: obj(json!({
                    "map_id": str_prop("导图 id；缺省使用当前选中的导图"),
                    "format": json!({"type":"string","enum":["tree","full"],"description":"返回结构：tree=递归大纲（默认）；full=完整导图 JSON"}),
                }), &[]),
            },
            ToolSpec {
                name: "mindmap_create".into(),
                description: "新建一张思维导图。若提供 tree，创建后用 set_tree 重建整棵结构（复用根节点 id，清空旧边）。".into(),
                input_schema: obj(json!({
                    "title": str_prop("导图标题（1..120 字符；缺省「AI 生成导图」）"),
                    "template": json!({"type":"string","enum":["blank","team","project","study","meeting","brainstorm"],"description":"初始模板；未知值回退 blank（默认 blank）"}),
                    "tree": mindmap_tree_node_schema(0),
                }), &["title"]),
            },
            ToolSpec {
                name: "mindmap_apply".into(),
                description: "批量原子应用一组思维导图操作（CAS：expected_revision 必须等于当前版本，版本冲突时报 stale revision）。一个批次要么全部成功要么不改。op 类型与字段（契约 §3）：add_node{parent_id?,index?,text,note?,icon?,color?,status?,priority?,progress?,tags?,assignee?,task_id?,link?,shape?,collapsed?}；update_node{node_id,text?,note?,icon?,color?,text_color?,shape?,status?,priority?,progress?,collapsed?,tags?,assignee?,task_id?,link?,clear_fields?}；delete_node{node_id,cascade?}；move_node{node_id,new_parent_id,index?}；set_position{node_id,x,y}；clear_positions{}；add_edge{source,target,label?,kind?,style?,color?,arrow_start?,arrow_end?}；update_edge{edge_id,label?,kind?,style?,color?,arrow_start?,arrow_end?,clear_fields?}；delete_edge{edge_id}；update_map{title?,description?,layout?,theme?,settings?}；set_tree{keep_root?,tree}。".into(),
                input_schema: obj(json!({
                    "map_id": str_prop("导图 id；缺省使用当前选中的导图"),
                    "expected_revision": int_prop("CAS 版本号（必填）：必须等于当前导图版本，否则返回 stale revision 冲突"),
                    "label": str_prop("本次改动的简短说明（记入活动日志，可选）"),
                    "ops": json!({"type":"array","description":"操作数组（非空，单批最多 200 条）","items": mindmap_op_schema()}),
                }), &["expected_revision","ops"]),
            },
            ToolSpec {
                name: "mindmap_add_node".into(),
                description: "在导图中新增一个节点。便捷工具：缺省 map_id 用当前导图，缺省 expected_revision 自动取当前版本。".into(),
                input_schema: obj(json!({
                    "map_id": str_prop("导图 id；缺省当前导图"),
                    "expected_revision": int_prop("CAS 版本号；缺省自动取当前版本"),
                    "parent_id": str_prop("父节点 id；缺省挂到根节点"),
                    "text": str_prop("节点文本（必填）"),
                    "note": str_prop("备注（Markdown，可选）"),
                    "icon": str_prop("emoji 或图标名（可选）"),
                    "color": str_prop("调色板 key 或 #hex（可选）"),
                    "status": str_prop("none | todo | doing | done | blocked（可选）"),
                    "priority": str_prop("none | low | medium | high | urgent（可选）"),
                    "progress": int_prop("进度 0..100（可选）"),
                    "tags": json!({"type":"array","items":{"type":"string"},"description":"标签数组（可选）"}),
                    "assignee": str_prop("负责人（成员名或 session id，可选）"),
                    "task_id": str_prop("关联的团队任务 id（可选）"),
                    "link": str_prop("外部链接 URL（http/https/mailto，可选）"),
                    "index": int_prop("同级插入位置（缺省末尾）"),
                    "shape": str_prop("rounded | pill | rect | underline | cloud | card（可选）"),
                    "collapsed": bool_prop("是否折叠子节点（可选）"),
                }), &["text"]),
            },
            ToolSpec {
                name: "mindmap_update_node".into(),
                description: "更新导图中已有节点的属性；只应用出现的字段，clear_fields 把对应可空字段置空。便捷工具：缺省 map_id 用当前导图，缺省 expected_revision 自动取当前版本。".into(),
                input_schema: obj(json!({
                    "map_id": str_prop("导图 id；缺省当前导图"),
                    "expected_revision": int_prop("CAS 版本号；缺省自动取当前版本"),
                    "node_id": str_prop("待更新节点 id（必填）"),
                    "text": str_prop("替换节点文本"),
                    "note": str_prop("替换备注（Markdown）"),
                    "icon": str_prop("替换图标"),
                    "color": str_prop("替换颜色"),
                    "text_color": str_prop("替换文字色 #hex"),
                    "shape": str_prop("rounded | pill | rect | underline | cloud | card"),
                    "status": str_prop("none | todo | doing | done | blocked"),
                    "priority": str_prop("none | low | medium | high | urgent"),
                    "progress": int_prop("0..100"),
                    "collapsed": bool_prop("是否折叠"),
                    "tags": json!({"type":"array","items":{"type":"string"},"description":"替换标签数组"}),
                    "assignee": str_prop("负责人（成员名或 session id）"),
                    "task_id": str_prop("关联的团队任务 id"),
                    "link": str_prop("外部链接 URL"),
                    "clear_fields": json!({"type":"array","items":{"type":"string"},"description":"置空字段：assignee|task_id|link|text_color|color|icon|note"}),
                }), &["node_id"]),
            },
            ToolSpec {
                name: "mindmap_delete_node".into(),
                description: "删除导图中的一个节点。cascade=true（默认）级联删除其后代与关联边；cascade=false 把直接子节点提升到被删节点的父级。便捷工具：缺省 map_id 用当前导图，缺省 expected_revision 自动取当前版本。".into(),
                input_schema: obj(json!({
                    "map_id": str_prop("导图 id；缺省当前导图"),
                    "expected_revision": int_prop("CAS 版本号；缺省自动取当前版本"),
                    "node_id": str_prop("待删除节点 id（必填）"),
                    "cascade": bool_prop("true=级联删除后代（默认）；false=子节点提升"),
                }), &["node_id"]),
            },
            ToolSpec {
                name: "mindmap_move_node".into(),
                description: "把节点移动到另一节点下（重挂载）或同级重排；禁止挂到自身后代形成环。便捷工具：缺省 map_id 用当前导图，缺省 expected_revision 自动取当前版本。".into(),
                input_schema: obj(json!({
                    "map_id": str_prop("导图 id；缺省当前导图"),
                    "expected_revision": int_prop("CAS 版本号；缺省自动取当前版本"),
                    "node_id": str_prop("待移动节点 id（必填）"),
                    "new_parent_id": str_prop("新父节点 id（必填）"),
                    "index": int_prop("在新父级下的插入位置（缺省末尾）"),
                }), &["node_id","new_parent_id"]),
            },
            ToolSpec {
                name: "mindmap_set_tree".into(),
                description: "用递归树重建整张导图：keep_root=true（默认）复用根节点 id，清空旧边，所有节点重新生成 id；保留未要求删除的内容。便捷工具：缺省 map_id 用当前导图，缺省 expected_revision 自动取当前版本。".into(),
                input_schema: obj(json!({
                    "map_id": str_prop("导图 id；缺省当前导图"),
                    "expected_revision": int_prop("CAS 版本号；缺省自动取当前版本"),
                    "tree": mindmap_tree_node_schema(0),
                    "keep_root": bool_prop("true=复用根节点 id（默认）；false=整树重建"),
                }), &["tree"]),
            },
            ToolSpec {
                name: "mindmap_link_nodes".into(),
                description: "在两个节点之间添加一条额外关系线（树边由父子关系派生，不用此工具）。便捷工具：缺省 map_id 用当前导图，缺省 expected_revision 自动取当前版本。".into(),
                input_schema: obj(json!({
                    "map_id": str_prop("导图 id；缺省当前导图"),
                    "expected_revision": int_prop("CAS 版本号；缺省自动取当前版本"),
                    "source": str_prop("起点节点 id（必填）"),
                    "target": str_prop("终点节点 id（必填）"),
                    "label": str_prop("边标签（可选）"),
                    "kind": str_prop("relation | dependency | flow（默认 relation）"),
                    "style": str_prop("solid | dashed | dotted（默认 solid）"),
                    "color": str_prop("边颜色 key 或 #hex（可选）"),
                    "arrow_start": bool_prop("起点是否带箭头（可选）"),
                    "arrow_end": bool_prop("终点是否带箭头（缺省 true）"),
                }), &["source","target"]),
            },
            // ---- computer use (reference: ZCode CUA / Anthropic computer tool / Playwright ariaSnapshot) ----
            // 观察主流：browser_snapshot 一次返回 a11y 树（带稳定 ref + 视口坐标）
            // + 截图；动作优先按 ref（动作期实时解析，失效明确报错），坐标兜底。
            ToolSpec {
                name: "browser_snapshot".into(),
                description: "[Built-in browser ONLY — controls a bundled Chromium window, NOT the user's desktop. To see/act on the real screen use desktop_* tools.] PRIMARY observation: one call returns the page's accessibility tree (interactive elements carry stable [rN] refs + viewport coordinates, textbox values, focused mark) AND a screenshot AND url/title. ref coordinates align with screenshot pixels (DPR=1). Re-snapshot whenever the page changed (refs are only guaranteed against the latest snapshot).".into(),
                input_schema: obj(json!({
                    "full_page": json!({"type":"boolean","description":"Capture beyond the viewport too (default false)"})
                }), &[]),
            },
            ToolSpec {
                name: "browser_axtree".into(),
                description: "[Built-in browser ONLY — controls a bundled Chromium window, NOT the user's desktop. To see/act on the real screen use desktop_* tools.] Read ONLY the accessibility tree (no screenshot — cheaper). Elements carry [rN] refs + viewport coordinates. Prefer browser_snapshot which also attaches a screenshot; use this when you only need structure.".into(),
                input_schema: obj(json!({}), &[]),
            },
            ToolSpec {
                name: "browser_screenshot".into(),
                description: "[Built-in browser ONLY — controls a bundled Chromium window, NOT the user's desktop. To see/act on the real screen use desktop_* tools.] Capture ONLY a screenshot (no tree). Use for canvas, visual layout, or verifying how something looks. The image is shown to the user automatically — no need to re-post it as markdown. Act by coordinates afterwards, or take a snapshot to get refs. With x/y/width/height, captures that region magnified 2x (zoom — read small dense UI, verify tiny targets).".into(),
                input_schema: obj(json!({
                    "full_page": json!({"type":"boolean","description":"Capture beyond the viewport too (default false)"}),
                    "x": int_prop("Zoom region left (with y/width/height)"),
                    "y": int_prop("Zoom region top"),
                    "width": int_prop("Zoom region width"),
                    "height": int_prop("Zoom region height"),
                }), &[]),
            },
            ToolSpec {
                name: "browser_extract".into(),
                description: "[Built-in browser ONLY — controls a bundled Chromium window, NOT the user's desktop. To see/act on the real screen use desktop_* tools.] Read the page's url + title + visible text as plain text (cheapest way to read article/content; no screenshot).".into(),
                input_schema: obj(json!({}), &[]),
            },
            ToolSpec {
                name: "browser_click".into(),
                description: "[Built-in browser ONLY — controls a bundled Chromium window, NOT the user's desktop. To see/act on the real screen use desktop_* tools.] Click an element by ref from the latest snapshot (preferred) or at viewport coordinates. mouseMoved is sent first so hover menus open.".into(),
                input_schema: obj(json!({
                    "ref": int_prop("Element ref rN from the latest browser_snapshot (preferred)"),
                    "x": int_prop("X coordinate (fallback when no ref)"),
                    "y": int_prop("Y coordinate"),
                    "button": str_prop("left | right | middle (default left)"),
                    "clicks": int_prop("1 = single, 2 = double, 3 = triple (default 1)"),
                }), &[]),
            },
            ToolSpec {
                name: "browser_type".into(),
                description: "[Built-in browser ONLY — controls a bundled Chromium window, NOT the user's desktop. To see/act on the real screen use desktop_* tools.] Type text into the focused element (unicode-safe, e.g. Chinese). Pass ref to click the field first; clear=true empties it before typing (Ctrl+A, Delete).".into(),
                input_schema: obj(json!({
                    "text": str_prop("Text to type"),
                    "ref": int_prop("Click this ref first to focus the field"),
                    "clear": json!({"type":"boolean","description":"Clear existing content first (default false)"}),
                }), &["text"]),
            },
            ToolSpec {
                name: "browser_key".into(),
                description: "[Built-in browser ONLY — controls a bundled Chromium window, NOT the user's desktop. To see/act on the real screen use desktop_* tools.] Press a key or combo: Enter, Tab, Escape, ArrowDown, Home, End, PageUp, PageDown, or combos like Control+a, Control+Shift+Tab.".into(),
                input_schema: obj(json!({
                    "key": str_prop("Key name or modifier combo"),
                }), &["key"]),
            },
            ToolSpec {
                name: "browser_scroll".into(),
                description: "[Built-in browser ONLY — controls a bundled Chromium window, NOT the user's desktop. To see/act on the real screen use desktop_* tools.] Scroll the page or an element. direction: up/down/left/right; pages: how many screens (default 1). Wheel at x/y or at an element's ref position.".into(),
                input_schema: obj(json!({
                    "direction": str_prop("up | down | left | right"),
                    "pages": int_prop("Screens to scroll (default 1)"),
                    "ref": int_prop("Scroll at this element's position"),
                    "x": int_prop("Wheel X (default 400)"),
                    "y": int_prop("Wheel Y (default 400)"),
                }), &["direction"]),
            },
            ToolSpec {
                name: "browser_hover".into(),
                description: "[Built-in browser ONLY — controls a bundled Chromium window, NOT the user's desktop. To see/act on the real screen use desktop_* tools.] Hover the mouse over an element (ref) or position — opens hover menus, shows tooltips.".into(),
                input_schema: obj(json!({
                    "ref": int_prop("Element ref (preferred)"),
                    "x": int_prop("X coordinate"),
                    "y": int_prop("Y coordinate"),
                }), &[]),
            },
            ToolSpec {
                name: "browser_drag".into(),
                description: "[Built-in browser ONLY — controls a bundled Chromium window, NOT the user's desktop. To see/act on the real screen use desktop_* tools.] Press at one point, drag with interpolated mouse moves, release at the other (sliders, canvas drawing, sortable lists).".into(),
                input_schema: obj(json!({
                    "from": json!({"type":"object","description":"Start: {ref} or {x,y}"}),
                    "to": json!({"type":"object","description":"End: {ref} or {x,y}"}),
                    "from_ref": int_prop("Flat form: start ref (alternative to from)"),
                    "to_ref": int_prop("Flat form: end ref (alternative to to)"),
                    "x1": int_prop("Flat form: start X"),
                    "y1": int_prop("Flat form: start Y"),
                    "x2": int_prop("Flat form: end X"),
                    "y2": int_prop("Flat form: end Y"),
                }), &[]),
            },
            ToolSpec {
                name: "browser_select".into(),
                description: "[Built-in browser ONLY — controls a bundled Chromium window, NOT the user's desktop. To see/act on the real screen use desktop_* tools.] Select an option on a native <select> element by ref (matches option text or value, substring fallback). For custom dropdowns built with divs, use browser_click instead.".into(),
                input_schema: obj(json!({
                    "ref": int_prop("ref of the <select> element"),
                    "option": str_prop("Option text or value to select"),
                }), &["ref", "option"]),
            },
            ToolSpec {
                name: "browser_navigate".into(),
                description: "[Built-in browser ONLY — controls a bundled Chromium window, NOT the user's desktop. To see/act on the real screen use desktop_* tools.] Navigate the controlled browser: to a URL (waits for load to settle) or back/forward/reload in history. Returns url/title and a fresh screenshot. target picks WHERE the page opens: builtin (default, the shared sidebar view — you can read/screenshot it afterwards) or system (the user's default browser, e.g. Edge/Chrome — the page then lives outside Parable and CANNOT be read or screenshotted by you; only use it when the user explicitly asks to open a page in their own browser).".into(),
                input_schema: obj(json!({
                    "url": str_prop("http(s) URL to open (action=open, the default)"),
                    "action": str_prop("open | back | forward | reload"),
                    "target": str_prop("builtin (default) | window | system — where the page opens; system pages are unreadable to you afterwards"),
                }), &[]),
            },
            ToolSpec {
                name: "browser_tabs".into(),
                description: "[Built-in browser ONLY — controls a bundled Chromium window, NOT the user's desktop. To see/act on the real screen use desktop_* tools.] Manage browser tabs: list (numbered, current marked), new (url), switch (index or target_id prefix), close (index or target_id prefix).".into(),
                input_schema: obj(json!({
                    "action": str_prop("list | new | switch | close"),
                    "url": str_prop("URL for action=new"),
                    "index": int_prop("Tab index for switch/close (see action=list)"),
                    "target_id": str_prop("Target id prefix for switch/close"),
                }), &[]),
            },
            ToolSpec {
                name: "browser_wait".into(),
                description: "[Built-in browser ONLY — controls a bundled Chromium window, NOT the user's desktop. To see/act on the real screen use desktop_* tools.] Wait for the page to settle (animations, lazy loading, redirects), optionally until `until_text` appears anywhere in the visible text, then observe.".into(),
                input_schema: obj(json!({
                    "seconds": int_prop("Seconds to wait, 0.1-10 (default 1)"),
                    "until_text": str_prop("Keep waiting (within seconds) until this text appears"),
                }), &[]),
            },
            // ---- desktop use（OS 级：真实鼠标键盘 + UIA 无障碍树；仅 Windows）----
            ToolSpec {
                name: "desktop_snapshot".into(),
                description: "**USE THIS to see the user's actual screen** (the browser_* family only controls a bundled browser window). PRIMARY desktop observation: the foreground window's UIA accessibility tree (interactive elements carry stable [rN] refs + physical screen coordinates, edit values, focused/disabled marks) AND a full-screen screenshot in ONE call. The screenshot is shown to the user automatically. Coordinates align with screenshot pixels unless a scale note is present. Re-snapshot whenever the screen changed.".into(),
                input_schema: obj(json!({
                    "scope": str_prop("focused (default) | all — all walks every visible window"),
                
                    "summary": str_prop("One-line (<=10 chars) Chinese summary of what this step does, shown in the takeover indicator. e.g. \"点播放按钮\", \"读取窗口\""),
                }), &[]),
            },
            ToolSpec {
                name: "desktop_screenshot".into(),
                description: "**This is the real screen** (not the built-in browser). Capture ONLY a desktop screenshot (full virtual screen, or a region with x/y/width/height in physical pixels). The image is shown to the user automatically — no need to re-post it as markdown. Screens wider than 1568px are downscaled with a scale note — use tree coordinates for actions.".into(),
                input_schema: obj(json!({
                    "x": int_prop("Region left (with y/width/height)"),
                    "y": int_prop("Region top"),
                    "width": int_prop("Region width"),
                    "height": int_prop("Region height"),
                
                    "summary": str_prop("One-line (<=10 chars) Chinese summary of what this step does, shown in the takeover indicator. e.g. \"点播放按钮\", \"读取窗口\""),
                }), &[]),
            },
            ToolSpec {
                name: "desktop_extract".into(),
                description: "Read the focused window's textual content (document/edit/text nodes + input values) as plain text — cheapest way to read what an app shows.".into(),
                input_schema: obj(json!({
                    "hwnd": int_prop("Optional window handle (default: foreground window)"),
                
                    "summary": str_prop("One-line (<=10 chars) Chinese summary of what this step does, shown in the takeover indicator. e.g. \"点播放按钮\", \"读取窗口\""),
                }), &[]),
            },
            ToolSpec {
                name: "desktop_click".into(),
                description: "Click with the REAL mouse: by ref from the latest desktop_snapshot (preferred) or physical screen coordinates. Sends a mouse-move first. button: left/right/middle; clicks: 1-3.".into(),
                input_schema: obj(json!({
                    "ref": int_prop("Element ref rN from the latest desktop_snapshot (preferred)"),
                    "x": int_prop("Physical screen X (fallback when no ref)"),
                    "y": int_prop("Physical screen Y"),
                    "button": str_prop("left | right | middle (default left)"),
                    "clicks": int_prop("1 = single, 2 = double, 3 = triple (default 1)"),
                
                    "summary": str_prop("One-line (<=10 chars) Chinese summary of what this step does, shown in the takeover indicator. e.g. \"点播放按钮\", \"读取窗口\""),
                }), &[]),
            },
            ToolSpec {
                name: "desktop_type".into(),
                description: "Type text with the REAL keyboard into whatever has focus (unicode-safe incl. Chinese; newline = Enter). desktop_click the field first.".into(),
                input_schema: obj(json!({
                    "text": str_prop("Text to type"),
                
                    "summary": str_prop("One-line (<=10 chars) Chinese summary of what this step does, shown in the takeover indicator. e.g. \"点播放按钮\", \"读取窗口\""),
                }), &["text"]),
            },
            ToolSpec {
                name: "desktop_key".into(),
                description: "Press a real key or combo: Enter, Tab, Escape, Backspace, Delete, Home, End, PageUp, PageDown, arrows, F1-F24, letters/digits, or combos like Control+c, Alt+Tab, Meta (Win key).".into(),
                input_schema: obj(json!({
                    "key": str_prop("Key name or modifier combo"),
                
                    "summary": str_prop("One-line (<=10 chars) Chinese summary of what this step does, shown in the takeover indicator. e.g. \"点播放按钮\", \"读取窗口\""),
                }), &["key"]),
            },
            ToolSpec {
                name: "desktop_scroll".into(),
                description: "Real mouse wheel at the cursor, at x/y, or at a ref's position. direction: up/down/left/right; notches: wheel clicks (default 1).".into(),
                input_schema: obj(json!({
                    "direction": str_prop("up | down | left | right"),
                    "notches": int_prop("Wheel notches (default 1)"),
                    "ref": int_prop("Scroll at this element's position"),
                    "x": int_prop("Physical screen X"),
                    "y": int_prop("Physical screen Y"),
                
                    "summary": str_prop("One-line (<=10 chars) Chinese summary of what this step does, shown in the takeover indicator. e.g. \"点播放按钮\", \"读取窗口\""),
                }), &["direction"]),
            },
            ToolSpec {
                name: "desktop_drag".into(),
                description: "Press, drag with interpolated real mouse moves, release (sliders, canvas, window moving). from/to each take {ref} or {x,y} (flat x1/y1/x2/y2 also accepted).".into(),
                input_schema: obj(json!({
                    "from": json!({"type":"object","description":"Start: {ref} or {x,y}"}),
                    "to": json!({"type":"object","description":"End: {ref} or {x,y}"}),
                
                    "summary": str_prop("One-line (<=10 chars) Chinese summary of what this step does, shown in the takeover indicator. e.g. \"点播放按钮\", \"读取窗口\""),
                }), &[]),
            },
            // ---- 文档能力（读/写/编辑常用办公与文档格式）----
            ToolSpec {
                name: "doc_read".into(),
                description: "Read a document's content as text. Auto-detects by extension: pdf (text per page), docx (paragraphs & tables), pptx (text per slide), xlsx/xls (all sheets as rows), csv, md/txt. doc/ppt (legacy) auto-converts via LibreOffice when installed.".into(),
                input_schema: obj(json!({
                    "path": str_prop("Document path (workspace-relative or absolute)"),
                    "sheet": str_prop("xlsx: read only this sheet name (default: all sheets)"),
                    "max_chars": int_prop("Truncate output at N chars (default 40000)"),
                }), &["path"]),
            },
            ToolSpec {
                name: "doc_create".into(),
                description: "Create a document from a structured spec (by extension): `.docx` doc={blocks:[{type:h1|h2|h3|h4|p|bullet|numbered|page_break|table, text?, rows?}]}; `.xlsx` doc={sheets:[{name, rows:[[cell...]]}]} (strings starting with '=' become formulas); `.pptx` doc={slides:[{title, bullets:[]}]}; `.pdf` doc={blocks:[...]}; `.md`/`.csv` doc={text|rows}. Overwriting an existing file is rejected — use doc_edit.".into(),
                input_schema: obj(json!({
                    "path": str_prop("Target path; the extension picks the format"),
                    "doc": json!({"type":["object","string"],"description":"Format-specific spec, see description"}),
                }), &["path", "doc"]),
            },
            ToolSpec {
                name: "doc_edit".into(),
                description: "Edit an EXISTING document in place (keeps formatting where possible). `ops` is an array executed in order; any failure leaves the file unchanged. Ops by extension:
- xlsx: {op:set_cells, sheet, cells:{A1:value}} (string starting with '=' becomes a formula); {op:add_sheet, name, rows}; {op:rename_sheet, from, to}; {op:delete_sheet, name}; {op:append_rows, sheet, rows}; {op:insert_rows, sheet, row, count?, rows?}; {op:delete_rows, sheet, row, count?}; {op:merge_cells|unmerge_cells, sheet, range}; {op:set_column_width, sheet, columns:\"A\"|\"A:C\"|[...], width}; {op:set_row_height, sheet, row|rows|from+to, height}.
- docx: {op:append_blocks, blocks:[...]}; {op:insert_blocks, at|before|after, exact?, blocks:[...]}; {op:set_paragraph_text, match, text, exact?, all?}; {op:delete_paragraphs, match, exact?, all?}; {op:set_table_cell, table, row, col, text} (1-based); {op:add_table_row, table, cells, at?} (1-based); {op:replace_text, find, replace}. Block types: h1-h4 / p / bullet / numbered / page_break / table.
- pptx: {op:add_slide, title, bullets}; {op:replace_text, find, replace, slide?} (runs across slides, slide 1-based); {op:delete_slide, slide}; {op:move_slide, from, to}.
- pdf: {op:merge, paths:[...]}; {op:extract_pages, from, to} (saves copy); {op:delete_pages, pages|from+to}; {op:rotate_pages, pages|from+to, degrees}; {op:reorder_pages, order:[...]} (permutation of all page numbers).
For .md/.txt/.csv use write_file/edit_file instead.".into(),
                input_schema: obj(json!({
                    "path": str_prop("Document to edit"),
                    "ops": json!({"type":"array","description":"Ops list, see description"}),
                }), &["path", "ops"]),
            },
            ToolSpec {
                name: "doc_convert".into(),
                description: "Convert between document formats via LibreOffice (headless): doc→docx, ppt→pptx, docx→pdf, xlsx→pdf, etc. Requires LibreOffice installed; error message says where to get it when missing.".into(),
                input_schema: obj(json!({
                    "path": str_prop("Source document"),
                    "to": str_prop("Target extension (docx | pdf | pptx | xlsx | html ...)"),
                }), &["path", "to"]),
            },
            ToolSpec {
                name: "desktop_window".into(),
                description: "Manage real windows: list (visible windows with hwnd, * = foreground), focus, minimize, maximize, close (graceful WM_CLOSE — the app decides whether to exit).".into(),
                input_schema: obj(json!({
                    "action": str_prop("list | focus | minimize | maximize | close"),
                    "hwnd": int_prop("Window handle (from action=list)"),
                
                    "summary": str_prop("One-line (<=10 chars) Chinese summary of what this step does, shown in the takeover indicator. e.g. \"点播放按钮\", \"读取窗口\""),
                }), &[]),
            },
            ToolSpec {
                name: "desktop_app".into(),
                description: "Find and launch installed programs WITHOUT a shell: list scans the Start Menu + Desktop for .lnk shortcuts (already filtered of uninstallers/readmes), search does fuzzy name matching (exact > prefix > contains > subsequence), open launches a program by name or .lnk path. Much cheaper than running dir/PowerShell — one call replaces several shell round-trips.".into(),
                input_schema: obj(json!({
                    "action": str_prop("list | search | open"),
                    "query": str_prop("search: fuzzy name to match (Chinese or English, case-insensitive)"),
                    "limit": int_prop("list/search: max results (default 60 / 20, max 500)"),
                    "name": str_prop("open: program name from a previous search (must match exactly one)"),
                    "path": str_prop("open: absolute path to a .lnk/.exe/.bat/.cmd/.msc"),
                    "summary": str_prop("One-line (<=10 chars) Chinese summary of what this step does, shown in the takeover indicator."),
                }), &[]),
            },
            // ---- plugin management & authoring (the agent maintains its own plugins) ----
            ToolSpec {
                name: "plugin_list".into(),
                description: "List installed plugins: id, name, source (manifest/dsh), enabled state, and their commands/tools.".into(),
                input_schema: obj(json!({}), &[]),
            },
            ToolSpec {
                name: "plugin_create".into(),
                description: "Create a plugin that extends your own capabilities. Three parts, all optional but at least one required: (a) `commands` — slash commands with a prompt `template` containing {{input}}; (b) `tools` — callable model tools. Each tool needs a JSON-Schema `parameters` and either a shell `command` template with {{args.<param>}} placeholders, or inline `code` + `language` (python/powershell/node). Inline code is written to the plugin's scripts/ dir and run with the arguments JSON in the PARABLE_TOOL_ARGS env var; it receives PARABLE_TOOL_WORKSPACE too. (c) `prompt` — text appended to the system prompt while enabled. Saved plugins reload immediately, so a tool you create can be called in your next step of the SAME turn.".into(),
                input_schema: obj(json!({
                    "id": str_prop("Plugin id: 1-64 chars, lowercase a-z0-9_- , must start with a letter"),
                    "name": str_prop("Display name (optional, defaults to id)"),
                    "description": str_prop("What the plugin is for"),
                    "prompt": str_prop("System-prompt section text while the plugin is enabled (optional)"),
                    "commands": json!({"type":"array","description":"Slash commands","items":{"type":"object","properties":{"name":{"type":"string"},"description":{"type":"string"},"template":{"type":"string"}},"required":["name","template"]}}),
                    "tools": json!({"type":"array","description":"Callable tools: shell command template, or inline code script","items":{"type":"object","properties":{"name":{"type":"string","description":"lowercase a-z0-9_"},"description":{"type":"string"},"parameters":{"type":"object","description":"JSON Schema for arguments"},"command":{"type":"string","description":"Shell template with {{args.<param>}} placeholders (alternative to code)"},"code":{"type":"string","description":"Inline script source (alternative to command)"},"language":{"type":"string","enum":["python","powershell","node"],"description":"Interpreter for code; default python"}},"required":["name"]}})
                }), &["id"]),
            },
            ToolSpec {
                name: "plugin_edit".into(),
                description: "Replace an existing plugin's manifest with the given fields (same shape as plugin_create; omitted arrays are cleared). Inline `code` tools are re-materialized immediately.".into(),
                input_schema: obj(json!({
                    "id": str_prop("Existing plugin id"),
                    "name": str_prop("Display name"),
                    "description": str_prop("Description"),
                    "prompt": str_prop("System-prompt section text"),
                    "commands": json!({"type":"array","items":{"type":"object","properties":{"name":{"type":"string"},"description":{"type":"string"},"template":{"type":"string"}}}}),
                    "tools": json!({"type":"array","items":{"type":"object","properties":{"name":{"type":"string"},"description":{"type":"string"},"parameters":{"type":"object"},"command":{"type":"string"},"code":{"type":"string"},"language":{"type":"string","enum":["python","powershell","node"]}}}})
                }), &["id"]),
            },
            ToolSpec {
                name: "plugin_toggle".into(),
                description: "Enable or disable a plugin (toggles current state). Reloads the tool list immediately.".into(),
                input_schema: obj(json!({
                    "id": str_prop("Plugin id"),
                }), &["id"]),
            },
            ToolSpec {
                name: "plugin_delete".into(),
                description: "Permanently delete a plugin (removes its directory and generated scripts). Reloads the tool list immediately.".into(),
                input_schema: obj(json!({
                    "id": str_prop("Plugin id"),
                }), &["id"]),
            },
            // ---- native MCP client management (the agent maintains its own MCP servers) ----
            ToolSpec {
                name: "mcp_list".into(),
                description: "List configured native MCP servers: id, name, transport (stdio/http), enabled, launch command or URL, timeout, masked env/headers, live connection status and tool names. Secrets are always masked. Use this before updating/deleting/connecting a server.".into(),
                input_schema: obj(json!({}), &[]),
            },
            ToolSpec {
                name: "mcp_add".into(),
                description: "Add, persist and immediately connect a native MCP server. stdio servers need `command` (+ optional `args`/`env`); Streamable HTTP servers need `url` (+ optional `headers`). Once connected its tools appear as `mcp_<server>_<tool>` and can be called in your NEXT step of the same turn — no bridge script or plugin needed. Env/header values may be secrets; they are stored in the local config and never echoed back unmasked.".into(),
                input_schema: obj(json!({
                    "id": str_prop("Optional stable id (lowercase a-z0-9_-); auto-generated from name when omitted"),
                    "name": str_prop("Display name; also used in exposed tool prefix mcp_<name>_<tool>"),
                    "type": str_prop("Transport: 'stdio' (default) or 'http'"),
                    "command": str_prop("stdio: executable to launch, e.g. npx, uvx, python, node, or an absolute path"),
                    "args": json!({"type":"array","items":{"type":"string"},"description":"stdio: command arguments"}),
                    "env": json!({"type":"object","additionalProperties":{"type":"string"},"description":"stdio: extra environment variables (KEY -> VALUE)"}),
                    "url": str_prop("http: Streamable HTTP MCP endpoint URL (http:// or https://)"),
                    "headers": json!({"type":"object","additionalProperties":{"type":"string"},"description":"http: extra request headers (Header-Name -> value)"}),
                    "enabled": json!({"type":"boolean","description":"Whether the server is enabled (default true)"}),
                    "timeout_ms": json!({"type":"integer","description":"Per tool-call timeout in milliseconds (1000-300000, default 60000)"}),
                }), &["name"]),
            },
            ToolSpec {
                name: "mcp_update".into(),
                description: "Update an existing MCP server in place (partial update: omitted fields keep their current values; passing env/headers/args replaces that whole map/list). Persists, tears down the old connection if needed, reconnects when enabled and refreshes exposed MCP tools immediately. Masked secrets returned by mcp_list may be passed back unchanged — they are restored to the stored real values.".into(),
                input_schema: obj(json!({
                    "id": str_prop("Existing server id (from mcp_list)"),
                    "name": str_prop("New display name"),
                    "type": str_prop("'stdio' or 'http'"),
                    "command": str_prop("stdio: executable"),
                    "args": json!({"type":"array","items":{"type":"string"},"description":"stdio: full argument list"}),
                    "env": json!({"type":"object","additionalProperties":{"type":"string"},"description":"stdio: full env map (malformed/masked values are restored)"}),
                    "url": str_prop("http: endpoint URL"),
                    "headers": json!({"type":"object","additionalProperties":{"type":"string"},"description":"http: full header map"}),
                    "enabled": json!({"type":"boolean","description":"Enable or disable the server"}),
                    "timeout_ms": json!({"type":"integer","description":"Per tool-call timeout (ms)"}),
                }), &["id"]),
            },
            ToolSpec {
                name: "mcp_delete".into(),
                description: "Permanently remove an MCP server by id, disconnect/kill its process if running, persist the config and refresh exposed tools.".into(),
                input_schema: obj(json!({
                    "id": str_prop("Server id to delete"),
                }), &["id"]),
            },
            ToolSpec {
                name: "mcp_connect".into(),
                description: "Connect (or reconnect) an enabled MCP server now, pull its tool list and refresh exposed tools immediately. Returns connected/error status and exposed tool names.".into(),
                input_schema: obj(json!({
                    "id": str_prop("Server id (from mcp_list)"),
                }), &["id"]),
            },
        ];
        let mut plugin_tools = self
            .plugin_tools
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        // 插件工具也按名字排序，扫描/目录枚举顺序变化不会扰动请求前缀。
        plugin_tools.sort_by(|a, b| a.name.cmp(&b.name));
        for t in &plugin_tools {
            specs.push(ToolSpec {
                name: t.name.clone(),
                description: if t.description.is_empty() {
                    format!("Plugin tool {}", t.name)
                } else {
                    t.description.clone()
                },
                input_schema: if t.parameters.get("type").is_some() {
                    t.parameters.clone()
                } else {
                    obj(json!({}), &[])
                },
            });
        }
        // 搜索已合并为单个 `web_search` 工具（provider 由调用方/用户默认值选择），
        // 不再按搜索来源裁剪工具列表；provider 的启用/禁用由 Registry 在描述和
        // 执行时分发处理。
        specs
    }

    pub async fn execute(&self, name: &str, args: &Value, ctx: &ToolCtx) -> Result<ToolOutcome, HarnessError> {
        let t0 = std::time::Instant::now();
        // PreToolUse hook：exit 2 / deny JSON = 阻断本次调用
        if !crate::hooks::is_empty(&ctx.hooks, crate::hooks::HookEvent::PreToolUse) {
            let payload = json!({"event":"pre_tool_use","tool":name,"args":args,
                "session":ctx.session_id,"turn":ctx.turn_id});
            if let Err(reason) = crate::hooks::run_pre_tool(&ctx.hooks, name, args, payload).await {
                return Ok(ToolOutcome {
                    ok: false,
                    title: format!("{name} · hook 阻断"),
                    display: DisplayKind::Plain(reason.to_string()),
                    for_model: format!("工具调用被 hook 阻断：{reason}。不要重试同一调用；如确需执行，请告知用户调整 hooks 配置。"),
                });
            }
        }
        let res: Result<ToolOutcome, HarnessError> = self.execute_inner(name, args, ctx).await;
        // PostToolUse hook：通知型（失败只记日志）
        if !crate::hooks::is_empty(&ctx.hooks, crate::hooks::HookEvent::PostToolUse) {
            let payload = json!({"event":"post_tool_use","tool":name,
                "ok": res.as_ref().map(|o| o.ok).unwrap_or(false),
                "title": res.as_ref().ok().map(|o| o.title.clone()).unwrap_or_default(),
                "session":ctx.session_id,"turn":ctx.turn_id});
            crate::hooks::run_post_tool(&ctx.hooks, name, payload).await;
        }
        // 执行审计:无论成败都记一条(tool、判定来源 auto/requested、耗时)。
        let source = ctx.broker.decision_of(&ctx.call_id).await;
        let ok = res.as_ref().map(|o| o.ok).unwrap_or(false);
        ctx.broker
            .audit_execution(&ctx.call_id, name, source, ok, t0.elapsed().as_millis())
            .await;
        res
    }

    async fn execute_inner(&self, name: &str, args: &Value, ctx: &ToolCtx) -> Result<ToolOutcome, HarnessError> {
        // 权限总闸收口（P1）：信息型/控制型工具在入口统一过闸——plan 模式
        // 拦截 + deny 规则 + ReadOnly 审计（见 gate_info，不挂起等确认）。
        if GATED_INFO_TOOLS.contains(&name) {
            ctx.gate_info(name).await?;
        }
        // 控制型例外：agent_interrupt（停止子代理）单独走完整审批链——
        // full 模式直接过，ws/ask 弹确认，plan 模式拦截；id 作为路径主体。
        // 它不参与提问流程，不存在 gate_info 注释里说的挂起互锁问题。
        if name == "agent_interrupt" {
            let id = args["id"].as_str().unwrap_or("").trim().to_string();
            ctx.authorize("agent_interrupt", &id, Risk::Write).await?;
        }
        let res: Result<ToolOutcome, HarnessError> = match name {
            "read_file" => self.read_file(args, ctx).await,
            "write_file" => self.write_file(args, ctx).await,
            "edit_file" => self.edit_file(args, ctx).await,
            "git_commit" => self.git_commit(args, ctx).await,
            "git_worktree" => self.git_worktree(args, ctx).await,
            "list_dir" => self.list_dir(args, ctx).await,
            "glob" => self.glob(args, ctx).await,
            "grep" => self.grep(args, ctx).await,
            "bash" => self.bash(args, ctx).await,
            "background_list" => self.background_list(args, ctx).await,
            "background_kill" => self.background_kill(args, ctx).await,
            "todo_write" => self.todo_write(args, ctx).await,
            "submit_plan" => self.submit_plan(args, ctx).await,
            "ask_user" => self.ask_user(args, ctx).await,
            "list_models" => self.list_models_tool(args, ctx).await,
            "settings_get" => self.settings_get(args, ctx).await,
            "settings_set" => self.settings_set(args, ctx).await,
            "web_fetch" => web::fetch(args, ctx).await,
            "read_skill" => self.read_skill(args).await,
            "web_search" => web::search(args, ctx).await,
            // 旧工具名保留兼容（老会话历史 / 模型沿用旧习惯），内部走统一入口。
            "deepseek_search" => {
                let mut a2 = args.clone();
                a2["provider"] = json!("deepseek");
                web::search(&a2, ctx).await
            }
            "anysearch_search" => {
                let mut a2 = args.clone();
                a2["provider"] = json!("anysearch");
                web::search(&a2, ctx).await
            }
            "browser_snapshot" => crate::computer::snapshot(args, ctx).await,
            "browser_screenshot" => crate::computer::screenshot(args, ctx).await,
            "browser_axtree" => crate::computer::axtree(args, ctx).await,
            "browser_extract" => crate::computer::extract(args, ctx).await,
            "browser_click" => crate::computer::click(args, ctx).await,
            "browser_type" => crate::computer::type_text(args, ctx).await,
            "browser_key" => crate::computer::key(args, ctx).await,
            "browser_scroll" => crate::computer::scroll(args, ctx).await,
            "browser_hover" => crate::computer::hover(args, ctx).await,
            "browser_drag" => crate::computer::drag(args, ctx).await,
            "browser_select" => crate::computer::select_option(args, ctx).await,
            "browser_navigate" => crate::computer::navigate(args, ctx).await,
            "browser_tabs" => crate::computer::tabs(args, ctx).await,
            "browser_wait" => crate::computer::wait_ms(args, ctx).await,
            // OS 级桌面接管：这组工具动的是用户整台电脑（截屏/读屏/注入
            // 鼠标键盘/管理窗口），先过接管闸门（设置预允许 → 本轮已批准
            // → 「是否允许 Parable 接管你的电脑」确认框），再进各工具的
            // 逐次授权。见 takeover.rs。
            d if d.starts_with("desktop_") => {
                let bridge = ctx.desktop.as_ref().ok_or_else(|| {
                    HarnessError::Tool("desktop 未挂载".into())
                })?;
                bridge.ensure_takeover(ctx).await?;
                // 接管指示器上的「本步在干什么」：模型给的 summary（≤10 字）
                // 优先，没有就用工具名兜底。前端 overlay 页订阅它做文字切换
                // 动画（见 server.rs 的 /overlay）。
                bridge.takeover.step(&ctx.session_id, d, &args);
                match d {
                    "desktop_snapshot" => crate::desktop::snapshot(args, ctx).await,
                    "desktop_screenshot" => crate::desktop::screenshot(args, ctx).await,
                    "desktop_extract" => crate::desktop::extract(args, ctx).await,
                    "desktop_click" => crate::desktop::click(args, ctx).await,
                    "desktop_type" => crate::desktop::type_text(args, ctx).await,
                    "desktop_key" => crate::desktop::key(args, ctx).await,
                    "desktop_scroll" => crate::desktop::scroll(args, ctx).await,
                    "desktop_drag" => crate::desktop::drag(args, ctx).await,
                    "desktop_window" => crate::desktop::window(args, ctx).await,
                    "desktop_app" => crate::desktop::app(args, ctx).await,
                    other => Err(HarnessError::Tool(format!("unknown tool: {other}"))),
                }
            }
            "doc_read" => crate::docs::doc_read(args, ctx).await,
            "doc_create" => crate::docs::doc_create(args, ctx).await,
            "doc_edit" => crate::docs::doc_edit(args, ctx).await,
            "doc_convert" => crate::docs::doc_convert(args, ctx).await,
            "plugin_list" | "plugin_create" | "plugin_edit" | "plugin_toggle" | "plugin_delete" => {
                let r = crate::tools::plugin_admin(name, args, ctx).await;
                if r.is_ok()
                    && matches!(
                        name,
                        "plugin_create" | "plugin_edit" | "plugin_toggle" | "plugin_delete"
                    )
                {
                    self.reload_plugins();
                }
                r
            }
            "mcp_list" | "mcp_add" | "mcp_update" | "mcp_delete" | "mcp_connect" => {
                mcp_admin(name, args, ctx).await
            }
            "schedule_create" | "schedule_list" | "schedule_view" | "schedule_edit" => {
                self.schedule_tool(name, args, ctx).await
            }
            "spawn_agent" | "agent_list" | "agent_wait" | "agent_interrupt"
            | "list_agents" | "send_message" | "wait_agent" | "interrupt_agent" => {
                self.agent_tool(name, args, ctx).await
            }
            "team_task_create" | "team_task_list" | "team_task_get" | "team_task_update" => {
                self.team_tool(name, args, ctx).await
            }
            "team_outline_get" | "team_outline_apply" => {
                self.team_outline_tool(name, args, ctx).await
            }
            "mindmap_list" | "mindmap_get" | "mindmap_create" | "mindmap_apply"
            | "mindmap_add_node" | "mindmap_update_node" | "mindmap_delete_node"
            | "mindmap_move_node" | "mindmap_set_tree" | "mindmap_link_nodes" => {
                self.mindmap_tool(name, args, ctx).await
            }
            other if other.starts_with("mcp_") => {
                ctx.authorize(other, "mcp", Risk::Shell).await?;
                let m = ctx.mcp.as_ref().ok_or_else(|| {
                    HarnessError::Tool("MCP 未挂载".into())
                })?;
                let text = m.call_tool(other, args.clone()).await?;
                Ok(ToolOutcome::text(true, format!("MCP {other}"), text))
            }
            other => {
                let hit = self
                    .plugin_tools
                    .read()
                    .ok()
                    .and_then(|g| g.iter().find(|t| t.name == other).cloned());
                match hit {
                    Some(pt) => crate::plugin::run_plugin_tool(&pt, args, ctx).await,
                    None => Err(HarnessError::Tool(format!("unknown tool: {other}"))),
                }
            }
        };
        res
    }

    // ---------------------------------------------------------------- fs helpers

    /// Resolve a caller-supplied path against the workspace (and extra allowed
    /// roots) and reject escapes.
    pub fn resolve(&self, raw: &str) -> Result<PathBuf, HarnessError> {
        fs::resolve_within_roots(&self.workspace, &self.extra_dirs, raw)
    }
}

// Re-export the concrete implementations from the submodules.
use fs as fs_impl;
use search as search_impl;

impl Registry {
    async fn read_file(&self, a: &Value, ctx: &ToolCtx) -> Result<ToolOutcome, HarnessError> {
        let path = fs_impl::resolve_readonly(&self.workspace, a["path"].as_str().unwrap_or(""))?;
        ctx.authorize("read_file", &path.to_string_lossy(), Risk::ReadOnly)
            .await?;
        // 图片按扩展名识别：base64 后作为图像块回传，视觉模型直接看图。
        if let Some(mime) = image_mime(&path) {
            return read_image(&path, mime);
        }
        let offset = a["offset"].as_u64().unwrap_or(1).max(1);
        // limit=0 会被当成"从头读全部"之外的三不像,归一成默认值
        let limit = a["limit"]
            .as_u64()
            .filter(|l| *l > 0)
            .map(|l| l.min(20000))
            .unwrap_or(2000);
        fs_impl::read_file(&path, offset, limit)
    }

    async fn write_file(&self, a: &Value, ctx: &ToolCtx) -> Result<ToolOutcome, HarnessError> {
        let (path, outside) = fs_impl::resolve_write_target(
            &self.workspace,
            &self.extra_dirs,
            a["path"].as_str().unwrap_or(""),
        )?;
        let content = a["content"].as_str().ok_or_else(|| {
            HarnessError::Tool("`content` is required and must be a string".into())
        })?;
        // Show a diff preview in the permission panel when the file already exists.
        let preview = std::fs::read_to_string(&path)
            .ok()
            .map(|old| crate::tools::fs::preview_diff(&old, content, 200))
            .unwrap_or_default();
        // 覆盖已有文件是不可逆的破坏性操作:ws/ask 模式下必须确认(auto_allow
        // 对 Destructive 一律送确认),只有新建文件才是普通 Write。
        let risk = if path.exists() { Risk::Destructive } else { Risk::Write };
        if outside {
            ctx.authorize_outside_workspace(
                "write_file",
                &path.to_string_lossy(),
                risk,
                Some(&preview),
            )
            .await?;
        } else {
            ctx.authorize_with_preview(
                "write_file",
                &path.to_string_lossy(),
                risk,
                &preview,
            )
            .await?;
        }
        // 文件检查点：写前快照旧内容；新建文件记 None，回退时应删除。
        // 此前只有 edit_file 记检查点，新建的文件一直无法回退。
        {
            let cur = std::fs::read(&path).ok();
            if let Some(cp) = &ctx.checkpoint {
                let _ = cp
                    .record(&ctx.session_id, &ctx.turn_id, &path, cur.as_deref())
                    .await;
            }
        }
        fs_impl::write_file(&path, content)
    }

    async fn edit_file(&self, a: &Value, ctx: &ToolCtx) -> Result<ToolOutcome, HarnessError> {
        let (path, outside) = fs_impl::resolve_write_target(
            &self.workspace,
            &self.extra_dirs,
            a["path"].as_str().unwrap_or(""),
        )?;
        let old = a["old_string"].as_str().ok_or_else(|| {
            HarnessError::Tool("`old_string` is required and must be a string".into())
        })?;
        let new = a["new_string"].as_str().ok_or_else(|| {
            HarnessError::Tool("`new_string` is required and must be a string".into())
        })?;
        let replace_all = a["replace_all"].as_bool().unwrap_or(false);
        if old.is_empty() {
            // 空串在 `text.matches("")` 里处处命中,等于全文替换——参数错误直接拦
            return Err(HarnessError::Tool(
                "`old_string` must not be empty; use write_file to replace a whole file".into(),
            ));
        }
        let preview = fs_impl::preview_replace(&path, old, new, replace_all)?;
        if outside {
            ctx.authorize_outside_workspace(
                "edit_file",
                &path.to_string_lossy(),
                Risk::Write,
                Some(&preview),
            )
            .await?;
        } else {
            ctx.authorize_with_preview("edit_file", &path.to_string_lossy(), Risk::Write, &preview)
                .await?;
        }
        // 文件检查点：改前快照旧内容（同 turn 同路径保留最早状态）
        {
            let cur = std::fs::read(&path).ok();
            if let Some(cp) = &ctx.checkpoint {
                let _ = cp
                    .record(&ctx.session_id, &ctx.turn_id, &path, cur.as_deref())
                    .await;
            }
        }
        fs_impl::edit_file(&path, old, new, replace_all)
    }

    /// `git_commit` —— `git add -A`（可选）+ 提交。提交落库横跨整个工作区
    /// 且不可逆，风险按 write_file 覆盖已有文件的口径归为 Destructive：
    /// ws/ask 模式一律弹确认，full 模式直接过。
    async fn git_commit(&self, a: &Value, ctx: &ToolCtx) -> Result<ToolOutcome, HarnessError> {
        let message = a["message"].as_str().ok_or_else(|| {
            HarnessError::Tool("`message` is required and must be a string".into())
        })?;
        let add_all = a["add_all"].as_bool().unwrap_or(false);
        // 权限面板上展示提交消息——用户看到的就是将要落库的内容。
        ctx.authorize("git_commit", message, Risk::Destructive)
            .await?;
        let r = crate::git::commit_all(&self.workspace, message, add_all)?;
        Ok(ToolOutcome::text(
            true,
            format!("Commit {} on {}", r.commit, r.branch),
            format!(
                "Committed `{}` on branch `{}`.\nSubject: {}\n{}",
                r.commit,
                r.branch,
                r.subject,
                if add_all {
                    "All pending changes were staged with `git add -A` first."
                } else {
                    "Nothing was staged; only previously staged changes were committed."
                }
            ),
        ))
    }

    /// `git_worktree` —— git worktree 隔离区管理（对标 Claude Code worktrees /
    /// Cursor 2.0）：并行任务或实验性修改不想污染主工作区时，在
    /// `<repo root>/<name>` 建独立检出，做完 `remove` 收尾。
    ///
    /// list 只读；add/remove 落库横跨工作区且不可逆，风险口径与 git_commit
    /// 一致归为 Destructive：ws/ask 模式一律弹确认，full 模式直接过。
    async fn git_worktree(&self, a: &Value, ctx: &ToolCtx) -> Result<ToolOutcome, HarnessError> {
        let action = a["action"].as_str().unwrap_or("").trim().to_string();
        let name = a["name"].as_str().unwrap_or("").trim().to_string();
        let branch = a["branch"].as_str().unwrap_or("").trim().to_string();
        match action.as_str() {
            "list" => {
                ctx.authorize("git_worktree", "list worktrees", Risk::ReadOnly)
                    .await?;
                let wts = crate::git::worktree_list(&self.workspace)?;
                let mut body = String::from("Worktrees:\n");
                if wts.is_empty() {
                    body.push_str("  (none)\n");
                }
                for w in &wts {
                    let kind = if w.is_main { " (main)" } else { "" };
                    let br = if w.branch.is_empty() {
                        if w.bare {
                            "bare".to_string()
                        } else {
                            "detached".to_string()
                        }
                    } else {
                        format!("branch {}", w.branch)
                    };
                    let head = if w.head.is_empty() {
                        String::new()
                    } else {
                        format!(" @ {}", w.head)
                    };
                    let locked = if w.locked.is_empty() {
                        String::new()
                    } else {
                        format!(" [locked: {}]", w.locked)
                    };
                    body.push_str(&format!(
                        "  {}{} {}{}{}\n",
                        w.path, kind, br, head, locked
                    ));
                }
                Ok(ToolOutcome::text(true, format!("List {} worktree(s)", wts.len()), body))
            }
            "add" => {
                if name.is_empty() {
                    return Err(HarnessError::Tool("`name` is required for action `add`".into()));
                }
                // 权限面板上展示落点与分支——用户看到的就是将要创建的内容。
                let shown_branch = if branch.is_empty() { &name } else { &branch };
                ctx.authorize(
                    "git_worktree",
                    &format!("create worktree `{name}` (new branch `{shown_branch}`)"),
                    Risk::Destructive,
                )
                .await?;
                let wt = crate::git::worktree_add(&self.workspace, &name, &branch)?;
                Ok(ToolOutcome::text(
                    true,
                    format!("Created worktree {}", name),
                    format!(
                        "Created worktree `{}` on new branch `{}`.\nPath: {}\nWork there with absolute paths (the checkout is a separate directory); the main workspace stays untouched.",
                        name, wt.branch, wt.path
                    ),
                ))
            }
            "remove" => {
                if name.is_empty() {
                    return Err(HarnessError::Tool(
                        "`name` is required for action `remove`".into(),
                    ));
                }
                ctx.authorize(
                    "git_worktree",
                    &format!("remove worktree `{name}`"),
                    Risk::Destructive,
                )
                .await?;
                crate::git::worktree_remove(&self.workspace, &name)?;
                Ok(ToolOutcome::text(
                    true,
                    format!("Removed worktree {}", name),
                    format!(
                        "Removed worktree `{name}` and its registration; the branch it was on still exists."
                    ),
                ))
            }
            other => Err(HarnessError::Tool(format!(
                "`action` must be one of list | add | remove, got `{other}`"
            ))),
        }
    }

    async fn list_dir(&self, a: &Value, ctx: &ToolCtx) -> Result<ToolOutcome, HarnessError> {
        let raw = a["path"].as_str().unwrap_or(".");
        let path = if raw.is_empty() || raw == "." {
            self.workspace.clone()
        } else {
            fs_impl::resolve_readonly(&self.workspace, raw)?
        };
        ctx.authorize("list_dir", &path.to_string_lossy(), Risk::ReadOnly)
            .await?;
        fs_impl::list_dir(&path)
    }

    async fn glob(&self, a: &Value, ctx: &ToolCtx) -> Result<ToolOutcome, HarnessError> {
        let pattern = a["pattern"].as_str().ok_or_else(|| {
            HarnessError::Tool("`pattern` is required".into())
        })?;
        let root = match a["path"].as_str() {
            Some(p) if !p.is_empty() && p != "." => {
                fs_impl::resolve_readonly(&self.workspace, p)?
            }
            _ => self.workspace.clone(),
        };
        ctx.authorize("glob", &root.to_string_lossy(), Risk::ReadOnly)
            .await?;
        search_impl::glob(&root, pattern)
    }

    async fn grep(&self, a: &Value, ctx: &ToolCtx) -> Result<ToolOutcome, HarnessError> {
        let pattern = a["pattern"].as_str().ok_or_else(|| {
            HarnessError::Tool("`pattern` is required".into())
        })?;
        let root = match a["path"].as_str() {
            Some(p) if !p.is_empty() && p != "." => {
                fs_impl::resolve_readonly(&self.workspace, p)?
            }
            _ => self.workspace.clone(),
        };
        ctx.authorize("grep", &root.to_string_lossy(), Risk::ReadOnly)
            .await?;
        let glob_filter = a["glob"].as_str();
        let icase = a["ignore_case"].as_bool().unwrap_or(false);
        // P2 资源上限：模型可以随手写 max_results=10_000_000，扫描会在收满
        // 前跑穿整个仓库。clamp 在入口处；search.rs 里另有绝对条数/字节上限兜底。
        let max = a["max_results"].as_u64().unwrap_or(200).min(2000) as usize;
        search_impl::grep(&root, pattern, glob_filter, icase, max)
    }

    async fn bash(&self, a: &Value, ctx: &ToolCtx) -> Result<ToolOutcome, HarnessError> {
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
                .start_agent(
                    ctx.hub.clone(),
                    cwd.clone(),
                    command.to_string(),
                    &ctx.session_id,
                    &ctx.call_id,
                )
                .await?;
            let log = job
                .log_path
                .clone()
                .unwrap_or_else(|| "<log file unavailable>".to_string());
            // 与 ZCode 逐句对齐的契约：id、日志路径、完成后会通知、中途怎么看、
            // 以及「后台命令改的目录不影响后续命令」这条最容易踩的坑。
            let mut body = format!(
                "Command running in background with ID: {id}. \
Output is being written to: {log}. \
You will be notified when it completes. \
To check interim output, use Read on that file path. \
Session cwd remains {cwd}; directory changes made by the backgrounded command do not apply to subsequent commands.",
                id = job.id,
                log = log,
                cwd = cwd.display(),
            );
            if !sandbox_notes.is_empty() {
                body.push_str("\n[沙箱提示] ");
                body.push_str(&sandbox_notes.join("；"));
            }
            return Ok(ToolOutcome {
                ok: true,
                title: format!("Running in background · {}", truncate(if description.trim().is_empty() { command } else { description }, 60)),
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
    async fn background_list(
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
    async fn background_kill(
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

    /// Load a skill's SKILL.md body by id.
    ///
    /// The system prompt only carries the menu, so this is how the model reads
    /// the actual steps. Read-only, so it is allowed in plan mode too.
    async fn read_skill(&self, a: &Value) -> Result<ToolOutcome, HarnessError> {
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

    /// `settings_get` —— 把可改的设置键与当前值摊给模型。
    ///
    /// 只暴露「改了不会让用户丢掉工作」的键：外观、思考档位、压缩阈值、
    /// 通知、跟随模式等。模型/供应商/API key/代理/MCP 不在这里——那些改错
    /// 一次就能让整个应用不可用，必须由用户自己在设置里改。
    async fn settings_get(
        &self,
        a: &Value,
        _ctx: &ToolCtx,
    ) -> Result<ToolOutcome, HarnessError> {
        let cfg = crate::config::Config::load();
        let want: Vec<String> = a["keys"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        let all = settings_snapshot(&cfg);
        let picked: Vec<(String, String, String)> = if want.is_empty() {
            all
        } else {
            let missing: Vec<String> = want
                .iter()
                .filter(|k| !all.iter().any(|(n, _, _)| n == *k))
                .cloned()
                .collect();
            if !missing.is_empty() {
                return Err(HarnessError::Tool(format!(
                    "unknown setting key(s): {}. Call settings_get with no arguments to list them.",
                    missing.join(", ")
                )));
            }
            all.into_iter().filter(|(n, _, _)| want.contains(n)).collect()
        };
        let mut body = String::from("Current settings (key = value — description):\n");
        for (k, v, d) in &picked {
            body.push_str(&format!("  {k} = {v}   ({d})\n"));
        }
        body.push_str("\nChange them with settings_set; changes apply to the next turn immediately.");
        Ok(ToolOutcome {
            ok: true,
            title: format!("Read {} setting(s)", picked.len()),
            display: DisplayKind::Plain(body.clone()),
            for_model: body,
        })
    }

    /// `settings_set` —— 改设置并立即生效。
    ///
    /// 直接改共享的 `Arc<RwLock<Config>>`，再落盘：agent 与 server 读的是
    /// 同一份内存，所以下一轮模型调用、下一次 UI 读取都会看到新值，不需要
    /// 重启，也不需要用户再点一次保存。
    async fn settings_set(
        &self,
        a: &Value,
        ctx: &ToolCtx,
    ) -> Result<ToolOutcome, HarnessError> {
        let Some(config) = ctx.config.as_ref() else {
            return Err(HarnessError::Tool("settings are not mounted in this context".into()));
        };
        let Some(vals) = a["values"].as_object() else {
            return Err(HarnessError::Tool("`values` must be an object of key → value".into()));
        };
        if vals.is_empty() {
            return Err(HarnessError::Tool("`values` is empty — nothing to change".into()));
        }
        // C-02：`permission_mode` 是提权键——一次弱审批即可自提权到 full 并落盘。
        // `prefs` 是注入系统提示词的自由文本——full 模式下模型可静默持久化
        // 自改指令（下一轮起直接改写自己的行为边界，且对用户不可见）。
        // 两者都升级为 Destructive 风险，审批理由列出键名与旧→新值；其余键维持 Write。
        let escalated = vals.contains_key("permission_mode") || vals.contains_key("prefs");
        let before_snap = settings_snapshot(&crate::config::Config::load());
        let detail: Vec<String> = vals
            .iter()
            .map(|(k, v)| {
                let old = before_snap
                    .iter()
                    .find(|(n, _, _)| n == k)
                    .map(|(_, x, _)| x.clone())
                    .unwrap_or_default();
                format!("{k}: {old} → {v}")
            })
            .collect();
        let risk = if escalated { Risk::Destructive } else { Risk::Write };
        ctx.authorize_with_reason(
            "settings_set",
            &detail.join("; "),
            risk,
            &detail.join("\n"),
            None,
        )
        .await?;
        let known = settings_snapshot(&crate::config::Config::load());
        // 未知键直接拒绝：默默忽略会让模型以为改成功了。
        let unknown: Vec<&String> = vals
            .keys()
            .filter(|k| !known.iter().any(|(n, _, _)| n == *k))
            .collect();
        if !unknown.is_empty() {
            return Err(HarnessError::Tool(format!(
                "unknown setting key(s): {}",
                unknown.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")
            )));
        }
        let mut applied: Vec<String> = Vec::new();
        {
            let mut cfg = config.write().await;
            // 别的进程（开发网关 / CLI）可能刚改过配置：先取盘上最新，别把
            // 用户的供应商用旧快照盖掉（与 PATCH /config 同一条规则）。
            cfg.refresh_from_disk();
            for (k, v) in vals {
                let before = settings_value(&cfg, k);
                if let Err(e) = apply_setting(&mut cfg, k, v) {
                    return Err(HarnessError::Tool(format!("`{k}`: {e}")));
                }
                let after = settings_value(&cfg, k);
                if before != after {
                    applied.push(format!("{k}: {before} → {after}"));
                }
            }
            // 归一 + 落盘；代理这类运行时全局项立刻推下去。
            cfg.normalize();
            crate::config::set_proxy(cfg.http_proxy.clone(), cfg.http_no_proxy.clone());
            if let Err(e) = cfg.save() {
                return Err(HarnessError::Tool(format!("saving settings failed: {e}")));
            }
        }
        let body = if applied.is_empty() {
            "No values changed (they already had these values).".to_string()
        } else {
            format!(
                "Applied {} change(s), effective from the next model call:\n  {}\n\n\
The settings panel picks these up on its next read; no restart needed.",
                applied.len(),
                applied.join("\n  ")
            )
        };
        Ok(ToolOutcome {
            ok: true,
            title: format!("Changed {} setting(s)", applied.len()),
            display: DisplayKind::Plain(body.clone()),
            for_model: body,
        })
    }

    /// `list_models` —— 把用户配置里的模型清单摊开给模型看。
    ///
    /// 从配置读而不是从注册表读：模型清单属于用户数据（设置页里编辑的那份），
    /// 每个 turn 都可能变；读一次成本可忽略。
    async fn list_models_tool(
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

    async fn todo_write(&self, a: &Value, _ctx: &ToolCtx) -> Result<ToolOutcome, HarnessError> {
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

    /// 计划模式：把探索结论与实施方案作为 Markdown 提交给会话计划草稿，
    /// 等待用户在侧栏批准或要求修改。提交后本轮不再产生写操作，等审批。
    async fn submit_plan(&self, a: &Value, ctx: &ToolCtx) -> Result<ToolOutcome, HarnessError> {
        let markdown = a["markdown"]
            .as_str()
            .or_else(|| a["plan"].as_str())
            .or_else(|| a["text"].as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if markdown.is_empty() {
            return Err(HarnessError::Tool(
                "submit_plan 参数错误：缺少非空的 `markdown` 计划正文。".into(),
            ));
        }
        if markdown.len() > 16_000 {
            return Err(HarnessError::Tool(
                "plan markdown 过长（上限 16000 字符），请精简后再提交。".into(),
            ));
        }

        let mut state = ctx
            .store
            .get_plan(&ctx.session_id)
            .await
            .unwrap_or_default();
        state.active = true;

        // 当前版本仍是「待批准」：就地更新同一份草稿（模型重试/补充不改版本号）；
        // 已被要求修改过的版本之后再提交 → 递增新版本，旧版本保留。
        let version = match state.current_version() {
            Some(cur) if cur.status == "pending" => {
                let cur = state.versions.get_mut(state.current).unwrap();
                cur.markdown = markdown.clone();
                cur.updated_at = crate::event::now_ms();
                cur.version
            }
            _ => state.push_version(markdown.clone()),
        };

        ctx.store
            .set_plan(&ctx.session_id, Some(state.clone()))
            .await
            .map_err(|e| HarnessError::Other(format!("persist plan failed: {e}")))?;

        // SSE：前端侧栏实时刷新并自动打开计划面板。
        ctx.hub.publish(
            &ctx.session_id,
            "plan.update",
            json!({"plan": state, "version": version}),
        );

        Ok(ToolOutcome {
            ok: true,
            title: format!("Plan submitted · v{version}"),
            display: DisplayKind::Plain(format!(
                "Plan v{version} submitted for review. Wait for the user to approve or request changes; do not write files or run commands until then."
            )),
            for_model: format!(
                "Plan v{version} submitted. It is now pending user approval in the plan side panel. Stop here: do NOT edit files, run commands, or take action until the user approves the plan or requests changes. If they request changes, revise and resubmit the plan.\n\nSubmitted plan:\n{markdown}"
            ),
        })
    }

    async fn ask_user(&self, a: &Value, ctx: &ToolCtx) -> Result<ToolOutcome, HarnessError> {
        // 兼容常见别名（prompt/text/message）：模型偶尔不按 schema 的 `question`
        // 传参，旧实现直接报一句生硬的 "question must not be empty"。
        let question = ["question", "prompt", "text", "message"]
            .iter()
            .filter_map(|k| a.get(*k).and_then(|v| v.as_str()))
            .map(|s| s.trim())
            .find(|s| !s.is_empty())
            .unwrap_or("")
            .to_string();
        if question.is_empty() {
            return Err(HarnessError::Tool(
                "ask_user 参数错误：缺少非空的 `question` 字符串。示例：\
                 {\"question\":\"要使用哪个方案？\",\"options\":[\"方案 A\",\"方案 B\"]}。\
                 `question` 不能是空串或纯空白。"
                    .into(),
            ));
        }
        // Keep the UI bounded and deterministic: trim, drop blanks/duplicates,
        // and cap the number of suggested choices. 选项既接受字符串，也接受
        // `{label/title/value/text, description?}` 对象（与其它 agent 的用法兼容）。
        let mut options: Vec<String> = Vec::new();
        if let Some(raw) = a["options"].as_array() {
            for o in raw {
                let v = match o {
                    Value::String(s) => s.trim().to_string(),
                    Value::Object(_) => ["label", "title", "text", "value"]
                        .iter()
                        .filter_map(|k| o.get(*k).and_then(|x| x.as_str()))
                        .map(|s| s.trim())
                        .find(|s| !s.is_empty())
                        .unwrap_or("")
                        .to_string(),
                    _ => String::new(),
                };
                if v.is_empty() || options.iter().any(|x| x == &v) {
                    continue;
                }
                options.push(v);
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

    // ---------------------------------------------------------------- schedule

    async fn schedule_tool(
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

    // ---------------------------------------------------------------- subagents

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

    async fn agent_tool(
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

            "agent_list" | "list_agents" => {
                // 只列自己这棵树里的成员——进程级的全局目录会把别的会话的
                // 子代理也倒给模型，既噪音又是信息泄漏。
                let root = self.team_root(&sub, &ctx.session_id).await;
                let (running, limit) = sub.capacity();
                let root_active = if ctx.runtime.is_some() {
                    sub.is_session_running(&root).await
                } else {
                    false
                };
                let mut body = format!("Subagent capacity: running={running}, limit={limit}\n");
                body.push_str(&format!(
                    "lead [{}] — root agent\n",
                    if root_active { "running" } else { "inactive" }
                ));
                let kids = sub.tree(&root).await;
                for k in &kids {
                    let active = if ctx.runtime.is_some() {
                        sub.is_session_running(&k.session_id).await
                    } else {
                        matches!(k.status, crate::subagent::ChildStatus::Running)
                    };
                    let full = sub.full_name_of(k).await;
                    body.push_str(&format!(
                        "{} [{}] — {}\n",
                        full,
                        if active { "running" } else { "inactive" },
                        k.label
                    ));
                }
                if kids.is_empty() {
                    body.push_str("No child agents yet.\n");
                }
                Ok(ToolOutcome {
                    ok: true,
                    title: format!("Listed {} agent(s)", kids.len() + 1),
                    display: DisplayKind::Plain(body.clone()),
                    for_model: body,
                })
            }

            "send_message" => {
                let root = self.team_root(&sub, &ctx.session_id).await;
                let agent = a["agent"].as_str().unwrap_or("").trim();
                let message = a["message"].as_str().unwrap_or("");
                if agent.is_empty() {
                    return Err(HarnessError::Tool("`agent` must not be empty".into()));
                }
                if message.trim().is_empty() {
                    return Err(HarnessError::Tool("`message` must not be empty".into()));
                }
                let (to, mid, mode) = sub
                    .message_agent(&root, &ctx.session_id, agent, message)
                    .await
                    .map_err(|e| HarnessError::Tool(e.to_string()))?;
                let body = format!(
                    "message delivered to agent {to} (messageId: {mid}, mode: {mode})"
                );
                Ok(ToolOutcome {
                    ok: true,
                    title: format!("Messaged {to}"),
                    display: DisplayKind::Plain(format!("→ {to}: {}", truncate(message, 120))),
                    for_model: body,
                })
            }

            "wait_agent" => {
                let ms = match a.get("timeout_ms") {
                    Some(v) if !v.is_null() => v.as_u64().ok_or_else(|| {
                        HarnessError::Tool("`timeout_ms` must be an integer".into())
                    })?,
                    _ => 30_000,
                };
                if !(10_000..=3_600_000).contains(&ms) {
                    return Err(HarnessError::Tool(
                        "`timeout_ms` must be between 10000 and 3600000".into(),
                    ));
                }
                let timed_out = sub.wait_inbox(&ctx.session_id, ms).await;
                let body = json!({"timedOut": timed_out}).to_string();
                Ok(ToolOutcome {
                    ok: true,
                    title: if timed_out { "Inbox wait timed out" } else { "Inbox input received" }.into(),
                    display: DisplayKind::Plain(
                        if timed_out { "等待收件箱超时" } else { "收件箱有新输入" }.into(),
                    ),
                    for_model: body,
                })
            }

            "interrupt_agent" => {
                let target = a["agent"]
                    .as_str()
                    .or_else(|| a["id"].as_str())
                    .unwrap_or("")
                    .trim();
                if target.is_empty() {
                    return Err(HarnessError::Tool("`agent` must not be empty".into()));
                }
                let root = self.team_root(&sub, &ctx.session_id).await;
                let child = sub.resolve_child(&root, target).await.ok_or_else(|| {
                    HarnessError::Tool(format!(
                        "no agent `{target}` in this team; use list_agents to see the members"
                    ))
                })?;
                if child.session_id == ctx.session_id {
                    return Err(HarnessError::Tool("an agent cannot interrupt itself".into()));
                }
                if !sub.is_ancestor_session(&ctx.session_id, &child).await {
                    return Err(HarnessError::Tool(
                        "only an ancestor can interrupt a descendant agent".into(),
                    ));
                }
                let _ = sub.interrupt(&root, &child.id).await;
                let body = format!("interrupt requested for agent {target}");
                Ok(ToolOutcome {
                    ok: true,
                    title: format!("Interrupted {target}"),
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
                let id = a["id"].as_str().or_else(|| a["agent"].as_str()).unwrap_or("");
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

    // ---------------------------------------------------------------- team board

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

    async fn team_tool(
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

    // ---------------------------------------------------------------- 全局智能体团队结构（团队大纲）

    fn outline_teams_view(
        teams: &[crate::team_outline::TeamBranch],
        library: &[crate::agents::AgentDef],
    ) -> Vec<Value> {
        teams
            .iter()
            .map(|t| {
                let agents: Vec<Value> = t
                    .agents
                    .iter()
                    .map(|n| {
                        let def = library
                            .iter()
                            .find(|d| d.scope == n.scope && d.id == n.agent_id);
                        match def {
                            Some(d) => json!({
                                "id": n.id,
                                "agentId": n.agent_id,
                                "scope": n.scope,
                                "name": d.name,
                                "description": d.description,
                                "model": d.model,
                                "enabled": d.enabled,
                                "inLibrary": true,
                            }),
                            None => json!({
                                "id": n.id,
                                "agentId": n.agent_id,
                                "scope": n.scope,
                                "inLibrary": false,
                            }),
                        }
                    })
                    .collect();
                json!({
                    "id": t.id,
                    "name": t.name,
                    "note": t.note,
                    "collapsed": t.collapsed,
                    "teams": Self::outline_teams_view(&t.teams, library),
                    "agents": agents,
                })
            })
            .collect()
    }

    async fn team_outline_tool(
        &self,
        name: &str,
        a: &Value,
        ctx: &ToolCtx,
    ) -> Result<ToolOutcome, HarnessError> {
        let home = crate::config::Config::home_dir();
        match name {
            "team_outline_get" => {
                let doc = {
                    let _g = crate::team_outline::write_lock().await;
                    crate::team_outline::load(&home)
                        .map_err(|e| HarnessError::Tool(format!("load team outline: {e}")))?
                };
                let listing = crate::agents::list(&self.workspace, None);
                let (team_count, agent_count) = crate::team_outline::stats(&doc.teams);
                let teams = Self::outline_teams_view(&doc.teams, &listing.agents);
                let library: Vec<Value> = listing
                    .agents
                    .iter()
                    .map(|d| {
                        json!({
                            "id": d.id,
                            "name": d.name,
                            "scope": d.scope,
                            "description": d.description,
                            "enabled": d.enabled,
                            "color": d.color,
                            "model": d.model,
                        })
                    })
                    .collect();
                let body = json!({
                    "ok": true,
                    "revision": doc.revision,
                    "updatedAt": doc.updated_at,
                    "stats": {"teams": team_count, "agentNodes": agent_count},
                    "teams": teams,
                    "agentLibrary": library,
                    "agentLibraryProblems": listing.problems.len(),
                });
                Ok(ToolOutcome {
                    ok: true,
                    title: format!(
                        "读取智能体团队结构（{team_count} 支队伍 · {agent_count} 个成员节点）"
                    ),
                    display: DisplayKind::Plain(format!(
                        "{team_count} 支队伍 · {agent_count} 个成员节点 · rev {}",
                        doc.revision
                    )),
                    for_model: serde_json::to_string(&body).unwrap_or_default(),
                })
            }

            "team_outline_apply" => {
                let ops_arr = a
                    .get("ops")
                    .and_then(|v| v.as_array())
                    .ok_or_else(|| HarnessError::Tool("`ops` must be a non-empty array".into()))?;
                if ops_arr.is_empty() {
                    return Err(HarnessError::Tool(
                        "`ops` must contain at least one operation".into(),
                    ));
                }
                if ops_arr.len() > 200 {
                    return Err(HarnessError::Tool(
                        "too many operations in one batch (max 200)".into(),
                    ));
                }
                let mut ops = Vec::with_capacity(ops_arr.len());
                for (i, v) in ops_arr.iter().enumerate() {
                    let op: crate::team_outline::TeamOutlineOp = serde_json::from_value(v.clone())
                        .map_err(|e| HarnessError::Tool(format!("invalid ops[{i}]: {e}")))?;
                    if op.op.trim().is_empty() {
                        return Err(HarnessError::Tool(format!("ops[{i}].op is required")));
                    }
                    ops.push(op);
                }
                let expected = a.get("expected_revision").and_then(|v| v.as_u64());
                let label = a.get("label").and_then(|v| v.as_str()).unwrap_or("AI 调整团队结构");
                ctx.authorize("team_outline_apply", "team-outline", Risk::Write)
                    .await?;
                let _g = crate::team_outline::write_lock().await;
                let mut doc = crate::team_outline::load(&home)
                    .map_err(|e| HarnessError::Tool(format!("load team outline: {e}")))?;
                if let Some(exp) = expected {
                    if exp != doc.revision {
                        return Err(HarnessError::Tool(format!(
                            "stale revision: expected {exp}, current {} — call team_outline_get to read the latest structure and retry",
                            doc.revision
                        )));
                    }
                }
                let results = crate::team_outline::apply_ops(&mut doc, &ops, &self.workspace)
                    .map_err(HarnessError::Tool)?;
                doc.version = crate::team_outline::CURRENT_VERSION;
                doc.revision = doc.revision.saturating_add(1);
                doc.updated_at = crate::event::now_ms();
                crate::team_outline::save(&home, &doc)
                    .map_err(|e| HarnessError::Tool(format!("save team outline: {e}")))?;
                let (team_count, agent_count) = crate::team_outline::stats(&doc.teams);
                let body = json!({
                    "ok": true,
                    "revision": doc.revision,
                    "updatedAt": doc.updated_at,
                    "applied": ops.len(),
                    "label": label,
                    "results": results,
                    "stats": {"teams": team_count, "agentNodes": agent_count},
                });
                Ok(ToolOutcome {
                    ok: true,
                    title: format!("更新智能体团队结构（{} 条改动）", ops.len()),
                    display: DisplayKind::Plain(format!(
                        "已应用 {} 条改动（{team_count} 支队伍 · {agent_count} 个成员节点，rev {}）",
                        ops.len(),
                        doc.revision
                    )),
                    for_model: serde_json::to_string(&body).unwrap_or_default(),
                })
            }

            other => Err(HarnessError::Tool(format!("unknown team outline tool: {other}"))),
        }
    }

    // ---------------------------------------------------------------- 思维导图

    /// 导图所在的根会话：子代理归属到其根，无 subagents 挂载时以本会话为根。
    async fn mm_root(&self, ctx: &ToolCtx) -> String {
        match &ctx.subagents {
            Some(sub) => self.team_root(sub, &ctx.session_id).await,
            None => ctx.session_id.clone(),
        }
    }

    /// AI 操作来源：kind=ai，byName 取目录里的成员名（兜底 lead）。
    async fn mm_author(&self, ctx: &ToolCtx) -> crate::mindmap::OpAuthor {
        let name = match &ctx.subagents {
            Some(sub) => sub
                .catalog
                .find_by_session(&ctx.session_id)
                .await
                .map(|c| c.name)
                .unwrap_or_else(|| "lead".to_string()),
            None => "lead".to_string(),
        };
        crate::mindmap::OpAuthor::ai(name)
    }

    /// 发布 `team.mindmap` SSE（前端实时同步依赖该事件）。
    fn mm_publish(
        &self,
        hub: &EventHub,
        root: &str,
        map_id: &str,
        revision: u64,
        action: &str,
        by_name: &str,
        label: &str,
        node_id: Option<&str>,
    ) {
        hub.publish(
            root,
            "team.mindmap",
            json!({
                "mapId": map_id,
                "revision": revision,
                "action": action,
                "by": "ai",
                "byName": by_name,
                "label": label,
                "nodeId": node_id,
            }),
        );
    }

    async fn mindmap_tool(
        &self,
        name: &str,
        a: &Value,
        ctx: &ToolCtx,
    ) -> Result<ToolOutcome, HarnessError> {
        match name {
            "mindmap_list" => {
                let root = self.mm_root(ctx).await;
                let doc = ctx
                    .store
                    .get_mindmaps(&root)
                    .await
                    .unwrap_or_else(|| crate::mindmap::ensure_state(None));
                let summaries = crate::mindmap::list_summaries(&doc);
                let n = summaries.len();
                let body = json!({
                    "ok": true,
                    "activeMapId": doc.active_map_id,
                    "maps": summaries,
                });
                Ok(ToolOutcome {
                    ok: true,
                    title: format!("读取思维导图（共 {n} 张）"),
                    display: DisplayKind::Plain(format!("{n} 张思维导图")),
                    for_model: serde_json::to_string(&body).unwrap_or_default(),
                })
            }

            "mindmap_get" => {
                let root = self.mm_root(ctx).await;
                let doc = ctx
                    .store
                    .get_mindmaps(&root)
                    .await
                    .unwrap_or_else(|| crate::mindmap::ensure_state(None));
                let map = mm_resolve(&doc, a.get("map_id").and_then(|v| v.as_str()))?;
                let format = a.get("format").and_then(|v| v.as_str()).unwrap_or("tree");
                if format == "full" {
                    let body = json!({ "ok": true, "map": map });
                    return Ok(ToolOutcome {
                        ok: true,
                        title: format!("读取导图「{}」", map.title),
                        display: DisplayKind::Plain(format!("{}（{} 节点）", map.title, map.nodes.len())),
                        for_model: serde_json::to_string(&body).unwrap_or_default(),
                    });
                }
                // tree：递归大纲（足够模型直接继续编辑），省略 position 等引擎字段。
                let root_node = map
                    .nodes
                    .iter()
                    .find(|n| n.id == map.root_id)
                    .cloned();
                let mut root_v = match root_node {
                    Some(n) => mm_node_brief(&n),
                    None => json!({ "id": map.root_id, "text": map.title }),
                };
                let children = mm_tree_value(map, map.root_id.as_str());
                if !children.is_empty() {
                    root_v["children"] = json!(children);
                }
                let edges: Vec<Value> = map
                    .edges
                    .iter()
                    .map(|e| {
                        json!({
                            "id": e.id,
                            "source": e.source,
                            "target": e.target,
                            "label": e.label,
                            "kind": e.kind,
                            "style": e.style,
                            "color": e.color,
                            "arrowStart": e.arrow_start,
                            "arrowEnd": e.arrow_end,
                        })
                    })
                    .collect();
                let body = json!({
                    "ok": true,
                    "mapId": map.id,
                    "revision": map.revision,
                    "title": map.title,
                    "layout": map.layout,
                    "theme": map.theme,
                    "settings": map.settings,
                    "rootId": map.root_id,
                    "root": root_v,
                    "edges": edges,
                });
                Ok(ToolOutcome {
                    ok: true,
                    title: format!("读取导图「{}」", map.title),
                    display: DisplayKind::Plain(format!("{}（{} 节点）", map.title, map.nodes.len())),
                    for_model: serde_json::to_string(&body).unwrap_or_default(),
                })
            }

            "mindmap_create" => {
                let root = self.mm_root(ctx).await;
                let lock = ctx.store.mindmap_lock(&root).await;
                let _g = lock.lock().await;
                let mut doc = ctx
                    .store
                    .get_mindmaps(&root)
                    .await
                    .unwrap_or_else(|| crate::mindmap::ensure_state(None));
                ctx.authorize("mindmap_create", &root, Risk::Write).await?;
                let author = self.mm_author(ctx).await;
                let title = a
                    .get("title")
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
                    .unwrap_or_else(|| "AI 生成导图".to_string());
                let template = a.get("template").and_then(|v| v.as_str()).unwrap_or("blank");
                let map = crate::mindmap::create_map(&mut doc, title.trim(), template, &author)?;

                let tree: Option<crate::mindmap::TreeNodeInput> = a
                    .get("tree")
                    .filter(|v| !v.is_null())
                    .map(|v| {
                        serde_json::from_value(v.clone())
                            .map_err(|e| HarnessError::Tool(format!("invalid tree: {e}")))
                    })
                    .transpose()?;

                let mut final_map = map;
                let mut applied_tree = false;
                if let Some(tree) = tree {
                    let op = crate::mindmap::MindMapOp::SetTree {
                        keep_root: Some(true),
                        tree,
                    };
                    let res = crate::mindmap::apply_ops(
                        &mut doc,
                        &final_map.id,
                        final_map.revision,
                        &author,
                        "生成导图结构",
                        &[op],
                    )?;
                    final_map = res.map;
                    applied_tree = true;
                }
                ctx.store.set_mindmaps(&root, Some(doc)).await?;
                let by_name = author.name.clone();
                self.mm_publish(
                    &ctx.hub,
                    &root,
                    &final_map.id,
                    final_map.revision,
                    if applied_tree { "ops" } else { "create" },
                    &by_name,
                    &format!("新建导图「{}」", final_map.title),
                    None,
                );
                let body = json!({
                    "ok": true,
                    "mapId": final_map.id,
                    "revision": final_map.revision,
                    "rootId": final_map.root_id,
                    "title": final_map.title,
                    "nodeCount": final_map.nodes.len(),
                });
                Ok(ToolOutcome {
                    ok: true,
                    title: format!("新建导图「{}」", final_map.title),
                    display: DisplayKind::Plain(format!(
                        "已创建导图「{}」（{} 节点）",
                        final_map.title,
                        final_map.nodes.len()
                    )),
                    for_model: serde_json::to_string(&body).unwrap_or_default(),
                })
            }

            "mindmap_apply" => {
                let root = self.mm_root(ctx).await;
                let lock = ctx.store.mindmap_lock(&root).await;
                let _g = lock.lock().await;
                let mut doc = ctx
                    .store
                    .get_mindmaps(&root)
                    .await
                    .unwrap_or_else(|| crate::mindmap::ensure_state(None));
                let current = mm_resolve(&doc, a.get("map_id").and_then(|v| v.as_str()))?.clone();
                ctx.authorize("mindmap_apply", &root, Risk::Write).await?;
                let author = self.mm_author(ctx).await;
                let expected = a
                    .get("expected_revision")
                    .and_then(|v| v.as_u64())
                    .ok_or_else(|| HarnessError::Tool("`expected_revision` is required".into()))?;
                let ops = mm_parse_ops(a)?;
                let label = a.get("label").and_then(|v| v.as_str()).unwrap_or("AI 编辑");
                let res = crate::mindmap::apply_ops(
                    &mut doc,
                    &current.id,
                    expected,
                    &author,
                    label,
                    &ops,
                )?;
                ctx.store.set_mindmaps(&root, Some(doc)).await?;
                let by_name = author.name.clone();
                let node_id = res.created.first().map(|c| c.id.as_str());
                self.mm_publish(
                    &ctx.hub,
                    &root,
                    &res.map.id,
                    res.map.revision,
                    "ops",
                    &by_name,
                    label,
                    node_id,
                );
                let body = json!({
                    "ok": true,
                    "mapId": res.map.id,
                    "revision": res.map.revision,
                    "applied": res.applied,
                    "created": res.created,
                });
                Ok(ToolOutcome {
                    ok: true,
                    title: format!("编辑导图「{}」", res.map.title),
                    display: DisplayKind::Plain(format!(
                        "应用 {} 条改动（版本 {}）",
                        res.applied, res.map.revision
                    )),
                    for_model: serde_json::to_string(&body).unwrap_or_default(),
                })
            }

            "mindmap_add_node" => {
                let root = self.mm_root(ctx).await;
                let lock = ctx.store.mindmap_lock(&root).await;
                let _g = lock.lock().await;
                let mut doc = ctx
                    .store
                    .get_mindmaps(&root)
                    .await
                    .unwrap_or_else(|| crate::mindmap::ensure_state(None));
                let current = mm_resolve(&doc, a.get("map_id").and_then(|v| v.as_str()))?.clone();
                ctx.authorize("mindmap_add_node", &root, Risk::Write).await?;
                let author = self.mm_author(ctx).await;
                let expected = mm_expected_revision(a, current.revision);
                let op = crate::mindmap::MindMapOp::AddNode {
                    id: None,
                    parent_id: mm_str(a, "parent_id"),
                    index: a.get("index").and_then(|v| v.as_u64()).map(|n| n as usize),
                    text: a.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    note: mm_str(a, "note"),
                    icon: mm_str(a, "icon"),
                    color: mm_str(a, "color"),
                    status: mm_str(a, "status"),
                    priority: mm_str(a, "priority"),
                    progress: a.get("progress").and_then(|v| v.as_u64()).map(|n| n.clamp(0, 100) as u8),
                    tags: mm_array(a, "tags"),
                    assignee: mm_str(a, "assignee"),
                    task_id: mm_str(a, "task_id"),
                    link: mm_str(a, "link"),
                    shape: mm_str(a, "shape"),
                    collapsed: a.get("collapsed").and_then(|v| v.as_bool()),
                };
                let label = a.get("label").and_then(|v| v.as_str()).unwrap_or("新增节点");
                let res = crate::mindmap::apply_ops(
                    &mut doc,
                    &current.id,
                    expected,
                    &author,
                    label,
                    &[op],
                )?;
                ctx.store.set_mindmaps(&root, Some(doc)).await?;
                let by_name = author.name.clone();
                let node_id = res.created.first().map(|c| c.id.as_str());
                self.mm_publish(&ctx.hub, &root, &res.map.id, res.map.revision, "ops", &by_name, label, node_id);
                let created = res.created.first().cloned();
                let body = json!({
                    "ok": true,
                    "mapId": res.map.id,
                    "revision": res.map.revision,
                    "created": created,
                });
                Ok(ToolOutcome {
                    ok: true,
                    title: format!("新增节点（版本 {}）", res.map.revision),
                    display: DisplayKind::Plain(format!("新增 1 个节点（版本 {}）", res.map.revision)),
                    for_model: serde_json::to_string(&body).unwrap_or_default(),
                })
            }

            "mindmap_update_node" => {
                let root = self.mm_root(ctx).await;
                let lock = ctx.store.mindmap_lock(&root).await;
                let _g = lock.lock().await;
                let mut doc = ctx
                    .store
                    .get_mindmaps(&root)
                    .await
                    .unwrap_or_else(|| crate::mindmap::ensure_state(None));
                let current = mm_resolve(&doc, a.get("map_id").and_then(|v| v.as_str()))?.clone();
                ctx.authorize("mindmap_update_node", &root, Risk::Write).await?;
                let author = self.mm_author(ctx).await;
                let expected = mm_expected_revision(a, current.revision);
                let op = crate::mindmap::MindMapOp::UpdateNode {
                    node_id: a.get("node_id").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    text: mm_str(a, "text"),
                    note: mm_str(a, "note"),
                    icon: mm_str(a, "icon"),
                    color: mm_str(a, "color"),
                    text_color: mm_str(a, "text_color"),
                    shape: mm_str(a, "shape"),
                    status: mm_str(a, "status"),
                    priority: mm_str(a, "priority"),
                    progress: a.get("progress").and_then(|v| v.as_u64()).map(|n| n.clamp(0, 100) as u8),
                    collapsed: a.get("collapsed").and_then(|v| v.as_bool()),
                    tags: mm_array(a, "tags"),
                    assignee: mm_str(a, "assignee"),
                    task_id: mm_str(a, "task_id"),
                    link: mm_str(a, "link"),
                    clear_fields: mm_array(a, "clear_fields"),
                };
                let label = a.get("label").and_then(|v| v.as_str()).unwrap_or("更新节点");
                let res = crate::mindmap::apply_ops(
                    &mut doc,
                    &current.id,
                    expected,
                    &author,
                    label,
                    &[op],
                )?;
                ctx.store.set_mindmaps(&root, Some(doc)).await?;
                let by_name = author.name.clone();
                self.mm_publish(&ctx.hub, &root, &res.map.id, res.map.revision, "ops", &by_name, label, None);
                let body = json!({
                    "ok": true,
                    "mapId": res.map.id,
                    "revision": res.map.revision,
                    "nodeId": a.get("node_id").and_then(|v| v.as_str()),
                });
                Ok(ToolOutcome {
                    ok: true,
                    title: format!("更新节点（版本 {}）", res.map.revision),
                    display: DisplayKind::Plain(format!("更新 1 个节点（版本 {}）", res.map.revision)),
                    for_model: serde_json::to_string(&body).unwrap_or_default(),
                })
            }

            "mindmap_delete_node" => {
                let root = self.mm_root(ctx).await;
                let lock = ctx.store.mindmap_lock(&root).await;
                let _g = lock.lock().await;
                let mut doc = ctx
                    .store
                    .get_mindmaps(&root)
                    .await
                    .unwrap_or_else(|| crate::mindmap::ensure_state(None));
                let current = mm_resolve(&doc, a.get("map_id").and_then(|v| v.as_str()))?.clone();
                ctx.authorize("mindmap_delete_node", &root, Risk::Write).await?;
                let author = self.mm_author(ctx).await;
                let expected = mm_expected_revision(a, current.revision);
                let op = crate::mindmap::MindMapOp::DeleteNode {
                    node_id: a.get("node_id").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    cascade: a.get("cascade").and_then(|v| v.as_bool()),
                };
                let label = a.get("label").and_then(|v| v.as_str()).unwrap_or("删除节点");
                let res = crate::mindmap::apply_ops(
                    &mut doc,
                    &current.id,
                    expected,
                    &author,
                    label,
                    &[op],
                )?;
                ctx.store.set_mindmaps(&root, Some(doc)).await?;
                let by_name = author.name.clone();
                self.mm_publish(&ctx.hub, &root, &res.map.id, res.map.revision, "ops", &by_name, label, None);
                let body = json!({
                    "ok": true,
                    "mapId": res.map.id,
                    "revision": res.map.revision,
                    "nodeCount": res.map.nodes.len(),
                });
                Ok(ToolOutcome {
                    ok: true,
                    title: format!("删除节点（版本 {}）", res.map.revision),
                    display: DisplayKind::Plain(format!("删除完成（版本 {}）", res.map.revision)),
                    for_model: serde_json::to_string(&body).unwrap_or_default(),
                })
            }

            "mindmap_move_node" => {
                let root = self.mm_root(ctx).await;
                let lock = ctx.store.mindmap_lock(&root).await;
                let _g = lock.lock().await;
                let mut doc = ctx
                    .store
                    .get_mindmaps(&root)
                    .await
                    .unwrap_or_else(|| crate::mindmap::ensure_state(None));
                let current = mm_resolve(&doc, a.get("map_id").and_then(|v| v.as_str()))?.clone();
                ctx.authorize("mindmap_move_node", &root, Risk::Write).await?;
                let author = self.mm_author(ctx).await;
                let expected = mm_expected_revision(a, current.revision);
                let op = crate::mindmap::MindMapOp::MoveNode {
                    node_id: a.get("node_id").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    new_parent_id: a.get("new_parent_id").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    index: a.get("index").and_then(|v| v.as_u64()).map(|n| n as usize),
                };
                let label = a.get("label").and_then(|v| v.as_str()).unwrap_or("移动节点");
                let res = crate::mindmap::apply_ops(
                    &mut doc,
                    &current.id,
                    expected,
                    &author,
                    label,
                    &[op],
                )?;
                ctx.store.set_mindmaps(&root, Some(doc)).await?;
                let by_name = author.name.clone();
                self.mm_publish(&ctx.hub, &root, &res.map.id, res.map.revision, "ops", &by_name, label, None);
                let body = json!({
                    "ok": true,
                    "mapId": res.map.id,
                    "revision": res.map.revision,
                });
                Ok(ToolOutcome {
                    ok: true,
                    title: format!("移动节点（版本 {}）", res.map.revision),
                    display: DisplayKind::Plain(format!("移动完成（版本 {}）", res.map.revision)),
                    for_model: serde_json::to_string(&body).unwrap_or_default(),
                })
            }

            "mindmap_set_tree" => {
                let root = self.mm_root(ctx).await;
                let lock = ctx.store.mindmap_lock(&root).await;
                let _g = lock.lock().await;
                let mut doc = ctx
                    .store
                    .get_mindmaps(&root)
                    .await
                    .unwrap_or_else(|| crate::mindmap::ensure_state(None));
                let current = mm_resolve(&doc, a.get("map_id").and_then(|v| v.as_str()))?.clone();
                ctx.authorize("mindmap_set_tree", &root, Risk::Write).await?;
                let author = self.mm_author(ctx).await;
                let expected = mm_expected_revision(a, current.revision);
                let tree: crate::mindmap::TreeNodeInput = a
                    .get("tree")
                    .filter(|v| !v.is_null())
                    .map(|v| serde_json::from_value(v.clone()).map_err(|e| HarnessError::Tool(format!("invalid tree: {e}"))))
                    .transpose()?
                    .ok_or_else(|| HarnessError::Tool("`tree` is required".into()))?;
                let keep_root = a.get("keep_root").and_then(|v| v.as_bool()).unwrap_or(true);
                let op = crate::mindmap::MindMapOp::SetTree {
                    keep_root: Some(keep_root),
                    tree,
                };
                let label = a.get("label").and_then(|v| v.as_str()).unwrap_or("重建导图结构");
                let res = crate::mindmap::apply_ops(
                    &mut doc,
                    &current.id,
                    expected,
                    &author,
                    label,
                    &[op],
                )?;
                ctx.store.set_mindmaps(&root, Some(doc)).await?;
                let by_name = author.name.clone();
                self.mm_publish(&ctx.hub, &root, &res.map.id, res.map.revision, "ops", &by_name, label, None);
                let body = json!({
                    "ok": true,
                    "mapId": res.map.id,
                    "revision": res.map.revision,
                    "nodeCount": res.map.nodes.len(),
                });
                Ok(ToolOutcome {
                    ok: true,
                    title: format!("重建导图（版本 {}）", res.map.revision),
                    display: DisplayKind::Plain(format!(
                        "结构已重建（{} 节点，版本 {}）",
                        res.map.nodes.len(), res.map.revision
                    )),
                    for_model: serde_json::to_string(&body).unwrap_or_default(),
                })
            }

            "mindmap_link_nodes" => {
                let root = self.mm_root(ctx).await;
                let lock = ctx.store.mindmap_lock(&root).await;
                let _g = lock.lock().await;
                let mut doc = ctx
                    .store
                    .get_mindmaps(&root)
                    .await
                    .unwrap_or_else(|| crate::mindmap::ensure_state(None));
                let current = mm_resolve(&doc, a.get("map_id").and_then(|v| v.as_str()))?.clone();
                ctx.authorize("mindmap_link_nodes", &root, Risk::Write).await?;
                let author = self.mm_author(ctx).await;
                let expected = mm_expected_revision(a, current.revision);
                let source = a.get("source").and_then(|v| v.as_str()).unwrap_or("");
                let target = a.get("target").and_then(|v| v.as_str()).unwrap_or("");
                if source.is_empty() || target.is_empty() {
                    return Err(HarnessError::Tool("`source` and `target` are required".into()));
                }
                let op = crate::mindmap::MindMapOp::AddEdge {
                    id: None,
                    source: source.to_string(),
                    target: target.to_string(),
                    label: mm_str(a, "label"),
                    kind: mm_str(a, "kind"),
                    style: mm_str(a, "style"),
                    color: mm_str(a, "color"),
                    arrow_start: a.get("arrow_start").and_then(|v| v.as_bool()),
                    arrow_end: a.get("arrow_end").and_then(|v| v.as_bool()),
                };
                let label = a.get("label").and_then(|v| v.as_str()).unwrap_or("添加关系线");
                let res = crate::mindmap::apply_ops(
                    &mut doc,
                    &current.id,
                    expected,
                    &author,
                    label,
                    &[op],
                )?;
                ctx.store.set_mindmaps(&root, Some(doc)).await?;
                let by_name = author.name.clone();
                self.mm_publish(&ctx.hub, &root, &res.map.id, res.map.revision, "ops", &by_name, label, None);
                let body = json!({
                    "ok": true,
                    "mapId": res.map.id,
                    "revision": res.map.revision,
                    "edgeCount": res.map.edges.len(),
                });
                Ok(ToolOutcome {
                    ok: true,
                    title: format!("添加关系线（版本 {}）", res.map.revision),
                    display: DisplayKind::Plain(format!("已添加关系线（版本 {}）", res.map.revision)),
                    for_model: serde_json::to_string(&body).unwrap_or_default(),
                })
            }

            other => Err(HarnessError::Tool(format!("unknown mindmap tool: {other}"))),
        }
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

/// 字符串参数：空串视为缺省。
fn mm_str(a: &Value, key: &str) -> Option<String> {
    a.get(key)
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(String::from)
}

/// 字符串数组：空数组视为缺省。
fn mm_array(a: &Value, key: &str) -> Option<Vec<String>> {
    let v = string_array(a, key);
    if v.is_empty() { None } else { Some(v) }
}

/// 便捷工具的 CAS 版本号：显式 expected_revision 优先，缺省取当前版本。
fn mm_expected_revision(a: &Value, current: u64) -> u64 {
    a.get("expected_revision").and_then(|v| v.as_u64()).unwrap_or(current)
}

/// 解析 `mindmap_apply` 的 ops 数组；逐条反序列化，错误转 Tool 错误。
fn mm_parse_ops(a: &Value) -> Result<Vec<crate::mindmap::MindMapOp>, HarnessError> {
    let arr = a
        .get("ops")
        .and_then(|v| v.as_array())
        .ok_or_else(|| HarnessError::Tool("`ops` must be an array".into()))?;
    let mut ops = Vec::with_capacity(arr.len());
    for v in arr {
        let op: crate::mindmap::MindMapOp = serde_json::from_value(v.clone())
            .map_err(|e| HarnessError::Tool(format!("invalid op: {e}")))?;
        ops.push(op);
    }
    Ok(ops)
}

/// 解析目标导图：显式 map_id 优先，缺省取当前选中导图；都没有则报错。
fn mm_resolve<'a>(
    doc: &'a crate::mindmap::MindMapState,
    map_id: Option<&str>,
) -> Result<&'a crate::mindmap::MindMap, HarnessError> {
    if let Some(id) = map_id.filter(|s| !s.is_empty()) {
        crate::mindmap::find_map(doc, id).ok_or_else(|| {
            HarnessError::NotFound(format!("mind map `{id}` not found"))
        })
    } else {
        crate::mindmap::active_map(doc).ok_or_else(|| {
            HarnessError::Other(
                "no mind map yet: call mindmap_create first, or create one from the team page"
                    .into(),
            )
        })
    }
}

/// 节点精简描述（tree 大纲用，省略 position/order/时间戳等引擎字段）。
fn mm_node_brief(node: &crate::mindmap::MindMapNode) -> Value {
    json!({
        "id": node.id,
        "parentId": node.parent_id,
        "text": node.text,
        "note": node.note,
        "icon": node.icon,
        "color": node.color,
        "shape": node.shape,
        "status": node.status,
        "priority": node.priority,
        "progress": node.progress,
        "collapsed": node.collapsed,
        "tags": node.tags,
        "assignee": node.assignee,
        "taskId": node.task_id,
        "link": node.link,
    })
}

/// 递归把父子关系展开成带 children 的大纲树。
fn mm_tree_value(
    map: &crate::mindmap::MindMap,
    parent_id: &str,
) -> Vec<Value> {
    let mut kids: Vec<&crate::mindmap::MindMapNode> = map
        .nodes
        .iter()
        .filter(|n| n.parent_id.as_deref() == Some(parent_id))
        .collect();
    kids.sort_by_key(|n| n.order);
    kids
        .into_iter()
        .map(|n| {
            let mut v = mm_node_brief(n);
            let children = mm_tree_value(map, n.id.as_str());
            if !children.is_empty() {
                v["children"] = json!(children);
            }
            v
        })
        .collect()
}

fn truncate(s: &str, n: usize) -> String {
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i >= n {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

#[allow(unused_imports)]
use Config as _Config;

/// Agent-facing native MCP server management: list / add / update / delete /
/// connect. Persists to config, updates the shared McpManager, and refreshes
/// the exposed `mcp_*` tool cache so newly connected tools are callable in the
/// NEXT model step of the same turn.
pub async fn mcp_admin(
    name: &str,
    args: &Value,
    ctx: &ToolCtx,
) -> Result<ToolOutcome, HarnessError> {
    use crate::mcp::{exposed_prefix, normalize_mcp_servers, McpServerConfig};
    let mcp = ctx
        .mcp
        .as_ref()
        .ok_or_else(|| HarnessError::Tool("MCP 未挂载".into()))?;
    let config = ctx
        .config
        .as_ref()
        .ok_or_else(|| HarnessError::Tool("实时配置不可用，无法管理 MCP".into()))?;

    let pairs_from = |v: Option<&Value>| -> Result<Vec<(String, String)>, HarnessError> {
        match v {
            None | Some(Value::Null) => Ok(Vec::new()),
            Some(Value::Array(arr)) => {
                let mut out = Vec::new();
                for item in arr {
                    match item {
                        Value::Array(a) if a.len() >= 2 => {
                            let k = a[0].as_str().unwrap_or("").trim();
                            let val = a[1].as_str().unwrap_or("");
                            if !k.is_empty() {
                                out.push((k.to_string(), val.to_string()));
                            }
                        }
                        Value::Object(o) => {
                            let k = ["key", "name"]
                                .iter()
                                .filter_map(|x| o.get(*x).and_then(|v| v.as_str()))
                                .map(str::trim)
                                .find(|x| !x.is_empty())
                                .unwrap_or("");
                            if !k.is_empty() {
                                let val = o
                                    .get("value")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                                    .to_string();
                                out.push((k.to_string(), val));
                            }
                        }
                        _ => {}
                    }
                }
                Ok(out)
            }
            Some(Value::Object(map)) => Ok(map
                .iter()
                .filter(|(k, _)| !k.trim().is_empty())
                .map(|(k, v)| {
                    (
                        k.trim().to_string(),
                        match v {
                            Value::String(s) => s.clone(),
                            Value::Null => String::new(),
                            other => other.to_string(),
                        },
                    )
                })
                .collect()),
            Some(_) => Err(HarnessError::Tool(
                "env/headers 必须是对象（KEY: VALUE）或 [[key, value], ...] 数组".into(),
            )),
        }
    };
    let args_from = |v: Option<&Value>| -> Result<Vec<String>, HarnessError> {
        match v {
            None | Some(Value::Null) => Ok(Vec::new()),
            Some(Value::Array(arr)) => Ok(arr
                .iter()
                .map(|x| {
                    x.as_str()
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| x.to_string())
                })
                .collect()),
            Some(_) => Err(HarnessError::Tool("`args` 必须是字符串数组".into())),
        }
    };
    let preview = |c: &McpServerConfig| -> String {
        let mut s = format!(
            "id: {}\nname: {}\ntype: {}\nenabled: {}\ntimeout_ms: {}\n",
            c.id, c.name, c.r#type, c.enabled, c.timeout_ms
        );
        if c.r#type == "http" {
            s.push_str(&format!("url: {}\n", c.url));
            if !c.headers.is_empty() {
                s.push_str(&format!(
                    "headers: {}\n",
                    c.headers
                        .iter()
                        .map(|(k, _)| format!("{k}=••••"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        } else {
            s.push_str(&format!("command: {} {}\n", c.command, c.args.join(" ")));
            if !c.env.is_empty() {
                s.push_str(&format!(
                    "env: {}\n",
                    c.env
                        .iter()
                        .map(|(k, _)| format!("{k}=••••"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        }
        s
    };
    let describe = |s: &McpServerConfig,
                    st: Option<&crate::mcp::McpStatus>|
     -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "- {} (id: {}, {}, {}, timeout {}ms)\n",
            s.name,
            s.id,
            s.r#type,
            if s.enabled { "enabled" } else { "disabled" },
            s.timeout_ms
        ));
        if s.r#type == "http" {
            out.push_str(&format!("  url: {}\n", s.url));
            if !s.headers.is_empty() {
                out.push_str(&format!(
                    "  headers: {}\n",
                    s.headers
                        .iter()
                        .map(|(k, v)| format!("{k}={}", crate::config::mask_key(v)))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        } else {
            out.push_str(&format!("  command: {} {}\n", s.command, s.args.join(" ")));
            if !s.env.is_empty() {
                out.push_str(&format!(
                    "  env: {}\n",
                    s.env
                        .iter()
                        .map(|(k, v)| format!("{k}={}", crate::config::mask_key(v)))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        }
        match st {
            Some(x) if x.connected => {
                let prefix = exposed_prefix(&s.name);
                let exposed: Vec<String> =
                    x.tools.iter().map(|t| format!("{prefix}{t}")).collect();
                out.push_str(&format!(
                    "  status: connected · {} tool(s)\n",
                    exposed.len()
                ));
                if !exposed.is_empty() {
                    out.push_str(&format!("  exposed tools: {}\n", exposed.join(", ")));
                }
            }
            Some(x) if x.error == "(连接中…)" => out.push_str("  status: connecting…\n"),
            Some(x) if x.error.is_empty() => {
                out.push_str("  status: not connected (call mcp_connect to connect)\n")
            }
            Some(x) => out.push_str(&format!("  status: failed — {}\n", x.error)),
            None if !s.enabled => out.push_str("  status: disabled\n"),
            None => out.push_str("  status: not connected (call mcp_connect to connect)\n"),
        }
        out
    };

    match name {
        "mcp_list" => {
            ctx.gate_info("mcp_list").await?;
            let servers = { config.read().await.mcp_servers.clone() };
            let status = mcp.list_status().await;
            if servers.is_empty() {
                return Ok(ToolOutcome::text(
                    true,
                    "No MCP servers",
                    "还没有配置原生 MCP 服务器。用 `mcp_add` 添加（stdio：name+command+args/env；http：name+url/headers），添加后会自动连接，工具以 `mcp_<server>_<tool>` 暴露。",
                ));
            }
            let mut out = format!("已配置 {} 个 MCP 服务器：\n", servers.len());
            for s in &servers {
                let st = status.iter().find(|x| x.id == s.id);
                out.push_str(&describe(s, st));
            }
            Ok(ToolOutcome::text(
                true,
                format!("{} MCP servers", servers.len()),
                out,
            ))
        }
        "mcp_add" => {
            let explicit_id = args
                .get("id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .is_some();
            let mut new_cfg = McpServerConfig {
                id: args.get("id").and_then(|v| v.as_str()).unwrap_or("").trim().to_string(),
                name: args.get("name").and_then(|v| v.as_str()).unwrap_or("").trim().to_string(),
                r#type: args
                    .get("type")
                    .or_else(|| args.get("transport"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("stdio")
                    .to_string(),
                command: args.get("command").and_then(|v| v.as_str()).unwrap_or("").trim().to_string(),
                args: args_from(args.get("args"))?,
                env: pairs_from(args.get("env"))?,
                url: args.get("url").and_then(|v| v.as_str()).unwrap_or("").trim().to_string(),
                headers: pairs_from(args.get("headers"))?,
                enabled: args.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true),
                timeout_ms: args.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(0),
            };
            // 单条规范化会按 name 生成 slug id；若与已有 id 冲突则自动加后缀
            // （显式传了 id 且冲突时直接报错，避免覆盖已有服务器）。
            let existing = { config.read().await.mcp_servers.clone() };
            normalize_mcp_servers(std::slice::from_mut(&mut new_cfg))
                .map_err(|e| HarnessError::Tool(format!("MCP 配置无效：{e}")))?;
            if existing.iter().any(|x| x.id == new_cfg.id) {
                if explicit_id {
                    return Err(HarnessError::Tool(format!(
                        "MCP id `{}` 已存在；改用它请用 mcp_update，或换一个 id",
                        new_cfg.id
                    )));
                }
                let base = new_cfg.id.clone();
                let mut n = 2usize;
                while existing.iter().any(|x| x.id == format!("{base}-{n}")) {
                    n += 1;
                }
                new_cfg.id = format!("{base}-{n}");
            }
            let reason = format!("Add MCP server `{}` ({})", new_cfg.name, new_cfg.r#type);
            ctx.authorize_with_reason(
                "mcp_add",
                &format!("mcp:{}", new_cfg.id),
                Risk::Write,
                &reason,
                Some(&preview(&new_cfg)),
            )
            .await?;
            let all_servers = {
                let mut cfg = config.write().await;
                cfg.refresh_from_disk();
                if cfg.mcp_servers.iter().any(|x| x.id == new_cfg.id) {
                    return Err(HarnessError::Tool(format!(
                        "MCP id `{}` 已存在（配置刚被别处修改）；请重试或换一个 id",
                        new_cfg.id
                    )));
                }
                cfg.mcp_servers.push(new_cfg.clone());
                let mut all = cfg.mcp_servers.clone();
                normalize_mcp_servers(&mut all)
                    .map_err(|e| HarnessError::Tool(format!("MCP 配置无效：{e}")))?;
                cfg.mcp_servers = all.clone();
                cfg.save()
                    .map_err(|e| HarnessError::Other(format!("保存 MCP 配置失败：{e}")))?;
                all
            };
            mcp.set_servers(all_servers).await;
            let (connected, connect_err) = if new_cfg.enabled {
                match mcp.connect(&new_cfg.id).await {
                    Ok(()) => (true, String::new()),
                    Err(e) => (false, e.to_string()),
                }
            } else {
                (false, String::new())
            };
            let tool_count = crate::tools::refresh_mcp_cache(mcp).await;
            let status = mcp.list_status().await;
            let st = status.iter().find(|x| x.id == new_cfg.id);
            let mut msg = format!(
                "已保存 MCP 服务器 `{}` (id: {})。\n{}",
                new_cfg.name,
                new_cfg.id,
                describe(&new_cfg, st)
            );
            if !new_cfg.enabled {
                msg.push_str("\n该服务器当前为 disabled；用 mcp_update 设置 enabled:true 后 mcp_connect。");
            } else if connected {
                let prefix = exposed_prefix(&new_cfg.name);
                let names: Vec<String> = st
                    .map(|x| x.tools.iter().map(|t| format!("{prefix}{t}")).collect())
                    .unwrap_or_default();
                msg.push_str(&format!(
                    "\n已连接并刷新工具缓存（当前全局 {} 个 MCP 工具）。\n{}",
                    tool_count,
                    if names.is_empty() {
                        "该服务器未声明任何工具。".to_string()
                    } else {
                        format!("现在可以在下一步直接调用：{}", names.join(", "))
                    }
                ));
            } else {
                msg.push_str(&format!(
                    "\n服务器已保存但连接失败：{connect_err}\n请检查 command/args/env（或 url/headers），用 mcp_update 修正后再 mcp_connect。"
                ));
            }
            Ok(ToolOutcome::text(connected || !new_cfg.enabled, format!("MCP server {}", if connected { "added & connected" } else if new_cfg.enabled { "saved (connect failed)" } else { "saved (disabled)" }), msg))
        }
        "mcp_update" => {
            let id = args.get("id").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            if id.is_empty() {
                return Err(HarnessError::Tool("`id` is required — use mcp_list to see server ids".into()));
            }
            let existing = {
                let cfg = config.read().await;
                cfg.mcp_servers.iter().find(|x| x.id == id).cloned()
            }
            .ok_or_else(|| HarnessError::NotFound(format!("MCP 服务器 `{id}` 不存在——用 mcp_list 查看")))?;
            let mut updated = existing.clone();
            if let Some(v) = args.get("name").and_then(|v| v.as_str()) {
                updated.name = v.to_string();
            }
            if let Some(v) = args.get("type").or_else(|| args.get("transport")).and_then(|v| v.as_str()) {
                updated.r#type = v.to_string();
            }
            if let Some(v) = args.get("command").and_then(|v| v.as_str()) {
                updated.command = v.to_string();
            }
            if args.get("args").is_some_and(|v| !v.is_null()) {
                updated.args = args_from(args.get("args"))?;
            }
            if let Some(v) = args.get("env") {
                if v.is_null() {
                    updated.env.clear();
                } else if v.is_object() || v.is_array() {
                    let mut pairs = pairs_from(Some(v))?;
                    crate::config::restore_masked_pairs(&mut pairs, &existing.env);
                    updated.env = pairs;
                } else {
                    return Err(HarnessError::Tool("`env` 必须是对象或 [[key, value], ...]".into()));
                }
            }
            if let Some(v) = args.get("url").and_then(|v| v.as_str()) {
                updated.url = v.to_string();
            }
            if let Some(v) = args.get("headers") {
                if v.is_null() {
                    updated.headers.clear();
                } else if v.is_object() || v.is_array() {
                    let mut pairs = pairs_from(Some(v))?;
                    crate::config::restore_masked_pairs(&mut pairs, &existing.headers);
                    updated.headers = pairs;
                } else {
                    return Err(HarnessError::Tool("`headers` 必须是对象或 [[key, value], ...]".into()));
                }
            }
            if let Some(v) = args.get("enabled").and_then(|v| v.as_bool()) {
                updated.enabled = v;
            }
            if let Some(v) = args.get("timeout_ms").and_then(|v| v.as_u64()) {
                updated.timeout_ms = v;
            }
            normalize_mcp_servers(std::slice::from_mut(&mut updated))
                .map_err(|e| HarnessError::Tool(format!("MCP 配置无效：{e}")))?;
            let reason = format!("Update MCP server `{}` ({})", updated.name, updated.id);
            ctx.authorize_with_reason(
                "mcp_update",
                &format!("mcp:{}", updated.id),
                Risk::Write,
                &reason,
                Some(&preview(&updated)),
            )
            .await?;
            let all_servers = {
                let mut cfg = config.write().await;
                cfg.refresh_from_disk();
                let Some(slot) = cfg.mcp_servers.iter_mut().find(|x| x.id == id) else {
                    return Err(HarnessError::NotFound(format!("MCP 服务器 `{id}` 已不存在")));
                };
                *slot = updated.clone();
                if let Err(e) = normalize_mcp_servers(&mut cfg.mcp_servers) {
                    return Err(HarnessError::Tool(format!("MCP 配置无效：{e}")));
                }
                let all = cfg.mcp_servers.clone();
                cfg.save()
                    .map_err(|e| HarnessError::Other(format!("保存 MCP 配置失败：{e}")))?;
                all
            };
            mcp.set_servers(all_servers).await;
            let (connected, connect_err) = if updated.enabled {
                match mcp.connect(&updated.id).await {
                    Ok(()) => (true, String::new()),
                    Err(e) => (false, e.to_string()),
                }
            } else {
                (false, String::new())
            };
            let _ = crate::tools::refresh_mcp_cache(mcp).await;
            let status = mcp.list_status().await;
            let st = status.iter().find(|x| x.id == updated.id);
            let mut msg = format!(
                "已更新 MCP 服务器 `{}` (id: {})。\n{}",
                updated.name,
                updated.id,
                describe(&updated, st)
            );
            if updated.enabled && !connected {
                msg.push_str(&format!("\n连接失败：{connect_err}"));
            } else if !updated.enabled {
                msg.push_str("\n已禁用并断开连接。");
            } else {
                msg.push_str("\n已重新连接并刷新工具缓存。");
            }
            Ok(ToolOutcome::text(connected || !updated.enabled, format!("MCP server updated{}", if connected { " & reconnected" } else { "" }), msg))
        }
        "mcp_delete" => {
            let id = args.get("id").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            if id.is_empty() {
                return Err(HarnessError::Tool("`id` is required — use mcp_list to see server ids".into()));
            }
            let existing = {
                let cfg = config.read().await;
                cfg.mcp_servers.iter().find(|x| x.id == id).cloned()
            }
            .ok_or_else(|| HarnessError::NotFound(format!("MCP 服务器 `{id}` 不存在——用 mcp_list 查看")))?;
            ctx.authorize_with_reason(
                "mcp_delete",
                &format!("mcp:{}", id),
                Risk::Write,
                &format!("Delete MCP server `{}` ({})", existing.name, existing.id),
                Some(&format!("会断开并删除 MCP 服务器：{} ({})\n{}", existing.name, existing.id, preview(&existing))),
            )
            .await?;
            let remaining = {
                let mut cfg = config.write().await;
                cfg.refresh_from_disk();
                cfg.mcp_servers.retain(|x| x.id != id);
                let all = cfg.mcp_servers.clone();
                cfg.save()
                    .map_err(|e| HarnessError::Other(format!("保存 MCP 配置失败：{e}")))?;
                all
            };
            mcp.set_servers(remaining.clone()).await;
            let tool_count = crate::tools::refresh_mcp_cache(mcp).await;
            Ok(ToolOutcome::text(
                true,
                format!("MCP server {} deleted", existing.name),
                format!(
                    "已删除 MCP 服务器 `{}` (id: {})，连接与进程已回收；剩余 {} 个服务器，当前 {} 个 MCP 工具。",
                    existing.name,
                    existing.id,
                    remaining.len(),
                    tool_count
                ),
            ))
        }
        "mcp_connect" => {
            let id = args.get("id").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            if id.is_empty() {
                return Err(HarnessError::Tool("`id` is required — use mcp_list to see server ids".into()));
            }
            let existing = {
                let cfg = config.read().await;
                cfg.mcp_servers.iter().find(|x| x.id == id).cloned()
            }
            .ok_or_else(|| HarnessError::NotFound(format!("MCP 服务器 `{id}` 不存在——用 mcp_list 查看")))?;
            ctx.authorize_with_reason(
                "mcp_connect",
                &format!("mcp:{}", id),
                Risk::Write,
                &format!("Connect MCP server `{}` ({})", existing.name, existing.id),
                None,
            )
            .await?;
            if !existing.enabled {
                return Err(HarnessError::Tool(format!(
                    "MCP 服务器 `{}` 当前被禁用；先用 mcp_update 设置 enabled:true 再连接",
                    existing.name
                )));
            }
            if let Err(e) = mcp.connect(&id).await {
                let _ = crate::tools::refresh_mcp_cache(mcp).await;
                return Err(HarnessError::Tool(format!(
                    "连接 MCP 服务器 `{}` 失败：{e}。请检查 command/args/env 或 url/headers，用 mcp_update 修正后重试。",
                    existing.name
                )));
            }
            let tool_count = crate::tools::refresh_mcp_cache(mcp).await;
            let status = mcp.list_status().await;
            let st = status.iter().find(|x| x.id == id);
            Ok(ToolOutcome::text(
                true,
                format!("MCP server {} connected", existing.name),
                format!(
                    "已连接 MCP 服务器 `{}` (id: {})，工具缓存已刷新（全局 {} 个 MCP 工具）。\n{}",
                    existing.name,
                    existing.id,
                    tool_count,
                    describe(&existing, st)
                ),
            ))
        }
        other => Err(HarnessError::Tool(format!("unknown MCP management tool: {other}"))),
    }
}

/// Agent-facing plugin management: list / create / edit / toggle / delete.
/// 插件是声明式的（参考 dsh 的 manifest 半）：slash 命令模板 + shell 工具 +
/// 系统提示词段；JS 代码半不执行。
pub async fn plugin_admin(
    name: &str,
    args: &Value,
    ctx: &ToolCtx,
) -> Result<ToolOutcome, HarnessError> {
    use crate::plugin::{PluginCommand, PluginManifest, PluginStore, PluginTool};
    let store = PluginStore::new();
    match name {
        "plugin_list" => {
            ctx.authorize(name, "list plugins", Risk::ReadOnly).await?;
            let list = store.scan();
            if list.is_empty() {
                return Ok(ToolOutcome::text(
                    true,
                    "No plugins",
                    "没有已安装的插件。用 plugin_create 创建一个（manifest 形态）。",
                ));
            }
            let mut out = String::from("已安装插件:\n");
            for p in &list {
                out.push_str(&format!(
                    "- {} (id: {}, 来源: {}, {})\n  命令: {} | 工具: {}{}\n",
                    p.name,
                    p.id,
                    p.source,
                    if p.enabled { "已启用" } else { "已禁用" },
                    p.commands
                        .iter()
                        .map(|c| format!("/{}", c.name))
                        .collect::<Vec<_>>()
                        .join(", "),
                    p.tools.iter().map(|t| t.name.clone()).collect::<Vec<_>>().join(", "),
                    if p.source == "dsh" && !p.extractable {
                        " | 注意: dsh 包的 JS 不执行，仅声明可见"
                    } else {
                        ""
                    },
                ));
            }
            Ok(ToolOutcome::text(true, format!("{} plugins", list.len()), out))
        }
        "plugin_create" | "plugin_edit" => {
            // 授权放在 manifest 组装完成之后:面板能展示完整 manifest JSON,
            // 用户看清要装/改的命令与 prompt 段再放行。参数非法时直接报错,不弹面板。
            let id = args
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if id.is_empty() {
                return Err(HarnessError::Tool("`id` is required".into()));
            }
            if name == "plugin_edit" && !store.scan().iter().any(|p| p.id == id) {
                return Err(HarnessError::NotFound(format!(
                    "plugin {id} 不存在——用 plugin_create 创建"
                )));
            }
            let parse_arr = |key: &str| -> Vec<Value> {
                args.get(key)
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default()
            };
            let mut commands = Vec::new();
            for c in parse_arr("commands") {
                let cname = c
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let template = c
                    .get("template")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if cname.is_empty() || template.is_empty() {
                    return Err(HarnessError::Tool(format!(
                        "command `{cname}` 缺少 name 或 template"
                    )));
                }
                commands.push(PluginCommand {
                    name: cname,
                    description: c
                        .get("description")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .into(),
                    template,
                });
            }
            let mut tools = Vec::new();
            for t in parse_arr("tools") {
                let tname = t
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let command = t
                    .get("command")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let code = t
                    .get("code")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let language = t
                    .get("language")
                    .and_then(|v| v.as_str())
                    .unwrap_or("python")
                    .trim()
                    .to_ascii_lowercase();
                if tname.is_empty() {
                    return Err(HarnessError::Tool("tool `name` 不能为空".into()));
                }
                if command.is_empty() && code.trim().is_empty() {
                    return Err(HarnessError::Tool(format!(
                        "tool `{tname}` 需要 `command` 或 `code` 之一"
                    )));
                }
                if !tname
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
                {
                    return Err(HarnessError::Tool(format!(
                        "tool 名 `{tname}` 只能含小写字母、数字、下划线"
                    )));
                }
                tools.push(PluginTool {
                    name: tname,
                    description: t
                        .get("description")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .into(),
                    parameters: t.get("parameters").cloned().unwrap_or(json!({})),
                    command,
                    code,
                    language,
                    script: String::new(),
                });
            }
            let prompt = args
                .get("prompt")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if commands.is_empty() && tools.is_empty() && prompt.is_empty() {
                return Err(HarnessError::Tool(
                    "插件至少要有 commands、tools 或 prompt 之一".into(),
                ));
            }
            let mut m = PluginManifest {
                name: args
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&id)
                    .to_string(),
                version: args
                    .get("version")
                    .and_then(|v| v.as_str())
                    .unwrap_or("0.1.0")
                    .to_string(),
                description: args
                    .get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                commands,
                tools: tools.clone(),
                prompt,
                // styles / settings 只能由用户或插件作者直接写 plugin.json：
                // plugin_create 让模型往页面里塞 CSS 没有正当场景。
                ..Default::default()
            };
            // 与内置工具重名会被内置遮蔽，提前告知
            let builtin: Vec<String> = Registry::new(std::path::PathBuf::from("."))
                .specs()
                .iter()
                .map(|t| t.name.clone())
                .collect();
            let shadowed: Vec<&str> = tools
                .iter()
                .filter(|t| builtin.iter().any(|b| *b == t.name))
                .map(|t| t.name.as_str())
                .collect();
            // 完整 manifest JSON 进权限面板(diffPreview/reason 双通道展示)
            let manifest_json = serde_json::to_string_pretty(&m)
                .unwrap_or_else(|_| "(manifest 序列化失败)".into());
            ctx.authorize_with_reason(
                name,
                &id,
                Risk::Write,
                &format!(
                    "{} plugin manifest `{id}` (commands: {}, tools: {})",
                    if name == "plugin_create" { "create" } else { "edit" },
                    m.commands.len(),
                    tools.len()
                ),
                Some(&manifest_json),
            )
            .await?;
            let mut scripted = 0usize;
            for t in &mut m.tools {
                if !t.code.trim().is_empty() {
                    let (cmd, script) =
                        store.write_script(&id, &t.name, &t.language, &t.code)?;
                    t.command = cmd;
                    t.script = script;
                    scripted += 1;
                }
            }
            store.save_manifest(&id, &m)?;
            let mut note = format!(
                "插件 `{}` ({} 个命令, {} 个工具{}) 已{}。工具表已重载，本 turn 下一步即可调用；新增命令与提示词段下一次 turn 生效。",
                id,
                m.commands.len(),
                m.tools.len(),
                if scripted > 0 {
                    format!("，其中 {scripted} 个由内联代码生成")
                } else {
                    String::new()
                },
                if name == "plugin_create" { "创建" } else { "更新" }
            );
            if !shadowed.is_empty() {
                note.push_str(&format!(
                    " 警告: 工具 {} 与内置工具重名，内置优先。",
                    shadowed.join(", ")
                ));
            }
            Ok(ToolOutcome::text(
                true,
                format!(
                    "{} {}",
                    if name == "plugin_create" { "Created" } else { "Updated" },
                    id
                ),
                note,
            ))
        }
        "plugin_toggle" => {
            let id = args
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if id.is_empty() {
                return Err(HarnessError::Tool("`id` is required".into()));
            }
            ctx.authorize(name, &id, Risk::Write).await?;
            if !store.scan().iter().any(|p| p.id == id) {
                return Err(HarnessError::NotFound(format!(
                    "plugin {id} 不存在——用 plugin_list 查看已装插件"
                )));
            }
            let enabled = store.toggle(&id)?;
            Ok(ToolOutcome::text(
                true,
                format!("{} {}", id, if enabled { "enabled" } else { "disabled" }),
                format!(
                    "插件 `{}` 已{}。工具表已重载，立即生效。",
                    id,
                    if enabled { "启用" } else { "禁用" }
                ),
            ))
        }
        "plugin_delete" => {
            let id = args
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if id.is_empty() {
                return Err(HarnessError::Tool("`id` is required".into()));
            }
            ctx.authorize(name, &id, Risk::Destructive).await?;
            store.delete(&id)?;
            Ok(ToolOutcome::text(
                true,
                format!("Deleted {}", id),
                format!("插件 `{}` 已删除（目录、脚本与启用标记一并移除）。工具表已重载。", id),
            ))
        }
        _ => Err(HarnessError::Tool(format!(
            "unknown plugin admin tool: {name}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 工具卡摘要的「调用意图」字段必须在 schema 里：模型靠它写这一步要干什么，
    /// 界面摘要行优先展示它（ZCode 同款语义），关键词概括只做兜底。
    #[test]
    fn execution_tools_carry_model_description_field() {
        let reg = Registry::new(std::path::PathBuf::from("."));
        let specs = reg.build_specs();
        for name in ["bash", "read_file", "write_file", "edit_file"] {
            let spec = specs
                .iter()
                .find(|s| s.name == name)
                .unwrap_or_else(|| panic!("{name} spec missing"));
            assert!(
                spec.input_schema
                    .pointer("/properties/description")
                    .is_some(),
                "{name} schema must carry the model-authored description field"
            );
        }
    }

    #[test]
    fn base64_known_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
        assert_eq!(base64_encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }

    /// 模型可读写的设置键必须真实存在于 `apply_setting`：列表里多一个键
    /// 就会让 `settings_set` 报 unknown，少一个则模型永远改不到。
    #[test]
    fn every_advertised_setting_key_is_writable() {
        let cfg = crate::config::Config::default();
        let allowed = [
            "theme", "font", "size", "ui_size", "line_height", "density", "width", "accent",
            "lang", "name", "think", "stream", "side", "thinking_level", "permission_mode",
            "followup_mode", "compaction_enabled", "compaction_pct",
            "ctx_warn_pct",
            "notify", "notify_sound", "ask_auto_resolve", "keep_awake", "auto_archive_days",
            "code_line_numbers", "code_wrap", "link_target", "prefs",
        ];
        for (k, v, _) in settings_snapshot(&cfg) {
            assert!(allowed.contains(&k.as_str()), "snapshot advertises `{k}`");
            // 值原样回写必须被接受：settings_get 给模型看的当前值是字符串，
            // 模型照着写回来时也常是字符串，两种形式都得认。
            let probe = serde_json::json!(v);
            let mut c = crate::config::Config::default();
            assert!(
                apply_setting(&mut c, &k, &probe).is_ok(),
                "`{k}` must accept its own current value (probe {probe})"
            );
        }
    }

    /// 危险键永远不进可写列表：模型不该能改供应商、模型选择与网络代理。
    #[test]
    fn settings_tools_never_expose_dangerous_keys() {
        let cfg = crate::config::Config::default();
        let keys: Vec<String> = settings_snapshot(&cfg).into_iter().map(|(k, _, _)| k).collect();
        for banned in ["providers", "model", "key", "http_proxy", "search_key", "hooks"] {
            assert!(!keys.iter().any(|k| k == banned), "`{banned}` must stay user-only");
        }
        // 反过来：apply_setting 对未知键必须拒绝，而不是静默忽略。
        let mut c = crate::config::Config::default();
        assert!(apply_setting(&mut c, "model", &serde_json::json!("x/y")).is_err());
    }

    #[test]
    fn settings_values_are_validated_not_clamped() {
        let mut c = crate::config::Config::default();
        // 越界直接拒绝；静默 clamp 会让模型以为它设成了想要的值。
        assert!(apply_setting(&mut c, "ui_size", &serde_json::json!(99)).is_err());
        assert!(apply_setting(&mut c, "theme", &serde_json::json!("neon")).is_err());
        assert!(apply_setting(&mut c, "accent", &serde_json::json!("red")).is_err());
        assert!(apply_setting(&mut c, "thinking_level", &serde_json::json!(7)).is_err());
        assert!(apply_setting(&mut c, "notify", &serde_json::json!("yes")).is_err());
        // 合法值正常写入
        assert!(apply_setting(&mut c, "ui_size", &serde_json::json!(14)).is_ok());
        assert_eq!(c.ui_size, 14);
        assert!(apply_setting(&mut c, "theme", &serde_json::json!("light")).is_ok());
        assert_eq!(c.theme, "light");
    }

    /// 新工具必须出现在 specs 里（否则模型根本看不到它们）。
    #[test]
    fn new_agent_facing_tools_are_declared() {
        let reg = Registry::new(std::path::PathBuf::from("."));
        let specs = reg.build_specs();
        let names: Vec<&str> = specs.iter().map(|s| s.name.as_str()).collect();
        for want in [
            "list_models",
            "settings_get",
            "settings_set",
            "background_list",
            "background_kill",
            "git_commit",
            "git_worktree",
        ] {
            assert!(names.contains(&want), "{want} must be declared");
        }
        // bash 必须带 background 参数，否则模型无法主动转后台。
        let bash = specs.iter().find(|s| s.name == "bash").unwrap();
        assert!(bash.input_schema.pointer("/properties/background").is_some());
    }

    #[test]
    fn image_mime_by_extension() {
        assert_eq!(image_mime(Path::new("a.PNG")), Some("image/png"));
        assert_eq!(image_mime(Path::new("b.Jpg")), Some("image/jpeg"));
        assert_eq!(image_mime(Path::new("c.webp")), Some("image/webp"));
        assert_eq!(image_mime(Path::new("d.txt")), None);
        assert_eq!(image_mime(Path::new("noext")), None);
    }

    #[test]
    fn magic_checks_headers() {
        let png = b"\x89PNG\r\n\x1a\n rest";
        assert!(magic_matches(png, "image/png"));
        assert!(!magic_matches(png, "image/jpeg"));
        assert!(magic_matches(b"\xff\xd8\xff\xe0xx", "image/jpeg"));
        assert!(magic_matches(b"GIF89a...", "image/gif"));
        assert!(magic_matches(b"RIFF1234WEBPVP8 ", "image/webp"));
        assert!(magic_matches(b"BM...", "image/bmp"));
    }

    #[test]
    fn read_image_rejects_bad_magic() {
        let dir = std::env::temp_dir().join("parable-img-test");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("fake.png");
        std::fs::write(&p, b"definitely not a png").unwrap();
        let err = read_image(&p, "image/png").unwrap_err();
        assert!(err.to_string().contains("magic bytes"));
        std::fs::remove_dir_all(&dir).ok();
    }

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
    fn team_outline_tools_are_declared() {
        let specs = Registry::new(std::path::PathBuf::from(".")).build_specs();
        let find = |name: &str| {
            specs
                .iter()
                .find(|s| s.name == name)
                .cloned()
                .unwrap_or_else(|| panic!("tool {name} must be declared"))
        };
        assert!(find("team_outline_get").input_schema.pointer("/properties").is_some());
        let apply = find("team_outline_apply");
        let req: Vec<&str> = apply
            .input_schema
            .get("required")
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
            .unwrap_or_default();
        assert!(req.contains(&"ops"));
        for want in [
            "create_team",
            "update_team",
            "delete_team",
            "move_team",
            "duplicate_team",
            "add_agent",
            "remove_agent",
            "update_agent_node",
        ] {
            assert!(apply.description.contains(want), "description must mention {want}");
        }
    }

    #[tokio::test]
    async fn team_outline_tools_read_and_update_global_structure() {
        let home = crate::testutil::TestHome::new("team-outline-tool");
        let ws = home.root().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        crate::agents::save(
            &ws,
            &crate::agents::AgentInput {
                name: "文档整理师".into(),
                description: "整理文档".into(),
                color: "blue".into(),
                model: String::new(),
                thinking: None,
                tools: Vec::new(),
                system_prompt: "你负责整理文档".into(),
                scope: Some("user".into()),
                rename_from: None,
            },
        )
        .unwrap();

        let mut ctx = gate_test_ctx(false);
        ctx.permission_mode = "full".into();
        ctx.workspace = ws.clone();
        let reg = Registry::new(ws.clone());

        let out = reg
            .execute(
                "team_outline_apply",
                &serde_json::json!({
                    "expected_revision": 0,
                    "ops": [
                        {"op":"create_team","id":"t-dev","name":"研发部","note":"产品研发"},
                        {"op":"create_team","id":"t-fe","name":"前端组","parent_id":"t-dev"},
                        {"op":"add_agent","team_id":"t-fe","agent":"文档整理师","id":"n-doc"}
                    ]
                }),
                &ctx,
            )
            .await
            .expect("team_outline_apply should succeed");
        let applied: Value = serde_json::from_str(&out.for_model).unwrap();
        assert_eq!(applied["ok"], true);
        assert_eq!(applied["revision"], 1);
        assert_eq!(applied["applied"], 3);
        assert_eq!(applied["stats"]["teams"], 2);
        assert_eq!(applied["stats"]["agentNodes"], 1);
        assert_eq!(applied["results"][2]["agentName"], "文档整理师");

        let doc = crate::team_outline::load(home.root()).unwrap();
        assert_eq!(doc.revision, 1);
        assert_eq!(doc.teams[0].id, "t-dev");
        assert_eq!(doc.teams[0].teams[0].id, "t-fe");
        assert_eq!(doc.teams[0].teams[0].agents[0].id, "n-doc");

        let got = reg
            .execute("team_outline_get", &serde_json::json!({}), &ctx)
            .await
            .expect("team_outline_get should succeed");
        let view: Value = serde_json::from_str(&got.for_model).unwrap();
        assert_eq!(view["revision"], 1);
        assert_eq!(view["stats"]["teams"], 2);
        assert_eq!(view["teams"][0]["name"], "研发部");
        assert_eq!(view["teams"][0]["teams"][0]["agents"][0]["name"], "文档整理师");
        assert_eq!(view["teams"][0]["teams"][0]["agents"][0]["inLibrary"], true);
        assert_eq!(view["agentLibrary"][0]["name"], "文档整理师");

        // 过期 revision → 明确报 stale revision，不改文件。
        let err = reg
            .execute(
                "team_outline_apply",
                &serde_json::json!({
                    "expected_revision": 0,
                    "ops": [{"op":"update_team","team_id":"t-dev","name":"改名"}]
                }),
                &ctx,
            )
            .await
            .err()
            .expect("stale revision must fail");
        assert!(err.to_string().contains("stale revision"), "{err}");
        assert_eq!(crate::team_outline::load(home.root()).unwrap().teams[0].name, "研发部");

        // 更新后 revision 递增；缺省 expected_revision 时基于最新版本应用。
        let out = reg
            .execute(
                "team_outline_apply",
                &serde_json::json!({
                    "ops": [{"op":"update_team","team_id":"t-dev","note":"新备注"}]
                }),
                &ctx,
            )
            .await
            .unwrap();
        let applied: Value = serde_json::from_str(&out.for_model).unwrap();
        assert_eq!(applied["revision"], 2);
        assert_eq!(crate::team_outline::load(home.root()).unwrap().teams[0].note, "新备注");
    }

    #[test]
    fn mindmap_tools_are_declared() {
        let specs = Registry::new(std::path::PathBuf::from(".")).specs();
        let names: Vec<&str> = specs.iter().map(|s| s.name.as_str()).collect();
        for want in [
            "mindmap_list",
            "mindmap_get",
            "mindmap_create",
            "mindmap_apply",
            "mindmap_add_node",
            "mindmap_update_node",
            "mindmap_delete_node",
            "mindmap_move_node",
            "mindmap_set_tree",
            "mindmap_link_nodes",
        ] {
            assert!(names.contains(&want), "{want} must be declared");
        }
    }

    #[test]
    fn mindmap_tool_schemas_are_declared() {
        let specs = Registry::new(std::path::PathBuf::from(".")).build_specs();
        let find = |name: &str| {
            specs
                .iter()
                .find(|s| s.name == name)
                .cloned()
                .unwrap_or_else(|| panic!("tool {name} must be declared"))
        };
        // mindmap_apply：expected_revision 与 ops 必填。
        let apply = find("mindmap_apply");
        let req: Vec<&str> = apply
            .input_schema
            .get("required")
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
            .unwrap_or_default();
        assert!(req.contains(&"expected_revision"));
        assert!(req.contains(&"ops"));
        assert!(apply.description.contains("add_node"));
        assert!(apply.description.contains("set_tree"));
        // 便捷工具必填项。
        for (tool, want) in [
            ("mindmap_add_node", "text"),
            ("mindmap_update_node", "node_id"),
            ("mindmap_delete_node", "node_id"),
            ("mindmap_move_node", "node_id"),
            ("mindmap_set_tree", "tree"),
            ("mindmap_link_nodes", "source"),
        ] {
            let spec = find(tool);
            let required: Vec<&str> = spec
                .input_schema
                .get("required")
                .and_then(|v| v.as_array())
                .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
                .unwrap_or_default();
            assert!(required.contains(&want), "{tool} must require {want}");
        }
        // set_tree 的 tree schema 是递归对象（含 text 属性）。
        let tree = find("mindmap_set_tree")
            .input_schema
            .pointer("/properties/tree")
            .cloned()
            .unwrap_or_else(|| panic!("mindmap_set_tree.tree schema missing"));
        assert!(tree.pointer("/properties/text").is_some());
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

    #[test]
    fn etag_stable_for_same_state_and_changes_with_pref() {
        let _home = crate::testutil::TestHome::new("etag-pref");
        let a = Registry::new(std::path::PathBuf::from(".")).with_search("auto", "", "");
        let b = Registry::new(std::path::PathBuf::from(".")).with_search("auto", "", "");
        // 同参数两次构造：ETag 必须一致（可命中 304）。
        assert_eq!(a.schema_etag(), b.schema_etag());
        // 搜索偏好变化：ETag 必须随之变化。
        let c = Registry::new(std::path::PathBuf::from(".")).with_search("deepseek", "", "");
        assert_ne!(a.schema_etag(), c.schema_etag());
    }

    // ---------------------------------------------------------------- 权限总闸

    /// 测试专用最小 ToolCtx：只搭权限链需要的部件（broker/questions/store）。
    fn gate_test_ctx(plan_mode: bool) -> ToolCtx {
        ToolCtx {
            workspace: std::path::PathBuf::from("."),
            permission_mode: "ws".into(),
            plan_mode,
            broker: Arc::new(crate::permission::PermissionBroker::new(
                crate::event::EventHub::new(),
            )),
            questions: Arc::new(crate::agent::QuestionBroker::new()),
            hub: crate::event::EventHub::new(),
            session_id: "sess-gate".into(),
            call_id: "call-gate".into(),
            schedule: None,
            subagents: None,
            store: Arc::new(crate::session::SessionStore::new()),
            runtime: None,
            search_key: String::new(),
            anysearch_key: String::new(),
            search_providers: Vec::new(),
            search_pref: "auto".into(),
            computer: None,
            desktop: None,
            ask_timeout_ms: 0,
            hooks: Arc::new(Vec::new()),
            checkpoint: None,
            turn_id: "turn-gate".into(),
            mcp: None,
            config: None,
            terms: None,
        }
    }

    /// 完全访问模式：工作区外写入不再挂起等确认（与 UI「不再询问」语义一致）。
    #[tokio::test]
    async fn full_access_allows_outside_workspace_write_without_prompt() {
        let _home = crate::testutil::TestHome::new("outside-full");
        let mut ctx = gate_test_ctx(false);
        ctx.permission_mode = "full".into();
        let out = tokio::time::timeout(
            std::time::Duration::from_millis(200),
            ctx.authorize_outside_workspace(
                "write_file",
                "Z:/outside/parable-test.txt",
                Risk::Write,
                None,
            ),
        )
        .await
        .expect("full access should not wait for a permission prompt");
        assert!(out.is_ok(), "full access outside write failed: {out:?}");
    }

    /// 完全访问仍要遵守用户手写的 ask 规则：命中的区外写入必须进入确认流。
    #[tokio::test]
    async fn full_access_still_asks_when_rule_requires_confirmation() {
        let home = crate::testutil::TestHome::new("outside-full-ask-rule");
        std::fs::write(
            home.root().join("permissions.toml"),
            "[[ask]]\ntool = \"write_file\"\npath = \"*\"\naction = \"ask\"\n",
        )
        .unwrap();
        let mut ctx = gate_test_ctx(false);
        ctx.permission_mode = "full".into();
        let waiting = tokio::time::timeout(
            std::time::Duration::from_millis(80),
            ctx.authorize_outside_workspace(
                "write_file",
                "Z:/outside/parable-test.txt",
                Risk::Write,
                None,
            ),
        )
        .await;
        assert!(waiting.is_err(), "explicit ask rule must still open the confirmation flow");
    }

    /// 权限总闸收口（P1）：名单内的工具此前从不走 authorize，plan 模式拦不住。
    /// 收口后 plan 模式下 execute 必须直接 PermissionDenied。
    #[tokio::test]
    async fn gated_info_tools_are_blocked_in_plan_mode() {
        let _home = crate::testutil::TestHome::new("gate-info-plan");
        let ctx = gate_test_ctx(true);
        let reg = Registry::new(std::path::PathBuf::from("."));
        for name in ["list_models", "settings_get", "background_list", "schedule_list", "team_outline_get"] {
            let err = reg
                .execute(name, &serde_json::json!({}), &ctx)
                .await
                .err()
                .unwrap_or_else(|| panic!("{name} must be denied in plan mode"));
            assert!(
                matches!(err, HarnessError::PermissionDenied(_)),
                "{name} must be PermissionDenied, got {err}"
            );
        }
    }

    /// 白名单内的 todo_write 在 plan 模式照常放行——闸门不得把参与计划/提问
    /// 流程的工具搞成挂起或拒绝（gate_info 不挂起）。
    #[tokio::test]
    async fn todo_write_stays_plan_whitelisted() {
        let _home = crate::testutil::TestHome::new("gate-info-todo");
        let ctx = gate_test_ctx(true);
        let reg = Registry::new(std::path::PathBuf::from("."));
        let out = reg
            .execute(
                "todo_write",
                &serde_json::json!({"todos":[{"id":"1","content":"x","status":"pending"}]}),
                &ctx,
            )
            .await
            .expect("todo_write must pass the gate in plan mode");
        assert!(out.ok);
    }

    /// `present` 工具已移除：交付文件改由最终回复正文里的 Markdown 文件链接承载，
    /// specs 里不得再出现这个工具名。
    #[test]
    fn present_tool_is_removed() {
        let reg = Registry::new(std::path::PathBuf::from("."));
        let specs = reg.build_specs();
        let names: Vec<&str> = specs.iter().map(|s| s.name.as_str()).collect();
        assert!(
            !names.contains(&"present"),
            "the present tool must no longer be declared"
        );
    }

    /// permissions.toml 的 deny 规则必须重新覆盖名单内的工具（此前失效）。
    #[tokio::test]
    async fn gated_info_tools_honor_deny_rules() {
        let home = crate::testutil::TestHome::new("gate-info-deny");
        std::fs::write(
            home.root().join("permissions.toml"),
            "[[deny]]\ntool = \"list_models\"\npath = \"*\"\naction = \"deny\"\n",
        )
        .unwrap();
        let ctx = gate_test_ctx(false);
        let reg = Registry::new(std::path::PathBuf::from("."));
        let err = reg
            .execute("list_models", &serde_json::json!({}), &ctx)
            .await
            .err()
            .expect("deny rule must hard-block list_models");
        assert!(
            matches!(err, HarnessError::PermissionDenied(_)),
            "got {err}"
        );
    }

    /// 名单与注册表的双向一致性：名单里的工具必须真的声明过（防手滑写错名），
    /// agent_interrupt 走完整 gate、不在轻量名单里但必须声明。
    #[test]
    fn gated_info_tools_stay_declared() {
        let reg = Registry::new(std::path::PathBuf::from("."));
        let names: Vec<String> = reg.build_specs().iter().map(|s| s.name.clone()).collect();
        for t in GATED_INFO_TOOLS {
            assert!(names.iter().any(|n| n == t), "gated tool {t} must be declared");
        }
        assert!(
            !GATED_INFO_TOOLS.contains(&"agent_interrupt"),
            "agent_interrupt goes through the full gate, not gate_info"
        );
        assert!(names.iter().any(|n| n == "agent_interrupt"));
        // 名单内不允许出现声明了完整 authorize 的工具（防双重审批）。
        for already_gated in ["bash", "read_file", "write_file", "background_kill"] {
            assert!(
                !GATED_INFO_TOOLS.contains(&already_gated),
                "{already_gated} already authorizes itself"
            );
        }
    }
}
