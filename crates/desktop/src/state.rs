//! Shared application state for the native egui desktop shell.
//!
//! All long-lived UI state lives in one `AppState` behind a mutex (`state::with` / `state::with_mut`).
//! Background tasks (HTTP calls, SSE pump) mutate it from tokio threads and call `net::repaint()`;
//! the UI thread only holds the lock while painting / handling input.

use crate::net::UsageAgg;
use crate::util::*;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, OnceLock};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Chat,
    Plugins,
    Auto,
    Team,
    Usage,
}

impl Page {
    pub fn id(self) -> &'static str {
        match self {
            Page::Chat => "chat",
            Page::Plugins => "plugins",
            Page::Auto => "auto",
            Page::Team => "team",
            Page::Usage => "usage",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Toast {
    pub text: String,
    pub kind: ToastKind,
    pub until: f64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ToastKind {
    Info,
    Ok,
    Err,
}

/// An attachment reference (uploaded through `POST /api/attachments`).
#[derive(Clone, Debug, Default)]
pub struct Att {
    pub path: String,
    pub name: String,
    pub size: u64,
    /// "image" | "file"
    pub kind: String,
}

impl Att {
    pub fn from_json(v: &Value) -> Att {
        Att {
            path: vstr(v, "path"),
            name: {
                let n = vstr(v, "name");
                if n.is_empty() {
                    std::path::Path::new(&vstr(v, "path"))
                        .file_name()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_default()
                } else {
                    n
                }
            },
            size: vu64(v, "size"),
            kind: {
                let k = vstr(v, "kind");
                if k.is_empty() {
                    "file".into()
                } else {
                    k
                }
            },
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    User,
    Assistant,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ToolStatus {
    Running,
    Ok,
    Err,
    Denied,
    Cancelled,
}

/// One tool invocation in the chat flow (streamed live or rebuilt from stored messages).
#[derive(Clone, Debug)]
pub struct ToolBlock {
    pub call_id: String,
    pub name: String,
    pub title: String,
    pub args: Value,
    pub status: ToolStatus,
    /// Raw tool result text handed back to the model (`tool.result.output` / ToolResult.content).
    pub output: String,
    /// `DisplayKind::to_payload()` object: `{"kind":"read"|"diff"|"shell"|"plain"|"ask"|"todo"|"search"|"image", …}`.
    pub display: Value,
    /// Expanded state of the tool card.
    pub open: bool,
    /// Streaming stdout chunks (`tool.progress`).
    pub progress: String,
    /// Pending permission request payload (`permission.request`) while awaiting the user.
    pub perm: Option<Value>,
    /// True once a permission prompt was shown for this call.
    pub asked: bool,
    /// Start timestamp (ms) for live cards, 0 if unknown.
    pub ts: u64,
}

impl ToolBlock {
    pub fn new(call_id: &str, name: &str, title: &str, args: Value) -> Self {
        ToolBlock {
            call_id: call_id.to_string(),
            name: name.to_string(),
            title: title.to_string(),
            args,
            status: ToolStatus::Running,
            output: String::new(),
            display: Value::Null,
            open: false,
            progress: String::new(),
            perm: None,
            asked: false,
            ts: now_ms(),
        }
    }
}

#[derive(Clone, Debug)]
pub enum Block {
    Text(String),
    Thinking {
        text: String,
        ms: u64,
        open: bool,
    },
    Tool(ToolBlock),
}

/// One chat bubble / assistant turn in the conversation flow.
#[derive(Clone, Debug)]
pub struct MsgItem {
    pub role: Role,
    /// User bubble text.
    pub text: String,
    /// User attachments.
    pub atts: Vec<Att>,
    /// Assistant blocks (text / thinking / tool cards).
    pub blocks: Vec<Block>,
    pub ts: u64,
    /// True while the assistant item is being streamed from SSE.
    pub streaming: bool,
    /// Model that produced this turn (from `turn.start`).
    pub model: String,
    /// Turn id (from `turn.start` / stored message `turn`).
    pub turn: String,
    /// Small caption appended under the bubble (e.g. error note / cancelled).
    pub note: String,
}

impl MsgItem {
    pub fn user(text: &str, atts: Vec<Att>, ts: u64, turn: &str) -> Self {
        MsgItem {
            role: Role::User,
            text: text.to_string(),
            atts,
            blocks: Vec::new(),
            ts,
            streaming: false,
            model: String::new(),
            turn: turn.to_string(),
            note: String::new(),
        }
    }
    pub fn assistant_stream(ts: u64, model: &str, turn: &str) -> Self {
        MsgItem {
            role: Role::Assistant,
            text: String::new(),
            atts: Vec::new(),
            blocks: Vec::new(),
            ts,
            streaming: true,
            model: model.to_string(),
            turn: turn.to_string(),
            note: String::new(),
        }
    }
    /// Push (or append to) the trailing text block.
    pub fn push_text(&mut self, chunk: &str) {
        if let Some(Block::Text(t)) = self.blocks.last_mut() {
            t.push_str(chunk);
        } else {
            self.blocks.push(Block::Text(chunk.to_string()));
        }
    }
    /// Push (or append to) the trailing thinking block.
    pub fn push_thinking(&mut self, chunk: &str) {
        if let Some(Block::Thinking { text, .. }) = self.blocks.last_mut() {
            text.push_str(chunk);
        } else {
            self.blocks.push(Block::Thinking {
                text: chunk.to_string(),
                ms: 0,
                open: true,
            });
        }
    }
    /// First textual content (for previews / copy).
    pub fn plain_text(&self) -> String {
        if self.role == Role::User {
            return self.text.clone();
        }
        let mut out = String::new();
        for b in &self.blocks {
            match b {
                Block::Text(t) => out.push_str(t),
                Block::Tool(t) => {
                    let d = t.display.get("kind").and_then(|k| k.as_str()).unwrap_or("");
                    if d == "shell" || t.name == "bash" || t.name == "shell" {
                        if let Some(cmd) = t.args.get("command").and_then(|c| c.as_str()) {
                            out.push_str(&format!("\n$ {}\n", cmd));
                        }
                    }
                }
                _ => {}
            }
        }
        out
    }
}

/// A pending `ask_user` question awaiting an answer (`POST /api/answer`).
#[derive(Clone, Debug)]
pub struct AskReq {
    pub call_id: String,
    pub session: String,
    pub question: String,
    pub options: Vec<String>,
    pub answer: String,
}

/// One row in the Ctrl+K command palette.
#[derive(Clone, Debug)]
pub struct CmdItem {
    pub id: String,
    pub title: String,
    /// Section / category caption.
    pub group: String,
    /// Right-aligned hint (shortcut or status).
    pub hint: String,
    pub keywords: String,
}

pub struct AppState {
    // ---- boot / connection
    pub ready: bool,
    pub boot_error: String,
    pub booting: bool,
    // ---- navigation
    pub page: Page,
    pub settings_open: bool,
    pub settings_tab: String,
    pub palette_open: bool,
    pub palette_q: String,
    pub palette_idx: usize,
    pub stats_open: bool,
    pub sidebar_open: bool,
    pub sidebar_width: f32,
    // ---- config mirror (`GET /api/config`, snake_case)
    pub config: Value,
    pub config_loaded: bool,
    pub lang: String,
    // ---- server status (`GET /api/status`)
    pub status: Value,
    // ---- model selector (`GET /api/models`)
    pub models: Vec<Value>,
    pub model_sel: String,
    pub perm_mode: String,
    pub think_lvl: u32,
    pub plan_mode: bool,
    // ---- sessions
    pub sessions: Vec<Value>,
    pub sessions_total: usize,
    pub current_sid: String,
    pub title: String,
    pub workspace: String,
    pub items: Vec<MsgItem>,
    pub busy: bool,
    pub turn_id: String,
    pub turn_t0: f64,
    pub pending: Vec<Value>,
    // ---- interactive requests
    pub perm_asks: Vec<Value>,
    pub ask: Option<AskReq>,
    pub plan: Value,
    // ---- composer
    pub input: String,
    pub atts: Vec<Att>,
    pub focus_input: bool,
    pub scroll_bottom: bool,
    // ---- loading bookkeeping
    pub loading_sid: String,
    pub loaded_sid: String,
    pub last_seq: u64,
    // ---- stats
    pub last_turn_ms: f64,
    pub last_usage: Value,
    pub usage: UsageAgg,
    /// Latest `status` SSE payload: `{turns, steps, tps, modelMs, toolMs, ttftMs, tokens:{total, cacheHit, uncached, cacheRead, output}, context:{used, limit, system, tools, messages}}`.
    pub live_stats: Value,
    // ---- transient
    pub toasts: Vec<Toast>,
    pub expect_sid: bool,
    pub sse_connected: bool,
    pub sse_epoch: u64,
    /// Cross-module cache (profile list, pairing payload, git status …).
    pub kv: HashMap<String, Value>,
    /// Persisted small key/values (last session, window prefs).
    pub prefs: HashMap<String, Value>,
}

impl Default for AppState {
    fn default() -> Self {
        AppState {
            ready: false,
            boot_error: String::new(),
            booting: false,
            page: Page::Chat,
            settings_open: false,
            settings_tab: "g".into(),
            palette_open: false,
            palette_q: String::new(),
            palette_idx: 0,
            stats_open: false,
            sidebar_open: true,
            sidebar_width: 264.0,
            config: Value::Null,
            config_loaded: false,
            lang: "zh".into(),
            status: Value::Null,
            models: Vec::new(),
            model_sel: String::new(),
            perm_mode: "ask".into(),
            think_lvl: 0,
            plan_mode: false,
            sessions: Vec::new(),
            sessions_total: 0,
            current_sid: String::new(),
            title: String::new(),
            workspace: String::new(),
            items: Vec::new(),
            busy: false,
            turn_id: String::new(),
            turn_t0: 0.0,
            pending: Vec::new(),
            perm_asks: Vec::new(),
            ask: None,
            plan: Value::Null,
            input: String::new(),
            atts: Vec::new(),
            focus_input: false,
            scroll_bottom: false,
            loading_sid: String::new(),
            loaded_sid: String::new(),
            last_seq: 0,
            last_turn_ms: 0.0,
            last_usage: Value::Null,
            usage: UsageAgg::default(),
            live_stats: Value::Null,
            toasts: Vec::new(),
            expect_sid: false,
            sse_connected: false,
            sse_epoch: 0,
            kv: HashMap::new(),
            prefs: HashMap::new(),
        }
    }
}

impl AppState {
    pub fn toast(&mut self, text: impl Into<String>) {
        self.toast_kind(text, ToastKind::Info);
    }

    pub fn toast_ok(&mut self, text: impl Into<String>) {
        self.toast_kind(text, ToastKind::Ok);
    }

    pub fn toast_err(&mut self, text: impl Into<String>) {
        self.toast_kind(text, ToastKind::Err);
    }

    pub fn toast_kind(&mut self, text: impl Into<String>, kind: ToastKind) {
        let text = text.into();
        if text.is_empty() {
            return;
        }
        let now = now_ms() as f64 / 1000.0;
        // Deduplicate an identical toast that is still on screen.
        if let Some(last) = self.toasts.iter_mut().rev().find(|t| t.text == text && t.until > now) {
            last.until = now + if kind == ToastKind::Err { 5.0 } else { 2.8 };
            last.kind = kind;
            return;
        }
        self.toasts.push(Toast {
            text,
            kind,
            until: now + if kind == ToastKind::Err { 5.0 } else { 2.8 },
        });
        if self.toasts.len() > 5 {
            let drop = self.toasts.len() - 5;
            self.toasts.drain(0..drop);
        }
    }

    /// Expire old toasts (called each frame).
    pub fn prune_toasts(&mut self) {
        let now = now_ms() as f64 / 1000.0;
        self.toasts.retain(|t| t.until > now);
    }

    // ---- config accessors (snake_case keys of `GET /api/config`)
    pub fn cfg(&self, key: &str) -> Value {
        self.config.get(key).cloned().unwrap_or(Value::Null)
    }

    pub fn cfg_str(&self, key: &str, def: &str) -> String {
        let v = vstr(&self.config, key);
        if v.is_empty() {
            def.to_string()
        } else {
            v
        }
    }

    pub fn cfg_bool(&self, key: &str, def: bool) -> bool {
        match self.config.get(key) {
            Some(Value::Bool(b)) => *b,
            Some(Value::Number(n)) => n.as_i64().unwrap_or(0) != 0,
            Some(Value::String(s)) => s == "true" || s == "1",
            _ => def,
        }
    }

    pub fn cfg_u32(&self, key: &str, def: u32) -> u32 {
        match self.config.get(key) {
            Some(Value::Number(n)) => n.as_u64().unwrap_or(def as u64) as u32,
            Some(Value::String(s)) => s.parse().unwrap_or(def),
            _ => def,
        }
    }

    pub fn cfg_f32(&self, key: &str, def: f32) -> f32 {
        match self.config.get(key) {
            Some(Value::Number(n)) => n.as_f64().unwrap_or(def as f64) as f32,
            Some(Value::String(s)) => s.parse().unwrap_or(def),
            _ => def,
        }
    }

    pub fn kv_get(&self, key: &str) -> Option<&Value> {
        self.kv.get(key)
    }

    /// Persist a preference to `<home>/desktop-prefs.json`.
    pub fn set_pref(&mut self, key: &str, v: Value) {
        self.prefs.insert(key.to_string(), v);
        save_prefs(&self.prefs);
    }
}

static STATE: OnceLock<Mutex<AppState>> = OnceLock::new();

pub fn state_lock() -> &'static Mutex<AppState> {
    STATE.get_or_init(|| Mutex::new(AppState::default()))
}

pub fn with<R>(f: impl FnOnce(&AppState) -> R) -> R {
    let g = state_lock().lock().unwrap_or_else(|p| p.into_inner());
    f(&g)
}

pub fn with_mut<R>(f: impl FnOnce(&mut AppState) -> R) -> R {
    let mut g = state_lock().lock().unwrap_or_else(|p| p.into_inner());
    f(&mut g)
}

/// Lock with try_lock; returns None when another thread currently holds the lock
/// (used by hot paths that can skip a frame instead of blocking the UI thread).
pub fn try_with_mut<R>(f: impl FnOnce(&mut AppState) -> R) -> Option<R> {
    let mut g = state_lock().try_lock().ok()?;
    Some(f(&mut g))
}

pub fn guard() -> MutexGuard<'static, AppState> {
    state_lock().lock().unwrap_or_else(|p| p.into_inner())
}

fn prefs_path() -> std::path::PathBuf {
    harness::config::Config::home_dir().join("desktop-prefs.json")
}

pub fn load_prefs() -> HashMap<String, Value> {
    let mut out = HashMap::new();
    if let Ok(text) = std::fs::read_to_string(prefs_path()) {
        if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&text) {
            for (k, v) in map {
                out.insert(k, v);
            }
        }
    }
    out
}

pub fn save_prefs(prefs: &HashMap<String, Value>) {
    let path = prefs_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let obj = serde_json::Map::from_iter(prefs.iter().map(|(k, v)| (k.clone(), v.clone())));
    if let Ok(text) = serde_json::to_string_pretty(&Value::Object(obj)) {
        let _ = std::fs::write(path, text);
    }
}

/// Resolve the label for a model value `"<provider>/<model>"` from the loaded selector list.
pub fn model_label(models: &[Value], value: &str) -> String {
    for m in models {
        if vstr(m, "value") == value {
            let label = vstr(m, "label");
            let provider = vstr(m, "provider");
            if label.is_empty() {
                return value.to_string();
            }
            if provider.is_empty() {
                return label;
            }
            return format!("{} · {}", provider, label);
        }
    }
    if value.is_empty() {
        String::new()
    } else {
        value.to_string()
    }
}

/// Whether the given model value advertises thinking support (caps from `/api/models`).
pub fn model_thinking(models: &[Value], value: &str) -> bool {
    for m in models {
        if vstr(m, "value") == value {
            return vbool(m, "thinking");
        }
    }
    false
}