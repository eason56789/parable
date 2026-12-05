//! The tool set the agent can call. Every tool returns a [`ToolOutcome`] which
//! carries three things at once: a collapsed-card title, a structured payload the
//! frontend renders, and the text the model actually reads.

pub mod fs;
pub mod shell;
pub mod search;
pub mod web;

mod agent_tools;
mod file_tools;
mod plugin_tools;
mod settings;
mod shell_tools;
mod specs;
mod team_tools;

pub use plugin_tools::plugin_admin;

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

#[derive(Debug, Clone)]
pub enum DisplayKind {
    Plain(String),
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
                    | "read_skill"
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
                    | "read_skill"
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


// ------------------------------------------------------------------ registry

/// 权限总闸收口（P1）：以下信息型/控制型工具的函数体从不调用
/// `ctx.authorize`，plan 模式白名单与 permissions.toml 的 deny 规则对它们
/// 失效。execute_inner 入口对名单内的工具统一补一次 [`ToolCtx::gate_info`]。
/// 新增此类工具时必须同步加进名单（测试 `gated_info_tools_stay_declared`
/// 只验证双向声明关系，拦不住漏登记）。
const GATED_INFO_TOOLS: &[&str] = &[
    "background_list",
    "agent_list",
    "schedule_list",
    "schedule_view",
    "team_task_list",
    "team_task_get",
    "settings_get",
    "list_models",
    "read_skill",
    "todo_write",
    "ask_user",
];

/// Process-wide memo for the tool schema list. Keyed by everything the
/// schemas depend on (search preference, key presence, plugin count).
fn specs_cache() -> &'static std::sync::Mutex<
    Option<((String, bool, bool, usize, u64), std::sync::Arc<Vec<crate::provider::ToolSpec>>)>,
> {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<Option<((String, bool, bool, usize, u64), std::sync::Arc<Vec<crate::provider::ToolSpec>>)>>,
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

/// run_turn 调用：刷新 MCP 工具缓存（并 bump 世代）。
pub fn mcp_set_tools(specs: Vec<crate::provider::ToolSpec>) {
    if let Ok(mut g) = MCP_TOOLS.write() {
        *g = specs;
    }
    MCP_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

fn mcp_gen() -> u64 {
    MCP_GEN.load(std::sync::atomic::Ordering::Relaxed)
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
        let pref_hash = fnv1a_64(&self.search_pref);
        format!("\"v{SCHEMA_VERSION}-p{plugin_n}-m{mcp_n}-g{mcp_gen}-{pref_hash:016x}\"")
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
            "list_dir" => self.list_dir(args, ctx).await,
            "glob" => self.glob(args, ctx).await,
            "grep" => self.grep(args, ctx).await,
            "bash" => self.bash(args, ctx).await,
            "background_list" => self.background_list(args, ctx).await,
            "background_kill" => self.background_kill(args, ctx).await,
            "todo_write" => self.todo_write(args, ctx).await,
            "ask_user" => self.ask_user(args, ctx).await,
            "list_models" => self.list_models_tool(args, ctx).await,
            "settings_get" => self.settings_get(args, ctx).await,
            "settings_set" => self.settings_set(args, ctx).await,
            "web_fetch" => web::fetch(args, ctx).await,
            "read_skill" => self.read_skill(args).await,
            "web_search" => web::multi_search(args, ctx).await,
            "deepseek_search" => web::deepseek_search(args, ctx).await,
            "anysearch_search" => web::anysearch_search(args, ctx).await,
            "computer_snapshot" => crate::computer::snapshot(args, ctx).await,
            "computer_screenshot" => crate::computer::screenshot(args, ctx).await,
            "computer_axtree" => crate::computer::axtree(args, ctx).await,
            "computer_extract" => crate::computer::extract(args, ctx).await,
            "computer_click" => crate::computer::click(args, ctx).await,
            "computer_type" => crate::computer::type_text(args, ctx).await,
            "computer_key" => crate::computer::key(args, ctx).await,
            "computer_scroll" => crate::computer::scroll(args, ctx).await,
            "computer_hover" => crate::computer::hover(args, ctx).await,
            "computer_drag" => crate::computer::drag(args, ctx).await,
            "computer_select" => crate::computer::select_option(args, ctx).await,
            "computer_navigate" => crate::computer::navigate(args, ctx).await,
            "computer_tabs" => crate::computer::tabs(args, ctx).await,
            "computer_wait" => crate::computer::wait_ms(args, ctx).await,
            "desktop_snapshot" => crate::desktop::snapshot(args, ctx).await,
            "desktop_screenshot" => crate::desktop::screenshot(args, ctx).await,
            "desktop_extract" => crate::desktop::extract(args, ctx).await,
            "desktop_click" => crate::desktop::click(args, ctx).await,
            "desktop_type" => crate::desktop::type_text(args, ctx).await,
            "desktop_key" => crate::desktop::key(args, ctx).await,
            "desktop_scroll" => crate::desktop::scroll(args, ctx).await,
            "desktop_drag" => crate::desktop::drag(args, ctx).await,
            "desktop_window" => crate::desktop::window(args, ctx).await,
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
            "schedule_create" | "schedule_list" | "schedule_view" | "schedule_edit" => {
                self.schedule_tool(name, args, ctx).await
            }
            "spawn_agent" | "agent_list" | "agent_wait" | "agent_interrupt" => {
                self.agent_tool(name, args, ctx).await
            }
            "team_task_create" | "team_task_list" | "team_task_get" | "team_task_update" => {
                self.team_tool(name, args, ctx).await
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

}


pub(super) fn truncate(s: &str, n: usize) -> String {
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
        ] {
            assert!(names.contains(&want), "{want} must be declared");
        }
        // bash 必须带 background 参数，否则模型无法主动转后台。
        let bash = specs.iter().find(|s| s.name == "bash").unwrap();
        assert!(bash.input_schema.pointer("/properties/background").is_some());
    }

    #[test]
    fn etag_stable_for_same_state_and_changes_with_pref() {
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

    /// 权限总闸收口（P1）：名单内的工具此前从不走 authorize，plan 模式拦不住。
    /// 收口后 plan 模式下 execute 必须直接 PermissionDenied。
    #[tokio::test]
    async fn gated_info_tools_are_blocked_in_plan_mode() {
        let _home = crate::testutil::TestHome::new("gate-info-plan");
        let ctx = gate_test_ctx(true);
        let reg = Registry::new(std::path::PathBuf::from("."));
        for name in ["list_models", "settings_get", "background_list", "schedule_list"] {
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
