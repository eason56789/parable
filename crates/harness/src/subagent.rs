//! Subagents: delegate a task to an isolated child agent, keep the child visible
//! to its parent in a catalog, and expose control tools to the model.
//!
//! Design follows DeepSeek Harness's `subagent` subsystem (MIT, deepseek-ai/deepseek-harness)
//! as a behavioural reference — specifically the delegation seam, the child catalog that
//! keeps every created child discoverable, and the `delivery: parent | caller` split.
//!
//! Deliberate simplifications in this port, stated plainly:
//! - One backend only: an in-process child with its own message history. The
//!   out-of-process backends upstream (ACP / Codex / Claude Code / SDK) are not ported.
//! - Children are one-shot; `prepareContinuable` follow-up turns are not ported.
//! - `outputSchema` / `agentPreset` capability flags are not ported.
//!
//! Tree shape: every child records the session that spawned it, its own depth,
//! and the root of its tree. The root session identifies the Agent Teams board
//! the tree shares (`crate::team`). Nesting is allowed up to [`MAX_DEPTH`].

use crate::error::HarnessError;
use crate::event::EventHub;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::{watch, Mutex, RwLock};

/// How deep a delegation chain may go. The root session is depth 0, so a
/// great-grandchild is depth 3. Beyond this, `spawn_agent` is refused.
pub const MAX_DEPTH: u32 = 3;

/// 同时存活的子代理并发上限（SB-01）：模型一轮内反复 spawn 不再无限堆积
/// 子轮/任务/内存。信号量许可随子代理收尾释放；revive 复用同一槽位。
pub const MAX_CONCURRENT: usize = 8;

/// 目录保留的已收尾子代理条数上限（SB-05）：超出后按最老淘汰，避免长期
/// 运行后 catalog / outcomes 单调上涨。
pub const CATALOG_MAX_SETTLED: usize = 200;

/// `seed_history` 复制进子会话的父历史条数上限（SB-07）：超长早期历史
/// 不再整段搬进子会话，只带最近若干条。
const SEED_HISTORY_CAP: usize = 20;

/// 信号量许可的共享槽位（SB-01/SB-03）：许可随子代理存活持有，revive
/// 时在新旧 watcher 之间转交。
type PermitSlot = Arc<Mutex<Option<tokio::sync::OwnedSemaphorePermit>>>;

/// Where the child's result is delivered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    /// Push the result into the parent's conversation as a message.
    Parent,
    /// Return the result to the caller only (used by nested delegation).
    Caller,
}

/// How a child finished.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChildOutcome {
    pub status: ChildStatus,
    pub result: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpawnRequest {
    /// Short task label kept in the catalog.
    pub label: String,
    /// Model-facing name: 1–32 lower-case letters, digits or hyphens, starting
    /// with a letter. Omission selects the first free `agent-N`.
    #[serde(default)]
    pub name: Option<String>,
    /// The task the child should carry out.
    pub task: String,
    /// Initial working directory; relative paths resolve against the parent's.
    #[serde(default)]
    pub cwd: Option<String>,
    /// Reuse the parent's conversation as context instead of starting cold.
    #[serde(default)]
    pub seed_history: bool,
    #[serde(default)]
    pub model: String,
    /// Saved-agent persona (智能体库 profile)：追加到子代理系统提示词的人设。
    /// 由 `spawn_agent` 从 profile 解析后填入；空 = 用默认提示词。
    #[serde(default)]
    pub system_prompt: String,
    /// 限定子代理可调用的工具名清单（空 = 全部工具）。
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub delivery: Option<Delivery>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChildStatus {
    Running,
    Done,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Child {
    pub id: String,
    /// Model-facing name.
    pub name: String,
    pub label: String,
    pub task: String,
    pub status: ChildStatus,
    #[serde(rename = "sessionId")]
    pub session_id: String,
    /// The session that spawned this child.
    #[serde(default, rename = "parentSession")]
    pub parent_session: String,
    /// The root session of this child's tree. Also the id of the shared team board.
    #[serde(default, rename = "rootSession")]
    pub root_session: String,
    /// 0 for the root session, 1 for its direct children, and so on.
    #[serde(default)]
    pub depth: u32,
    #[serde(rename = "startedAt")]
    pub started_at: String,
    #[serde(rename = "endedAt", default)]
    pub ended_at: Option<String>,
    /// Final answer the child produced, once it settles.
    #[serde(default)]
    pub result: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default, rename = "toolCalls")]
    pub tool_calls: u64,
}

// ---------------------------------------------------------------- catalog

/// Every child the process created, discoverable whether running or settled.
///
/// The map is flat, but each record carries its parent, so a tree can be
/// reconstructed by walking `parent_session` links.
pub struct ChildCatalog {
    children: RwLock<HashMap<String, Child>>,
    order: Mutex<Vec<String>>,
}

impl ChildCatalog {
    pub fn new() -> Self {
        Self {
            children: RwLock::new(HashMap::new()),
            order: Mutex::new(Vec::new()),
        }
    }

    pub async fn add(&self, c: Child) {
        self.order.lock().await.push(c.id.clone());
        self.children.write().await.insert(c.id.clone(), c);
    }

    pub async fn get(&self, id: &str) -> Option<Child> {
        self.children.read().await.get(id).cloned()
    }

    /// The child whose own session is `session_id`, if any.
    pub async fn find_by_session(&self, session_id: &str) -> Option<Child> {
        self.children
            .read()
            .await
            .values()
            .find(|c| c.session_id == session_id)
            .cloned()
    }

    pub async fn list(&self) -> Vec<Child> {
        let order = self.order.lock().await.clone();
        let map = self.children.read().await;
        order.iter().filter_map(|id| map.get(id).cloned()).collect()
    }

    /// The direct children of one session.
    pub async fn children_of(&self, parent: &str) -> Vec<Child> {
        self.list()
            .await
            .into_iter()
            .filter(|c| c.parent_session == parent)
            .collect()
    }

    /// Every descendant of one session, at any depth.
    ///
    /// A child records the root of its own tree, so the whole subtree is the
    /// set of records whose root matches. Direct children included.
    pub async fn descendants_of(&self, root: &str) -> Vec<Child> {
        self.list()
            .await
            .into_iter()
            .filter(|c| c.root_session == root)
            .collect()
    }

    pub async fn update<F: FnOnce(&mut Child)>(&self, id: &str, f: F) {
        if let Some(c) = self.children.write().await.get_mut(id) {
            f(c);
        }
    }

    /// Allocate the first free `agent-N` **within one tree**, so two
    /// independent trees can each have an `agent-1` without colliding.
    ///
    /// Scoped by the tree root, not the immediate parent: a grandchild and
    /// its uncle share a tree and must not both be offered `agent-1`.
    pub async fn next_free_name(&self, root: &str) -> String {
        let taken: Vec<String> = self
            .descendants_of(root)
            .await
            .into_iter()
            .map(|c| c.name)
            .collect();
        for n in 1..1000 {
            let cand = format!("agent-{n}");
            if !taken.contains(&cand) {
                return cand;
            }
        }
        format!("agent-{}", uuid::Uuid::new_v4().simple())
    }

    /// 淘汰超出上限的已收尾记录（SB-05）：运行中的子代理永远保留；已收尾
    /// 记录按入目录顺序，最老的先出。
    pub async fn prune_settled(&self, max: usize) {
        let mut order = self.order.lock().await;
        let mut map = self.children.write().await;
        let settled: Vec<usize> = order
            .iter()
            .enumerate()
            .filter(|(_, id)| {
                map.get(*id)
                    .map(|c| c.status != ChildStatus::Running)
                    .unwrap_or(true)
            })
            .map(|(i, _)| i)
            .collect();
        if settled.len() <= max {
            return;
        }
        let excess = settled.len() - max;
        for idx in settled.into_iter().take(excess) {
            if let Some(id) = order.get(idx) {
                map.remove(id);
            }
        }
        order.retain(|id| map.contains_key(id));
    }
}

/// 命名规则：1–32 个字符（按字符计），允许中文、字母、数字与连字符，
/// 首字符须是中文或字母；`lead` 保留给根代理。子代理名称由模型起，
/// 期望是贴切的简短中文名。
pub fn valid_name(s: &str) -> bool {
    if s.is_empty() || s.chars().count() > 32 || s == "lead" {
        return false;
    }
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_alphabetic() => {}
        _ => return false,
    }
    chars.all(|c| c.is_alphanumeric() || c == '-')
}

/// 从任务标签提取一个合法名称（模型漏填 name 时的兜底）：去掉空白与
/// 常见标点，只留中文/字母/数字/连字符；提取不出就返回 None。
pub fn name_from_label(label: &str) -> Option<String> {
    let cleaned: String = label
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '-')
        .collect();
    let name: String = cleaned.chars().take(32).collect();
    if valid_name(&name) {
        Some(name)
    } else {
        None
    }
}

/// 解析子代理工作目录（SB-02）：相对路径相对父工作区拼接；绝对路径直接
/// 使用。canonicalize 后必须仍在父工作区内，否则回落父工作区；目录不存在
/// 同样回落，避免把会话挂到工作区外或意外创建的路径上。
fn resolve_child_workspace(parent_workspace: &str, cwd: Option<&str>) -> String {
    let Some(cwd) = cwd.map(str::trim).filter(|s| !s.is_empty()) else {
        return parent_workspace.to_string();
    };
    let parent = std::path::PathBuf::from(parent_workspace);
    let candidate = if std::path::Path::new(cwd).is_absolute() {
        std::path::PathBuf::from(cwd)
    } else {
        parent.join(cwd)
    };
    let Ok(parent_real) = parent.canonicalize() else {
        return parent_workspace.to_string();
    };
    let Ok(cand_real) = candidate.canonicalize() else {
        return parent_workspace.to_string();
    };
    if cand_real.starts_with(&parent_real) {
        cand_real.to_string_lossy().into_owned()
    } else {
        parent_workspace.to_string()
    }
}

// ---------------------------------------------------------------- service

pub struct SubagentService {
    pub catalog: Arc<ChildCatalog>,
    hub: EventHub,
    running: Arc<Mutex<HashMap<String, tokio_util::sync::CancellationToken>>>,
    /// 子代理并发信号量（SB-01）：许可在 spawn 时获取，随 watcher 收尾释放；
    /// revive 复用同一槽位，不重复占用许可。
    semaphore: Arc<tokio::sync::Semaphore>,
    /// 每个子代理的 watcher 代次（SB-03）：revive 递增代次，旧代 watcher
    /// 自检发现代次过期即退出，不再向新轮投递过期结果。
    gens: Arc<RwLock<HashMap<String, u64>>>,
    /// 信号量许可的共享槽位：revive 时把许可从旧 watcher 转交给新 watcher，
    /// 避免旧代提前释放槽位导致并发上限被绕过。
    permits: Arc<Mutex<HashMap<String, PermitSlot>>>,
    /// 注入的共享 AgentRuntime（`with_runtime`，server.rs 装配时调用）：
    /// 用于子 turn 完成判定（`is_running`）、超时/取消时终止子 turn
    /// （`interrupt`），以及继承父 turn 的 `TurnOptions`（权限模式等）。
    ///
    /// 后绑定（`RwLock`）而非构造期字段：runtime 里挂着 subagents，而
    /// subagents 又需要 runtime——两者互相持有会形成构造期死循环。用后绑定
    /// 打破它，一套 subagents 服务即可服务整棵树（子代理也能再 spawn）。
    runtime: Arc<RwLock<Option<Arc<crate::agent::AgentRuntime>>>>,
    /// 每个子代理的完成通道：`agent_wait` 在这里挂起，直到子代理收尾。
    outcomes: Arc<RwLock<HashMap<String, watch::Sender<Option<ChildOutcome>>>>>,
    /// 共享的会话存储。
    ///
    /// 轮询子代理的输出必须走**同一个** store 实例：另起一个
    /// `SessionStore::new()` 会得到自己的缓存，而缓存不会随磁盘变化失效，
    /// 于是轮询永远看到子会话的第一份（空）快照——子代理明明答了，父代理
    /// 却读到"没有输出"。
    store: Option<crate::session::SharedStore>,
    /// Per-session inbox tick: bumped whenever an agent message, completion
    /// notification or direct conversation message lands in that session.
    /// `wait_agent` subscribes here to wait for its next inbox input without
    /// polling or consuming any pending input.
    inboxes: Arc<RwLock<HashMap<String, Arc<watch::Sender<u64>>>>>,
}

/// Bump the inbox generation for a session so every `wait_agent` waiter on
/// that session wakes up. Creating the watch lazily keeps this O(1) per call.
async fn bump_inbox(
    inboxes: &Arc<RwLock<HashMap<String, Arc<watch::Sender<u64>>>>>,
    session_id: &str,
) {
    let tx = {
        let mut map = inboxes.write().await;
        map.entry(session_id.to_string())
            .or_insert_with(|| Arc::new(watch::channel(0u64).0))
            .clone()
    };
    let next = tx.borrow().wrapping_add(1);
    let _ = tx.send(next);
}

impl SubagentService {
    pub fn new(hub: EventHub) -> Self {
        Self {
            catalog: Arc::new(ChildCatalog::new()),
            hub,
            running: Arc::new(Mutex::new(HashMap::new())),
            semaphore: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT)),
            gens: Arc::new(RwLock::new(HashMap::new())),
            permits: Arc::new(Mutex::new(HashMap::new())),
            runtime: Arc::new(RwLock::new(None)),
            outcomes: Arc::new(RwLock::new(HashMap::new())),
            store: None,
            inboxes: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// 注入共享 AgentRuntime（builder；`new()` 签名保持不变）。
    ///
    /// The runtime slot is late-bound, so this cannot await: use
    /// [`SubagentService::set_runtime`] after construction instead. This
    /// builder exists for callers that already hold an `Arc<AgentRuntime>`
    /// and want the service ready in one expression.
    pub fn with_runtime(self, rt: Arc<crate::agent::AgentRuntime>) -> Self {
        let runtime = self.runtime.clone();
        // The lock is uncontended at construction time, so blocking here is
        // safe and keeps the builder synchronous.
        let mut guard = runtime.blocking_write();
        *guard = Some(rt);
        drop(guard);
        self
    }

    /// 后绑定 AgentRuntime：装配顺序是 runtime → subagents → runtime，
    /// 中间那一步用这个方法完成，不形成构造期环。
    pub async fn set_runtime(&self, rt: Arc<crate::agent::AgentRuntime>) {
        *self.runtime.write().await = Some(rt);
    }

    /// 绑定共享的会话存储（轮询子代理输出用）。
    pub fn with_store(mut self, store: crate::session::SharedStore) -> Self {
        self.store = Some(store);
        self
    }

    /// The root session and depth of `parent_session`'s tree.
    ///
    /// A session that the catalog knows as a child continues its own tree;
    /// any other session is the root of a new tree.
    async fn lineage(&self, parent_session: &str) -> (String, u32) {
        match self.catalog.find_by_session(parent_session).await {
            Some(parent) => (parent.root_session, parent.depth + 1),
            None => (parent_session.to_string(), 1),
        }
    }

    /// Start a child and return its catalog id immediately.
    pub async fn spawn(
        &self,
        starter: Arc<dyn crate::tools::TurnStarter>,
        parent_session: &str,
        parent_workspace: &str,
        req: SpawnRequest,
    ) -> Result<String, HarnessError> {
        if req.task.trim().is_empty() {
            return Err(HarnessError::Other("task must not be empty".into()));
        }
        if req.label.trim().is_empty() {
            return Err(HarnessError::Other("label must not be empty".into()));
        }
        let (root_session, depth) = self.lineage(parent_session).await;
        if depth > MAX_DEPTH {
            return Err(HarnessError::Other(format!(
                "delegation depth limit reached: this session is already at depth {depth} (max {MAX_DEPTH})"
            )));
        }
        // 命名统一走查重：resolve_child 按名称匹配永远命中第一个，重名会让
        // 后来者不可寻址。显式指定的名字同样查重（旧实现只对提取名查重）。
        let name = match &req.name {
            Some(n) => {
                if !valid_name(n) {
                    return Err(HarnessError::Other(format!(
                        "`{n}` is not a valid agent name: use 1-32 Chinese characters, letters, digits or hyphens, starting with a Chinese character or letter (and not `lead`)"
                    )));
                }
                self.free_name(n).await
            }
            // 模型漏填 name 时：先从中文标签提取，提取不出再退 agent-N。
            None => match name_from_label(&req.label) {
                Some(n) => self.free_name(&n).await,
                None => self.catalog.next_free_name(&root_session).await,
            },
        };

        // 并发上限（SB-01）：先拿信号量许可再建子会话；许可由 watcher 持有到
        // 子代理收尾。revive 复用同一槽位，不重复占用。
        let permit = self
            .semaphore
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| HarnessError::Other("subagent concurrency semaphore closed".into()))?;
        let permit_slot: PermitSlot = Arc::new(Mutex::new(Some(permit)));

        // The child gets its own session so its history is isolated from the parent.
        // Use the shared store when we have one: a private instance has its own
        // cache, which would not see the child's later writes.
        let shared_store = self.store.clone();
        let store = shared_store.clone().unwrap_or_else(|| {
            Arc::new(crate::session::SessionStore::new())
        });
        // SB-02：cwd 相对父工作区解析并校验必须落在父工作区内；越界或目录
        // 不存在时回落父工作区，不把子会话挂到工作区外的路径。
        let child_workspace = resolve_child_workspace(parent_workspace, req.cwd.as_deref());
        let child_session = store
            .create(&child_workspace, &format!("⚙ {label}", label = req.label))
            .await
            .meta
            .id;

        let child_id = format!("sa_{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
        let child = Child {
            id: child_id.clone(),
            name: name.clone(),
            label: req.label.clone(),
            task: req.task.clone(),
            status: ChildStatus::Running,
            session_id: child_session.clone(),
            parent_session: parent_session.to_string(),
            root_session: root_session.clone(),
            depth,
            started_at: crate::event::now_ms().to_string(),
            ended_at: None,
            result: None,
            error: None,
            tool_calls: 0,
        };
        self.catalog.add(child.clone()).await;
        // 完成通道：先建好再放子代理，避免"子代理已完成但等待者还没注册"。
        let (tx, _rx) = watch::channel(None);
        self.outcomes.write().await.insert(child_id.clone(), tx);
        self.hub.publish(
            parent_session,
            "subagent.start",
            json!({"agentId": child_id, "name": name, "label": req.label}),
        );

        // Seeding: hand the child the parent's history so prior context matters.
        if req.seed_history {
            let mut msgs = store.neutral_messages(parent_session).await;
            // SB-07：只带最近若干条，超长早期历史不再整段搬进子会话。
            if msgs.len() > SEED_HISTORY_CAP {
                msgs.drain(..msgs.len() - SEED_HISTORY_CAP);
            }
            for m in msgs.iter() {
                // role 跟消息类型对齐（此前全部塞 "user"，assistant 上下文失真）：
                // assistant → "assistant"，user/tool_result → "user"。parts 内的
                // User/Assistant 标签由 Msg 序列化自带，保持正确。
                let role = match m {
                    crate::provider::Msg::Assistant(_) => "assistant",
                    crate::provider::Msg::User(_) => "user",
                };
                if let Err(e) = store
                    .append_message(
                        &child_session,
                        crate::session::StoredMessage {
                            role: role.into(),
                            parts: serde_json::to_value(m).unwrap_or(Value::Null),
                            displays: Vec::new(),
                            turn: String::new(),
                            hidden: false,
                            rpc_id: String::new(),
                            created_at: crate::event::now_ms(),
                        },
                    )
                    .await
                {
                    // 种子历史落盘失败：不中断子代理启动，记日志并上抛事件（CONC-3）。
                    tracing::warn!("session {child_session}: 种子历史落盘失败: {e}");
                    self.hub.publish(
                        &child_session,
                        "persist.error",
                        json!({"role": role, "error": e.to_string()}),
                    );
                }
            }
        }

        // 子 turn 选项：优先继承父 turn 的 TurnOptions（permission_mode、
        // thinking_level、plan_mode 一并继承，不再硬编码 "full"）；模型选择
        // 用 req.model（为空则继承父的）。未注入 runtime 时退回 starter 的默认。
        let child_opts: Option<crate::agent::TurnOptions> = match self.runtime.read().await.as_ref() {
            Some(rt) => {
                let mut o = rt
                    .current_turn_options(parent_session)
                    .await
                    .unwrap_or_else(crate::agent::TurnOptions::default);
                if !req.model.is_empty() {
                    o.model_sel = req.model.clone();
                }
                // 智能体库 profile：人设追加 + 工具白名单。spawn_agent 与
                // 团队页「启动」都通过这两个字段把 profile 落到子轮上。
                if !req.system_prompt.is_empty() {
                    o.system_extra = req.system_prompt.clone();
                }
                if !req.tools.is_empty() {
                    o.tool_filter = req.tools.clone();
                }
                // DSH 身份与通信上下文：子代理知道自己的完整名字、委派者和
                // 根 agent `lead`，才能用 list_agents / send_message 互相协作。
                let parent_name = match self.catalog.find_by_session(parent_session).await {
                    Some(p) => self.full_name_of(&p).await,
                    None => "lead".to_string(),
                };
                let full_name = if parent_name == "lead" {
                    name.clone()
                } else {
                    format!("{parent_name}/{name}")
                };
                o.system_extra.push_str(&format!(
                    "\n\n# Subagent identity\n\
You are a subagent delegated by agent \"{parent_name}\".\n\
Your name is \"{full_name}\".\n\
The root agent of your collaboration tree is \"lead\".\n\
\n\
To message other agents, use send_message({{ agent: \"<agent-name>\", message: \"...\" }}).\n\
Use list_agents({{}}) to find your collaborator agents, their full names, and whether they are running.\n\
Use wait_agent to wait for your next inbox input; task changes do not wake it.\n\
When you finish, your final answer is delivered to your parent automatically. Message another agent as soon as a finding changes what it should do next; sending a message does not end your turn.\n"
                ));
                Some(o)
            }
            None => None,
        };

        let cancel = tokio_util::sync::CancellationToken::new();
        self.running.lock().await.insert(child_id.clone(), cancel.clone());
        self.permits
            .lock()
            .await
            .insert(child_id.clone(), permit_slot.clone());
        let gen = self.next_gen(&child_id).await;

        // 子 turn 启动：await 的只是 start_turn 的「派发」本身（实际轮在它
        // 内部的 spawned task 里跑），这里不持有 opaque future，无 E0391。
        let started = if let Some(opts) = child_opts.clone() {
            starter.start_child_opts(&child_session, &req.task, opts).await
        } else {
            starter.start_child(&child_session, &req.task, &req.model).await
        };
        self.spawn_watcher(
            child_id.clone(),
            name.clone(),
            req.label.clone(),
            parent_session.to_string(),
            child_session.clone(),
            cancel,
            req.delivery.unwrap_or(Delivery::Parent),
            started,
            self.store.clone(),
            gen,
            permit_slot,
        );

        Ok(child_id)
    }

    /// 子代理收尾监视器：轮询子 turn 状态，收尾后更新目录、唤醒等待者
    /// （agent_wait）、向父会话投递结果。spawn 与 say（续聊）共用。
    ///
    /// `started` 携带启动阶段的 `Result`：start_turn 失败时子代理也要落到
    /// Failed 终态，而不是永远 Running。
    fn spawn_watcher(
        &self,
        cid: String,
        cname: String,
        label: String,
        parent_sid: String,
        child_sid: String,
        cancel: tokio_util::sync::CancellationToken,
        delivery: Delivery,
        started: Result<String, HarnessError>,
        shared_store: Option<crate::session::SharedStore>,
        gen: u64,
        permit_slot: PermitSlot,
    ) {
        let cat = self.catalog.clone();
        let hub = self.hub.clone();
        let running = self.running.clone();
        let runtime = self.runtime.clone();
        let outcomes = self.outcomes.clone();
        let gens = self.gens.clone();
        let permits = self.permits.clone();
        let inboxes = self.inboxes.clone();

        // panic 清理分支在 catch_unwind 返回后仍需这些句柄/标量，先在外层留副本。
        let cid_c = cid.clone();
        let cname_c = cname.clone();
        let label_c = label.clone();
        let parent_sid_c = parent_sid.clone();
        let cat_c = cat.clone();
        let hub_c = hub.clone();
        let running_c = running.clone();
        let outcomes_c = outcomes.clone();
        let gens_c = gens.clone();
        let permits_c = permits.clone();
        let permit_slot_c = permit_slot.clone();

        tokio::spawn(async move {
            let body = async move {
            let res = started;
            // A child turn is a normal turn on its own session.
            // 一律经由 trait 对象（dyn TurnStarter）启动，保持 future 类型
            // 擦除：直接 await AgentRuntime::start_turn 会让它的 opaque
            // future 经 tokio::spawn 的 Send 检查递归套回自身（E0391）。
            // 子 turn 已由调用方（spawn / say）启动；这里只负责监视收尾。

            // 等子 turn 收尾。注入 runtime 后以 `is_running` 为准——流式输出
            // 中途的 assistant 消息也可能带非空 Text，不能只看最后一条消息。
            const POLL_MS: u64 = 500;
            // 1800s 上限：子代理常被派去干长活（大型重构/多文件检索），
            // 300s 会把正当运行中的任务误杀成 Failed。仍保留上限防孤儿。
            const MAX_POLLS: u64 = 3600;
            let mut final_text = String::new();
            let mut tool_calls_seen: u64 = 0;
            let mut timed_out = false;
            let mut polls = 0u64;
            // 轮询用**共享** store：另起一个实例会带上自己的缓存，而缓存不会
            // 随磁盘变化失效，于是永远读到子会话创建时的空快照。
            let poll_store = shared_store.clone().unwrap_or_else(|| {
                Arc::new(crate::session::SessionStore::new())
            });
            loop {
                // SB-03：代次自检。revive 已挂新代 watcher 时，旧代直接退出，
                // 不再向目录/等待通道/父历史投递过期结果。
                if gens.read().await.get(&cid).copied() != Some(gen) {
                    return;
                }
                if cancel.is_cancelled() {
                    // 父侧取消：同时终止子 turn，避免留下孤儿轮继续跑。
                    if let Some(rt) = runtime.read().await.as_ref() {
                        rt.interrupt(&child_sid).await;
                    }
                    break;
                }
                if polls >= MAX_POLLS {
                    timed_out = true;
                    break;
                }
                polls += 1;
                let msgs = poll_store.neutral_messages(&child_sid).await;
                // 统计子会话消息里的 ToolUse parts 数，更新目录计数。
                let tc = count_tool_uses(&msgs);
                if tc != tool_calls_seen {
                    tool_calls_seen = tc;
                    cat.update(&cid, |c| c.tool_calls = tc).await;
                }
                match runtime.read().await.as_ref() {
                    Some(rt) => {
                        if !rt.is_running(&child_sid).await {
                            // 子 turn 已结束：取最后一条 assistant 消息中的非空 Text。
                            final_text = last_assistant_text(&msgs).unwrap_or_default();
                            break;
                        }
                    }
                    None => {
                        // 未注入 runtime 时退回旧行为：最后一条消息出现非空文本即收尾。
                        if let Some(last) = msgs.last() {
                            if let Some(text) = last_text(last) {
                                if !text.trim().is_empty() {
                                    final_text = text;
                                    break;
                                }
                            }
                        }
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(POLL_MS)).await;
            }

            // 退出轮询后再做一次代次自检：轮询期间可能已被 revive 接管。
            if gens.read().await.get(&cid).copied() != Some(gen) {
                return;
            }

            let (status, err) = if timed_out {
                // 超时：先 interrupt 子 turn 并等它清槽，再标 Failed——不留孤儿运行槽。
                if let Some(rt) = runtime.read().await.as_ref() {
                    rt.interrupt(&child_sid).await;
                    for _ in 0..20 {
                        if !rt.is_running(&child_sid).await {
                            break;
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    }
                }
                (ChildStatus::Failed, Some(format!("child agent timed out after {}s", MAX_POLLS * POLL_MS / 1000)))
            } else if cancel.is_cancelled() {
                (ChildStatus::Cancelled, Some("cancelled by parent".to_string()))
            } else if let Err(e) = res {
                (ChildStatus::Failed, Some(e.to_string()))
            } else if final_text.trim().is_empty() {
                (ChildStatus::Failed, Some("child produced no output".to_string()))
            } else {
                (ChildStatus::Done, None)
            };

            // SB-08：失败/取消的摘要带上错误原因，而不是空字符串——父代理与
            // 面板都需要知道子代理为什么没产出。
            let summary = if matches!(status, ChildStatus::Done) {
                final_text.trim().to_string()
            } else {
                err.clone().unwrap_or_else(|| "child produced no output".to_string())
            };

            cat.update(&cid, |c| {
                c.status = status;
                c.ended_at = Some(crate::event::now_ms().to_string());
                if !summary.is_empty() {
                    c.result = Some(summary.clone());
                }
                c.error = err.clone();
            })
            .await;

            // SB-05 修正（先广播后清理）：旧实现先把 outcomes 表项删掉再
            // “发送”，get 恒为 None——agent_wait 永远收不到自然收尾的终态，
            // 必然空等到超时（默认 300s），误导模型反复轮询。先 send 更新
            // watch 值并唤醒所有在场等待者，再清表项；清掉的只影响
            // “迟到”的等待者（wait_for 对已收尾子代理回查目录终态）。
            let outcome = ChildOutcome {
                status,
                result: summary.clone(),
                error: err.clone(),
            };
            {
                let tx = outcomes.read().await.get(&cid).cloned();
                if let Some(tx) = tx {
                    let _ = tx.send(Some(outcome));
                }
            }

            // 清理与代次复核：revive 可能已在上面 cat.update/send 的 await 点
            // 上装入新代（新 cancel / 新通道 / 新 gen）。旧代清理若不复核
            // 代次，会把新代的通道与 gen 记录一并删掉、还会误释放新代复用的
            // 并发许可——复活后的子代理从此无人监视、并发槽少一个。
            // 每个破坏性步骤只在「代次仍属于本代」时执行。
            if gens.read().await.get(&cid).copied() == Some(gen) {
                running.lock().await.remove(&cid);
            }
            if gens.read().await.get(&cid).copied() == Some(gen) {
                outcomes.write().await.remove(&cid);
                gens.write().await.remove(&cid);
                if let Some(permit) = permit_slot.lock().await.take() {
                    drop(permit);
                }
                permits.lock().await.remove(&cid);
                cat.prune_settled(CATALOG_MAX_SETTLED).await;
            }

            let payload = json!({
                "agentId": cid, "name": cname, "label": label,
                "status": match status {
                    ChildStatus::Done => "done",
                    ChildStatus::Failed => "failed",
                    ChildStatus::Cancelled => "cancelled",
                    ChildStatus::Running => "running",
                },
                "result": summary,
                "error": err,
            });
            hub.publish(&parent_sid, "subagent.end", payload.clone());
            if delivery == Delivery::Parent {
                // 把结果写进父会话的历史，父代理下一轮就能看到；本轮内要立刻
                // 看到则用 agent_wait（它把结果作为 tool_result 回填给模型）。
                // 首行是前端标识行（回答上方 60% 透明度的小字）；第二行起是
                // 给模型的指令 —— 明确「汇报要点、勿复述派出经过」，否则空
                // prompt 的唤醒轮会把派出公告再念一遍。
                let text = format!(
                    "子代理 `{cname}` 已完成工作。\n[系统] 它的任务是「{label}」，结果如下 —— 请把要点汇报给用户（不要复述派出经过），并按需继续：\n\n{result}",
                    cname = cname,
                    label = label,
                    result = payload["result"].as_str().unwrap_or_default()
                );
                let deliver_store = shared_store.clone().unwrap_or_else(|| {
                    Arc::new(crate::session::SessionStore::new())
                });
                if let Err(e) = deliver_store
                    .append_message(
                        &parent_sid,
                        crate::session::StoredMessage {
                            role: "user".into(),
                            parts: json!({"User": [{"Text": text}]}),
                            displays: Vec::new(),
                            turn: String::new(),
                            // 系统注入的结果通报：模型历史照常可见，但不对
                            // 用户渲染（/messages 过滤 hidden）。
                            hidden: true,
                            rpc_id: String::new(),
                            created_at: crate::event::now_ms(),
                        },
                    )
                    .await
                {
                    // SB-08：投递失败留痕，避免静默丢失父侧上下文。
                    tracing::warn!(agent = %cid, error = %e, "subagent result could not be appended to parent history");
                }
                hub.publish(
                    &parent_sid,
                    "subagent.result",
                    json!({
                        "agentId": cid, "name": cname, "label": label,
                        "result": payload["result"], "error": err,
                    }),
                );
                bump_inbox(&inboxes, &parent_sid).await;
                // 通知父代理：父会话空闲时立刻开一轮（空 prompt = 重跑当前
                // 历史，结果已在其中），父代理模型就能对子代理的成果做出
                // 反应 —— 否则结果只在历史里躺着，永远没人处理。父 turn
                // 仍在跑时不插手：结果等它的下一个自然回合再看。
                if let Some(rt) = runtime.read().await.as_ref() {
                    if !rt.is_running(&parent_sid).await {
                        let opts = rt
                            .current_turn_options(&parent_sid)
                            .await
                            .unwrap_or_else(crate::agent::TurnOptions::default);
                        // 经 trait 对象启动，避免 start_turn opaque future 经
                        // 工具执行路径递归回 watcher 的 Send 检查（E0391）。
                        let starter: Arc<dyn crate::tools::TurnStarter> = rt.clone();
                        let _ = starter.start_session(&parent_sid, "", Vec::new(), opts).await;
                    }
                }
            }
            };

            // CONC-4：watcher 体内任何轮询/目录调用 panic 都不再让子代理卡
            // Running——panic 分支走与正常收尾相同的终态清理。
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
                    tracing::error!(agent = %cid_c, "subagent watcher panicked: {msg}");
                    let err = format!("watcher panicked: {msg}");
                    cat_c
                        .update(&cid_c, |c| {
                            c.status = ChildStatus::Failed;
                            c.ended_at = Some(crate::event::now_ms().to_string());
                            c.error = Some(err.clone());
                        })
                        .await;
                    let outcome = ChildOutcome {
                        status: ChildStatus::Failed,
                        result: String::new(),
                        error: Some(err.clone()),
                    };
                    {
                        let tx = outcomes_c.read().await.get(&cid_c).cloned();
                        if let Some(tx) = tx {
                            let _ = tx.send(Some(outcome));
                        }
                    }
                    // 代次复核与正常路径一致：revive 已装新代时不动新代的槽位/许可。
                    if gens_c.read().await.get(&cid_c).copied() == Some(gen) {
                        running_c.lock().await.remove(&cid_c);
                    }
                    if gens_c.read().await.get(&cid_c).copied() == Some(gen) {
                        outcomes_c.write().await.remove(&cid_c);
                        gens_c.write().await.remove(&cid_c);
                        if let Some(permit) = permit_slot_c.lock().await.take() {
                            drop(permit);
                        }
                        permits_c.lock().await.remove(&cid_c);
                        cat_c.prune_settled(CATALOG_MAX_SETTLED).await;
                    }
                    hub_c.publish(
                        &parent_sid_c,
                        "subagent.end",
                        json!({
                            "agentId": cid_c, "name": cname_c, "label": label_c,
                            "status": "failed", "result": "", "error": err,
                        }),
                    );
                }
            }
        });
    }

    /// 向子代理说话。运行中 → 注入 steering（下一个模型步边界生效）；
    /// 已收尾 → 在其子会话上续开新轮（历史完整保留），目录状态复活并
    /// 重挂收尾监视器。父会话收到 `subagent.say` 事件。
    ///
    /// 带附件时 steer 自动退化为 queue（本轮结束后作为下一轮送达）——
    /// enqueue_input 内部处理该退化与立即 drain，附件与 opts 全程透传。
    ///
    /// `agent` 接受子代理 id、名称或其子会话 id；解析被限制在
    /// `root_session` 所属的子树内（SB-09），跨树引用直接拒绝。
    pub async fn say(
        &self,
        root_session: &str,
        agent: &str,
        text: &str,
        attachments: Vec<crate::agent::Attachment>,
        opts: crate::agent::TurnOptions,
    ) -> Result<(String, String, String), HarnessError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(HarnessError::Other("text must not be empty".into()));
        }
        let Some(child) = self.resolve_child(root_session, agent).await else {
            return Err(HarnessError::Other(format!("no such agent: {agent}")));
        };
        let Some(rt) = self.runtime.read().await.clone() else {
            return Err(HarnessError::Other("agent runtime not ready".into()));
        };
        let sid = child.session_id.clone();
        let was_running = matches!(child.status, ChildStatus::Running) && rt.is_running(&sid).await;
        // steer 失效（子 turn 恰好刚结束）会自动升级为 queue 并立刻 drain 成
        // 新轮 —— enqueue_input 内部已处理该竞态。
        let item = rt.enqueue_input(&sid, text, attachments, opts, "steer").await?;
        if !was_running {
            self.revive(&child).await;
        }
        self.notify_inbox(&sid).await;
        self.hub.publish(
            &child.parent_session,
            "subagent.say",
            json!({"agentId": child.id, "name": child.name, "label": child.label, "text": text}),
        );
        Ok((child.id, sid, item.kind))
    }

    /// 唤醒某个会话的收件箱等待（`wait_agent`）。消息、完成通知与父级
    /// 投递结果都会触发这次自增；等待本身不消费任何 pending 输入。
    pub async fn notify_inbox(&self, session_id: &str) {
        bump_inbox(&self.inboxes, session_id).await;
    }

    /// 等待当前调用者的下一步收件箱输入（ZCode/DSH `wait_agent` 语义）：
    /// 已有 steer 待处理时立即返回；否则等到通知或超时。返回 `true` 表示超时。
    pub async fn wait_inbox(&self, session_id: &str, timeout_ms: u64) -> bool {
        let tx = {
            let mut map = self.inboxes.write().await;
            map.entry(session_id.to_string())
                .or_insert_with(|| Arc::new(watch::channel(0u64).0))
                .clone()
        };
        let mut rx = tx.subscribe();
        // 已有待处理的 steer 输入（如刚收到 send_message）立即返回；
        // queue 属于下一轮用户消息，不算 inbox input，不结束等待。
        if let Some(rt) = self.runtime.read().await.as_ref() {
            if rt.pending_inputs(session_id).await.iter().any(|p| p.kind == "steer") {
                return false;
            }
        }
        let start = *rx.borrow();
        let wait = async {
            loop {
                if rx.changed().await.is_err() {
                    break;
                }
                if *rx.borrow() != start {
                    break;
                }
            }
        };
        tokio::time::timeout(std::time::Duration::from_millis(timeout_ms), wait)
            .await
            .is_err()
    }

    /// 并发容量快照 `(running, limit)`，供 `list_agents` 展示与配额观测。
    pub fn capacity(&self) -> (usize, usize) {
        let running = MAX_CONCURRENT.saturating_sub(self.semaphore.available_permits());
        (running, MAX_CONCURRENT)
    }

    /// 某会话当前是否有轮次在跑（用于 list_agents 的在线活动状态）。
    pub async fn is_session_running(&self, session_id: &str) -> bool {
        if let Some(rt) = self.runtime.read().await.as_ref() {
            rt.is_running(session_id).await
        } else {
            false
        }
    }

    /// 成员相对根的完整路径名（如 `reviewer/checker`），与 DSH list_agents 对齐。
    pub async fn full_name_of(&self, child: &Child) -> String {
        let mut parts = vec![child.name.clone()];
        let mut cur_parent = child.parent_session.clone();
        for _ in 0..=MAX_DEPTH + 2 {
            match self.catalog.find_by_session(&cur_parent).await {
                Some(parent) => {
                    parts.push(parent.name.clone());
                    cur_parent = parent.parent_session.clone();
                }
                None => break,
            }
        }
        parts.reverse();
        parts.join("/")
    }

    /// 仅允许祖先中断后代（DSH `interrupt_agent` 权限模型）。
    pub async fn is_ancestor_session(&self, ancestor: &str, child: &Child) -> bool {
        let mut cur = child.parent_session.clone();
        for _ in 0..=MAX_DEPTH + 2 {
            if cur == ancestor {
                return true;
            }
            match self.catalog.find_by_session(&cur).await {
                Some(parent) => cur = parent.parent_session.clone(),
                None => break,
            }
        }
        false
    }

    /// 向同一棵智能体树中的另一个成员发送消息（DSH `send_message`）：
    /// - 目标按名称 / 完整路径 / id / session id 解析；`lead` 指根会话；
    /// - 工作中的目标收到 steer（下一步生效）；空闲或已收尾的目标被恢复并
    ///   启动新轮次，只恢复目标本身，不唤醒其他成员；
    /// - 消息带真实发送方归属 `Agent <name> sent a message:`，拒绝自身与
    ///   跨树目标；返回 `(目标显示名, messageId, 投递方式)`。
    pub async fn message_agent(
        &self,
        root_session: &str,
        sender_session: &str,
        target: &str,
        text: &str,
    ) -> Result<(String, String, String), HarnessError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(HarnessError::Other("message must not be empty".into()));
        }
        let target = target.trim();
        if target.is_empty() {
            return Err(HarnessError::Other("agent must not be empty".into()));
        }
        // 调用方必须是本树的根或在线可续聊后代。
        let sender_child = if sender_session == root_session {
            None
        } else {
            let c = self.catalog.find_by_session(sender_session).await.ok_or_else(|| {
                HarnessError::Other("sender is not a member of this agent tree".into())
            })?;
            if c.root_session != root_session {
                return Err(HarnessError::Other("sender is not a member of this agent tree".into()));
            }
            Some(c)
        };
        let sender_name = match sender_child.as_ref() {
            Some(c) => self.full_name_of(c).await,
            None => "lead".to_string(),
        };
        let rt = self
            .runtime
            .read()
            .await
            .clone()
            .ok_or_else(|| HarnessError::Other("agent runtime not ready".into()))?;
        let prefixed = format!("Agent {sender_name} sent a message:\n{text}");
        let message_id = format!("msg_{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);

        // 目标是根（lead）：空闲则直接启动根轮，运行中则 steer。
        if target == "lead" || target == root_session {
            if sender_session == root_session {
                return Err(HarnessError::Other("an agent cannot message itself".into()));
            }
            let opts = rt
                .current_turn_options(sender_session)
                .await
                .unwrap_or_default();
            let mode = if rt.is_running(root_session).await {
                rt.enqueue_input(root_session, &prefixed, Vec::new(), opts, "steer")
                    .await?
                    .kind
            } else {
                let starter: Arc<dyn crate::tools::TurnStarter> = rt.clone();
                starter.start_session(root_session, &prefixed, Vec::new(), opts).await?;
                "started".to_string()
            };
            self.notify_inbox(root_session).await;
            self.hub.publish(
                root_session,
                "agent.message",
                json!({
                    "messageId": message_id, "from": sender_session, "fromName": sender_name,
                    "to": "lead", "text": text, "mode": mode,
                }),
            );
            return Ok(("lead".to_string(), message_id, mode));
        }

        let Some(child) = self.resolve_child(root_session, target).await else {
            return Err(HarnessError::Other(format!(
                "no agent `{target}` in this team; use list_agents to see the members"
            )));
        };
        if child.session_id == sender_session {
            return Err(HarnessError::Other("an agent cannot message itself".into()));
        }
        let was_running =
            matches!(child.status, ChildStatus::Running) && rt.is_running(&child.session_id).await;
        let opts = rt
            .current_turn_options(sender_session)
            .await
            .unwrap_or_default();
        let mode = if was_running {
            rt.enqueue_input(&child.session_id, &prefixed, Vec::new(), opts, "steer")
                .await?
                .kind
        } else {
            // 不活跃目标：直接恢复并启动新轮，消息本身即本轮输入
            // （不落入队列、不受队列 auto-drain 开关影响）。
            let starter: Arc<dyn crate::tools::TurnStarter> = rt.clone();
            starter
                .start_session(&child.session_id, &prefixed, Vec::new(), opts)
                .await?;
            self.revive(&child).await;
            "started".to_string()
        };
        self.notify_inbox(&child.session_id).await;
        let child_name = self.full_name_of(&child).await;
        let payload = json!({
            "messageId": message_id, "from": sender_session, "fromName": sender_name,
            "to": child_name, "toId": child.id, "text": text, "mode": mode,
        });
        self.hub.publish(root_session, "agent.message", payload.clone());
        self.hub.publish(
            &child.parent_session,
            "subagent.say",
            json!({"agentId": child.id, "name": child_name, "label": child.label, "text": text}),
        );
        Ok((child_name, message_id, mode))
    }

    /// 按 id 或子会话 id 解析子代理（不限定子树）。仅供服务端在缺少调用方
    /// 会话上下文时先查出所属根，再走子树内的 `say`/`interrupt`。
    pub async fn resolve_any(&self, agent: &str) -> Option<Child> {
        if let Some(c) = self.catalog.get(agent).await {
            return Some(c);
        }
        self.catalog.find_by_session(agent).await
    }

    /// 复活已收尾的子代理：清终态、重挂完成通道与取消令牌、重启监视器。
    ///
    /// SB-03：先取消旧代令牌并推进代次，旧代 watcher 自检过期即退出；信号量
    /// 许可从旧槽位转交给新 watcher，不重复占用并发槽位。
    async fn revive(&self, child: &Child) {
        if let Some(old) = self.running.lock().await.remove(&child.id) {
            old.cancel();
        }
        let gen = self.next_gen(&child.id).await;
        let permit_slot = self
            .permits
            .lock()
            .await
            .get(&child.id)
            .cloned()
            .unwrap_or_else(|| Arc::new(Mutex::new(None)));
        let cancel = tokio_util::sync::CancellationToken::new();
        self.running
            .lock()
            .await
            .insert(child.id.clone(), cancel.clone());
        let (tx, _rx) = watch::channel(None);
        self.outcomes.write().await.insert(child.id.clone(), tx);
        self.catalog.update(&child.id, |c| {
            c.status = ChildStatus::Running;
            c.ended_at = None;
            c.error = None;
        })
        .await;
        self.hub.publish(
            &child.parent_session,
            "subagent.start",
            json!({"agentId": child.id, "name": child.name, "label": child.label}),
        );
        self.spawn_watcher(
            child.id.clone(),
            child.name.clone(),
            child.label.clone(),
            child.parent_session.clone(),
            child.session_id.clone(),
            cancel,
            Delivery::Parent,
            Ok(String::new()),
            self.store.clone(),
            gen,
            permit_slot,
        );
    }

    /// 推进并返回某子代理的 watcher 代次（SB-03）。
    async fn next_gen(&self, cid: &str) -> u64 {
        let mut g = self.gens.write().await;
        let next = g.get(cid).copied().unwrap_or(0) + 1;
        g.insert(cid.to_string(), next);
        next
    }

    /// 返回一个空闲的子代理名：base 未被占用则原样返回，否则追加
    /// -2/-3/… 直到空闲。旧实现的“agent-N 数字后缀拼接”只保证 agent-N
    /// 本身空闲，不保证 `{label}-N` 这个拼接结果不撞已有名字。
    async fn free_name(&self, base: &str) -> String {
        let mut candidate = base.to_string();
        let mut k = 2u32;
        while self.catalog.get(&candidate).await.is_some() {
            candidate = format!("{base}-{k}");
            k += 1;
        }
        candidate
    }

    /// Wait for one child of `parent_session`'s tree to finish.
    ///
    /// Returns the child's outcome, or `None` if the timeout elapsed first.
    /// watch 通道只是「唤醒信号」：子代理收尾后 watcher 会清掉通道表项，
    /// 所以除了订阅通道，还要对「通道已不在 / 发送端已 drop」的情况回查
    /// 目录终态——否则对已收尾子代理的 agent_wait 会误报「未在超时内完成」。
    pub async fn wait_for(
        &self,
        id: &str,
        timeout: std::time::Duration,
    ) -> Option<ChildOutcome> {
        let mut rx = {
            let map = self.outcomes.read().await;
            map.get(id).map(|tx| tx.subscribe())
        };
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if let Some(rx) = rx.as_mut() {
                // 先看当前值再看是否变化：watch 保留最新值，不会漏掉"已完成"。
                if let Some(outcome) = rx.borrow().clone() {
                    return Some(outcome);
                }
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                // 到点前一刻可能刚好收尾：终检目录。
                return self.settled_outcome(id).await;
            }
            let Some(rx) = rx.as_mut() else {
                // 表项不存在：子代理要么已收尾（目录里有终态），要么不存在。
                return self.settled_outcome(id).await;
            };
            match tokio::time::timeout(remaining, rx.changed()).await {
                // Err(_elapsed) = 超时；Err(Closed) = 发送端已 drop（watcher
                // 已收尾清表）。旧实现对 Closed 不处理，会忙转到超时为止。
                Err(_) | Ok(Err(_)) => return self.settled_outcome(id).await,
                Ok(Ok(())) => {}
            }
        }
    }

    /// 从目录读已收尾子代理的终态；仍在运行返回 None。
    async fn settled_outcome(&self, id: &str) -> Option<ChildOutcome> {
        let c = self.catalog.get(id).await?;
        if matches!(c.status, ChildStatus::Running) {
            return None;
        }
        Some(ChildOutcome {
            status: c.status,
            result: c.result.clone().unwrap_or_default(),
            error: c.error.clone(),
        })
    }

    /// The child id addressed by `ref` — a catalog id, an agent name, or a
    /// child session id, restricted to the tree rooted at `root_session`.
    pub async fn resolve_child(&self, root_session: &str, r: &str) -> Option<Child> {
        let tree = self.catalog.descendants_of(root_session).await;
        if let Some(c) = tree.iter().find(|c| c.id == r) {
            return Some(c.clone());
        }
        if let Some(c) = tree.iter().find(|c| c.name == r) {
            return Some(c.clone());
        }
        if let Some(c) = tree.iter().find(|c| c.session_id == r) {
            return Some(c.clone());
        }
        // DSH 完整路径名（如 reviewer/checker）也能寻址。
        for c in tree.iter() {
            if self.full_name_of(c).await == r {
                return Some(c.clone());
            }
        }
        None
    }

    /// 中断 `root_session` 子树内的子代理（SB-06）：先按子树解析，跨树引用
    /// 直接拒绝，避免一个树的父代理停掉另一个树的子代理。
    pub async fn interrupt(&self, root_session: &str, child_id: &str) -> bool {
        let Some(child) = self.resolve_child(root_session, child_id).await else {
            return false;
        };
        let c = self.running.lock().await.get(&child.id).cloned();
        if let Some(c) = c {
            c.cancel();
            // 同步取消子会话的 turn：只停轮询不停子 turn 会留下孤儿轮继续跑。
            if let Some(rt) = self.runtime.read().await.as_ref() {
                rt.interrupt(&child.session_id).await;
            }
            self.catalog
                .update(&child.id, |ch| {
                    if ch.status == ChildStatus::Running {
                        ch.status = ChildStatus::Cancelled;
                        ch.ended_at = Some(crate::event::now_ms().to_string());
                    }
                })
                .await;
            // 唤醒等待者：被中断的子代理不该让 agent_wait 一直挂到超时。
            let outcome = ChildOutcome {
                status: ChildStatus::Cancelled,
                result: String::new(),
                error: Some("cancelled by parent".to_string()),
            };
            if let Some(tx) = self.outcomes.read().await.get(&child.id) {
                let _ = tx.send(Some(outcome));
            }
            true
        } else {
            false
        }
    }

    pub async fn list(&self) -> Vec<Child> {
        self.catalog.list().await
    }

    /// Every descendant of one tree root.
    pub async fn tree(&self, root_session: &str) -> Vec<Child> {
        self.catalog.descendants_of(root_session).await
    }
}

fn last_text(m: &crate::provider::Msg) -> Option<String> {
    use crate::provider::AsstPart;
    match m {
        crate::provider::Msg::Assistant(parts) => {
            let mut out = String::new();
            for p in parts {
                if let AsstPart::Text(t) = p {
                    if !t.trim().is_empty() {
                        out.push_str(t);
                    }
                }
            }
            if out.trim().is_empty() {
                None
            } else {
                Some(out)
            }
        }
        _ => None,
    }
}

/// 统计消息序列里 ToolUse parts 的总数（子代理的 tool_calls 计数口径）。
fn count_tool_uses(msgs: &[crate::provider::Msg]) -> u64 {
    use crate::provider::AsstPart;
    msgs.iter()
        .filter_map(|m| match m {
            crate::provider::Msg::Assistant(parts) => Some(parts),
            _ => None,
        })
        .flat_map(|parts| parts.iter())
        .filter(|p| matches!(p, AsstPart::ToolUse { .. }))
        .count() as u64
}

/// 取最后一条含非空 Text 的 assistant 消息——不是"最后一条消息"：
/// 子 turn 结束后尾随的 tool_result 用户消息不该挡住结果提取。
fn last_assistant_text(msgs: &[crate::provider::Msg]) -> Option<String> {
    msgs.iter().rev().find_map(last_text)
}

pub type SharedSubagents = Arc<SubagentService>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_rules() {
        assert!(valid_name("agent-1"));
        assert!(valid_name("researcher"));
        assert!(valid_name("a"));
        assert!(valid_name("文档整理师"), "Chinese names are the expected form");
        assert!(valid_name("统计员2"));
        assert!(valid_name("Agent"), "letters of any case are fine now");
        assert!(!valid_name("lead"), "reserved for the root agent");
        assert!(!valid_name(""), "empty");
        assert!(!valid_name("统计 员"), "spaces rejected");
        assert!(!valid_name("-统计"), "must start with a letter/CJK char");
        assert!(!valid_name(&"名".repeat(33)), "over 32 chars");
        assert!(!valid_name("1abc"), "must start with a letter");
        assert!(!valid_name("a b"), "no spaces");
        assert!(!valid_name(&"a".repeat(33)), "max 32");
    }

    #[tokio::test]
    async fn catalog_allocates_free_names() {
        let cat = ChildCatalog::new();
        assert_eq!(cat.next_free_name("s1").await, "agent-1");
        cat.add(Child {
            id: "x".into(),
            name: "agent-1".into(),
            label: "l".into(),
            task: "t".into(),
            status: ChildStatus::Running,
            session_id: "s".into(),
            parent_session: "s1".into(),
            root_session: "s1".into(),
            depth: 1,
            started_at: "0".into(),
            ended_at: None,
            result: None,
            error: None,
            tool_calls: 0,
        })
        .await;
        assert_eq!(cat.next_free_name("s1").await, "agent-2");
        assert_eq!(cat.list().await.len(), 1);
    }

    #[tokio::test]
    async fn names_are_scoped_per_tree() {
        let cat = ChildCatalog::new();
        // Two independent trees may each have an `agent-1`.
        assert_eq!(cat.next_free_name("root-a").await, "agent-1");
        assert_eq!(cat.next_free_name("root-b").await, "agent-1");
    }
    #[tokio::test]
    async fn descendants_follow_the_root() {
        let cat = ChildCatalog::new();
        let mk = |id: &str, parent: &str, root: &str, depth: u32| Child {
            id: id.into(),
            name: id.into(),
            label: "l".into(),
            task: "t".into(),
            status: ChildStatus::Running,
            session_id: format!("{id}-sess"),
            parent_session: parent.into(),
            root_session: root.into(),
            depth,
            started_at: "0".into(),
            ended_at: None,
            result: None,
            error: None,
            tool_calls: 0,
        };
        cat.add(mk("c1", "root", "root", 1)).await;
        cat.add(mk("c2", "c1-sess", "root", 2)).await;
        cat.add(mk("other", "root2", "root2", 1)).await;

        let tree = cat.descendants_of("root").await;
        assert_eq!(tree.len(), 2, "the grandchild and the child, not the other tree");
        assert!(tree.iter().all(|c| c.root_session == "root"));

        assert_eq!(cat.children_of("root").await.len(), 1);
        assert_eq!(cat.children_of("c1-sess").await.len(), 1);
        assert_eq!(cat.find_by_session("c2-sess").await.unwrap().id, "c2");
    }

    #[tokio::test]
    async fn lineage_tracks_nesting() {
        let svc = SubagentService::new(EventHub::new());
        // An unknown session is a tree root.
        assert_eq!(svc.lineage("s_root").await, ("s_root".to_string(), 1));
        svc.catalog
            .add(Child {
                id: "c1".into(),
                name: "agent-1".into(),
                label: "l".into(),
                task: "t".into(),
                status: ChildStatus::Running,
                session_id: "child_sess".into(),
                parent_session: "s_root".into(),
                root_session: "s_root".into(),
                depth: 1,
                started_at: "0".into(),
                ended_at: None,
                result: None,
                error: None,
                tool_calls: 0,
            })
            .await;
        // A child of that child is depth 2, same root.
        assert_eq!(
            svc.lineage("child_sess").await,
            ("s_root".to_string(), 2)
        );
    }

    #[tokio::test]
    async fn resolve_child_accepts_id_name_and_session() {
        let svc = SubagentService::new(EventHub::new());
        svc.catalog
            .add(Child {
                id: "sa_1".into(),
                name: "researcher".into(),
                label: "l".into(),
                task: "t".into(),
                status: ChildStatus::Running,
                session_id: "sess-1".into(),
                parent_session: "root".into(),
                root_session: "root".into(),
                depth: 1,
                started_at: "0".into(),
                ended_at: None,
                result: None,
                error: None,
                tool_calls: 0,
            })
            .await;
        assert_eq!(
            svc.resolve_child("root", "sa_1").await.unwrap().name,
            "researcher"
        );
        assert_eq!(
            svc.resolve_child("root", "researcher").await.unwrap().id,
            "sa_1"
        );
        assert_eq!(
            svc.resolve_child("root", "sess-1").await.unwrap().id,
            "sa_1"
        );
        // A different tree cannot address it.
        assert!(svc.resolve_child("other-root", "researcher").await.is_none());
    }

    #[tokio::test]
    async fn wait_returns_the_settled_outcome() {
        let svc = Arc::new(SubagentService::new(EventHub::new()));
        let (tx, _rx) = watch::channel(None);
        svc.outcomes.write().await.insert("c1".into(), tx.clone());
        let svc2 = svc.clone();
        let waiter = tokio::spawn(async move {
            svc2.wait_for("c1", std::time::Duration::from_secs(5)).await
        });
        // Let the waiter subscribe before the outcome lands.
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        tx.send(Some(ChildOutcome {
            status: ChildStatus::Done,
            result: "the answer".into(),
            error: None,
        }))
        .unwrap();
        let outcome = waiter.await.unwrap().expect("outcome");
        assert_eq!(outcome.result, "the answer");
        assert_eq!(outcome.status, ChildStatus::Done);
    }

    #[tokio::test]
    async fn wait_times_out_cleanly() {
        let svc = SubagentService::new(EventHub::new());
        let (tx, _rx) = watch::channel(None);
        svc.outcomes.write().await.insert("c1".into(), tx);
        let out = svc
            .wait_for("c1", std::time::Duration::from_millis(100))
            .await;
        assert!(out.is_none(), "timeout returns None, never hangs");
    }

    #[tokio::test]
    async fn wait_on_an_unknown_child_returns_none() {
        let svc = SubagentService::new(EventHub::new());
        assert!(svc
            .wait_for("nope", std::time::Duration::from_millis(50))
            .await
            .is_none());
    }

    #[tokio::test]
    async fn spawn_beyond_the_depth_cap_is_refused() {
        // 注入隔离根的 store：否则 spawn 回退 `SessionStore::new()`，会把
        // 子会话 stub 写进用户真实的 `~/.parable/sessions`。
        let dir = std::env::temp_dir().join("parable-subagent-depth-cap");
        let _ = std::fs::remove_dir_all(&dir);
        let store = Arc::new(crate::session::SessionStore::with_root(dir.clone()));
        let svc = SubagentService::new(EventHub::new()).with_store(store);
        // A starter that never runs: the spawn call itself is what we test.
        struct NoopStarter;
        #[async_trait::async_trait]
        impl crate::tools::TurnStarter for NoopStarter {
            async fn start_child(
                &self,
                _session_id: &str,
                _prompt: &str,
                _model: &str,
            ) -> Result<String, HarnessError> {
                Ok("t".into())
            }
        }
        let starter: Arc<dyn crate::tools::TurnStarter> = Arc::new(NoopStarter);

        // Walk the tree down to the cap.
        let mut parent = "root".to_string();
        for depth in 1..=crate::subagent::MAX_DEPTH {
            let id = svc
                .spawn(
                    starter.clone(),
                    &parent,
                    ".",
                    SpawnRequest {
                        label: format!("l{depth}"),
                        name: None,
                        task: "t".into(),
                        cwd: None,
                        seed_history: false,
                        model: String::new(),
                        system_prompt: String::new(),
                        tools: Vec::new(),
                        delivery: Some(Delivery::Parent),
                    },
                )
                .await
                .expect("spawn inside the cap must work");
            let child = svc.catalog.get(&id).await.expect("child exists");
            assert_eq!(child.depth, depth);
            assert_eq!(child.root_session, "root");
            parent = child.session_id;
        }
        // One more level is refused with a clear message.
        let err = svc
            .spawn(
                starter,
                &parent,
                ".",
                SpawnRequest {
                    label: "too deep".into(),
                    name: None,
                    task: "t".into(),
                    cwd: None,
                    seed_history: false,
                    model: String::new(),
                    system_prompt: String::new(),
                    tools: Vec::new(),
                    delivery: Some(Delivery::Parent),
                },
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("depth limit"), "got: {err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn delivery_round_trips() {
        let d: Delivery = serde_json::from_str("\"parent\"").unwrap();
        assert_eq!(d, Delivery::Parent);
        let d: Delivery = serde_json::from_str("\"caller\"").unwrap();
        assert_eq!(d, Delivery::Caller);
    }
}
