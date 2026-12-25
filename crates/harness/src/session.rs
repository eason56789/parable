//! Session persistence.
//!
//! Deliberate deviation from the original spec: this is a JSON-file store under
//! `~/.parable/sessions/`, not SQLite. rusqlite with the `bundled` feature drags
//! in a C toolchain on Windows for data volumes that are tiny on a local box.
//! The API surface here is what the rest of the code sees, so swapping in SQLite
//! later touches only this module.

use crate::config::Config;
use crate::error::HarnessError;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::Mutex;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredMessage {
    pub role: String,
    /// Neutral message parts, stored as JSON so any provider can rebuild them.
    pub parts: Value,
    /// Tool-card render payloads, aligned with the tool results in `parts`.
    /// Lets the UI rebuild the exact cards it showed when the turn ran.
    #[serde(default)]
    pub displays: Vec<Value>,
    /// 产生这条消息的 turn（t_xxx）。前端用它把「本轮文件改动摘要条」
    /// 精确放回它所属的回合末尾；旧会话数据没有此字段，按空串兼容。
    #[serde(default)]
    pub turn: String,
    /// 系统注入、不该渲染给用户的消息（子代理结果投递等）。模型历史
    /// 照常包含它；/api/sessions/{id}/messages 对前端过滤掉。
    #[serde(default)]
    pub hidden: bool,
    /// 发起这条 user 消息的客户端 id（`ChatReq::rpc_id`）。
    ///
    /// dsh-Go 那类前端先本地画一条"发送中"的气泡，收到 `rpcId` 相同的
    /// 落库消息才把它消掉；命令行与定时任务不带，留空。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub rpc_id: String,
    #[serde(default)]
    pub created_at: u64,
}

#[derive(Debug, Clone, Default)]
pub struct ToolEdit {
    pub id: String,
    /// 这条工具调用归属的消息下标（assistant 消息），新增时可以指定挂在哪一步。
    pub step: Option<usize>,
    pub name: Option<String>,
    pub args: Option<Value>,
    pub result: Option<String>,
    pub is_error: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    pub workspace: String,
    pub created_at: u64,
    pub updated_at: u64,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub group: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub permission_mode: String,
    #[serde(default)]
    pub thinking_level: u32,
    /// 最近一轮的结局：""（还没跑过）| "ok" | "failed"。finalize_turn 记账，
    /// 侧栏会话状态小球按它上色（失败红 / 完成蓝）。
    #[serde(default)]
    pub outcome: String,
    /// 侧栏状态小球的「未读」位：状态变化（轮次收尾/提问）时置起，进会话
    /// 消费（PATCH dot=false）。彩色球按它显示；转圈是实时态不看它。
    #[serde(default)]
    pub dot: bool,
    /// 会话级系统提示词：非空时**整段替换**全局提示词（含 systemPromptRaw）。
    ///
    /// 空串 = 跟随全局，这是绝大多数会话的状态，老会话文件读进来也是空串，
    /// 不需要迁移。优先级：会话级 > 全局 raw > 全局附加说明。
    #[serde(default)]
    pub system_prompt: String,
    /// 极简模式：会话级开关。开启后使用精简系统提示词，且只暴露
    /// read_file / write_file / bash / glob / grep 五个基础工具。
    /// 老会话缺省 false，不需要迁移。
    #[serde(default)]
    pub minimal_mode: bool,
}

/// A message the user sent while a turn was already running.
///
/// `queue` is delivered at the next turn boundary; `steer` is injected at the
/// next model-step boundary of the turn that is currently running. Stored with
/// the session so a reload (or a late turn end) cannot silently lose the user's
/// text. This mirrors ZCode/dsh's inbox with two delivery modes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingInput {
    pub id: String,
    /// "queue" | "steer"
    pub kind: String,
    pub text: String,
    #[serde(default)]
    pub attachments: Vec<crate::agent::Attachment>,
    #[serde(default)]
    pub opts: crate::agent::TurnOptions,
    /// 引导没赶上步骤边界而回退为队列时的原因码（ZCode 风格：
    /// guide.noToolBoundary / guide.turnInterrupted / guide.turnFailed /
    /// guide.noActiveTurn / guide.attachments）。空串表示不是回退项。
    #[serde(default)]
    pub fallback_reason: String,
    #[serde(default)]
    pub created_at: u64,
}

fn default_queue_auto_drain() -> bool {
    true
}

/// 上下文压缩归档：一次压缩检查点折叠掉的原始消息完整快照（原样 StoredMessage，
/// 保留 parts / displays / turn / created_at / hidden），供前端「回看压缩前的原始
/// 对话」。存在 `Session.compactions` 里；老会话没有此字段，反序列化为空。
///
/// `created_at` 与摘要检查点消息的 `created_at` 同值（同一时刻写入），前端据此把
/// 时间线上的 `.cmpnote` 分隔条对到对应归档；多次压缩按发生顺序各存一份。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CompactionArchive {
    pub id: String,
    #[serde(default)]
    pub created_at: u64,
    /// 本次折叠掉的原始消息条数（= messages.len()）。
    #[serde(default)]
    pub folded: usize,
    /// 手动 `/compact` 还是自动压缩。
    #[serde(default)]
    pub manual: bool,
    /// 摘要预览（正文截短，仅列表/调试用）。
    #[serde(default)]
    pub summary: String,
    /// 被折叠的原始消息（完整保留）。
    #[serde(default)]
    pub messages: Vec<StoredMessage>,
}

/// 把一次压缩折叠掉的原始消息归档进 `s.compactions`，返回 (archive_id, created_at)。
/// created_at 会避开已有归档的时间戳，并复用为摘要检查点消息的 created_at。
fn push_compaction_archive(
    s: &mut Session,
    folded_msgs: Vec<StoredMessage>,
    summary_body: &str,
    manual: bool,
    created_at: u64,
) -> (String, u64) {
    let mut ts = created_at;
    while s.compactions.iter().any(|c| c.created_at == ts) {
        ts += 1;
    }
    let id = format!("cmp_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
    let preview: String = summary_body.chars().take(280).collect();
    let folded = folded_msgs.len();
    s.compactions.push(CompactionArchive {
        id: id.clone(),
        created_at: ts,
        folded,
        manual,
        summary: preview,
        messages: folded_msgs,
    });
    (id, ts)
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Session {
    #[serde(flatten)]
    pub meta: SessionSummary,
    #[serde(default)]
    pub messages: Vec<StoredMessage>,
    /// Inputs waiting for delivery: queued next turns and steering for the
    /// active turn. Old session files simply load with an empty list.
    #[serde(default)]
    pub pending: Vec<PendingInput>,
    /// 队列是否在当前轮结束后自动发送下一条（ZCode queueAutoDrain）。
    /// 用户取消/出错且还有待发送消息时会被暂停，由用户点「恢复」继续。
    #[serde(default = "default_queue_auto_drain")]
    pub queue_auto_drain: bool,
    #[serde(default)]
    pub usage: UsageTotals,
    /// Persistent goal for this session (`/goal`). Lives and dies with the
    /// session; the agent loop consults it after every turn.
    #[serde(default)]
    pub goal: Option<GoalState>,
    /// Shared Agent Teams board for the tree rooted at this session.
    /// Lives and dies with the session; children reach it through their root.
    #[serde(default)]
    pub team: Option<crate::team::TeamState>,
    /// Editable mind maps shown on the team page. Root-scoped like `team`;
    /// children reach them through their root. Old sessions load with None.
    #[serde(default)]
    pub mindmaps: Option<crate::mindmap::MindMapState>,
    /// Per-turn model/usage snapshots keyed by turn id, used by the message
    /// cost popover (model name, speed, TTFT, token breakdown, cost).
    #[serde(default)]
    pub turn_stats: std::collections::BTreeMap<String, TurnStats>,
    /// 计划模式状态（探索 → 提交计划 → 审阅/批准/修改 → 执行）。
    /// 老会话没有此字段，默认 None，读取时按空计划处理。
    #[serde(default)]
    pub plan: Option<PlanState>,
    /// 上下文压缩归档（每次压缩折叠掉的原始消息），老会话默认空。
    #[serde(default)]
    pub compactions: Vec<CompactionArchive>,
}

/// Per-turn usage snapshot persisted alongside the session so every assistant
/// bubble can show its own model, speed, TTFT and token/cost breakdown after a
/// reload. Old sessions simply default to an empty map.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct TurnStats {
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub provider_id: String,
    #[serde(default)]
    pub provider_name: String,
    /// Snapshot of whether this turn's provider is DeepSeek (by provider id,
    /// name or api.deepseek.com base URL) — not guessed in the browser.
    #[serde(default)]
    pub deepseek_provider: bool,
    #[serde(default)]
    pub ts: u64,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_read: u64,
    #[serde(default)]
    pub cache_write: u64,
    #[serde(default)]
    pub tps: f64,
    #[serde(default)]
    pub ttft_ms: u64,
    #[serde(default)]
    pub wall_ms: u64,
    #[serde(default)]
    pub model_ms: u64,
    #[serde(default)]
    pub tool_ms: u64,
    #[serde(default)]
    pub context_used: u64,
    #[serde(default)]
    pub context_limit: u64,
}

/// A persistent objective, per dsh/zcode: one goal per session, a small state
/// machine, and a round budget so the auto-continuation cannot run forever.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoalState {
    pub objective: String,
    /// "active" | "paused" | "complete"
    pub status: String,
    #[serde(default)]
    pub rounds: u32,
    #[serde(default = "goal_max_rounds")]
    pub max_rounds: u32,
    /// Consecutive judge rounds with the same reason — 3 in a row means stuck.
    #[serde(default)]
    pub stalls: u32,
    #[serde(default)]
    pub last_reason: String,
    #[serde(default)]
    pub updated_at: u64,
}

fn goal_max_rounds() -> u32 {
    32
}

/// 计划模式里提交的一份计划（版本化保留：修订后旧版本不删除）。
///
/// `status` 语义：
/// - `pending`：已提交，等待用户批准；
/// - `approved`：用户已批准，随后退出计划模式进入执行；
/// - `changes_requested`：用户要求修改，反馈写在 `feedback`，agent 在计划
///   模式内修订并提交下一个版本。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PlanVersion {
    pub version: u32,
    pub markdown: String,
    pub status: String,
    #[serde(default)]
    pub feedback: String,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub updated_at: u64,
}

/// 会话级计划模式状态：草稿/版本都跟着会话落盘，刷新、重启、切会话可恢复。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PlanState {
    /// 是否仍处于计划模式（批准/退出后置 false）。
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub versions: Vec<PlanVersion>,
    /// `versions` 中当前版本的下标。
    #[serde(default)]
    pub current: usize,
}

impl PlanState {
    /// 当前版本引用（无版本时返回 None）。
    pub fn current_version(&self) -> Option<&PlanVersion> {
        self.versions.get(self.current)
    }

    /// 追加一个新版本，状态 pending，返回新版本号。
    pub fn push_version(&mut self, markdown: String) -> u32 {
        let now = crate::event::now_ms();
        let version = (self.versions.len() as u32) + 1;
        self.versions.push(PlanVersion {
            version,
            markdown,
            status: "pending".into(),
            feedback: String::new(),
            created_at: now,
            updated_at: now,
        });
        self.current = self.versions.len() - 1;
        version
    }
}

impl GoalState {
    pub fn new(objective: &str) -> Self {
        Self {
            objective: objective.to_string(),
            status: "active".into(),
            rounds: 0,
            max_rounds: goal_max_rounds(),
            stalls: 0,
            last_reason: String::new(),
            updated_at: crate::event::now_ms(),
        }
    }

    pub fn is_active(&self) -> bool {
        self.status == "active"
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct UsageTotals {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub turns: u64,
    pub steps: u64,
    pub wall_ms: u64,
    /// 最近一次模型请求的上下文占用（system + tools + messages 的 token 估计）。
    ///
    /// 与 `input_tokens` 的语义不同：后者是整轮所有模型调用**累加**的计费量，
    /// 一轮里十几次工具调用会把它堆到上下文窗口的数倍；这里只保留最后一次
    /// 请求的真实大小，供上下文环/百分比使用。旧会话没有此字段，按 0 兼容。
    #[serde(default)]
    pub ctx_used: u64,
    /// 最近一次记录的上下文构成（重启后回填状态栏用）。
    #[serde(default)]
    pub ctx_system: u64,
    #[serde(default)]
    pub ctx_tools: u64,
    #[serde(default)]
    pub ctx_messages: u64,
    /// 会话最近一次平滑输出速度（tok/s）。
    #[serde(default)]
    pub tps: f64,
    /// 会话首次观测到的首 token 延迟（ms）。
    #[serde(default)]
    pub ttft_ms: u64,
    /// 会话累计模型流耗时 / 工具执行耗时（ms）。
    #[serde(default)]
    pub model_ms: u64,
    #[serde(default)]
    pub tool_ms: u64,
}

/// 一轮收尾时同步写入会话文件的遥测字段（累计口径，与内存 SessStats 一致）。
#[derive(Debug, Clone, Default)]
pub struct SessionTelemetry {
    pub tps: f64,
    pub ttft_ms: u64,
    pub model_ms: u64,
    pub tool_ms: u64,
    pub ctx_system: u64,
    pub ctx_tools: u64,
    pub ctx_messages: u64,
}

impl Default for SessionSummary {
    fn default() -> Self {
        Self {
            id: String::new(),
            title: String::new(),
            workspace: String::new(),
            created_at: crate::event::now_ms(),
            updated_at: crate::event::now_ms(),
            pinned: false,
            archived: false,
            system_prompt: String::new(),
            group: String::new(),
            model: String::new(),
            permission_mode: "ask".into(),
            thinking_level: 2,
            outcome: String::new(),
            dot: false,
            minimal_mode: false,
        }
    }
}

/// 会话常驻缓存：键为会话 id，值为整份 `Session`（含全部消息）。
///
/// 之前这里是裸 `HashMap`，只进不出：`load()` 每从盘上读一个会话就整份塞进来，
/// 且此后永不释放。而消息检索、重启回填统计、整库导出这些**批量遍历**路径会
/// 顺带把每个会话都 `load()` 一遍——它们只想看一眼内容，却把全部会话（含截图
/// base64）永久留在了进程内存里。会话攒得越多、单会话越长，RSS 只涨不跌。
///
/// 现在改成有界 LRU：最多保留 `SESSION_CACHE_MAX` 个会话，超出后淘汰最久未用的
/// 条目。淘汰带 `SESSION_CACHE_GRACE` 宽限——只有超过宽限期没被碰过的条目才会
/// 被选中，刚 `load()` 进来、马上要被改写并落盘的会话不会被并发淘汰掉（那会让
/// 写路径的 `get_mut` 落空）。
struct SessionCache {
    map: HashMap<String, CacheSlot>,
    tick: u64,
}

struct CacheSlot {
    session: Session,
    last_used: u64,
    last_used_at: std::time::Instant,
}

/// 常驻内存的会话数上限。桌面端同时活跃的会话通常 1~3 个，8 个足够热。
const SESSION_CACHE_MAX: usize = 8;

/// 淘汰宽限期：最近被访问过的条目即使超出上限也暂不淘汰。
const SESSION_CACHE_GRACE: std::time::Duration = std::time::Duration::from_secs(30);

impl SessionCache {
    fn new() -> Self {
        Self { map: HashMap::new(), tick: 0 }
    }

    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.wrapping_add(1);
        self.tick
    }

    fn contains_key(&self, id: &str) -> bool {
        self.map.contains_key(id)
    }

    /// 只读命中（不刷新 LRU）：批量只读路径用，不会把条目"焐热"。
    fn peek(&self, id: &str) -> Option<&Session> {
        self.map.get(id).map(|slot| &slot.session)
    }

    fn touch(&mut self, id: &str) {
        let tick = self.next_tick();
        if let Some(slot) = self.map.get_mut(id) {
            slot.last_used = tick;
            slot.last_used_at = std::time::Instant::now();
        }
    }

    fn get(&mut self, id: &str) -> Option<&Session> {
        self.touch(id);
        self.map.get(id).map(|slot| &slot.session)
    }

    fn get_mut(&mut self, id: &str) -> Option<&mut Session> {
        self.touch(id);
        self.map.get_mut(id).map(|slot| &mut slot.session)
    }

    fn insert(&mut self, id: String, session: Session) {
        let tick = self.next_tick();
        self.map.insert(
            id,
            CacheSlot { session, last_used: tick, last_used_at: std::time::Instant::now() },
        );
        self.evict();
    }

    fn remove(&mut self, id: &str) -> Option<Session> {
        self.map.remove(id).map(|slot| slot.session)
    }

    /// 超出上限时按 LRU 淘汰。只淘汰超过宽限期未被访问的条目；若所有条目
    /// 都很新（宽限期内），宁可暂时超限也不淘汰——避免把正在用的会话踢掉。
    fn evict(&mut self) {
        while self.map.len() > SESSION_CACHE_MAX {
            let Some(victim) = self
                .map
                .iter()
                .filter(|(_, s)| s.last_used_at.elapsed() >= SESSION_CACHE_GRACE)
                .min_by_key(|(_, s)| s.last_used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            self.map.remove(&victim);
        }
    }
}

pub struct SessionStore {
    root: PathBuf,
    cache: Mutex<SessionCache>,
    /// Session metadata index: id -> (summary, file mtime, size).
    ///
    /// `list()` used to read and parse every session file on every call, but
    /// it only needs the summary. With dozens of long chats that is megabytes
    /// of JSON parsed per request — the dominant cost of `/api/sessions` and
    /// of the message search. This index keeps the summary plus the file
    /// stamp it was derived from, so a file that changed on disk is re-read.
    meta_index: Mutex<HashMap<String, MetaEntry>>,
    /// Per-session searchable text, memoised by file stamp.
    text_index: Mutex<HashMap<String, TextEntry>>,
    /// Per-root team-board locks (T-01)：看板是「读-改-写」整板落盘，两个并发
    /// 请求各读半板再回写会互相覆盖；按根会话一把锁把整段临界区串起来。
    team_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// Per-root mind-map locks; same read-modify-write protection as team_locks.
    mindmap_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

#[derive(Clone)]
struct MetaEntry {
    summary: SessionSummary,
    /// Seconds + nanoseconds of the file's last modification.
    mtime: (u64, u32),
    len: u64,
    /// When the file was last stamped — bounds how stale the entry may be.
    checked_at: std::time::Instant,
}

/// How long a session-meta index entry is trusted without re-stat'ing the file.
const META_TTL: std::time::Duration = std::time::Duration::from_millis(750);

#[derive(Clone)]
struct TextEntry {
    stamp: ((u64, u32), u64),
    /// Cached text size in bytes — used for the LRU budget.
    bytes: usize,
    /// Last time this entry was served (LRU ordering).
    touched: std::time::Instant,
    items: Vec<(usize, String, String)>,
}

/// Upper bound on the searchable-text cache, in bytes of raw message text.
///
/// The cache holds one copy of every session's message bodies; without a cap
/// it grows with the archive (3.6 MB of session files → ~8 MB of RSS). 4 MB
/// keeps the recent chats hot while bounding the footprint.
const TEXT_CACHE_MAX_BYTES: usize = 4 * 1024 * 1024;

/// Drop least-recently-used entries until the cached text fits the budget.
///
/// The newest entry is never evicted on its own (the caller just inserted it),
/// so the cache always keeps at least the session being searched.
fn evict_text_cache(idx: &mut HashMap<String, TextEntry>, budget: usize) {
    let mut total: usize = idx.values().map(|e| e.bytes).sum();
    while total > budget && idx.len() > 1 {
        let Some(lru) = idx
            .iter()
            .min_by_key(|(_, e)| e.touched)
            .map(|(k, _)| k.clone())
        else {
            break;
        };
        if let Some(e) = idx.remove(&lru) {
            total = total.saturating_sub(e.bytes);
        }
    }
}

impl SessionStore {
    pub fn new() -> Self {
        let root = Config::sessions_dir();
        let _ = std::fs::create_dir_all(&root);
        Self {
            root,
            cache: Mutex::new(SessionCache::new()),
            meta_index: Mutex::new(HashMap::new()),
            text_index: Mutex::new(HashMap::new()),
            team_locks: Mutex::new(HashMap::new()),
            mindmap_locks: Mutex::new(HashMap::new()),
        }
    }

    /// Store rooted at an explicit directory (tests, alternate data homes).
    pub fn with_root(root: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&root);
        Self {
            root,
            cache: Mutex::new(SessionCache::new()),
            meta_index: Mutex::new(HashMap::new()),
            text_index: Mutex::new(HashMap::new()),
            team_locks: Mutex::new(HashMap::new()),
            mindmap_locks: Mutex::new(HashMap::new()),
        }
    }

    fn path_for(&self, id: &str) -> PathBuf {
        self.root.join(format!("{id}.json"))
    }

    /// 外部传入 id 的入口（load/delete/exists/insert_full…）必须走这里：
    /// id 过不了校验就返回 None，绝不拼路径——否则含 `/`、`\`、`..` 的
    /// 恶意/异常 id 会借 `path_for` 拼出 store 根之外的路径，读写删都越界。
    /// `path_for` 本身保留给内部自生成 id 的调用（persist 用 s.meta.id）。
    fn checked_path_for(&self, id: &str) -> Option<PathBuf> {
        if is_valid_session_id(id) {
            Some(self.path_for(id))
        } else {
            None
        }
    }

    pub async fn create(&self, workspace: &str, title: &str) -> Session {
        let id = format!("s_{}", uuid::Uuid::new_v4().simple().to_string()[..12].to_string());
        let meta = SessionSummary {
            id: id.clone(),
            title: if title.is_empty() {
                "New chat".into()
            } else {
                title.to_string()
            },
            workspace: workspace.to_string(),
            ..Default::default()
        };
        let s = Session {
            meta,
            messages: Vec::new(),
            pending: Vec::new(),
            queue_auto_drain: true,
            usage: UsageTotals::default(),
            goal: None,
            team: None,
            mindmaps: None,
            turn_stats: Default::default(),
            plan: None,
            compactions: Vec::new(),
        };
        if let Err(e) = self.persist(&s).await {
            tracing::error!("session {}: persist failed: {e}", s.meta.id);
        }
        self.cache.lock().await.insert(id.clone(), s.clone());
        s
    }

    /// 复制一个会话（侧聊/辅助对话用）：历史消息按 `at` 截取后带过去，模型能当上下文用，
    /// 但侧边面板只显示 fork 之后的新消息。返回 (新会话, 实际复制的历史条数)。
    ///
    /// - `at`：排他结束下标。`Some(n)` 时只复制 `from.messages[..min(n, len)]`；
    ///   `None` 复制全部。返回值 `usize`（forked_at）即实际复制的历史条数。
    /// - `workspace`：为空（或全空白）时沿用源会话 `from.meta.workspace`；否则用传入值。
    pub async fn fork(&self, src: &str, workspace: &str, title: &str, at: Option<usize>) -> Option<(Session, usize)> {
        let from = self.load(src).await?;
        let ws = if workspace.trim().is_empty() {
            from.meta.workspace.clone()
        } else {
            workspace.to_string()
        };
        let mut s = self.create(&ws, title).await;
        let cutoff = at.unwrap_or(from.messages.len());
        let hist = cutoff.min(from.messages.len());
        s.messages = from.messages[..hist].to_vec();
        s.turn_stats = from.turn_stats.clone();
        s.meta.model = from.meta.model.clone();
        s.meta.permission_mode = from.meta.permission_mode.clone();
        s.meta.thinking_level = from.meta.thinking_level;
        s.meta.minimal_mode = from.meta.minimal_mode;
        if let Err(e) = self.persist(&s).await {
            tracing::error!("session {}: fork persist failed: {e}", s.meta.id);
        }
        self.cache.lock().await.insert(s.meta.id.clone(), s.clone());
        Some((s, hist))
    }

    /// 原子落盘：临时文件 + rename（见 `crate::atomic_write`），失败返回错误由
    /// 调用方记录——静默丢写会让重载后的会话回退到旧状态。
    ///
    /// 调用纪律：所有「cache 锁内改内存」的写路径必须在**持有 cache 锁期间**
    /// 调用本方法（tokio Mutex 持锁跨 await 安全，persist 内部不碰 cache），
    /// 把「读-改-写-落盘」整体串行化——否则两个并发写方交错时，后完成内存
    /// 改动的一方可能拿着旧快照落盘，把磁盘上新快照回滚掉。
    async fn persist(&self, s: &Session) -> Result<(), HarnessError> {
        let p = self.path_for(&s.meta.id);
        let json = serde_json::to_string_pretty(s)
            .map_err(|e| HarnessError::Other(format!("session {}: serialize failed: {e}", s.meta.id)))?;
        std::fs::create_dir_all(&self.root)?;
        crate::atomic_write(&p, json.as_bytes())?;
        Ok(())
    }

    pub async fn load(&self, id: &str) -> Option<Session> {
        {
            let mut cache = self.cache.lock().await;
            if let Some(s) = cache.get(id) {
                return Some(s.clone());
            }
        }
        // 非法 id（含路径分隔符/点等）直接当「不存在」：不碰磁盘，也不会
        // 走到下面的 .corrupt 备份逻辑去动 store 根之外的文件。
        let p = self.checked_path_for(id)?;
        let text = std::fs::read_to_string(&p).ok()?;
        match serde_json::from_str::<Session>(&text) {
            Ok(s) => {
                self.cache.lock().await.insert(id.to_string(), s.clone());
                Some(s)
            }
            Err(e) => {
                // 损坏文件处理：改名备份原始数据（rename 失败就留在原地），
                // 返回 None。这样后续 or_insert_with/重建只会生成空会话，
                // 不会覆盖丢失的原始记录。
                let ts = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let mut bak = p.clone().into_os_string();
                bak.push(format!(".corrupt-{ts}"));
                let backup = PathBuf::from(bak);
                match std::fs::rename(&p, &backup) {
                    Ok(()) => tracing::error!(
                        "session {id}: corrupt file ({e}); backed up to {}",
                        backup.display()
                    ),
                    Err(be) => tracing::error!(
                        "session {id}: corrupt file ({e}); backup rename failed: {be}, file left in place"
                    ),
                }
                None
            }
        }
    }

    /// 只读加载：命中常驻缓存就复用；否则直接读盘解析，但**不写回缓存**。
    ///
    /// 批量遍历路径（全量消息检索、启动时回填统计、整库导出）必须走这里：
    /// 它们只是想读一眼内容，不该因此把几百个会话常驻进进程内存。
    /// 与 `load()` 的唯一区别就是不 insert；不负责损坏文件改名备份（那是
    /// 正常打开路径的职责，批量只读不该有副作用）。
    pub async fn load_readonly(&self, id: &str) -> Option<Session> {
        {
            let cache = self.cache.lock().await;
            if let Some(s) = cache.peek(id) {
                return Some(s.clone());
            }
        }
        let p = self.checked_path_for(id)?;
        let text = std::fs::read_to_string(&p).ok()?;
        serde_json::from_str::<Session>(&text).ok()
    }

    /// 会话是否已存在（内存 cache 或磁盘文件），供 schedule 的
    /// `Target::Existing` 校验，避免把任务投进幽灵会话。
    pub async fn exists(&self, id: &str) -> bool {
        if self.cache.lock().await.contains_key(id) {
            return true;
        }
        self.checked_path_for(id)
            .map(|p| p.exists())
            .unwrap_or(false)
    }

    /// dsh's archived-session gate: cheap check used by start_turn so an
    /// archived session never runs another model step.
    pub async fn is_archived(&self, id: &str) -> bool {
        {
            let mut cache = self.cache.lock().await;
            if let Some(s) = cache.get(id) {
                return s.meta.archived;
            }
        }
        self.load(id).await.map(|s| s.meta.archived).unwrap_or(false)
    }

    /// List session summaries, optionally filtered by a title substring.
    ///
    /// Uses the metadata index: a session file is parsed only when it is new
    /// or its mtime/size changed. Without this the sidebar (and the message
    /// search that calls `list()`) re-parsed every chat on every request.
    pub async fn list(&self, query: &str) -> Vec<SessionSummary> {
        let mut out = Vec::new();
        let q = query.to_lowercase();
        if let Ok(rd) = std::fs::read_dir(&self.root) {
            for e in rd.flatten() {
                let p = e.path();
                if p.extension().and_then(|x| x.to_str()) != Some("json") {
                    continue;
                }
                let Some(summary) = self.summary_for(&p).await else {
                    continue;
                };
                if !q.is_empty() && !summary.title.to_lowercase().contains(&q) {
                    continue;
                }
                out.push(summary);
            }
        }
        out.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then(b.updated_at.cmp(&a.updated_at))
        });
        out
    }

    /// Summary for one session file, memoised by (mtime, size).
    ///
    /// The file stamp check costs one `stat` per session, which on Windows is
    /// not free (64 sessions ≈ 1ms). A short-lived cache skips even that:
    /// within the TTL the index is trusted, after it every file is re-stamped.
    async fn summary_for(&self, path: &Path) -> Option<SessionSummary> {
        let id = path.file_stem()?.to_str()?.to_string();

        // Fast path: index entry still within TTL -> trust it.
        {
            let idx = self.meta_index.lock().await;
            if let Some(e) = idx.get(&id) {
                if e.checked_at.elapsed() < META_TTL {
                    return Some(e.summary.clone());
                }
            }
        }

        let meta = std::fs::metadata(path).ok()?;
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| (d.as_secs(), d.subsec_nanos()))
            .unwrap_or((0, 0));
        let len = meta.len();

        // Stamped but the file changed since indexing -> re-read.
        {
            let mut idx = self.meta_index.lock().await;
            if let Some(e) = idx.get(&id) {
                if e.mtime == mtime && e.len == len {
                    let mut e = e.clone();
                    e.checked_at = std::time::Instant::now();
                    let out = e.summary.clone();
                    idx.insert(id.clone(), e);
                    return Some(out);
                }
            }
        }

        // Parse only the metadata fields. The file is `#[serde(flatten)]`-ed
        // meta + messages, so we scan the head of the JSON for the summary
        // keys instead of materialising every message.
        let text = std::fs::read_to_string(path).ok()?;
        let summary = match serde_json::from_str::<Session>(&text) {
            Ok(s) => s.meta,
            Err(_) => parse_summary_head(&text)?,
        };
        self.meta_index.lock().await.insert(
            id,
            MetaEntry {
                summary: summary.clone(),
                mtime,
                len,
                checked_at: std::time::Instant::now(),
            },
        );
        Some(summary)
    }

    pub async fn append_message(&self, id: &str, msg: StoredMessage) -> Result<(), HarnessError> {
        // 仅当内存 cache 已有、或磁盘文件存在时才允许追加——拒绝为不存在的
        // 会话凭空创建文件（幽灵会话，schedule 投递错目标时尤其危险）。
        if !self.cache.lock().await.contains_key(id) {
            self.load(id)
                .await
                .ok_or_else(|| HarnessError::NotFound(format!("session {id}")))?;
        }
        let mut cache = self.cache.lock().await;
        let s = cache
            .get_mut(id)
            .ok_or_else(|| HarnessError::NotFound(format!("session {id}")))?;
        let prev_updated_at = s.meta.updated_at;
        s.messages.push(msg);
        s.meta.updated_at = crate::event::now_ms();
        // 持锁落盘：不提前 drop(cache)，把「读-改-写-落盘」整段放进同一把
        // cache 锁里——两个并发写方再怎么交错，最后完成写的快照必然最后
        // 落盘，磁盘不会被旧快照回滚。tokio Mutex 持锁跨 await 是安全的
        // （persist 内部不再碰 cache，无死锁）。persist 失败上抛，与
        // insert_pending 一致；调用方 agent.rs 按 saved.is_ok() 决定是否
        // 发 step.persisted，落盘失败不发事件。
        let snapshot = s.clone();
        if let Err(e) = self.persist(&snapshot).await {
            // 落盘失败：回滚刚 push 进缓存的条目与 updated_at，避免脏缓存
            // 在下次写盘时把这条孤儿消息带回磁盘（CONC-3）。
            s.messages.pop();
            s.meta.updated_at = prev_updated_at;
            return Err(e);
        }
        Ok(())
    }

    /// Inputs waiting for delivery in a session. Missing/never-opened sessions
    /// resolve as an empty list, not an error: the queue dock can poll safely.
    pub async fn pending(&self, id: &str) -> Vec<PendingInput> {
        self.load(id)
            .await
            .map(|s| s.pending)
            .unwrap_or_default()
    }

    pub async fn add_pending(&self, id: &str, item: PendingInput) -> Result<(), HarnessError> {
        self.insert_pending(id, item, false).await
    }

    /// Put an item back at the front after a failed queue drain, preserving FIFO.
    pub async fn add_pending_front(&self, id: &str, item: PendingInput) -> Result<(), HarnessError> {
        self.insert_pending(id, item, true).await
    }

    async fn insert_pending(
        &self,
        id: &str,
        item: PendingInput,
        front: bool,
    ) -> Result<(), HarnessError> {
        if !self.cache.lock().await.contains_key(id) {
            self.load(id)
                .await
                .ok_or_else(|| HarnessError::NotFound(format!("session {id}")))?;
        }
        let mut cache = self.cache.lock().await;
        let s = cache
            .get_mut(id)
            .ok_or_else(|| HarnessError::NotFound(format!("session {id}")))?;
        if front {
            s.pending.insert(0, item);
        } else {
            s.pending.push(item);
        }
        s.meta.updated_at = crate::event::now_ms();
        // 持锁落盘（同 append_message 的串行化纪律），失败照旧上抛。
        let snapshot = s.clone();
        self.persist(&snapshot).await?;
        Ok(())
    }

    /// Atomically take up to `limit` pending items of one kind (FIFO).
    pub async fn take_pending(&self, id: &str, kind: &str, limit: usize) -> Vec<PendingInput> {
        if !self.cache.lock().await.contains_key(id) && self.load(id).await.is_none() {
            return Vec::new();
        }
        let mut cache = self.cache.lock().await;
        let Some(s) = cache.get_mut(id) else {
            return Vec::new();
        };
        let mut taken = Vec::new();
        s.pending.retain(|p| {
            if p.kind == kind && taken.len() < limit {
                taken.push(p.clone());
                false
            } else {
                true
            }
        });
        if taken.is_empty() {
            return taken;
        }
        s.meta.updated_at = crate::event::now_ms();
        // 持锁落盘。返回类型是 Vec 无法上抛错误，失败仍记日志——但落盘
        // 已与改内存串行化，不会再被并发写方回滚。
        let snapshot = s.clone();
        if let Err(e) = self.persist(&snapshot).await {
            tracing::error!("session {id}: persist pending take failed: {e}");
        }
        taken
    }

    pub async fn remove_pending(&self, id: &str, pending_id: &str) -> Option<PendingInput> {
        if !self.cache.lock().await.contains_key(id) && self.load(id).await.is_none() {
            return None;
        }
        let mut cache = self.cache.lock().await;
        let s = cache.get_mut(id)?;
        let pos = s.pending.iter().position(|p| p.id == pending_id)?;
        let item = s.pending.remove(pos);
        s.meta.updated_at = crate::event::now_ms();
        // 持锁落盘（返回 Option 无法上抛，失败仍记日志）。
        let snapshot = s.clone();
        if let Err(e) = self.persist(&snapshot).await {
            tracing::error!("session {id}: persist pending removal failed: {e}");
        }
        Some(item)
    }

    pub async fn update_pending_text(
        &self,
        id: &str,
        pending_id: &str,
        text: &str,
    ) -> Option<PendingInput> {
        if !self.cache.lock().await.contains_key(id) && self.load(id).await.is_none() {
            return None;
        }
        let mut cache = self.cache.lock().await;
        let s = cache.get_mut(id)?;
        let item = s.pending.iter_mut().find(|p| p.id == pending_id)?;
        item.text = text.to_string();
        let updated = item.clone();
        s.meta.updated_at = crate::event::now_ms();
        // 持锁落盘（返回 Option 无法上抛，失败仍记日志）。
        let snapshot = s.clone();
        if let Err(e) = self.persist(&snapshot).await {
            tracing::error!("session {id}: persist pending edit failed: {e}");
        }
        Some(updated)
    }

    /// 把引导项回退成普通队列项，并记下原因码。
    pub async fn promote_steer_to_queue(&self, id: &str, reason: &str) -> Vec<PendingInput> {
        if !self.cache.lock().await.contains_key(id) && self.load(id).await.is_none() {
            return Vec::new();
        }
        let mut cache = self.cache.lock().await;
        let Some(s) = cache.get_mut(id) else {
            return Vec::new();
        };
        let mut changed = Vec::new();
        for p in &mut s.pending {
            if p.kind == "steer" {
                p.kind = "queue".into();
                if p.fallback_reason.is_empty() && !reason.is_empty() {
                    p.fallback_reason = reason.to_string();
                }
                changed.push(p.clone());
            }
        }
        if changed.is_empty() {
            return changed;
        }
        s.meta.updated_at = crate::event::now_ms();
        // 持锁落盘（返回 Vec 无法上抛，失败仍记日志）。
        let snapshot = s.clone();
        if let Err(e) = self.persist(&snapshot).await {
            tracing::error!("session {id}: persist steer fallback failed: {e}");
        }
        changed
    }

    /// 读取队列自动推进开关。未知会话默认 true（与 ZCode 默认一致）。
    pub async fn queue_auto_drain(&self, id: &str) -> bool {
        self.load(id)
            .await
            .map(|s| s.queue_auto_drain)
            .unwrap_or(true)
    }

    pub async fn set_queue_auto_drain(&self, id: &str, on: bool) -> bool {
        if !self.cache.lock().await.contains_key(id) && self.load(id).await.is_none() {
            return false;
        }
        let mut cache = self.cache.lock().await;
        let Some(s) = cache.get_mut(id) else { return false };
        if s.queue_auto_drain == on {
            return true;
        }
        s.queue_auto_drain = on;
        s.meta.updated_at = crate::event::now_ms();
        let snapshot = s.clone();
        if let Err(e) = self.persist(&snapshot).await {
            tracing::error!("session {id}: persist queue_auto_drain failed: {e}");
        }
        true
    }

    /// 按 id 原子取出一条待发送项（用于「立即发送」）。
    pub async fn take_pending_by_id(&self, id: &str, pending_id: &str) -> Option<PendingInput> {
        if !self.cache.lock().await.contains_key(id) && self.load(id).await.is_none() {
            return None;
        }
        let mut cache = self.cache.lock().await;
        let s = cache.get_mut(id)?;
        let pos = s.pending.iter().position(|p| p.id == pending_id)?;
        let item = s.pending.remove(pos);
        s.meta.updated_at = crate::event::now_ms();
        let snapshot = s.clone();
        if let Err(e) = self.persist(&snapshot).await {
            tracing::error!("session {id}: persist pending take-by-id failed: {e}");
        }
        Some(item)
    }

    /// 把一条待发送消息移动到同类型另一条之前（before=None 表示移到该类型末尾）。
    /// 与 ZCode reorderQueueItem 一致：只调整顺序，不改变 kind/内容。
    pub async fn reorder_pending(
        &self,
        id: &str,
        pending_id: &str,
        before_id: Option<&str>,
    ) -> bool {
        if !self.cache.lock().await.contains_key(id) && self.load(id).await.is_none() {
            return false;
        }
        let mut cache = self.cache.lock().await;
        let Some(s) = cache.get_mut(id) else { return false };
        let Some(pos) = s.pending.iter().position(|p| p.id == pending_id) else {
            return false;
        };
        let kind = s.pending[pos].kind.clone();
        // 只能与同 kind 的项换序；引导项和队列项各自保持相对顺序。
        if let Some(bid) = before_id {
            let Some(bt) = s.pending.iter().position(|p| p.id == bid) else {
                return false;
            };
            if s.pending[bt].kind != kind || bt == pos {
                return false;
            }
        }
        let item = s.pending.remove(pos);
        match before_id {
            Some(bid) => {
                let Some(bt) = s.pending.iter().position(|p| p.id == bid) else {
                    s.pending.push(item);
                    return false;
                };
                s.pending.insert(bt, item);
            }
            None => {
                // 插到同 kind 最后一项之后（如果它是唯一一条就保持原位）。
                let last = s.pending.iter().rposition(|p| p.kind == kind);
                match last {
                    Some(i) => s.pending.insert(i + 1, item),
                    None => s.pending.push(item),
                }
            }
        }
        s.meta.updated_at = crate::event::now_ms();
        let snapshot = s.clone();
        if let Err(e) = self.persist(&snapshot).await {
            tracing::error!("session {id}: persist pending reorder failed: {e}");
        }
        true
    }

    /// 整份写入一个会话（导入路径用）。
    ///
    /// 与 `create()` 的区别：ID、标题、消息、用量全部由调用方给全——导入要
    /// 保留原始消息与统计，而不是造一个空壳。调用方负责先解决 ID 冲突；
    /// 这里再做最后一道防线（空 ID、已存在的 ID 一律拒绝），绝不覆盖本地会话。
    pub async fn insert_full(&self, s: Session) -> Result<(), HarnessError> {
        let id = s.meta.id.trim().to_string();
        if id.is_empty() {
            return Err(HarnessError::Other("session id is empty".into()));
        }
        // 导入的 id 是外部输入：过不了路径校验（含分隔符/点等）一律拒绝，
        // 否则 persist 会把整份会话写到 store 根之外。
        if !is_valid_session_id(&id) {
            return Err(HarnessError::Other(format!(
                "session id {id:?} contains characters that are not allowed"
            )));
        }
        if self.path_for(&id).exists() {
            return Err(HarnessError::Other(format!(
                "session {id} already exists; refusing to overwrite"
            )));
        }
        let mut s = s;
        if s.meta.created_at == 0 {
            s.meta.created_at = crate::event::now_ms();
        }
        s.meta.updated_at = crate::event::now_ms();
        self.persist(&s).await?;
        self.cache.lock().await.insert(id, s);
        Ok(())
    }

    pub async fn update_meta(&self, id: &str, f: impl FnOnce(&mut SessionSummary)) -> Result<(), HarnessError> {
        // The cache is populated lazily (load on demand); a session that has
        // never been opened since process start must still be patchable, so
        // pull it in from disk first.
        if !self.cache.lock().await.contains_key(id) {
            self.load(id)
                .await
                .ok_or_else(|| HarnessError::NotFound(format!("session {id}")))?;
        }
        let mut cache = self.cache.lock().await;
        let s = cache
            .get_mut(id)
            .ok_or_else(|| HarnessError::NotFound(format!("session {id}")))?;
        f(&mut s.meta);
        s.meta.updated_at = crate::event::now_ms();
        // 持锁落盘，失败上抛：meta 改动（归档/置顶/未读点等）静默丢失同样
        // 会让重载后的会话回退到旧状态。
        let snapshot = s.clone();
        self.persist(&snapshot).await?;
        drop(cache);
        // 落盘成功后把摘要索引换成新 meta。
        //
        // 不更新的话，`summary_for` 在 META_TTL（750ms）内会直接返回旧摘要：
        // 用户改完会话标题 / 系统提示词、立刻刷新侧栏，看到的是改之前的样子。
        // 落盘已经完成，这里的 stamp 一定与文件一致，可以放心缓存。
        if let Ok(meta) = std::fs::metadata(self.path_for(id)) {
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| (d.as_secs(), d.subsec_nanos()))
                .unwrap_or((0, 0));
            self.meta_index.lock().await.insert(
                id.to_string(),
                MetaEntry {
                    summary: snapshot.meta.clone(),
                    mtime,
                    len: meta.len(),
                    checked_at: std::time::Instant::now(),
                },
            );
        }
        Ok(())
    }

    pub async fn add_usage(
        &self,
        id: &str,
        u: &crate::token::Usage,
        turns: u64,
        steps: u64,
        wall_ms: u64,
        ctx_used: u64,
        telemetry: &SessionTelemetry,
        turn_stats: Option<(&str, &TurnStats)>,
    ) {
        // cache 未命中先回源磁盘（照 update_meta 的兜底模式）。
        if !self.cache.lock().await.contains_key(id) {
            self.load(id).await;
        }
        let mut cache = self.cache.lock().await;
        if let Some(s) = cache.get_mut(id) {
            s.usage.input_tokens += u.input_tokens;
            s.usage.output_tokens += u.output_tokens;
            s.usage.cache_read += u.cache_read_input_tokens;
            s.usage.cache_write += u.cache_creation_input_tokens;
            s.usage.turns += turns;
            s.usage.steps += steps;
            s.usage.wall_ms += wall_ms;
            // 只覆盖不累加：它表示「最近一次请求」的窗口占用。
            if ctx_used > 0 {
                s.usage.ctx_used = ctx_used;
                s.usage.ctx_system = telemetry.ctx_system;
                s.usage.ctx_tools = telemetry.ctx_tools;
                s.usage.ctx_messages = telemetry.ctx_messages;
            }
            // 计时/速度是会话累计量，用 max 兜底避免 hydrate 缺失时把历史抹成 0。
            if telemetry.tps > 0.0 {
                s.usage.tps = telemetry.tps;
            }
            s.usage.ttft_ms = s.usage.ttft_ms.max(telemetry.ttft_ms);
            s.usage.model_ms = s.usage.model_ms.max(telemetry.model_ms);
            s.usage.tool_ms = s.usage.tool_ms.max(telemetry.tool_ms);
            if let Some((turn_id, stats)) = turn_stats {
                if !turn_id.is_empty() {
                    s.turn_stats.insert(turn_id.to_string(), stats.clone());
                }
            }
            // 持锁落盘（返回 () 无法上抛，失败仍记日志；内存侧已累计，
            // 下一次成功写会把补上后的总量一并落盘）。
            let snapshot = s.clone();
            if let Err(e) = self.persist(&snapshot).await {
                tracing::error!("session {id}: persist failed: {e}");
            }
        }
    }

    pub async fn delete(&self, id: &str) -> Result<(), HarnessError> {
        self.cache.lock().await.remove(id);
        // 非法 id 不可能对应本 store 里的文件：按「删除不存在的会话」处理
        // 返回 Ok（与现有语义一致），同时杜绝把路径拼到 store 根之外误删。
        let Some(p) = self.checked_path_for(id) else {
            return Ok(());
        };
        if p.exists() {
            std::fs::remove_file(p)?;
        }
        Ok(())
    }

    pub async fn messages(&self, id: &str) -> Vec<StoredMessage> {
        self.load(id).await.map(|s| s.messages).unwrap_or_default()
    }

    pub async fn turn_stats(&self, id: &str) -> std::collections::BTreeMap<String, TurnStats> {
        self.load(id).await.map(|s| s.turn_stats).unwrap_or_default()
    }

    /// Replace the text of the message at `idx`, or of the whole group
    /// `[idx, to)` when `to` is given.
    ///
    /// A rendered assistant bubble spans several stored messages (assistant
    /// steps interleaved with merged tool-result messages), and its visible
    /// text is the concatenation of every `Text` part in the group. Editing it
    /// must therefore fold all of that text into one blob — while preserving
    /// thinking / tool_use / tool_result parts, or the provider sees a dangling
    /// tool_result and rejects the replay.
    pub async fn edit_message_text(
        &self,
        id: &str,
        idx: usize,
        to: Option<usize>,
        text: &str,
    ) -> Result<(), HarnessError> {
        // cache 未命中先回源磁盘（照 update_meta 的兜底模式）。
        if !self.cache.lock().await.contains_key(id) {
            self.load(id)
                .await
                .ok_or_else(|| HarnessError::NotFound(format!("session {id}")))?;
        }
        let mut cache = self.cache.lock().await;
        let s = cache
            .get_mut(id)
            .ok_or_else(|| HarnessError::NotFound(format!("session {id}")))?;
        if idx >= s.messages.len() {
            return Err(HarnessError::NotFound(format!("message {idx}")));
        }
        let end = to.unwrap_or(idx + 1).clamp(idx + 1, s.messages.len());
        // Strip every Text part in the range, remember where the new text goes:
        // the last assistant message (fall back to the head of the range).
        let mut target = idx;
        for i in idx..end {
            let m = &mut s.messages[i];
            let key = if m.role == "user" { "User" } else { "Assistant" };
            let arr = m
                .parts
                .get(key)
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let kept = keep_non_text(arr);
            let mut obj = serde_json::Map::new();
            obj.insert(key.to_string(), serde_json::Value::Array(kept));
            m.parts = serde_json::Value::Object(obj);
            if m.role == "assistant" {
                target = i;
            }
        }
        let m = &mut s.messages[target];
        let key = if m.role == "user" { "User" } else { "Assistant" };
        if let Some(arr) = m.parts.get_mut(key).and_then(|v| v.as_array_mut()) {
            arr.push(serde_json::json!({ "Text": text }));
        } else {
            let mut obj = serde_json::Map::new();
            obj.insert(
                key.to_string(),
                serde_json::Value::Array(vec![serde_json::json!({ "Text": text })]),
            );
            m.parts = serde_json::Value::Object(obj);
        }
        // `displays` stays: the tool cards keep their rendered content.
        s.meta.updated_at = crate::event::now_ms();
        // 持锁落盘，失败上抛（编辑是用户显式动作，静默丢失等于丢字）。
        let snapshot = s.clone();
        self.persist(&snapshot).await?;
        Ok(())
    }

    /// 重建一段 Agent 气泡的工具调用结构：按 `step` 分组写回 ToolUse，
    /// 紧跟一条 ToolResult 消息；Thinking / 图片原样保留，正文折叠到最后一条
    /// assistant。没出现在 `tools` 里的调用即被删除，`step` 上也允许新增。
    pub async fn edit_message_parts(
        &self,
        id: &str,
        idx: usize,
        to: Option<usize>,
        text: Option<&str>,
        tools: &[ToolEdit],
    ) -> Result<(), HarnessError> {
        if !self.cache.lock().await.contains_key(id) {
            self.load(id)
                .await
                .ok_or_else(|| HarnessError::NotFound(format!("session {id}")))?;
        }
        let mut cache = self.cache.lock().await;
        let s = cache
            .get_mut(id)
            .ok_or_else(|| HarnessError::NotFound(format!("session {id}")))?;
        if idx >= s.messages.len() {
            return Err(HarnessError::NotFound(format!("message {idx}")));
        }
        let end = to.unwrap_or(idx + 1).clamp(idx + 1, s.messages.len());
        let last_asst = (idx..end)
            .filter(|i| s.messages[*i].role == "assistant")
            .last()
            .unwrap_or(idx);

        let mut groups: HashMap<usize, Vec<&ToolEdit>> = HashMap::new();
        for t in tools {
            let step = t.step.unwrap_or(last_asst).clamp(idx, end - 1);
            groups.entry(step).or_default().push(t);
        }

        let mut rebuilt: Vec<StoredMessage> = Vec::new();
        let mut pending_images: Vec<Value> = Vec::new();
        for old in idx..end {
            let m = &s.messages[old];
            let key = if m.role == "user" { "User" } else { "Assistant" };
            let parts = m
                .parts
                .get(key)
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let created_at = m.created_at;
            if m.role == "assistant" {
                let kept: Vec<Value> = parts
                    .iter()
                    .filter(|p| p.get("Thinking").is_some())
                    .cloned()
                    .collect();
                let mut arr = kept;
                if let Some(list) = groups.get(&old) {
                    for t in list {
                        arr.push(serde_json::json!({"ToolUse": {
                            "id": t.id,
                            "name": t.name.clone().unwrap_or_else(|| "tool".to_string()),
                            "args": t.args.clone().unwrap_or_else(|| serde_json::json!({})),
                        }}));
                    }
                }
                let mut obj = serde_json::Map::new();
                obj.insert("Assistant".to_string(), Value::Array(arr));
                rebuilt.push(StoredMessage {
                    role: "assistant".into(),
                    parts: Value::Object(obj),
                    displays: Vec::new(),
                    // 旧数据迁移合并出的消息：原始 turn 已不可考
                    turn: String::new(),
                    hidden: false,
                    rpc_id: String::new(),
                    created_at,
                });
                if let Some(list) = groups.get(&old) {
                    let mut rp: Vec<Value> = list
                        .iter()
                        .map(|t| {
                            serde_json::json!({"ToolResult": {
                                "id": t.id,
                                "content": t.result.clone().unwrap_or_default(),
                                "is_error": t.is_error.unwrap_or(false),
                            }})
                        })
                        .collect();
                    if !pending_images.is_empty() {
                        rp.append(&mut pending_images);
                    }
                    let d: Vec<Value> = list
                        .iter()
                        .map(|t| {
                            serde_json::json!({
                                "kind": "plain",
                                "text": t.result.clone().unwrap_or_default(),
                            })
                        })
                        .collect();
                    let mut obj = serde_json::Map::new();
                    obj.insert("User".to_string(), Value::Array(rp));
                    rebuilt.push(StoredMessage {
                        role: "user".into(),
                        parts: Value::Object(obj),
                        displays: d,
                        turn: String::new(),
                        hidden: false,
                        rpc_id: String::new(),
                        created_at,
                    });
                }
            } else {
                let imgs: Vec<Value> = parts
                    .iter()
                    .filter(|p| p.get("Image").is_some())
                    .cloned()
                    .collect();
                if imgs.is_empty() {
                    continue;
                }
                // 图片并进最近一条工具结果消息，避免留下一条空 user 消息。
                if let Some(last) = rebuilt.last_mut() {
                    if last.role == "user" {
                        if let Some(a) = last.parts.get_mut("User").and_then(|v| v.as_array_mut()) {
                            a.extend(imgs);
                            continue;
                        }
                    }
                }
                pending_images = imgs;
            }
        }

        if let Some(txt) = text {
            if let Some(last) = rebuilt.iter_mut().rev().find(|m| m.role == "assistant") {
                let txt_json = serde_json::json!({ "Text": txt });
                if let Some(arr) = last
                    .parts
                    .get_mut("Assistant")
                    .and_then(|v| v.as_array_mut())
                {
                    arr.push(txt_json);
                } else {
                    let mut obj = serde_json::Map::new();
                    obj.insert("Assistant".to_string(), Value::Array(vec![txt_json]));
                    last.parts = Value::Object(obj);
                }
            }
        }
        if !pending_images.is_empty() {
            let mut obj = serde_json::Map::new();
            obj.insert("User".to_string(), Value::Array(pending_images));
            rebuilt.push(StoredMessage {
                role: "user".into(),
                parts: Value::Object(obj),
                displays: Vec::new(),
                turn: String::new(),
                hidden: false,
                rpc_id: String::new(),
                created_at: crate::event::now_ms(),
            });
        }

        s.messages.splice(idx..end, rebuilt);
        s.meta.updated_at = crate::event::now_ms();
        // 持锁落盘，失败上抛（同 edit_message_text）。
        let snapshot = s.clone();
        self.persist(&snapshot).await?;
        Ok(())
    }

    /// Drop the message at `idx`.
    pub async fn delete_message(&self, id: &str, idx: usize) -> Result<(), HarnessError> {
        // cache 未命中先回源磁盘（照 update_meta 的兜底模式）。
        if !self.cache.lock().await.contains_key(id) {
            self.load(id)
                .await
                .ok_or_else(|| HarnessError::NotFound(format!("session {id}")))?;
        }
        let mut cache = self.cache.lock().await;
        let s = cache
            .get_mut(id)
            .ok_or_else(|| HarnessError::NotFound(format!("session {id}")))?;
        if idx >= s.messages.len() {
            return Err(HarnessError::NotFound(format!("message {idx}")));
        }
        drop(cache);
        self.delete_range(id, idx, Some(idx + 1)).await
    }

    /// Drop every message in `[from, to)`. `to = None` means "to the end" —
    /// the truncate-from-here case used when re-running from a point. An empty
    /// or out-of-bounds range is a no-op.
    ///
    /// from/end 先做组边界对齐（见 `align_split`/`align_split_end`）：
    /// 裁剪后的历史永远不出现 dangling tool_use / orphan tool_result。
    pub async fn delete_range(
        &self,
        id: &str,
        from: usize,
        to: Option<usize>,
    ) -> Result<(), HarnessError> {
        // cache 未命中先回源磁盘（照 update_meta 的兜底模式）。
        if !self.cache.lock().await.contains_key(id) {
            self.load(id)
                .await
                .ok_or_else(|| HarnessError::NotFound(format!("session {id}")))?;
        }
        let mut cache = self.cache.lock().await;
        let s = cache
            .get_mut(id)
            .ok_or_else(|| HarnessError::NotFound(format!("session {id}")))?;
        let end = to.unwrap_or(s.messages.len()).min(s.messages.len());
        if from < end {
            // 组对齐：from 回退到组头、end 前扩到组尾，绝不在
            // tool_use/tool_result 组中间落刀。
            let from = align_split(&s.messages, from);
            let end = align_split_end(&s.messages, end);
            s.messages.drain(from..end);
            s.meta.updated_at = crate::event::now_ms();
            // 持锁落盘，失败上抛。
            let snapshot = s.clone();
            self.persist(&snapshot).await?;
        }
        Ok(())
    }

    /// Drop every message from `from` onward — used when re-running from a point.
    pub async fn truncate_from(&self, id: &str, from: usize) -> Result<(), HarnessError> {
        self.delete_range(id, from, None).await
    }

    /// Replace the first `keep_from` messages with one summary message — the
    /// persistence half of context compaction. Returns how many were folded.
    ///
    /// `keep_from` 由调用方按内存里折叠后的中性格式消息算出，而
    /// `neutral_messages` 会跳过解析失败的消息，两边下标本就可能错位；
    /// 落刀前先做组边界对齐（见 `align_split`），保证 tool_use/tool_result
    /// 组不从中切开。返回对齐后真正折进摘要的条数。
    pub async fn compact_store(
        &self,
        id: &str,
        keep_from: usize,
        summary: &str,
    ) -> Result<usize, HarnessError> {
        // cache 未命中先回源磁盘（照 update_meta 的兜底模式）。
        if !self.cache.lock().await.contains_key(id) {
            self.load(id)
                .await
                .ok_or_else(|| HarnessError::NotFound(format!("session {id}")))?;
        }
        let mut cache = self.cache.lock().await;
        let s = cache
            .get_mut(id)
            .ok_or_else(|| HarnessError::NotFound(format!("session {id}")))?;
        let keep_from = keep_from.min(s.messages.len());
        // 组对齐：切分点落在 tool_result 组中间/组尾，或上一条是含 ToolUse
        // 的 assistant 时，回退到组头——整组要么全折进摘要、要么全保留。
        let keep_from = align_split(&s.messages, keep_from);
        if keep_from == 0 {
            return Ok(0);
        }
        let folded_msgs: Vec<StoredMessage> = s.messages.drain(0..keep_from).collect();
        let now = crate::event::now_ms();
        // 旧调用方只传摘要正文：按正文里「by hand / to fit the window」判手动。
        let manual = summary.contains("summarised by hand");
        let (_archive_id, ts) = push_compaction_archive(s, folded_msgs, summary, manual, now);
        s.messages.insert(
            0,
            StoredMessage {
                role: "user".into(),
                parts: serde_json::json!({"User": [{"Text": summary}]}),
                displays: Vec::new(),
                // 压缩摘要不属于任何执行回合
                turn: String::new(),
                hidden: false,
                rpc_id: String::new(),
                created_at: ts,
            },
        );
        s.meta.updated_at = crate::event::now_ms();
        // 持锁落盘，失败上抛。
        let snapshot = s.clone();
        self.persist(&snapshot).await?;
        Ok(keep_from)
    }

    /// ZCode 同款「按 neutral 消息边界」压缩：从 store 里数出前
    /// `fold_neutral` 条可解析（neutral）消息并整体折叠成一条摘要检查点。
    ///
    /// 旧 `compact_store(raw_keep_from)` 直接用内存 history 下标删 store，
    /// 一旦两侧消息数不一致（提示词注入、无法解析的旧消息）就会多删/少删
    /// 真实对话。调用方先保证 history 与 neutral 序列一致（压缩前不把注入
    /// 写进 history），这里再按解析结果映射到 raw 下标并对齐工具组边界。
    /// 返回实际折叠的 raw 消息条数（0 = 无变化）。
    pub async fn compact_store_neutral(
        &self,
        id: &str,
        fold_neutral: usize,
        summary: &str,
        manual: bool,
    ) -> Result<usize, HarnessError> {
        if fold_neutral == 0 {
            return Ok(0);
        }
        if !self.cache.lock().await.contains_key(id) {
            return Err(HarnessError::NotFound(format!("session {id}")));
        }
        let mut cache = self.cache.lock().await;
        let s = cache
            .get_mut(id)
            .ok_or_else(|| HarnessError::NotFound(format!("session {id}")))?;
        let mut neutral: Vec<crate::provider::Msg> = Vec::new();
        let mut raw_idx: Vec<usize> = Vec::new();
        for (i, m) in s.messages.iter().enumerate() {
            if let Ok(msg) = serde_json::from_value::<crate::provider::Msg>(m.parts.clone()) {
                neutral.push(msg);
                raw_idx.push(i);
            }
        }
        let want = fold_neutral.min(neutral.len());
        if want == 0 {
            return Ok(0);
        }
        let aligned = if want == neutral.len() {
            neutral.len()
        } else {
            crate::agent::align_compact_split(&neutral, want)
        };
        if aligned == 0 {
            return Ok(0);
        }
        let cut = if aligned >= neutral.len() {
            s.messages.len()
        } else {
            raw_idx[aligned]
        };
        if cut == 0 {
            return Ok(0);
        }
        // 被折叠的原始消息先完整归档（供「回看压缩前的原始对话」），再从 messages 删。
        let folded_msgs: Vec<StoredMessage> = s.messages.drain(0..cut).collect();
        let now = crate::event::now_ms();
        let (_archive_id, ts) = push_compaction_archive(s, folded_msgs, summary, manual, now);
        s.messages.insert(
            0,
            StoredMessage {
                role: "user".into(),
                parts: serde_json::to_value(crate::provider::Msg::user(summary.to_string()))
                    .unwrap_or(serde_json::Value::Null),
                displays: Vec::new(),
                turn: String::new(),
                hidden: false,
                rpc_id: String::new(),
                // 与归档的 created_at 同值：前端据此把 .cmpnote 对到归档。
                created_at: ts,
            },
        );
        s.meta.updated_at = crate::event::now_ms();
        let snapshot = s.clone();
        self.persist(&snapshot).await?;
        Ok(cut)
    }

    pub async fn get_goal(&self, id: &str) -> Option<GoalState> {
        self.load(id).await.and_then(|s| s.goal)
    }

    /// 会话的压缩归档**元数据列表**（不含 messages 正文，供会话消息接口附带；
    /// 按发生顺序）。老会话没有归档 → 空列表。
    pub async fn compaction_meta(&self, id: &str) -> Vec<CompactionArchive> {
        // 先走缓存，未命中回源磁盘（照 get_goal 的 load 兜底）。
        let meta = {
            let mut cache = self.cache.lock().await;
            cache.get(id).map(|s| s.compactions.clone())
        };
        let mut list = match meta {
            Some(v) => v,
            None => self.load(id).await.map(|s| s.compactions).unwrap_or_default(),
        };
        for a in list.iter_mut() {
            a.messages.clear();
        }
        list
    }

    /// 读取单份压缩归档（含被折叠的原始消息全文）。找不到会话或归档 → None。
    pub async fn compaction_archive(&self, id: &str, archive_id: &str) -> Option<CompactionArchive> {
        let hit = {
            let mut cache = self.cache.lock().await;
            cache
                .get(id)
                .and_then(|s| s.compactions.iter().find(|c| c.id == archive_id).cloned())
        };
        match hit {
            Some(a) => Some(a),
            None => self
                .load(id)
                .await
                .and_then(|s| s.compactions.into_iter().find(|c| c.id == archive_id)),
        }
    }

    /// 会话级系统提示词。空串表示「跟随全局」。
    ///
    /// 每次 `compose_system` 都会读一次：会话可能刚被另一个窗口改过，缓存在
    /// 内存里的那份未必是最新的（`load` 会按需回源磁盘）。
    pub async fn get_system_prompt(&self, id: &str) -> String {
        self.load(id)
            .await
            .map(|s| s.meta.system_prompt)
            .unwrap_or_default()
    }

    /// Persist a goal state (`None` clears the goal).
    pub async fn set_goal(&self, id: &str, goal: Option<GoalState>) -> Result<(), HarnessError> {
        // cache 未命中先回源磁盘（照 update_meta 的兜底模式）。
        if !self.cache.lock().await.contains_key(id) {
            self.load(id)
                .await
                .ok_or_else(|| HarnessError::NotFound(format!("session {id}")))?;
        }
        let mut cache = self.cache.lock().await;
        let s = cache
            .get_mut(id)
            .ok_or_else(|| HarnessError::NotFound(format!("session {id}")))?;
        s.goal = goal;
        s.meta.updated_at = crate::event::now_ms();
        // 持锁落盘，失败上抛：goal 状态机（轮次预算/停滞计数）回退会导致
        // 自动续跑判断失真。
        let snapshot = s.clone();
        self.persist(&snapshot).await?;
        Ok(())
    }

    /// Read the Agent Teams board of the tree rooted at this session.
    pub async fn get_team(&self, id: &str) -> Option<crate::team::TeamState> {
        self.load(id).await.and_then(|s| s.team)
    }

    /// Per-root board lock (T-01)：调用方在整段「读看板 → 改 → 落盘」临界区
    /// 内持有返回的 guard，并发的 create/update 不会各读半板再互相覆盖。
    pub async fn team_lock(&self, id: &str) -> Arc<Mutex<()>> {
        let mut locks = self.team_locks.lock().await;
        locks
            .entry(id.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    /// Persist the Agent Teams board of the tree rooted at this session.
    ///
    /// `None` clears the board. Mirrors `set_goal`'s mutate → bump → persist
    /// shape, minus the error swallow: a team board write that silently failed
    /// would leave two agents disagreeing about the state of the board.
    pub async fn set_team(
        &self,
        id: &str,
        team: Option<crate::team::TeamState>,
    ) -> Result<(), HarnessError> {
        // cache 未命中先回源磁盘（照 update_meta 的兜底模式）。
        if !self.cache.lock().await.contains_key(id) {
            self.load(id)
                .await
                .ok_or_else(|| HarnessError::NotFound(format!("session {id}")))?;
        }
        let mut cache = self.cache.lock().await;
        let s = cache
            .get_mut(id)
            .ok_or_else(|| HarnessError::NotFound(format!("session {id}")))?;
        s.team = team;
        s.meta.updated_at = crate::event::now_ms();
        // 持锁落盘（本就上抛，只补上与其它写路径一致的持锁纪律）。
        let snapshot = s.clone();
        self.persist(&snapshot).await?;
        Ok(())
    }

    /// Read the mind-map state of the tree rooted at this session.
    pub async fn get_mindmaps(&self, id: &str) -> Option<crate::mindmap::MindMapState> {
        self.load(id).await.and_then(|s| s.mindmaps)
    }

    /// Per-root mind-map lock. Holds the whole read → mutate → persist critical
    /// section so concurrent UI edits and AI tool calls cannot clobber each other.
    pub async fn mindmap_lock(&self, id: &str) -> Arc<Mutex<()>> {
        let mut locks = self.mindmap_locks.lock().await;
        locks
            .entry(id.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    /// Persist the mind-map state of the tree rooted at this session.
    /// `None` clears the state. Same cache-fill + persist discipline as set_team.
    pub async fn set_mindmaps(
        &self,
        id: &str,
        state: Option<crate::mindmap::MindMapState>,
    ) -> Result<(), HarnessError> {
        if !self.cache.lock().await.contains_key(id) {
            self.load(id)
                .await
                .ok_or_else(|| HarnessError::NotFound(format!("session {id}")))?;
        }
        let mut cache = self.cache.lock().await;
        let s = cache
            .get_mut(id)
            .ok_or_else(|| HarnessError::NotFound(format!("session {id}")))?;
        s.mindmaps = state;
        s.meta.updated_at = crate::event::now_ms();
        let snapshot = s.clone();
        self.persist(&snapshot).await?;
        Ok(())
    }

    /// 读取会话的计划模式状态（无草稿时返回 None）。
    pub async fn get_plan(&self, id: &str) -> Option<PlanState> {
        self.load(id).await.and_then(|s| s.plan)
    }

    /// 持久化计划模式状态（`None` 清空计划草稿与版本）。
    pub async fn set_plan(
        &self,
        id: &str,
        plan: Option<PlanState>,
    ) -> Result<(), HarnessError> {
        // cache 未命中先回源磁盘（照 set_goal 的兜底模式）。
        if !self.cache.lock().await.contains_key(id) {
            self.load(id)
                .await
                .ok_or_else(|| HarnessError::NotFound(format!("session {id}")))?;
        }
        let mut cache = self.cache.lock().await;
        let s = cache
            .get_mut(id)
            .ok_or_else(|| HarnessError::NotFound(format!("session {id}")))?;
        s.plan = plan;
        s.meta.updated_at = crate::event::now_ms();
        let snapshot = s.clone();
        self.persist(&snapshot).await?;
        Ok(())
    }

    /// Search every session's message text for `query`.
    ///
    /// Returns one hit per matching message: the session id/title plus a
    /// short excerpt around the first match. Tool payloads are not searched —
    /// only what the user typed and what the model said.
    pub async fn search_messages(&self, query: &str, limit: usize) -> Vec<MessageHit> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return Vec::new();
        }
        let mut hits: Vec<MessageHit> = Vec::new();
        for s in self.list("").await {
            if hits.len() >= limit {
                break;
            }
            // The per-session text index is memoised by file stamp, so a
            // repeated search does not re-parse every chat on disk.
            for (idx, role, text) in self.session_text_index(&s.id).await {
                if hits.len() >= limit {
                    break;
                }
                let Some(ex) = excerpt(&text, &q) else {
                    continue;
                };
                hits.push(MessageHit {
                    session_id: s.id.clone(),
                    session_title: s.title.clone(),
                    role,
                    index: idx,
                    excerpt: ex,
                });
            }
        }
        hits
    }

    /// Per-session searchable text: (message index, role, text).
    ///
    /// Cached by the session file's (mtime, size), so repeated searches only
    /// pay for the files that actually changed. The cache is bounded by total
    /// text size (see `TEXT_CACHE_MAX_BYTES`): a long chat's text is worth
    /// megabytes of RSS, and an unbounded cache would grow with the archive.
    /// When the budget is exceeded the least-recently-used entries are
    /// dropped, so the hot sessions stay hot and the cold ones are re-read.
    async fn session_text_index(&self, id: &str) -> Vec<(usize, String, String)> {
        // id 与 load 同一道校验闸：过不了的 id（异常文件名的 stem 等）
        // 不做 stat、也不进索引。
        let stamp = self
            .checked_path_for(id)
            .and_then(|p| p.metadata().ok())
            .and_then(|m| {
                let t = m.modified().ok()?;
                let d = t.duration_since(std::time::UNIX_EPOCH).ok()?;
                Some(((d.as_secs(), d.subsec_nanos()), m.len()))
            });
        if let Some(st) = stamp {
            let mut idx = self.text_index.lock().await;
            if let Some(hit) = idx.get_mut(id) {
                if hit.stamp == st {
                    hit.touched = std::time::Instant::now();
                    return hit.items.clone();
                }
            }
        }
        let mut items = Vec::new();
        // 检索是批量只读路径：走 load_readonly，绝不把会话灌进常驻缓存。
        for (idx, m) in self.load_readonly(id).await.map(|s| s.messages).unwrap_or_default().iter().enumerate() {
            // hidden 消息不进搜索索引：用户看不见的内容也不该被搜出来。
            if m.hidden {
                continue;
            }
            if let Some(text) = message_text(&m.parts) {
                items.push((idx, m.role.clone(), text));
            }
        }
        if let Some(st) = stamp {
            let bytes: usize = items.iter().map(|(_, _, t)| t.len()).sum();
            let mut idx = self.text_index.lock().await;
            idx.insert(
                id.to_string(),
                TextEntry {
                    stamp: st,
                    bytes,
                    touched: std::time::Instant::now(),
                    items: items.clone(),
                },
            );
            // Evict least-recently-used entries until the budget is met.
            evict_text_cache(&mut idx, TEXT_CACHE_MAX_BYTES);
        }
        items
    }

    /// Rebuild neutral messages from storage.
    ///
    /// 解析失败的消息不再静默丢弃：记 warn 后跳过。注意调用方（如手工
    /// compact）据此计算的切分下标可能与 store 的原始消息下标错位。
    pub async fn neutral_messages(&self, id: &str) -> Vec<crate::provider::Msg> {
        let mut out = Vec::new();
        for m in self.messages(id).await {
            match serde_json::from_value::<crate::provider::Msg>(m.parts) {
                Ok(msg) => out.push(msg),
                Err(e) => {
                    tracing::warn!("session {id}: dropping unparseable message (role {}): {e}", m.role);
                }
            }
        }
        out
    }
}

/// Parse just the metadata header of a session file.
///
/// The file is written as `#[serde(flatten)]`-ed summary fields first, then
/// `messages`, then `usage`. We read only the prefix up to the `messages`
/// key and deserialize that as a `SessionSummary` — a long chat's message
/// array (megabytes) never enters the parser.
///
/// `"messages"` 必须处于对象键位置才认：元数据字符串值里出现字面量
/// `"messages"`（比如标题/工作区路径提到它）不能切——判定办法是向前找
/// 最近一个非空白字符，只有 `{`（首键）或 `,`（后续键）才是键位置的合法
/// 前导；否则跳过这处匹配继续往后找真正的键。
fn parse_summary_head(text: &str) -> Option<SessionSummary> {
    const NEEDLE: &str = "\"messages\"";
    let bytes = text.as_bytes();
    let mut from = 0;
    let cut = loop {
        let pos = text[from..].find(NEEDLE)? + from;
        let prev = bytes[..pos]
            .iter()
            .rev()
            .find(|b| !b.is_ascii_whitespace())?;
        if *prev == b'{' || *prev == b',' {
            break pos;
        }
        // 字符串值里的字面量：跳过它继续找下一处。
        from = pos + NEEDLE.len();
    };
    // Walk back over the comma separating it from the previous field, then
    // close the object we cut in half.
    let head = text[..cut].trim_end().trim_end_matches(',');
    let head = format!("{head}}}");
    serde_json::from_str::<SessionSummary>(&head).ok()
}

/// One message that matched a search.
#[derive(Debug, Clone, Serialize)]
pub struct MessageHit {
    pub session_id: String,
    pub session_title: String,
    pub role: String,
    /// Index of the message inside the session store.
    pub index: usize,
    pub excerpt: String,
}

/// Flatten a neutral message's text parts into one searchable string.
pub fn message_text(parts: &Value) -> Option<String> {
    let arr = parts.get("User").or_else(|| parts.get("Assistant"))?.as_array()?;
    let mut out = String::new();
    for p in arr {
        if let Some(s) = p.get("Text").and_then(|x| x.as_str()) {
            out.push_str(s);
            out.push('\n');
        }
    }
    let t = out.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}

/// A window of `text` around the match, with the query wrapped in markers the
/// frontend turns into highlights.
///
/// Matching is done on lowercased **characters** so the index is a character
/// index — CJK text is never cut mid-character, and the byte length of the
/// lowercased text is irrelevant.
pub(crate) fn excerpt(text: &str, query_lower: &str) -> Option<String> {
    const BEFORE: usize = 40;
    const AFTER: usize = 90;
    let chars: Vec<char> = text.chars().collect();
    let lower: Vec<char> = text.to_lowercase().chars().collect();
    let q: Vec<char> = query_lower.chars().collect();
    if q.is_empty() || q.len() > lower.len() {
        return None;
    }
    let hit_start = (0..=lower.len() - q.len())
        .find(|&i| lower[i..i + q.len()] == q[..])?;
    let hit_end = hit_start + q.len();
    let start = hit_start.saturating_sub(BEFORE);
    let end = (hit_end + AFTER).min(chars.len());
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    out.extend(chars[start..hit_start].iter());
    out.push('\u{1}');
    out.extend(chars[hit_start..hit_end].iter());
    out.push('\u{1}');
    out.extend(chars[hit_end..end].iter());
    if end < chars.len() {
        out.push('…');
    }
    Some(out)
}

/// 会话 id 合法性：`^[A-Za-z0-9_-]{1,80}$`。
///
/// 不含路径分隔符与点——把 `path_for` 的拼接面锁死在 store 根目录内的
/// 一个普通文件名上，`../`、`..\`、URL 编码等穿越写法全都过不了这道闸。
/// 全 ASCII 判定，多字节字符（中文 id 等）一律拒绝。
pub(crate) fn is_valid_session_id(id: &str) -> bool {
    (1..=80).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Keep every non-Text part of a message part array, in order.
/// `Text` parts (and bare strings, which the neutral format also allows) are
/// the editable surface; thinking / tool_use / tool_result must survive an edit
/// or the provider sees a dangling tool_result and rejects the replay.
fn keep_non_text(arr: Vec<Value>) -> Vec<Value> {
    arr.into_iter()
        .filter(|p| !(p.is_string() || p.get("Text").is_some()))
        .collect()
}

/// assistant 消息里是否带着未收尾的 tool_use（中性格式：ToolUse 部件）。
fn has_tool_use(m: &StoredMessage) -> bool {
    m.role == "assistant"
        && m.parts
            .get("Assistant")
            .and_then(|v| v.as_array())
            .map_or(false, |arr| arr.iter().any(|p| p.get("ToolUse").is_some()))
}

/// user 消息里是否带着 tool_result（中性格式：ToolResult 部件）。
fn has_tool_result(m: &StoredMessage) -> bool {
    m.role == "user"
        && m.parts
            .get("User")
            .and_then(|v| v.as_array())
            .map_or(false, |arr| arr.iter().any(|p| p.get("ToolResult").is_some()))
}

/// 切分点对齐：把拟切分下标向回挪，直到边界不会把
/// 「assistant(tool_use) + 紧随其后的全部 tool_result 用户消息」组切开——
/// 组要么整体落在切分点之后（保留侧），要么整体落在之前（裁掉侧）。
///
/// 与 agent.rs 的 `align_compact_split` 同一语义（那边作用于内存里的
/// provider Msg，这边作用于 store 的 StoredMessage）。两步走：
/// 1. 边界右侧以 tool_result 开头 → 一路回退越过整段结果消息；
/// 2. 上一条是含 ToolUse 的 assistant → 再回退一步把组头并进同一侧。
fn align_split(messages: &[StoredMessage], mut idx: usize) -> usize {
    while idx < messages.len() && idx > 0 && has_tool_result(&messages[idx]) {
        idx -= 1;
    }
    if idx < messages.len() && idx > 0 && has_tool_use(&messages[idx - 1]) {
        idx -= 1;
    }
    idx
}

/// 删除区间终点对齐：终点落在组中间时向后扩到组尾——
/// 区间末尾是含 ToolUse 的 assistant（其结果组紧跟其后）或下一条是
/// tool_result 用户消息（其组头在区间内）时都继续扩，保证裁剪后
/// 不出现 dangling tool_use / orphan tool_result。
fn align_split_end(messages: &[StoredMessage], mut end: usize) -> usize {
    while end < messages.len() {
        if end > 0 && has_tool_use(&messages[end - 1]) {
            end += 1;
        } else if has_tool_result(&messages[end]) {
            end += 1;
        } else {
            break;
        }
    }
    end
}

pub type SharedStore = Arc<SessionStore>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TestHome;

    /// 列出目录下全部 `.json` 文件名（排序），用于快照比对真实 home 是否被写入。
    fn session_file_names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .filter(|e| e.file_name().to_string_lossy().ends_with(".json"))
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    /// PARABLE_HOME 隔离：`SessionStore::new()` 的根必须跟随环境变量，
    /// 新建会话落到临时目录，且不写进真实 `~/.parable/sessions`。
    #[tokio::test]
    async fn new_store_follows_parable_home() {
        let home = TestHome::new("isolated");
        let store = SessionStore::new();
        let expected_root = home.sessions_dir();
        assert_eq!(store.root, expected_root);

        let s = store.create(".", "isolated-stub").await;
        let stub = expected_root.join(format!("{}.json", s.meta.id));
        assert!(stub.exists(), "会话 stub 必须落在 PARABLE_HOME 下：{}", stub.display());

        // 直接取真实用户主目录（绕过 PARABLE_HOME），确认没有在那边落 stub。
        if let Some(real) = dirs::home_dir() {
            let real_sessions = real.join(".parable").join("sessions");
            assert!(
                !real_sessions.join(format!("{}.json", s.meta.id)).exists(),
                "会话不得绕过 PARABLE_HOME 写进真实 home"
            );
        }
    }

    #[tokio::test]
    async fn add_usage_persists_session_telemetry() {
        use crate::token::Usage;
        let _home = TestHome::new("telemetry-persist");
        let store = SessionStore::new();
        let s = store.create(".", "telemetry").await;
        let u = Usage {
            input_tokens: 10,
            output_tokens: 40,
            cache_read_input_tokens: 990,
            cache_creation_input_tokens: 0,
        };
        let tel = SessionTelemetry {
            tps: 120.5,
            ttft_ms: 800,
            model_ms: 1200,
            tool_ms: 300,
            ctx_system: 100,
            ctx_tools: 50,
            ctx_messages: 200,
        };
        store.add_usage(&s.meta.id, &u, 1, 2, 1500, 350, &tel, None).await;
        // 换一个 store 从磁盘重新读取，确认遥测字段真的落了盘。
        let reloaded = SessionStore::new().load(&s.meta.id).await.expect("session on disk");
        assert_eq!(reloaded.usage.input_tokens, 10);
        assert_eq!(reloaded.usage.output_tokens, 40);
        assert_eq!(reloaded.usage.cache_read, 990);
        assert_eq!(reloaded.usage.tps, 120.5);
        assert_eq!(reloaded.usage.ttft_ms, 800);
        assert_eq!(reloaded.usage.model_ms, 1200);
        assert_eq!(reloaded.usage.tool_ms, 300);
        assert_eq!(reloaded.usage.ctx_system, 100);
        assert_eq!(reloaded.usage.ctx_tools, 50);
        assert_eq!(reloaded.usage.ctx_messages, 200);

        // 旧会话文件没有新字段时仍能反序列化，默认 0。
        let old: UsageTotals = serde_json::from_str(
            r#"{"input_tokens":1,"output_tokens":2,"cache_read":0,"cache_write":0,"turns":1,"steps":1,"wall_ms":1}"#,
        )
        .unwrap();
        assert_eq!(old.tps, 0.0);
        assert_eq!(old.model_ms, 0);
        assert_eq!(old.ctx_system, 0);
    }

    #[tokio::test]
    async fn add_usage_persists_per_turn_stats_map() {
        use crate::token::Usage;
        let _home = TestHome::new("turn-stats-persist");
        let store = SessionStore::new();
        let s = store.create(".", "turn-stats").await;
        let stats = TurnStats {
            model: "deepseek-flash".into(),
            provider_id: "p123".into(),
            provider_name: "deepseek".into(),
            deepseek_provider: true,
            ts: 1_700_000_000_000,
            input_tokens: 1041,
            output_tokens: 4101,
            cache_read: 0,
            cache_write: 0,
            tps: 37.5,
            ttft_ms: 900,
            wall_ms: 5000,
            model_ms: 4200,
            tool_ms: 800,
            context_used: 5142,
            context_limit: 128000,
        };
        store
            .add_usage(
                &s.meta.id,
                &Usage::default(),
                1,
                0,
                5000,
                5142,
                &SessionTelemetry::default(),
                Some(("turn_abc", &stats)),
            )
            .await;
        let reloaded = SessionStore::new().load(&s.meta.id).await.expect("session on disk");
        let back = reloaded.turn_stats.get("turn_abc").expect("turn stats persisted");
        assert_eq!(back.model, "deepseek-flash");
        assert!(back.deepseek_provider);
        assert_eq!(back.input_tokens, 1041);
        assert_eq!(back.output_tokens, 4101);
        assert_eq!(back.ttft_ms, 900);
        assert!((back.tps - 37.5).abs() < 1e-9);
        assert_eq!(back.context_limit, 128000);
        let json = serde_json::to_value(&stats).unwrap();
        assert_eq!(json["deepseekProvider"], serde_json::json!(true));
        assert_eq!(json["outputTokens"], serde_json::json!(4101));
        // 旧会话文件没有 turn_stats 字段时仍可反序列化。
        let mut old_json = serde_json::to_value(&reloaded).unwrap();
        old_json.as_object_mut().unwrap().remove("turn_stats");
        let old: Session = serde_json::from_value(old_json).unwrap();
        assert!(old.turn_stats.is_empty());
    }

    /// 回归断言：在隔离 home 下建会话，真实 `~/.parable/sessions` 的文件集合必须不变。
    /// 历史上有测试未注入隔离根，每跑一次套件就往用户真实目录写空 stub。
    #[tokio::test]
    async fn isolated_create_does_not_touch_real_home() {
        let real = dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".parable")
            .join("sessions");
        let before = session_file_names(&real);

        let home = TestHome::new("real-home-guard");
        let store = SessionStore::new();
        let created = store.create(".", "real-home-guard").await;
        // 隔离会话必须落在临时目录，而不是真实 home。
        assert!(
            home.sessions_dir()
                .join(format!("{}.json", created.meta.id))
                .exists(),
            "隔离会话必须落在 PARABLE_HOME 下"
        );
        drop(home);

        let after = session_file_names(&real);
        assert_eq!(
            before, after,
            "在隔离 home 建会话不得在真实 ~/.parable/sessions 新增文件"
        );
    }

    /// 导入必须保留消息与统计，且拒绝覆盖同 ID 的本地会话。
    #[tokio::test]
    async fn insert_full_keeps_messages_and_refuses_overwrite() {
        let dir = std::env::temp_dir().join("parable-test-insert-full");
        let _ = std::fs::remove_dir_all(&dir);
        let store = SessionStore::with_root(dir.clone());

        let msg = |t: &str| StoredMessage {
            role: "user".into(),
            parts: serde_json::json!({"User": [{"Text": t}]}),
            displays: Vec::new(),
            turn: String::new(),
            hidden: false,

            rpc_id: String::new(),
            created_at: 1,
        };
        let s = Session {
            meta: SessionSummary { id: "s_import1".into(), title: "old chat".into(), ..Default::default() },
            messages: vec![msg("hello"), msg("world")],
            pending: Vec::new(),
            queue_auto_drain: true,
            usage: UsageTotals::default(),
            goal: None,
            team: None,
            mindmaps: None,
            turn_stats: Default::default(),
            plan: None,
            compactions: Vec::new(),
        };
        store.insert_full(s.clone()).await.expect("first insert ok");
        let back = store.load("s_import1").await.expect("reload");
        assert_eq!(back.messages.len(), 2, "messages must survive the import");
        assert_eq!(back.meta.title, "old chat");

        // 第二次同 ID：必须拒绝，不能把用户已有会话盖掉。
        let err = store.insert_full(s).await;
        assert!(err.is_err(), "same id must be refused");
        // 空 ID 也拒绝。
        let mut bad = Session {
            meta: SessionSummary::default(),
            messages: Vec::new(),
            pending: Vec::new(),
            queue_auto_drain: true,
            usage: UsageTotals::default(),
            goal: None,
            team: None,
            mindmaps: None,
            turn_stats: Default::default(),
            plan: None,
            compactions: Vec::new(),
        };
        bad.meta.id = String::new();
        assert!(store.insert_full(bad).await.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 消息逐条比对 role/parts（`StoredMessage` 未派生 `PartialEq`）。
    fn messages_match(a: &[StoredMessage], b: &[StoredMessage]) -> bool {
        a.len() == b.len()
            && a.iter()
                .zip(b.iter())
                .all(|(x, y)| x.role == y.role && x.parts == y.parts)
    }

    /// 落盘一个带 `n` 条消息、指定 workspace 的源会话，返回其 id。
    async fn seed_fork_source(store: &SessionStore, workspace: &str, n: usize) -> String {
        let msgs: Vec<StoredMessage> = (0..n).map(|i| user_text(&format!("m{i}"))).collect();
        let s = Session {
            meta: SessionSummary {
                id: "s_fork_src".into(),
                title: "fork source".into(),
                workspace: workspace.into(),
                ..Default::default()
            },
            messages: msgs,
            pending: Vec::new(),
            queue_auto_drain: true,
            usage: UsageTotals::default(),
            goal: None,
            team: None,
            mindmaps: None,
            turn_stats: Default::default(),
            plan: None,
            compactions: Vec::new(),
        };
        store.insert_full(s).await.expect("seed source session");
        "s_fork_src".into()
    }

    /// `Some(k)` 截断：只复制前 k 条，forked_at=k，源会话不被改动。
    #[tokio::test]
    async fn fork_at_some_cutoff_truncates_history() {
        let dir = std::env::temp_dir().join("parable-test-fork-cutoff");
        let _ = std::fs::remove_dir_all(&dir);
        let store = SessionStore::with_root(dir.clone());

        let src = seed_fork_source(&store, "/src/ws", 5).await;
        let (f, forked_at) = store.fork(&src, "", "forked", Some(3)).await.expect("fork ok");

        assert_eq!(forked_at, 3);
        assert_eq!(f.messages.len(), 3);
        let from = store.load(&src).await.expect("source still loaded");
        assert!(messages_match(&f.messages, &from.messages[..3]));
        // 源会话不得被改动。
        assert_eq!(from.messages.len(), 5);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `None` 复制全部历史。
    #[tokio::test]
    async fn fork_at_none_copies_all_history() {
        let dir = std::env::temp_dir().join("parable-test-fork-all");
        let _ = std::fs::remove_dir_all(&dir);
        let store = SessionStore::with_root(dir.clone());

        let src = seed_fork_source(&store, "/src/ws", 5).await;
        let (f, forked_at) = store.fork(&src, "", "forked", None).await.expect("fork ok");

        assert_eq!(forked_at, 5);
        let from = store.load(&src).await.expect("source still loaded");
        assert_eq!(f.messages.len(), 5);
        assert!(messages_match(&f.messages, &from.messages));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `at` 超过源长度时被夹到 len。
    #[tokio::test]
    async fn fork_at_beyond_len_clamps_to_source_len() {
        let dir = std::env::temp_dir().join("parable-test-fork-clamp");
        let _ = std::fs::remove_dir_all(&dir);
        let store = SessionStore::with_root(dir.clone());

        let src = seed_fork_source(&store, "/src/ws", 5).await;
        let (f, forked_at) = store.fork(&src, "", "forked", Some(99)).await.expect("fork ok");

        assert_eq!(forked_at, 5);
        assert_eq!(f.messages.len(), 5);
        let from = store.load(&src).await.expect("source still loaded");
        assert!(messages_match(&f.messages, &from.messages));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// workspace 为空（或全空白）时沿用源会话；传入非空则覆盖。
    #[tokio::test]
    async fn fork_empty_workspace_inherits_source_workspace() {
        let dir = std::env::temp_dir().join("parable-test-fork-workspace");
        let _ = std::fs::remove_dir_all(&dir);
        let store = SessionStore::with_root(dir.clone());

        let src = seed_fork_source(&store, "/src/ws", 3).await;

        let (f_empty, _) = store.fork(&src, "", "empty ws", None).await.expect("fork ok");
        assert_eq!(f_empty.meta.workspace, "/src/ws");
        let (f_blank, _) = store.fork(&src, "   ", "blank ws", None).await.expect("fork ok");
        assert_eq!(f_blank.meta.workspace, "/src/ws");

        let (f_custom, _) = store.fork(&src, "/other/ws", "custom ws", None).await.expect("fork ok");
        assert_eq!(f_custom.meta.workspace, "/other/ws");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// CONC-3 回归：`append_message` 落盘失败时，刚 push 进缓存的条目必须回滚，
    /// 不能留下脏缓存——否则下次写盘会把这条孤儿消息带回磁盘。
    #[tokio::test]
    async fn append_message_persist_failure_rolls_back_cache() {
        let dir = std::env::temp_dir().join("parable-test-append-rollback");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 用一个普通文件充当 store 根：persist 内 `create_dir_all` 必然失败，
        // 以此跨平台确定性注入落盘错误（不依赖只读权限位）。
        let blocker = dir.join("blocker");
        std::fs::write(&blocker, b"x").unwrap();
        let store = SessionStore::with_root(blocker);

        let created = store.create(".", "rollback-stub").await;
        let sid = created.meta.id.clone();
        // 注入失败前缓存里没有消息。
        assert_eq!(store.load(&sid).await.unwrap().messages.len(), 0);

        let msg = StoredMessage {
            role: "user".into(),
            parts: serde_json::json!({"User": [{"Text": "rollback me"}]}),
            displays: Vec::new(),
            turn: String::new(),
            hidden: false,
            rpc_id: String::new(),
            created_at: 1,
        };
        let err = store.append_message(&sid, msg).await;
        assert!(err.is_err(), "persist 失败必须返回 Err");

        // 回滚后缓存条数不得增长。
        let back = store.load(&sid).await.unwrap();
        assert_eq!(
            back.messages.len(),
            0,
            "落盘失败后刚 push 的缓存条目必须回滚"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---------- id 路径校验 ----------

    #[test]
    fn valid_session_ids_follow_the_pattern() {
        // 合法：字母/数字/下划线/连字符，1..=80 位。
        for ok in ["s_abc", "A-b_9", "0"] {
            assert!(is_valid_session_id(ok), "{ok} must be valid");
        }
        // 非法：空串、路径分隔符、点、URL 编码、多字节字符、超长。
        let too_long = "x".repeat(81);
        for bad in [
            "",
            "a.b",
            "../../evil",
            "..%2F..%2Fevil",
            "a/b",
            "a\\b",
            "..",
            "会话",
            too_long.as_str(),
        ] {
            assert!(!is_valid_session_id(bad), "{bad} must be rejected");
        }
    }

    /// 穿越防护：load/exists/delete 拿到恶意 id 时不得碰 store 根之外的
    /// 文件——`../evil` 恰好指到根旁的 victim 文件，修复前 delete 会把它删掉。
    #[tokio::test]
    async fn traversal_ids_never_touch_files_outside_the_store() {
        let base = std::env::temp_dir().join(format!(
            "parable-pathcheck-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let store_root = base.join("store");
        let _ = std::fs::create_dir_all(&store_root);
        let victim = base.join("evil.json");
        std::fs::write(&victim, b"{}").expect("plant victim file");

        let store = SessionStore::with_root(store_root);
        for bad in ["../evil", "../../evil", "..%2F..%2Fevil", "a.b", ""] {
            assert!(store.load(bad).await.is_none(), "load({bad}) must be None");
            assert!(!store.exists(bad).await, "exists({bad}) must be false");
            store
                .delete(bad)
                .await
                .unwrap_or_else(|e| panic!("delete({bad}) must stay a no-op: {e}"));
        }
        assert!(victim.exists(), "store 根旁的文件不得被穿越 id 触碰");

        // 合法 id 的完整生命周期不受影响。
        let s = store.create("w", "t").await;
        assert!(store.load(&s.meta.id).await.is_some());
        assert!(store.exists(&s.meta.id).await);
        store.delete(&s.meta.id).await.unwrap();
        assert!(!store.exists(&s.meta.id).await);

        // 导入入口同样拒绝非法 id。
        let mut evil = Session {
            meta: SessionSummary { id: "../evil".into(), ..Default::default() },
            messages: Vec::new(),
            pending: Vec::new(),
            queue_auto_drain: true,
            usage: UsageTotals::default(),
            goal: None,
            team: None,
            mindmaps: None,
            turn_stats: Default::default(),
            plan: None,
            compactions: Vec::new(),
        };
        assert!(store.insert_full(evil.clone()).await.is_err());
        evil.meta.id = "s_import_ok".into();
        assert!(store.insert_full(evil).await.is_ok());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 思考时长必须随消息落盘：重启/重放后界面靠它显示「思考了 N 秒」。
    /// 旧数据没有这个字段，反序列化必须当 0（界面据此隐藏时长），不能报错。
    #[test]
    fn thinking_duration_survives_a_store_roundtrip() {
        let parts = serde_json::json!({"Assistant": [
            {"Thinking": {"text": "hmm", "signature": "sig", "ms": 4200}},
            {"Text": "answer"}
        ]});
        let json = serde_json::to_string(&parts).unwrap();
        let back: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(back["Assistant"][0]["Thinking"]["ms"], 4200);

        // 旧格式（无 ms 字段）按 0 处理。
        let legacy: crate::provider::Msg =
            serde_json::from_str(r#"{"Assistant":[{"Thinking":{"text":"old","signature":""}}]}"#)
                .expect("legacy thinking must deserialize");
        match legacy {
            crate::provider::Msg::Assistant(ps) => match &ps[0] {
                crate::provider::AsstPart::Thinking { ms, .. } => assert_eq!(*ms, 0),
                _ => panic!("expected a thinking part"),
            },
            _ => panic!("expected an assistant message"),
        }
    }

    #[test]
    fn keep_non_text_preserves_tool_parts() {
        let arr = vec![
            serde_json::json!({"Thinking": {"text": "hmm", "signature": "s"}}),
            serde_json::json!({"Text": "let me check"}),
            serde_json::json!({"ToolUse": {"id": "c1", "name": "bash", "args": {}}}),
            serde_json::json!({"Text": "done"}),
            serde_json::json!("bare string part"),
        ];
        let kept = keep_non_text(arr);
        assert_eq!(kept.len(), 2);
        assert!(kept[0].get("Thinking").is_some());
        assert!(kept[1].get("ToolUse").is_some());
    }

    #[test]
    fn message_text_flattens_parts() {
        let v = serde_json::json!({"User": [{"Text": "你好"}, {"Text": "世界"}]});
        assert_eq!(message_text(&v).as_deref(), Some("你好\n世界"));
        let empty = serde_json::json!({"User": [{"Text": "   "}]});
        assert!(message_text(&empty).is_none());
        assert!(message_text(&serde_json::json!({})).is_none());
    }

    #[test]
    fn excerpt_marks_the_match() {
        let text = "这是第一句话，这是第二句话里面有 target 这个词，还有更多内容在这里继续延伸下去";
        let out = excerpt(text, "target").expect("must find the query");
        assert!(out.contains('\u{1}'), "match must be delimited");
        let parts: Vec<&str> = out.split('\u{1}').collect();
        assert_eq!(parts[1], "target");
    }

    #[test]
    fn excerpt_handles_cjk_boundaries() {
        // Matching on characters must not cut a CJK char in half.
        let text = "搜索会话内的消息内容";
        let out = excerpt(text, "会话").expect("must find the query");
        let parts: Vec<&str> = out.split('\u{1}').collect();
        assert_eq!(parts[1], "会话");
    }

    #[test]
    fn excerpt_misses_when_absent() {
        assert!(excerpt("完全无关的文本", "zzz").is_none());
        assert!(excerpt("短", "太长了").is_none());
    }

    #[test]
    fn text_cache_evicts_least_recently_used() {
        let mut idx: HashMap<String, TextEntry> = HashMap::new();
        let mk = |name: &str, bytes: usize, touched: std::time::Instant| {
            (
                name.to_string(),
                TextEntry {
                    stamp: ((0, 0), 0),
                    bytes,
                    touched,
                    items: Vec::new(),
                },
            )
        };
        let now = std::time::Instant::now();
        // old(100) is the least recently used, mid(100), new(100).
        let (k, v) = mk("old", 100, now);
        idx.insert(k, v);
        std::thread::sleep(std::time::Duration::from_millis(5));
        let (k, v) = mk("mid", 100, std::time::Instant::now());
        idx.insert(k, v);
        std::thread::sleep(std::time::Duration::from_millis(5));
        let (k, v) = mk("new", 100, std::time::Instant::now());
        idx.insert(k, v);

        // Budget of 250 must drop exactly one entry — the LRU one.
        evict_text_cache(&mut idx, 250);
        assert!(!idx.contains_key("old"), "least recently used must go first");
        assert!(idx.contains_key("mid"));
        assert!(idx.contains_key("new"));

        // A budget smaller than a single entry keeps at least one entry.
        evict_text_cache(&mut idx, 1);
        assert_eq!(idx.len(), 1, "the newest entry must survive");
    }

    #[test]
    fn summary_head_parses_without_messages() {        // The metadata fields come before `messages` in the file; the head
        // parser must read them without touching the message array.
        let full = r#"{
  "id": "s_abc",
  "title": "标题",
  "workspace": "/tmp",
  "created_at": 1,
  "updated_at": 2,
  "pinned": true,
  "archived": false,
  "group": "",
  "model": "",
  "permission_mode": "ask",
  "thinking_level": 2,
  "messages": [ { "role": "user", "parts": { "User": [ { "Text": "hi" } ] } } ],
  "usage": { "input_tokens": 1 }
}"#;
        let s = parse_summary_head(full).expect("head must parse");
        assert_eq!(s.id, "s_abc");
        assert_eq!(s.title, "标题");
        assert!(s.pinned);
        assert_eq!(s.thinking_level, 2);
        // No `messages` key in the head -> nothing to parse.
        assert!(parse_summary_head("{\"id\":\"x\"}").is_none());
    }

    #[test]
    fn a_session_file_without_a_team_still_loads() {
        // Older session files have no `team` key: the field must default
        // to None rather than failing the whole session load.
        let old = serde_json::json!({
            "id": "s_old",
            "title": "老会话",
            "workspace": "w",
            "created_at": 1,
            "updated_at": 2,
            "messages": [],
        });
        let s: Session = serde_json::from_value(old).expect("old files must load");
        assert!(s.team.is_none());
    }

    #[test]
    fn team_state_round_trips_through_the_session() {
        let mut team = crate::team::TeamState::new();
        team.next_task_number = 2;
        team.tasks.push(crate::team::TeamTask {
            id: "task-1".into(),
            revision: 3,
            subject: "写文档".into(),
            description: "写 README".into(),
            status: crate::team::TaskStatus::InProgress,
            owner_id: Some("s_child".into()),
            owner_name: Some("agent-1".into()),
            blocked_by: vec!["task-0".into()],
            write_scopes: vec!["docs".into()],
            created_by: "agent-1".into(),
        });
        let s = Session {
            meta: SessionSummary {
                id: "s_x".into(),
                title: "t".into(),
                workspace: "w".into(),
                created_at: 0,
                updated_at: 0,
                pinned: false,
                archived: false,
                group: String::new(),
                model: String::new(),
                permission_mode: "ask".into(),
                thinking_level: 2,
                outcome: String::new(),
            dot: false,
            system_prompt: String::new(),
            minimal_mode: false,
            },
            messages: Vec::new(),
            pending: Vec::new(),
            queue_auto_drain: true,
            usage: UsageTotals::default(),
            goal: None,
            team: Some(team),
            mindmaps: None,
            turn_stats: Default::default(),
            plan: None,
            compactions: Vec::new(),
        };
        let json = serde_json::to_string(&s).expect("serialize");
        let back: Session = serde_json::from_str(&json).expect("deserialize");
        let t = back.team.expect("team survives the round trip");
        assert!(t.enabled);
        assert_eq!(t.tasks.len(), 1);
        assert_eq!(t.tasks[0].revision, 3);
        assert_eq!(t.tasks[0].owner_name.as_deref(), Some("agent-1"));
        assert_eq!(t.tasks[0].blocked_by, vec!["task-0".to_string()]);
        assert_eq!(t.tasks[0].write_scopes, vec!["docs".to_string()]);
        assert_eq!(t.tasks[0].status, crate::team::TaskStatus::InProgress);
    }

    #[tokio::test]
    async fn pending_inputs_are_stored_in_fifo_order_and_can_be_edited() {
        let root = std::env::temp_dir().join(format!(
            "parable-pending-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let store = SessionStore::with_root(root.clone());
        let s = store.create("w", "t").await;
        let item = |id: &str, kind: &str, text: &str| PendingInput {
            id: id.into(),
            kind: kind.into(),
            text: text.into(),
            attachments: Vec::new(),
            opts: crate::agent::TurnOptions::default(),
            fallback_reason: String::new(),
            created_at: 1,
        };
        store.add_pending(&s.meta.id, item("p1", "queue", "first")).await.unwrap();
        store.add_pending(&s.meta.id, item("p2", "queue", "second")).await.unwrap();
        store.add_pending(&s.meta.id, item("p3", "steer", "guide")).await.unwrap();
        assert_eq!(store.pending(&s.meta.id).await.len(), 3);

        let taken = store.take_pending(&s.meta.id, "queue", 1).await;
        assert_eq!(taken[0].id, "p1");
        assert_eq!(store.pending(&s.meta.id).await.len(), 2);
        assert!(store.update_pending_text(&s.meta.id, "p2", "edited").await.is_some());
        let promoted = store.promote_steer_to_queue(&s.meta.id, "guide.noToolBoundary").await;
        assert_eq!(promoted[0].id, "p3");
        assert_eq!(promoted[0].fallback_reason, "guide.noToolBoundary");
        assert_eq!(store.pending(&s.meta.id).await[1].kind, "queue");
        assert!(store.remove_pending(&s.meta.id, "p2").await.is_some());
        let _ = std::fs::remove_dir_all(&root);
    }


    // ---------- 裁剪的组对齐 ----------

    /// 测试消息工厂：user 纯文本 / assistant 带 ToolUse / user 带 ToolResult。
    fn user_text(t: &str) -> StoredMessage {
        StoredMessage {
            role: "user".into(),
            parts: serde_json::json!({"User": [{"Text": t}]}),
            displays: Vec::new(),
            turn: String::new(),
            hidden: false,
            rpc_id: String::new(),
            created_at: 1,
        }
    }

    fn assistant_tool_use(id: &str) -> StoredMessage {
        StoredMessage {
            role: "assistant".into(),
            parts: serde_json::json!({"Assistant": [
                {"ToolUse": {"id": id, "name": "bash", "args": {}}}
            ]}),
            displays: Vec::new(),
            rpc_id: String::new(),
            turn: String::new(),
            hidden: false,
            created_at: 1,
        }
    }

    fn user_tool_result(id: &str) -> StoredMessage {
        StoredMessage {
            role: "user".into(),
            parts: serde_json::json!({"User": [
                {"ToolResult": {"id": id, "content": "ok", "is_error": false}}
            ]}),
            displays: Vec::new(),
            rpc_id: String::new(),
            turn: String::new(),
            hidden: false,
            created_at: 1,
        }
    }

    /// 断言历史里没有 dangling tool_use / orphan tool_result：
    /// 含 ToolUse 的 assistant 之后必须紧跟配对的 tool_result 组，
    /// 含 ToolResult 的 user 之前必须有含 ToolUse 的 assistant。
    fn assert_no_dangling(msgs: &[StoredMessage]) {
        for (i, m) in msgs.iter().enumerate() {
            if has_tool_use(m) {
                assert!(
                    i + 1 < msgs.len() && has_tool_result(&msgs[i + 1]),
                    "message {i}: tool_use without its tool_result right after"
                );
            }
            if has_tool_result(m) {
                assert!(
                    i > 0 && has_tool_use(&msgs[i - 1]),
                    "message {i}: orphan tool_result without its tool_use before"
                );
            }
        }
    }

    /// 造一个 store，写入 [user, assistant(tool_use), user(tool_result), user]。
    async fn store_with_tool_group() -> (SessionStore, String, std::path::PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "parable-align-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let store = SessionStore::with_root(root.clone());
        let id = "s_align_grp".to_string();
        store
            .insert_full(Session {
                meta: SessionSummary { id: id.clone(), ..Default::default() },
                messages: vec![
                    user_text("hi"),
                    assistant_tool_use("c1"),
                    user_tool_result("c1"),
                    user_text("next"),
                ],
                pending: Vec::new(),
            queue_auto_drain: true,
                usage: UsageTotals::default(),
                goal: None,
                team: None,
                mindmaps: None,
                turn_stats: Default::default(),
                plan: None,
                compactions: Vec::new(),
            })
            .await
            .expect("seed messages");
        (store, id, root)
    }

    #[test]
    fn align_split_pulls_boundaries_to_group_heads() {
        let msgs = vec![
            user_text("hi"),
            assistant_tool_use("c1"),
            user_tool_result("c1"),
            user_text("next"),
        ];
        // 落在 tool_result 上（组头在切分点之前）→ 回退到组头 assistant。
        assert_eq!(align_split(&msgs, 2), 1);
        // 组尾之后的干净边界（整组都在切分点之前）→ 不动。
        assert_eq!(align_split(&msgs, 3), 3);
        // 组头本身 → 不动（组整体落在保留侧）。
        assert_eq!(align_split(&msgs, 1), 1);
        // 干净边界（首条 user）→ 不动。
        assert_eq!(align_split(&msgs, 0), 0);
        // 末尾边界（= len）→ 不动。
        assert_eq!(align_split(&msgs, 4), 4);
    }

    #[test]
    fn align_split_end_extends_to_group_tails() {
        let msgs = vec![
            user_text("hi"),
            assistant_tool_use("c1"),
            user_tool_result("c1"),
            user_text("next"),
        ];
        // 终点在含 ToolUse 的 assistant 之后 → 扩到把 tool_result 一并纳入。
        assert_eq!(align_split_end(&msgs, 2), 3);
        // 终点在 tool_result 上（组头在删除区间内）→ 扩到组尾。
        assert_eq!(align_split_end(&msgs, 3), 3);
        // 干净边界 → 不动。
        assert_eq!(align_split_end(&msgs, 1), 1);
        // 末尾边界 → 不动。
        assert_eq!(align_split_end(&msgs, 4), 4);
    }

    /// from=2（tool_result 处）删除：必须回退到组头，整组一起删，
    /// 留下的历史没有孤儿 tool_result。
    #[tokio::test]
    async fn delete_range_aligns_from_out_of_a_tool_group() {
        let (store, id, root) = store_with_tool_group().await;
        store.delete_range(&id, 2, None).await.unwrap();
        let msgs = store.messages(&id).await;
        assert_eq!(msgs.len(), 1, "整组回退后只剩开头的 user 消息");
        assert_eq!(msgs[0].role, "user");
        assert_no_dangling(&msgs);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// end=2（含 ToolUse 的 assistant 之后）删除：必须扩到把 tool_result
    /// 一并删掉，留下的历史没有 dangling tool_use。
    #[tokio::test]
    async fn delete_range_aligns_end_over_a_tool_group() {
        let (store, id, root) = store_with_tool_group().await;
        store.delete_range(&id, 0, Some(2)).await.unwrap();
        let msgs = store.messages(&id).await;
        assert_eq!(msgs.len(), 1, "end 对齐后只剩最后的 user 消息");
        assert_eq!(msgs[0].role, "user");
        assert_no_dangling(&msgs);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 只删 tool_result 那一条（from=2, end=3）：from 回退到组头后
    /// 变成删整组，干净边界上的 user 消息原样保留。
    #[tokio::test]
    async fn delete_range_single_tool_result_still_removes_the_group() {
        let (store, id, root) = store_with_tool_group().await;
        store.delete_range(&id, 2, Some(3)).await.unwrap();
        let msgs = store.messages(&id).await;
        assert_eq!(msgs.len(), 2, "剩下的两条都是干净的 user 消息");
        assert!(msgs.iter().all(|m| !has_tool_use(m) && !has_tool_result(m)));
        assert_no_dangling(&msgs);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 删首条 user（from=0, end=1）是干净边界：tool 组完整保留，不动。
    #[tokio::test]
    async fn delete_range_on_a_clean_boundary_keeps_the_group() {
        let (store, id, root) = store_with_tool_group().await;
        store.delete_range(&id, 0, Some(1)).await.unwrap();
        let msgs = store.messages(&id).await;
        assert_eq!(msgs.len(), 3);
        assert!(has_tool_use(&msgs[0]) && has_tool_result(&msgs[1]));
        assert_no_dangling(&msgs);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// compact_store 的 keep_from 落在组中间时回退到组头：摘要消息在最前，
    /// 其后第一组 tool_use/tool_result 完整保留。
    #[tokio::test]
    async fn compact_store_aligns_keep_from_to_group_head() {
        let (store, id, root) = store_with_tool_group().await;
        let folded = store.compact_store(&id, 2, "摘要").await.unwrap();
        assert_eq!(folded, 1, "对齐后真正折进摘要的是 1 条（组头前的那条 user）");
        let msgs = store.messages(&id).await;
        assert_eq!(msgs.len(), 4, "摘要 + tool 组 + 末尾 user");
        assert_eq!(message_text(&msgs[0].parts).as_deref(), Some("摘要"));
        assert!(has_tool_use(&msgs[1]));
        assert!(has_tool_result(&msgs[2]));
        assert_no_dangling(&msgs);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// keep_from 落在干净边界（组尾之后）时不回退：整组折进摘要。
    #[tokio::test]
    async fn compact_store_keeps_clean_boundaries() {
        let (store, id, root) = store_with_tool_group().await;
        let folded = store.compact_store(&id, 3, "摘要").await.unwrap();
        assert_eq!(folded, 3);
        let msgs = store.messages(&id).await;
        assert_eq!(msgs.len(), 2, "摘要 + 末尾 user");
        assert_no_dangling(&msgs);
        let _ = std::fs::remove_dir_all(&root);
    }

    // ---------- 压缩归档（回看压缩前原始对话） ----------

    /// 一次压缩：被折叠的原始消息完整进归档（parts/displays/turn/created_at 原样），
    /// 摘要检查点的 created_at 与归档一致；meta 列表不带正文；重开 store 仍读得到。
    #[tokio::test]
    async fn compact_store_archives_folded_messages_verbatim() {
        let (store, id, root) = store_with_tool_group().await;
        let before = store.messages(&id).await;
        assert_eq!(before.len(), 4);
        let folded = store.compact_store(&id, 3, "摘要").await.unwrap();
        assert_eq!(folded, 3);
        let meta = store.compaction_meta(&id).await;
        assert_eq!(meta.len(), 1);
        assert!(meta[0].messages.is_empty(), "meta 列表不携带归档正文");
        assert_eq!(meta[0].folded, 3);
        assert_eq!(meta[0].messages.len(), 0);
        assert!(meta[0].id.starts_with("cmp_"));
        assert!(!meta[0].manual, "旧入口按摘要正文判定非手动");
        let msgs = store.messages(&id).await;
        assert_eq!(meta[0].created_at, msgs[0].created_at, "检查点与归档共用 created_at");
        let a = store.compaction_archive(&id, &meta[0].id).await.expect("archive exists");
        assert_eq!(a.messages.len(), 3);
        for i in 0..3 {
            assert_eq!(
                serde_json::to_value(&a.messages[i]).unwrap(),
                serde_json::to_value(&before[i]).unwrap(),
                "archived message {i} must be byte-identical to the original"
            );
        }
        assert!(store.compaction_archive(&id, "cmp_missing").await.is_none());
        // 落盘：换一个 store 实例（冷缓存）走磁盘读。
        let store2 = SessionStore::with_root(root.clone());
        let meta2 = store2.compaction_meta(&id).await;
        assert_eq!(meta2.len(), 1);
        let a2 = store2.compaction_archive(&id, &meta2[0].id).await.expect("archive from disk");
        assert_eq!(a2.messages.len(), 3);
        assert_eq!(a2.messages[1].role, "assistant");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 旧 compact_store 入口：摘要正文里带 "summarised by hand" 时归档标记为手动。
    #[tokio::test]
    async fn compact_store_marks_manual_from_summary_body() {
        let (store, id, root) = store_with_tool_group().await;
        let folded = store
            .compact_store(&id, 1, "summary (summarised by hand) 摘要")
            .await
            .unwrap();
        assert_eq!(folded, 1);
        let meta = store.compaction_meta(&id).await;
        assert_eq!(meta.len(), 1);
        assert!(meta[0].manual);
        assert_eq!(store.compaction_archive(&id, &meta[0].id).await.unwrap().messages.len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 多次压缩（手动 + 自动）：各自一份归档、按顺序追加、互不覆盖；
    /// 第二次折叠的正是第一次的摘要检查点。
    #[tokio::test]
    async fn compactions_append_in_order_and_keep_each_archive() {
        let (store, id, root) = store_with_tool_group().await;
        // 第一次：手动 /compact，折前 3 条。
        let f1 = store.compact_store_neutral(&id, 3, "摘要一 manual body", true).await.unwrap();
        assert_eq!(f1, 3);
        // 追加一条新消息 → messages = [摘要一, next, 再来一轮]。
        store.append_message(&id, user_text("再来一轮")).await.unwrap();
        // 第二次：自动压缩，折前 1 条（= 上一次的摘要检查点）。
        let f2 = store.compact_store_neutral(&id, 1, "摘要二 auto body", false).await.unwrap();
        assert_eq!(f2, 1);
        let meta = store.compaction_meta(&id).await;
        assert_eq!(meta.len(), 2, "两次压缩两份归档");
        assert!(meta[0].created_at < meta[1].created_at, "按发生顺序");
        assert!(meta[0].manual && !meta[1].manual, "manual 标记区分手动/自动");
        assert_ne!(meta[0].id, meta[1].id);
        let a1 = store.compaction_archive(&id, &meta[0].id).await.unwrap();
        let a2 = store.compaction_archive(&id, &meta[1].id).await.unwrap();
        assert_eq!(a1.messages.len(), 3);
        assert_eq!(a2.messages.len(), 1);
        assert!(
            message_text(&a2.messages[0].parts).unwrap_or_default().contains("摘要一"),
            "第二次折叠的是第一次的摘要检查点，不是原始消息"
        );
        // 当前时间线只剩第二条摘要 + 两条消息。
        let cur = store.messages(&id).await;
        assert!(message_text(&cur[0].parts).unwrap_or_default().contains("摘要二"));
        // 冷缓存重开后两份归档都在。
        let store2 = SessionStore::with_root(root.clone());
        let meta2 = store2.compaction_meta(&id).await;
        assert_eq!(meta2.len(), 2);
        assert_eq!(store2.compaction_archive(&id, &meta2[0].id).await.unwrap().messages.len(), 3);
        assert_eq!(store2.compaction_archive(&id, &meta2[1].id).await.unwrap().messages.len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 老会话没有 compactions 字段也能反序列化（归档列表为空，不报错）。
    #[test]
    fn legacy_session_without_compactions_loads_empty() {
        // v0.5.39 之前的会话文件：没有 compactions 字段，消息也没有 displays。
        let old = r#"{ "id": "s_old", "title": "旧会话", "workspace": "", "created_at": 1,
            "updated_at": 2, "messages": [
            {"role":"user","parts":{"User":[{"Text":"hi"}]}} ] }"#;
        let s: Session = serde_json::from_str(old).expect("legacy session still parses");
        assert!(s.compactions.is_empty());
        assert_eq!(s.messages.len(), 1);
    }

    // ---------- parse_summary_head ----------

    /// 元数据字符串值里出现 "messages" 字面量（值恰好等于它、或以它结尾），
    /// 头部解析必须跳过这些假键位置，切在真正的对象键上。
    #[test]
    fn summary_head_ignores_messages_literals_inside_strings() {
        let tricky = r#"{
  "id": "s_tricky",
  "title": "以 \"messages\" 结尾的标题",
  "workspace": "messages",
  "created_at": 1,
  "updated_at": 2,
  "messages": [{"role": "user", "parts": {"User": [{"Text": "hi"}]}}],
  "usage": {"input_tokens": 1}
}"#;
        let s = parse_summary_head(tricky).expect("must cut at the real key");
        assert_eq!(s.id, "s_tricky");
        assert_eq!(s.created_at, 1);
        assert_eq!(s.updated_at, 2);
    }

    // ---------- SessionCache：有界 LRU ----------

    fn blank_session(id: &str) -> Session {
        Session {
            meta: SessionSummary { id: id.into(), ..Default::default() },
            messages: Vec::new(),
            pending: Vec::new(),
            queue_auto_drain: true,
            usage: UsageTotals::default(),
            goal: None,
            team: None,
            mindmaps: None,
            turn_stats: Default::default(),
            plan: None,
            compactions: Vec::new(),
        }
    }

    /// 超出上限时按 LRU 淘汰「最久未用」的条目；被访问过的条目不该先走。
    #[test]
    fn session_cache_evicts_least_recently_used_beyond_cap() {
        let mut c = SessionCache::new();
        let aged = std::time::Instant::now() - SESSION_CACHE_GRACE - std::time::Duration::from_secs(1);
        for i in 0..10u64 {
            let id = format!("s_{i}");
            c.map.insert(
                id.clone(),
                CacheSlot { session: blank_session(&id), last_used: i + 1, last_used_at: aged },
            );
        }
        c.tick = 10;
        // 访问 s_5：它变成热的（在宽限期内），不该被淘汰。
        assert!(c.get("s_5").is_some());
        // 插入新条目，触发淘汰。
        c.insert("s_new".into(), blank_session("s_new"));

        assert!(c.map.len() <= SESSION_CACHE_MAX, "len={}", c.map.len());
        assert!(c.contains_key("s_new"), "newly inserted entry must survive");
        assert!(c.contains_key("s_5"), "recently touched entry must survive");
        assert!(!c.contains_key("s_0"), "oldest untouched entry must be the first victim");
    }

    /// 宽限期内不淘汰：刚 load 进来、马上要写盘的会话不能被并发踢掉。
    #[test]
    fn session_cache_respects_grace_period() {
        let mut c = SessionCache::new();
        for i in 0..(SESSION_CACHE_MAX + 4) {
            let id = format!("s_{i}");
            c.insert(id.clone(), blank_session(&id));
        }
        // 全部都很新 → 暂时超限但不淘汰。
        assert_eq!(c.map.len(), SESSION_CACHE_MAX + 4);
        assert!(c.contains_key("s_0"));
    }

    /// 只读加载（检索/回填统计/导出走的路）不得把会话塞进常驻缓存。
    #[tokio::test]
    async fn load_readonly_does_not_populate_the_hot_cache() {
        let root = std::env::temp_dir().join(format!(
            "parable-ro-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();
        for i in 0..12 {
            let id = format!("s_ro_{i}");
            let json = serde_json::to_string(&blank_session(&id)).unwrap();
            std::fs::write(root.join(format!("{id}.json")), json).unwrap();
        }
        let store = SessionStore::with_root(root.clone());
        for i in 0..12 {
            let id = format!("s_ro_{i}");
            assert!(store.load_readonly(&id).await.is_some(), "{id} must load");
        }
        assert!(
            store.cache.lock().await.map.is_empty(),
            "load_readonly must not insert into the hot cache"
        );
        // 正常打开（load）仍然会进缓存。
        assert!(store.load("s_ro_3").await.is_some());
        assert!(store.cache.lock().await.contains_key("s_ro_3"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
