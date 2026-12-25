//! 团队页思维导图：纯模型 + 操作引擎（无 IO、无 panic、强校验）。
//!
//! 契约：`docs/design/team-mindmap.md` 第 2、3、4.1 节。
//!
//! 契约歧义处的安全取舍（在这里集中说明，方便后续审查）：
//! - 状态计数器：契约第 2 节只列了 `nextMapNumber` / `nextNodeNumber`。边 id 同样要求唯一且
//!   不复用，因此额外持久化 `nextEdgeNumber`（`#[serde(default)]`，缺省 1）。
//! - 活动记录顺序：新记录插在队首，最多保留 [`MAX_ACTIVITY`] 条。
//! - `duplicate_map` 不新增活动 kind，复用 `ops`，label 为复制说明。
//! - `clear_fields` 只接受契约第 3 节列出的字段；出现未识别字段直接报错，避免静默吞掉笔误。
//! - 时间戳统一取 `SystemTime::now()` 毫秒。
//! - 颜色 / 图标 / 链接等自由文本只做长度与非空校验，不强制调色板枚举。

use crate::error::HarnessError;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

// ---------------------------------------------------------------------------
// 上限常量（契约 4.1）
// ---------------------------------------------------------------------------

/// 最多导图数。
pub const MAX_MAPS: usize = 24;
/// 每图最多节点数。
pub const MAX_NODES: usize = 512;
/// 每图最多边数。
pub const MAX_EDGES: usize = 512;
/// 撤销/重做快照栈深度。
pub const MAX_HISTORY: usize = 24;
/// 每图最多活动记录。
pub const MAX_ACTIVITY: usize = 80;

// 其余字符串 / 数量上限（契约第 2 节约束）。
const MAX_TITLE_LEN: usize = 120;
const MAX_TEXT_LEN: usize = 4_000;
const MAX_NOTE_LEN: usize = 20_000;
const MAX_TAG_LEN: usize = 32;
const MAX_TAGS: usize = 16;
const MAX_LINK_LEN: usize = 2_000;
const MAX_BATCH_OPS: usize = 200;
/// `set_tree` 输入树的最大嵌套深度（根为 0），防止深递归导致栈溢出。
const MAX_TREE_DEPTH: usize = 64;
const MAX_ID_LEN: usize = 32;
const MAX_COLOR_LEN: usize = 64;
const MAX_LABEL_LEN: usize = 200;
const MAX_DESC_LEN: usize = 2_000;
const MIN_NODE_WIDTH: u32 = 180;
const MAX_NODE_WIDTH: u32 = 320;
const MIN_SCALE: f64 = 0.75;
const MAX_SCALE: f64 = 1.5;

// ---------------------------------------------------------------------------
// 枚举白名单
// ---------------------------------------------------------------------------

const LAYOUTS: &[&str] = &["right", "left", "both", "org", "radial", "fishbone"];
const SHAPES: &[&str] = &["rounded", "pill", "rect", "underline", "cloud", "card"];
const STATUSES: &[&str] = &["none", "todo", "doing", "done", "blocked"];
const PRIORITIES: &[&str] = &["none", "low", "medium", "high", "urgent"];
const EDGE_KINDS: &[&str] = &["relation", "dependency", "flow"];
const EDGE_STYLES: &[&str] = &["solid", "dashed", "dotted"];
const THEME_PRESETS: &[&str] = &["paper", "ocean", "forest", "sunset", "mono", "night", "custom"];
const FONTS: &[&str] = &["sans", "serif", "mono", "round"];
const CONNECTIONS: &[&str] = &["curve", "elbow", "straight", "tapered"];
const GRIDS: &[&str] = &["dots", "lines", "none"];

// ---------------------------------------------------------------------------
// 基础数据模型（文档 JSON：camelCase）
// ---------------------------------------------------------------------------

/// 世界坐标位置。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Position {
    pub x: f64,
    pub y: f64,
}

/// 思维导图节点。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MindMapNode {
    pub id: String,
    pub parent_id: Option<String>,
    pub text: String,
    #[serde(default)]
    pub note: String,
    pub order: u32,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub text_color: Option<String>,
    #[serde(default)]
    pub shape: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub priority: String,
    #[serde(default)]
    pub progress: u8,
    #[serde(default)]
    pub collapsed: bool,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub assignee: Option<String>,
    #[serde(default)]
    pub task_id: Option<String>,
    #[serde(default)]
    pub link: Option<String>,
    #[serde(default)]
    pub position: Option<Position>,
    #[serde(default)]
    pub created_by: String,
    #[serde(default)]
    pub updated_at: u64,
}

/// 额外关系线（树边由 `parentId` 派生，不在这里落盘）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MindMapEdge {
    pub id: String,
    pub source: String,
    pub target: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub style: String,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub arrow_start: bool,
    #[serde(default)]
    pub arrow_end: bool,
    #[serde(default)]
    pub created_by: String,
    #[serde(default)]
    pub updated_at: u64,
}

/// 主题外观。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MindMapTheme {
    #[serde(default)]
    pub preset: String,
    #[serde(default)]
    pub accent: String,
    #[serde(default)]
    pub background: String,
    #[serde(default)]
    pub node_fill: String,
    #[serde(default)]
    pub text_color: String,
    #[serde(default)]
    pub line_color: String,
    #[serde(default)]
    pub font: String,
    #[serde(default)]
    pub scale: f64,
    #[serde(default)]
    pub shadows: bool,
    #[serde(default)]
    pub rounded: bool,
}

/// 画布设置。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MindMapSettings {
    #[serde(default = "default_true")]
    pub auto_layout: bool,
    #[serde(default = "default_connection")]
    pub connection: String,
    #[serde(default = "default_grid")]
    pub grid: String,
    #[serde(default)]
    pub snap: bool,
    #[serde(default = "default_true")]
    pub show_minimap: bool,
    #[serde(default)]
    pub show_outline: bool,
    #[serde(default = "default_true")]
    pub show_notes: bool,
    #[serde(default)]
    pub compact: bool,
    #[serde(default = "default_node_width")]
    pub node_width: u32,
}

fn default_true() -> bool {
    true
}
fn default_connection() -> String {
    "curve".to_string()
}
fn default_grid() -> String {
    "dots".to_string()
}
fn default_node_width() -> u32 {
    220
}

/// 主题外观的局部补丁（`update_map.theme`）。只覆盖出现的字段，未出现的字段沿用当前值。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MindMapThemePatch {
    #[serde(default)]
    pub preset: Option<String>,
    #[serde(default)]
    pub accent: Option<String>,
    #[serde(default)]
    pub background: Option<String>,
    #[serde(default)]
    pub node_fill: Option<String>,
    #[serde(default)]
    pub text_color: Option<String>,
    #[serde(default)]
    pub line_color: Option<String>,
    #[serde(default)]
    pub font: Option<String>,
    #[serde(default)]
    pub scale: Option<f64>,
    #[serde(default)]
    pub shadows: Option<bool>,
    #[serde(default)]
    pub rounded: Option<bool>,
}

impl MindMapThemePatch {
    /// 把补丁合并到现有主题上，返回合并后的完整主题。
    pub fn apply_to(&self, base: &MindMapTheme) -> MindMapTheme {
        let mut out = base.clone();
        if let Some(v) = &self.preset {
            out.preset = v.clone();
        }
        if let Some(v) = &self.accent {
            out.accent = v.clone();
        }
        if let Some(v) = &self.background {
            out.background = v.clone();
        }
        if let Some(v) = &self.node_fill {
            out.node_fill = v.clone();
        }
        if let Some(v) = &self.text_color {
            out.text_color = v.clone();
        }
        if let Some(v) = &self.line_color {
            out.line_color = v.clone();
        }
        if let Some(v) = &self.font {
            out.font = v.clone();
        }
        if let Some(v) = self.scale {
            out.scale = v;
        }
        if let Some(v) = self.shadows {
            out.shadows = v;
        }
        if let Some(v) = self.rounded {
            out.rounded = v;
        }
        out
    }
}

/// 画布设置的局部补丁（`update_map.settings`）。只覆盖出现的字段，未出现的字段沿用当前值。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MindMapSettingsPatch {
    #[serde(default)]
    pub auto_layout: Option<bool>,
    #[serde(default)]
    pub connection: Option<String>,
    #[serde(default)]
    pub grid: Option<String>,
    #[serde(default)]
    pub snap: Option<bool>,
    #[serde(default)]
    pub show_minimap: Option<bool>,
    #[serde(default)]
    pub show_outline: Option<bool>,
    #[serde(default)]
    pub show_notes: Option<bool>,
    #[serde(default)]
    pub compact: Option<bool>,
    #[serde(default)]
    pub node_width: Option<u32>,
}

impl MindMapSettingsPatch {
    /// 把补丁合并到现有设置上，返回合并后的完整设置。
    pub fn apply_to(&self, base: &MindMapSettings) -> MindMapSettings {
        let mut out = base.clone();
        if let Some(v) = self.auto_layout {
            out.auto_layout = v;
        }
        if let Some(v) = &self.connection {
            out.connection = v.clone();
        }
        if let Some(v) = &self.grid {
            out.grid = v.clone();
        }
        if let Some(v) = self.snap {
            out.snap = v;
        }
        if let Some(v) = self.show_minimap {
            out.show_minimap = v;
        }
        if let Some(v) = self.show_outline {
            out.show_outline = v;
        }
        if let Some(v) = self.show_notes {
            out.show_notes = v;
        }
        if let Some(v) = self.compact {
            out.compact = v;
        }
        if let Some(v) = self.node_width {
            out.node_width = v;
        }
        out
    }
}

/// 一条活动记录。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MindMapActivity {
    pub id: String,
    pub at: u64,
    pub by: String,
    #[serde(default)]
    pub by_name: String,
    pub kind: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub node_id: Option<String>,
}

/// 撤销/重做快照（不含栈自身、不含活动）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MindMapSnapshot {
    pub revision: u64,
    pub at: u64,
    pub by: String,
    #[serde(default)]
    pub by_name: String,
    #[serde(default)]
    pub label: String,
    pub root_id: String,
    pub nodes: Vec<MindMapNode>,
    pub edges: Vec<MindMapEdge>,
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub layout: String,
    pub theme: MindMapTheme,
    pub settings: MindMapSettings,
}

/// 一张导图。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MindMap {
    pub id: String,
    pub revision: u64,
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub root_id: String,
    #[serde(default)]
    pub nodes: Vec<MindMapNode>,
    #[serde(default)]
    pub edges: Vec<MindMapEdge>,
    #[serde(default)]
    pub layout: String,
    pub theme: MindMapTheme,
    pub settings: MindMapSettings,
    #[serde(default)]
    pub activity: Vec<MindMapActivity>,
    #[serde(default)]
    pub undo_stack: Vec<MindMapSnapshot>,
    #[serde(default)]
    pub redo_stack: Vec<MindMapSnapshot>,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default)]
    pub created_by: String,
    #[serde(default)]
    pub updated_by: String,
}

/// 整棵会话树唯一一份导图状态。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MindMapState {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default = "default_one")]
    pub next_map_number: u64,
    #[serde(default = "default_one")]
    pub next_node_number: u64,
    /// 见模块头说明：边 id 计数器。
    #[serde(default = "default_one")]
    pub next_edge_number: u64,
    #[serde(default)]
    pub maps: Vec<MindMap>,
    #[serde(default)]
    pub active_map_id: Option<String>,
    #[serde(default)]
    pub updated_at: u64,
}

fn default_version() -> u32 {
    1
}
fn default_one() -> u64 {
    1
}

/// 导图列表项摘要。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MindMapSummary {
    pub id: String,
    pub title: String,
    pub revision: u64,
    pub node_count: usize,
    pub edge_count: usize,
    pub layout: String,
    pub updated_at: u64,
    pub created_at: u64,
}

/// 操作来源。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpAuthor {
    pub name: String,
    pub kind: String,
}

impl OpAuthor {
    /// 用户操作：kind = `user`，显示名「用户」。
    pub fn user() -> Self {
        Self {
            name: "用户".to_string(),
            kind: "user".to_string(),
        }
    }

    /// AI 操作：kind = `ai`，显示名为调用方代理名。
    pub fn ai(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            kind: "ai".to_string(),
        }
    }
}

// ---------------------------------------------------------------------------
// 操作输入模型（ops 层：snake_case；tag = op）
// ---------------------------------------------------------------------------

/// `set_tree` 用的递归节点输入。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TreeNodeInput {
    pub text: String,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub priority: Option<String>,
    #[serde(default)]
    pub progress: Option<u8>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub children: Option<Vec<TreeNodeInput>>,
}

/// 批量操作枚举。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum MindMapOp {
    AddNode {
        #[serde(default)]
        id: Option<String>,
        #[serde(default)]
        parent_id: Option<String>,
        #[serde(default)]
        index: Option<usize>,
        text: String,
        #[serde(default)]
        note: Option<String>,
        #[serde(default)]
        icon: Option<String>,
        #[serde(default)]
        color: Option<String>,
        #[serde(default)]
        status: Option<String>,
        #[serde(default)]
        priority: Option<String>,
        #[serde(default)]
        progress: Option<u8>,
        #[serde(default)]
        tags: Option<Vec<String>>,
        #[serde(default)]
        assignee: Option<String>,
        #[serde(default)]
        task_id: Option<String>,
        #[serde(default)]
        link: Option<String>,
        #[serde(default)]
        shape: Option<String>,
        #[serde(default)]
        collapsed: Option<bool>,
    },
    UpdateNode {
        node_id: String,
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        note: Option<String>,
        #[serde(default)]
        icon: Option<String>,
        #[serde(default)]
        color: Option<String>,
        #[serde(default)]
        text_color: Option<String>,
        #[serde(default)]
        shape: Option<String>,
        #[serde(default)]
        status: Option<String>,
        #[serde(default)]
        priority: Option<String>,
        #[serde(default)]
        progress: Option<u8>,
        #[serde(default)]
        collapsed: Option<bool>,
        #[serde(default)]
        tags: Option<Vec<String>>,
        #[serde(default)]
        assignee: Option<String>,
        #[serde(default)]
        task_id: Option<String>,
        #[serde(default)]
        link: Option<String>,
        #[serde(default)]
        clear_fields: Option<Vec<String>>,
    },
    DeleteNode {
        node_id: String,
        #[serde(default)]
        cascade: Option<bool>,
    },
    MoveNode {
        node_id: String,
        new_parent_id: String,
        #[serde(default)]
        index: Option<usize>,
    },
    SetPosition {
        node_id: String,
        x: f64,
        y: f64,
    },
    ClearPositions,
    AddEdge {
        #[serde(default)]
        id: Option<String>,
        source: String,
        target: String,
        #[serde(default)]
        label: Option<String>,
        #[serde(default)]
        kind: Option<String>,
        #[serde(default)]
        style: Option<String>,
        #[serde(default)]
        color: Option<String>,
        #[serde(default)]
        arrow_start: Option<bool>,
        #[serde(default)]
        arrow_end: Option<bool>,
    },
    UpdateEdge {
        edge_id: String,
        #[serde(default)]
        label: Option<String>,
        #[serde(default)]
        kind: Option<String>,
        #[serde(default)]
        style: Option<String>,
        #[serde(default)]
        color: Option<String>,
        #[serde(default)]
        arrow_start: Option<bool>,
        #[serde(default)]
        arrow_end: Option<bool>,
        #[serde(default)]
        clear_fields: Option<Vec<String>>,
    },
    DeleteEdge {
        edge_id: String,
    },
    UpdateMap {
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        layout: Option<String>,
        #[serde(default)]
        theme: Option<MindMapThemePatch>,
        #[serde(default)]
        settings: Option<MindMapSettingsPatch>,
    },
    SetTree {
        #[serde(default)]
        keep_root: Option<bool>,
        tree: TreeNodeInput,
    },
}

/// 批量执行结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatedNode {
    pub id: String,
    pub parent_id: String,
    pub index: usize,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyResult {
    pub map: MindMap,
    pub created: Vec<CreatedNode>,
    pub applied: usize,
}

// ---------------------------------------------------------------------------
// 小工具
// ---------------------------------------------------------------------------

fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn err_tool(msg: impl Into<String>) -> HarnessError {
    HarnessError::Tool(msg.into())
}

fn stale_error(expected: u64, actual: u64) -> HarnessError {
    HarnessError::Tool(format!("stale revision: expected {expected}, current {actual}"))
}

fn check_enum(value: &str, field: &str, allowed: &[&str]) -> Result<(), HarnessError> {
    if allowed.contains(&value) {
        Ok(())
    } else {
        Err(err_tool(format!(
            "invalid {field} `{value}`; expected one of: {}",
            allowed.join(", ")
        )))
    }
}

fn check_len(text: &str, field: &str, max: usize) -> Result<(), HarnessError> {
    if text.chars().count() > max {
        return Err(err_tool(format!("{field} exceeds {max} characters")));
    }
    Ok(())
}

fn trim_required<'a>(value: &'a str, field: &str, max: usize) -> Result<&'a str, HarnessError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(err_tool(format!("{field} must be non-empty")));
    }
    check_len(trimmed, field, max)?;
    Ok(trimmed)
}

fn normalize_tags(tags: &[String], field: &str) -> Result<Vec<String>, HarnessError> {
    if tags.len() > MAX_TAGS {
        return Err(err_tool(format!("{field} exceeds {MAX_TAGS} tags")));
    }
    let mut out = Vec::with_capacity(tags.len());
    for tag in tags {
        let t = tag.trim();
        if t.is_empty() {
            return Err(err_tool(format!("{field} tags must be non-empty")));
        }
        check_len(t, field, MAX_TAG_LEN)?;
        out.push(t.to_string());
    }
    Ok(out)
}

fn check_finite(value: f64, field: &str) -> Result<(), HarnessError> {
    if !value.is_finite() {
        return Err(err_tool(format!("{field} must be a finite number (got NaN/Infinity)")));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 默认主题 / 设置
// ---------------------------------------------------------------------------

/// 按预设返回默认主题；未知预设回退 paper。
pub fn default_theme(preset: &str) -> MindMapTheme {
    let (preset, accent, background, node_fill, text_color, line_color) = match preset {
        "ocean" => (
            "ocean",
            "#3b82f6",
            "#f0f6ff",
            "#ffffff",
            "#0f172a",
            "#94a3b8",
        ),
        "forest" => (
            "forest",
            "#16a34a",
            "#f2f9f1",
            "#ffffff",
            "#141a14",
            "#86a086",
        ),
        "sunset" => (
            "sunset",
            "#f97316",
            "#fff7ed",
            "#ffffff",
            "#1c120a",
            "#b89a80",
        ),
        "mono" => (
            "mono",
            "#525252",
            "#f5f5f4",
            "#ffffff",
            "#171717",
            "#a3a3a3",
        ),
        "night" => (
            "night",
            "#7c9eff",
            "#17181c",
            "#23252b",
            "#e6e8ee",
            "#555860",
        ),
        // paper / custom / 未知 一律用 paper 基底。
        _ => (
            "paper",
            "#d97757",
            "#faf9f5",
            "#ffffff",
            "#141413",
            "#8a8880",
        ),
    };
    MindMapTheme {
        preset: preset.to_string(),
        accent: accent.to_string(),
        background: background.to_string(),
        node_fill: node_fill.to_string(),
        text_color: text_color.to_string(),
        line_color: line_color.to_string(),
        font: "sans".to_string(),
        scale: 1.0,
        shadows: true,
        rounded: true,
    }
}

fn default_settings() -> MindMapSettings {
    MindMapSettings {
        auto_layout: true,
        connection: "curve".to_string(),
        grid: "dots".to_string(),
        snap: false,
        show_minimap: true,
        show_outline: false,
        show_notes: true,
        compact: false,
        node_width: 220,
    }
}

// ---------------------------------------------------------------------------
// 状态级公开 API
// ---------------------------------------------------------------------------

/// `None` -> 默认空 state（version=1）。
pub fn ensure_state(state: Option<MindMapState>) -> MindMapState {
    state.unwrap_or(MindMapState {
        version: 1,
        next_map_number: 1,
        next_node_number: 1,
        next_edge_number: 1,
        maps: Vec::new(),
        active_map_id: None,
        updated_at: now_millis(),
    })
}

/// 列出全部导图摘要。
pub fn list_summaries(state: &MindMapState) -> Vec<MindMapSummary> {
    state
        .maps
        .iter()
        .map(|m| MindMapSummary {
            id: m.id.clone(),
            title: m.title.clone(),
            revision: m.revision,
            node_count: m.nodes.len(),
            edge_count: m.edges.len(),
            layout: m.layout.clone(),
            updated_at: m.updated_at,
            created_at: m.created_at,
        })
        .collect()
}

/// 按 id 查找导图。
pub fn find_map<'a>(state: &'a MindMapState, id: &str) -> Option<&'a MindMap> {
    state.maps.iter().find(|m| m.id == id)
}

/// 当前激活导图。
pub fn active_map(state: &MindMapState) -> Option<&MindMap> {
    let id = state.active_map_id.as_deref()?;
    find_map(state, id)
}

/// 内置模板名（顺序即前端展示顺序）。
pub fn enabled_templates() -> Vec<&'static str> {
    vec!["blank", "team", "project", "study", "meeting", "brainstorm"]
}

// ---------------------------------------------------------------------------
// 内部查找 / 归一化
// ---------------------------------------------------------------------------

fn node_index(map: &MindMap, id: &str) -> Option<usize> {
    map.nodes.iter().position(|n| n.id == id)
}

fn edge_index(map: &MindMap, id: &str) -> Option<usize> {
    map.edges.iter().position(|e| e.id == id)
}

fn child_ids<'a>(map: &'a MindMap, parent_id: &str) -> Vec<&'a str> {
    map.nodes
        .iter()
        .filter(|n| n.parent_id.as_deref() == Some(parent_id))
        .map(|n| n.id.as_str())
        .collect()
}

/// `id` 是否为 `maybe_ancestor` 的后代（含自身）。
fn is_descendant(map: &MindMap, maybe_descendant: &str, maybe_ancestor: &str) -> bool {
    let mut current = Some(maybe_descendant.to_string());
    while let Some(id) = current {
        if id == maybe_ancestor {
            return true;
        }
        let node = map.nodes.iter().find(|n| n.id == id);
        current = node.and_then(|n| n.parent_id.clone());
    }
    false
}

/// 收集 `root` 的全部后代（含 root 自身）。
fn collect_subtree(map: &MindMap, root: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    let mut stack = vec![root.to_string()];
    while let Some(id) = stack.pop() {
        if !out.insert(id.clone()) {
            continue;
        }
        for child in child_ids(map, &id) {
            stack.push(child.to_string());
        }
    }
    out
}

/// 结构变更后把兄弟 order 归一化为 0..n-1。
fn normalize_orders(map: &mut MindMap) {
    let mut by_parent: HashMap<Option<String>, Vec<usize>> = HashMap::new();
    for (idx, node) in map.nodes.iter().enumerate() {
        by_parent.entry(node.parent_id.clone()).or_default().push(idx);
    }
    for (_parent, idxs) in by_parent.iter_mut() {
        idxs.sort_by_key(|&i| (map.nodes[i].order, i));
        for (order, idx) in idxs.iter().enumerate() {
            map.nodes[*idx].order = order as u32;
        }
    }
}

fn sibling_count(map: &MindMap, parent_id: &str) -> usize {
    map.nodes
        .iter()
        .filter(|n| n.parent_id.as_deref() == Some(parent_id))
        .count()
}

fn clamp_index(index: Option<usize>, sibling_count: usize) -> usize {
    match index {
        Some(i) => i.min(sibling_count),
        None => sibling_count,
    }
}

// ---------------------------------------------------------------------------
// 模板
// ---------------------------------------------------------------------------

struct TemplateBranch {
    text: &'static str,
    note: &'static str,
}

fn template_branches(template: &str) -> Vec<TemplateBranch> {
    match template {
        "team" => vec![
            TemplateBranch {
                text: "待认领",
                note: "尚未被成员领取的任务。",
            },
            TemplateBranch {
                text: "可开始",
                note: "已就绪、等待领取的任务。",
            },
            TemplateBranch {
                text: "进行中",
                note: "正在推进的任务。",
            },
            TemplateBranch {
                text: "已完成",
                note: "已交付验收的任务。",
            },
            TemplateBranch {
                text: "说明",
                note: "本导图由团队任务同步生成，随任务状态更新。",
            },
        ],
        "project" => vec![
            TemplateBranch {
                text: "目标",
                note: "项目要达成的最终结果。",
            },
            TemplateBranch {
                text: "范围",
                note: "包含与不包含的内容边界。",
            },
            TemplateBranch {
                text: "里程碑",
                note: "关键节点与交付时间。",
            },
            TemplateBranch {
                text: "风险",
                note: "潜在阻碍与应对预案。",
            },
            TemplateBranch {
                text: "人员",
                note: "角色分工与负责人。",
            },
        ],
        "study" => vec![
            TemplateBranch {
                text: "知识点",
                note: "需要掌握的概念与原理。",
            },
            TemplateBranch {
                text: "例题",
                note: "典型例题与解题思路。",
            },
            TemplateBranch {
                text: "错题",
                note: "易错点与错因分析。",
            },
            TemplateBranch {
                text: "复习计划",
                note: "间隔重复与时间安排。",
            },
        ],
        "meeting" => vec![
            TemplateBranch {
                text: "议题",
                note: "本次会议讨论的话题。",
            },
            TemplateBranch {
                text: "结论",
                note: "达成的决定。",
            },
            TemplateBranch {
                text: "待办",
                note: "会后需要跟进的事项。",
            },
            TemplateBranch {
                text: "负责人",
                note: "每项待办的责任人。",
            },
            TemplateBranch {
                text: "时间",
                note: "截止时间与排期。",
            },
        ],
        "brainstorm" => vec![
            TemplateBranch {
                text: "自由发散",
                note: "先不评判，尽可能多地记录想法。",
            },
            TemplateBranch {
                text: "分类",
                note: "把相近的想法归到一组。",
            },
            TemplateBranch {
                text: "优先级",
                note: "筛选最值得先做的方向。",
            },
        ],
        // blank / 未知：仅根节点。
        _ => Vec::new(),
    }
}

fn valid_title(title: &str) -> String {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        "未命名导图".to_string()
    } else {
        let chars: Vec<char> = trimmed.chars().collect();
        let limit = chars.len().min(MAX_TITLE_LEN);
        chars[..limit].iter().collect()
    }
}

/// 创建一张导图。
pub fn create_map(
    state: &mut MindMapState,
    title: &str,
    template: &str,
    author: &OpAuthor,
) -> Result<MindMap, HarnessError> {
    if state.maps.len() >= MAX_MAPS {
        return Err(err_tool(format!("at most {MAX_MAPS} mind maps allowed")));
    }
    let template = if enabled_templates().contains(&template) {
        template
    } else {
        "blank"
    };
    let title = valid_title(title);
    let now = now_millis();

    let map_id = format!("map-{}", state.next_map_number);
    state.next_map_number += 1;

    let root_id = format!("n-{}", state.next_node_number);
    state.next_node_number += 1;

    let mut nodes = Vec::new();
    let root = MindMapNode {
        id: root_id.clone(),
        parent_id: None,
        text: title.clone(),
        note: String::new(),
        order: 0,
        icon: String::new(),
        color: String::new(),
        text_color: None,
        shape: "rounded".to_string(),
        status: "none".to_string(),
        priority: "none".to_string(),
        progress: 0,
        collapsed: false,
        tags: Vec::new(),
        assignee: None,
        task_id: None,
        link: None,
        position: None,
        created_by: author.kind.clone(),
        updated_at: now,
    };
    nodes.push(root);

    let branches = template_branches(template);
    for (order, branch) in branches.iter().enumerate() {
        let child_id = format!("n-{}", state.next_node_number);
        state.next_node_number += 1;
        nodes.push(MindMapNode {
            id: child_id,
            parent_id: Some(root_id.clone()),
            text: branch.text.to_string(),
            note: branch.note.to_string(),
            order: order as u32,
            icon: String::new(),
            color: String::new(),
            text_color: None,
            shape: "rounded".to_string(),
            status: "none".to_string(),
            priority: "none".to_string(),
            progress: 0,
            collapsed: false,
            tags: Vec::new(),
            assignee: None,
            task_id: None,
            link: None,
            position: None,
            created_by: author.kind.clone(),
            updated_at: now,
        });
    }

    let map = MindMap {
        id: map_id.clone(),
        revision: 1,
        title: title.clone(),
        description: String::new(),
        root_id,
        nodes,
        edges: Vec::new(),
        layout: "right".to_string(),
        theme: default_theme("paper"),
        settings: default_settings(),
        activity: vec![MindMapActivity {
            id: format!("a-{now}"),
            at: now,
            by: author.kind.clone(),
            by_name: author.name.clone(),
            kind: "create".to_string(),
            label: format!("创建导图「{title}」"),
            node_id: None,
        }],
        undo_stack: Vec::new(),
        redo_stack: Vec::new(),
        created_at: now,
        updated_at: now,
        created_by: author.kind.clone(),
        updated_by: author.kind.clone(),
    };

    state.maps.push(map.clone());
    state.active_map_id = Some(map_id);
    state.updated_at = now;
    Ok(map)
}

/// 复制一张导图：重新分配 map / node / edge id，标题加「副本」。
pub fn duplicate_map(
    state: &mut MindMapState,
    map_id: &str,
    title: Option<&str>,
    author: &OpAuthor,
) -> Result<MindMap, HarnessError> {
    let (source_title, source_description, source_layout, source_theme, source_settings, source_nodes, source_edges, source_root) = {
        let source = find_map(state, map_id)
            .ok_or_else(|| HarnessError::NotFound(format!("mind map `{map_id}` not found")))?;
        (
            source.title.clone(),
            source.description.clone(),
            source.layout.clone(),
            source.theme.clone(),
            source.settings.clone(),
            source.nodes.clone(),
            source.edges.clone(),
            source.root_id.clone(),
        )
    };
    if state.maps.len() >= MAX_MAPS {
        return Err(err_tool(format!("at most {MAX_MAPS} mind maps allowed")));
    }

    let explicit = title.map(valid_title).unwrap_or_default();
    let title = if explicit.is_empty() {
        format!("{source_title}副本")
    } else {
        explicit
    };

    let now = now_millis();
    let new_map_id = format!("map-{}", state.next_map_number);
    state.next_map_number += 1;

    let old_to_new: HashMap<String, String> = source_nodes
        .iter()
        .map(|n| {
            let new_id = format!("n-{}", state.next_node_number);
            state.next_node_number += 1;
            (n.id.clone(), new_id)
        })
        .collect();

    let mut nodes = Vec::with_capacity(source_nodes.len());
    for n in &source_nodes {
        let new_id = old_to_new
            .get(&n.id)
            .cloned()
            .ok_or_else(|| err_tool("cannot duplicate: source map has a node without an id mapping"))?;
        let parent_id = match n.parent_id.as_ref() {
            Some(p) => Some(old_to_new.get(p).cloned().ok_or_else(|| {
                err_tool(format!("cannot duplicate: node `{}` references missing parent `{p}`", n.id))
            })?),
            None => None,
        };
        nodes.push(MindMapNode {
            id: new_id,
            parent_id,
            text: n.text.clone(),
            note: n.note.clone(),
            order: n.order,
            icon: n.icon.clone(),
            color: n.color.clone(),
            text_color: n.text_color.clone(),
            shape: n.shape.clone(),
            status: n.status.clone(),
            priority: n.priority.clone(),
            progress: n.progress,
            collapsed: n.collapsed,
            tags: n.tags.clone(),
            assignee: n.assignee.clone(),
            task_id: n.task_id.clone(),
            link: n.link.clone(),
            position: None,
            created_by: author.kind.clone(),
            updated_at: now,
        });
    }

    let mut edges = Vec::with_capacity(source_edges.len());
    for e in &source_edges {
        let new_id = format!("e-{}", state.next_edge_number);
        state.next_edge_number += 1;
        edges.push(MindMapEdge {
            id: new_id,
            source: old_to_new.get(&e.source).cloned().ok_or_else(|| {
                err_tool(format!("cannot duplicate: edge `{}` references missing source `{}`", e.id, e.source))
            })?,
            target: old_to_new.get(&e.target).cloned().ok_or_else(|| {
                err_tool(format!("cannot duplicate: edge `{}` references missing target `{}`", e.id, e.target))
            })?,
            label: e.label.clone(),
            kind: e.kind.clone(),
            style: e.style.clone(),
            color: e.color.clone(),
            arrow_start: e.arrow_start,
            arrow_end: e.arrow_end,
            created_by: author.kind.clone(),
            updated_at: now,
        });
    }

    let new_root = old_to_new
        .get(&source_root)
        .cloned()
        .ok_or_else(|| err_tool(format!("cannot duplicate: source root node `{source_root}` is missing")))?;

    let map = MindMap {
        id: new_map_id.clone(),
        revision: 1,
        title: title.clone(),
        description: source_description,
        root_id: new_root,
        nodes,
        edges,
        layout: source_layout,
        theme: source_theme,
        settings: source_settings,
        activity: vec![MindMapActivity {
            id: format!("a-{now}"),
            at: now,
            by: author.kind.clone(),
            by_name: author.name.clone(),
            kind: "ops".to_string(),
            label: format!("复制「{source_title}」"),
            node_id: None,
        }],
        undo_stack: Vec::new(),
        redo_stack: Vec::new(),
        created_at: now,
        updated_at: now,
        created_by: author.kind.clone(),
        updated_by: author.kind.clone(),
    };

    state.maps.push(map.clone());
    state.active_map_id = Some(new_map_id);
    state.updated_at = now;
    Ok(map)
}

/// 删除导图；删除当前激活图后回退到第一张或 None。
pub fn delete_map(
    state: &mut MindMapState,
    map_id: &str,
    expected_revision: Option<u64>,
) -> Result<(), HarnessError> {
    let idx = state
        .maps
        .iter()
        .position(|m| m.id == map_id)
        .ok_or_else(|| HarnessError::NotFound(format!("mind map `{map_id}` not found")))?;
    let current = state.maps[idx].revision;
    if let Some(expected) = expected_revision {
        if expected != current {
            return Err(stale_error(expected, current));
        }
    }
    state.maps.remove(idx);
    if state.active_map_id.as_deref() == Some(map_id) {
        state.active_map_id = state.maps.first().map(|m| m.id.clone());
    }
    state.updated_at = now_millis();
    Ok(())
}

// ---------------------------------------------------------------------------
// 活动
// ---------------------------------------------------------------------------

fn push_activity(map: &mut MindMap, author: &OpAuthor, kind: &str, label: &str, node_id: Option<&str>) {
    let now = now_millis();
    let label = label.trim();
    let label = if label.chars().count() > MAX_LABEL_LEN {
        label.chars().take(MAX_LABEL_LEN).collect()
    } else {
        label.to_string()
    };
    map.activity.insert(
        0,
        MindMapActivity {
            id: format!("a-{now}-{}", map.activity.len() + 1),
            at: now,
            by: author.kind.clone(),
            by_name: author.name.clone(),
            kind: kind.to_string(),
            label,
            node_id: node_id.map(|s| s.to_string()),
        },
    );
    if map.activity.len() > MAX_ACTIVITY {
        map.activity.truncate(MAX_ACTIVITY);
    }
}

/// 向指定导图追加一条活动记录（找不到导图报错）。
pub fn touch_activity(
    state: &mut MindMapState,
    map_id: &str,
    author: &OpAuthor,
    kind: &str,
    label: &str,
    node_id: Option<&str>,
) -> Result<(), HarnessError> {
    let map = state
        .maps
        .iter_mut()
        .find(|m| m.id == map_id)
        .ok_or_else(|| HarnessError::NotFound(format!("mind map `{map_id}` not found")))?;
    push_activity(map, author, kind, label, node_id);
    state.updated_at = now_millis();
    Ok(())
}

// ---------------------------------------------------------------------------
// 快照
// ---------------------------------------------------------------------------

fn build_snapshot(map: &MindMap, author: &OpAuthor, label: &str) -> MindMapSnapshot {
    MindMapSnapshot {
        revision: map.revision,
        at: now_millis(),
        by: author.kind.clone(),
        by_name: author.name.clone(),
        label: label.to_string(),
        root_id: map.root_id.clone(),
        nodes: map.nodes.clone(),
        edges: map.edges.clone(),
        title: map.title.clone(),
        description: map.description.clone(),
        layout: map.layout.clone(),
        theme: map.theme.clone(),
        settings: map.settings.clone(),
    }
}

fn restore_snapshot(map: &mut MindMap, snapshot: MindMapSnapshot) {
    map.root_id = snapshot.root_id;
    map.nodes = snapshot.nodes;
    map.edges = snapshot.edges;
    map.title = snapshot.title;
    map.description = snapshot.description;
    map.layout = snapshot.layout;
    map.theme = snapshot.theme;
    map.settings = snapshot.settings;
}

// ---------------------------------------------------------------------------
// 校验：主题 / 设置
// ---------------------------------------------------------------------------

fn validate_theme(theme: &MindMapTheme) -> Result<(), HarnessError> {
    check_enum(&theme.preset, "theme.preset", THEME_PRESETS)?;
    check_enum(&theme.font, "theme.font", FONTS)?;
    check_finite(theme.scale, "theme.scale")?;
    if !(MIN_SCALE..=MAX_SCALE).contains(&theme.scale) {
        return Err(err_tool(format!(
            "theme.scale must be between {MIN_SCALE} and {MAX_SCALE}"
        )));
    }
    for (field, value) in [
        ("theme.accent", &theme.accent),
        ("theme.background", &theme.background),
        ("theme.nodeFill", &theme.node_fill),
        ("theme.textColor", &theme.text_color),
        ("theme.lineColor", &theme.line_color),
    ] {
        check_len(value, field, MAX_COLOR_LEN)?;
    }
    Ok(())
}

fn validate_settings(settings: &MindMapSettings) -> Result<(), HarnessError> {
    check_enum(&settings.connection, "settings.connection", CONNECTIONS)?;
    check_enum(&settings.grid, "settings.grid", GRIDS)?;
    if !(MIN_NODE_WIDTH..=MAX_NODE_WIDTH).contains(&settings.node_width) {
        return Err(err_tool(format!(
            "settings.nodeWidth must be between {MIN_NODE_WIDTH} and {MAX_NODE_WIDTH}"
        )));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 单条 op 应用（在工作副本上执行）
// ---------------------------------------------------------------------------

fn gen_node_id(state_node: &mut u64, provided: Option<&str>, map: &MindMap) -> Result<String, HarnessError> {
    match provided {
        Some(raw) => {
            let id = raw.trim();
            if id.is_empty() {
                return Err(err_tool("node id must be non-empty"));
            }
            check_len(id, "node id", MAX_ID_LEN)?;
            if map.nodes.iter().any(|n| n.id == id) {
                return Err(err_tool(format!("duplicate node id `{id}`")));
            }
            Ok(id.to_string())
        }
        None => {
            let id = format!("n-{state_node}");
            *state_node += 1;
            Ok(id)
        }
    }
}

fn gen_edge_id(state_edge: &mut u64, provided: Option<&str>, map: &MindMap) -> Result<String, HarnessError> {
    match provided {
        Some(raw) => {
            let id = raw.trim();
            if id.is_empty() {
                return Err(err_tool("edge id must be non-empty"));
            }
            check_len(id, "edge id", MAX_ID_LEN)?;
            if map.edges.iter().any(|e| e.id == id) {
                return Err(err_tool(format!("duplicate edge id `{id}`")));
            }
            Ok(id.to_string())
        }
        None => {
            let id = format!("e-{state_edge}");
            *state_edge += 1;
            Ok(id)
        }
    }
}

fn validate_node_fields(
    text: Option<&str>,
    note: Option<&str>,
    icon: Option<&str>,
    color: Option<&str>,
    status: Option<&str>,
    priority: Option<&str>,
    shape: Option<&str>,
    tags: Option<&[String]>,
    link: Option<&str>,
    progress: Option<u8>,
) -> Result<(), HarnessError> {
    if let Some(text) = text {
        trim_required(text, "node.text", MAX_TEXT_LEN)?;
    }
    if let Some(note) = note {
        check_len(note, "node.note", MAX_NOTE_LEN)?;
    }
    if let Some(icon) = icon {
        check_len(icon, "node.icon", MAX_ID_LEN)?;
    }
    if let Some(color) = color {
        check_len(color, "node.color", MAX_COLOR_LEN)?;
    }
    if let Some(status) = status {
        check_enum(status, "node.status", STATUSES)?;
    }
    if let Some(priority) = priority {
        check_enum(priority, "node.priority", PRIORITIES)?;
    }
    if let Some(shape) = shape {
        check_enum(shape, "node.shape", SHAPES)?;
    }
    if let Some(tags) = tags {
        normalize_tags(tags, "node.tags")?;
    }
    if let Some(link) = link {
        check_len(link, "node.link", MAX_LINK_LEN)?;
        let trimmed = link.trim();
        if !trimmed.is_empty() {
            let lower = trimmed.to_ascii_lowercase();
            if !(lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:")) {
                return Err(err_tool("node.link must start with http://, https:// or mailto:"));
            }
        }
    }
    if let Some(progress) = progress {
        if progress > 100 {
            return Err(err_tool("node.progress must be between 0 and 100"));
        }
    }
    Ok(())
}

fn apply_add_node(
    map: &mut MindMap,
    op: &MindMapOp,
    node_counter: &mut u64,
    created: &mut Vec<CreatedNode>,
    author: &OpAuthor,
) -> Result<(), HarnessError> {
    let (id, parent_id, index, text, note, icon, color, status, priority, progress, tags, assignee, task_id, link, shape, collapsed) =
        match op {
            MindMapOp::AddNode {
                id,
                parent_id,
                index,
                text,
                note,
                icon,
                color,
                status,
                priority,
                progress,
                tags,
                assignee,
                task_id,
                link,
                shape,
                collapsed,
            } => (
                id.as_deref(),
                parent_id.as_deref(),
                index,
                text.as_str(),
                note.as_deref(),
                icon.as_deref(),
                color.as_deref(),
                status.as_deref(),
                priority.as_deref(),
                progress,
                tags.as_deref(),
                assignee.as_deref(),
                task_id.as_deref(),
                link.as_deref(),
                shape.as_deref(),
                collapsed.unwrap_or(false),
            ),
            _ => unreachable!(),
        };

    if map.nodes.len() >= MAX_NODES {
        return Err(err_tool(format!("at most {MAX_NODES} nodes per map")));
    }
    let parent_id = parent_id
        .map(|s| s.to_string())
        .unwrap_or_else(|| map.root_id.clone());
    if node_index(map, &parent_id).is_none() {
        return Err(err_tool(format!("parent node `{parent_id}` does not exist")));
    }
    validate_node_fields(
        Some(text),
        note,
        icon,
        color,
        status,
        priority,
        shape,
        tags,
        link,
        *progress,
    )?;

    let new_id = gen_node_id(node_counter, id, map)?;
    // 按现有兄弟的 order 排序后决定插入位置，并把新节点真正插入到 nodes 序列中。
    let mut siblings: Vec<(u32, usize)> = map
        .nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| n.parent_id.as_deref() == Some(parent_id.as_str()))
        .map(|(i, n)| (n.order, i))
        .collect();
    siblings.sort_by_key(|&(order, i)| (order, i));
    let insert_at = clamp_index(*index, siblings.len());
    let text = trim_required(text, "node.text", MAX_TEXT_LEN)?.to_string();
    let tags = tags.map(|t| normalize_tags(t, "node.tags")).transpose()?;
    let now = now_millis();

    // 插入点之后的兄弟 order 顺延一位，给新节点让出 insert_at。
    for n in map.nodes.iter_mut() {
        if n.parent_id.as_deref() == Some(parent_id.as_str()) && n.order >= insert_at as u32 {
            n.order += 1;
        }
    }
    let insert_vec_idx = siblings
        .get(insert_at)
        .map(|&(_, next_idx)| next_idx)
        .or_else(|| siblings.last().map(|&(_, last_idx)| last_idx + 1))
        .unwrap_or(map.nodes.len())
        .min(map.nodes.len());

    let node = MindMapNode {
        id: new_id.clone(),
        parent_id: Some(parent_id.clone()),
        text: text.clone(),
        note: note.unwrap_or_default().to_string(),
        order: insert_at as u32,
        icon: icon.unwrap_or_default().to_string(),
        color: color.unwrap_or_default().to_string(),
        text_color: None,
        shape: shape.unwrap_or("rounded").to_string(),
        status: status.unwrap_or("none").to_string(),
        priority: priority.unwrap_or("none").to_string(),
        progress: progress.unwrap_or(0),
        collapsed,
        tags: tags.unwrap_or_default(),
        assignee: assignee.map(|s| s.to_string()),
        task_id: task_id.map(|s| s.to_string()),
        link: link.map(|s| s.to_string()),
        position: None,
        created_by: author.kind.clone(),
        updated_at: now,
    };
    map.nodes.insert(insert_vec_idx, node);
    normalize_orders(map);

    // 兄弟序列中的最终位置（按归一化后的 order 排序重算）。
    let mut final_siblings: Vec<(u32, &str)> = map
        .nodes
        .iter()
        .filter(|n| n.parent_id.as_deref() == Some(&parent_id))
        .map(|n| (n.order, n.id.as_str()))
        .collect();
    final_siblings.sort_by_key(|&(order, _)| order);
    let final_index = final_siblings
        .iter()
        .position(|&(_, id)| id == new_id)
        .unwrap_or(insert_at);

    created.push(CreatedNode {
        id: new_id,
        parent_id: parent_id.to_string(),
        index: final_index,
        text: text.clone(),
    });
    Ok(())
}

fn apply_update_node(map: &mut MindMap, op: &MindMapOp) -> Result<(), HarnessError> {
    let (node_id, text, note, icon, color, text_color, shape, status, priority, progress, collapsed, tags, assignee, task_id, link, clear_fields) =
        match op {
            MindMapOp::UpdateNode {
                node_id,
                text,
                note,
                icon,
                color,
                text_color,
                shape,
                status,
                priority,
                progress,
                collapsed,
                tags,
                assignee,
                task_id,
                link,
                clear_fields,
            } => (
                node_id.as_str(),
                text.as_deref(),
                note.as_deref(),
                icon.as_deref(),
                color.as_deref(),
                text_color.as_deref(),
                shape.as_deref(),
                status.as_deref(),
                priority.as_deref(),
                progress,
                collapsed,
                tags.as_deref(),
                assignee.as_deref(),
                task_id.as_deref(),
                link.as_deref(),
                clear_fields.as_deref(),
            ),
            _ => unreachable!(),
        };

    let idx = node_index(map, node_id)
        .ok_or_else(|| HarnessError::NotFound(format!("node `{node_id}` not found")))?;
    validate_node_fields(
        text,
        note,
        icon,
        color,
        status,
        priority,
        shape,
        tags,
        link,
        *progress,
    )?;

    let node = &mut map.nodes[idx];
    if let Some(text) = text {
        node.text = trim_required(text, "node.text", MAX_TEXT_LEN)?.to_string();
    }
    if let Some(note) = note {
        node.note = note.to_string();
    }
    if let Some(icon) = icon {
        node.icon = icon.to_string();
    }
    if let Some(color) = color {
        node.color = color.to_string();
    }
    if let Some(text_color) = text_color {
        check_len(text_color, "node.textColor", MAX_COLOR_LEN)?;
        node.text_color = Some(text_color.to_string());
    }
    if let Some(shape) = shape {
        node.shape = shape.to_string();
    }
    if let Some(status) = status {
        node.status = status.to_string();
    }
    if let Some(priority) = priority {
        node.priority = priority.to_string();
    }
    if let Some(progress) = progress {
        node.progress = *progress;
    }
    if let Some(collapsed) = collapsed {
        node.collapsed = *collapsed;
    }
    if let Some(tags) = tags {
        node.tags = normalize_tags(tags, "node.tags")?;
    }
    if let Some(assignee) = assignee {
        check_len(assignee, "node.assignee", MAX_ID_LEN)?;
        node.assignee = Some(assignee.to_string());
    }
    if let Some(task_id) = task_id {
        check_len(task_id, "node.taskId", MAX_ID_LEN)?;
        node.task_id = Some(task_id.to_string());
    }
    if let Some(link) = link {
        node.link = Some(link.to_string());
    }

    if let Some(fields) = clear_fields {
        for field in fields {
            match field.as_str() {
                "assignee" => node.assignee = None,
                "task_id" | "taskId" => node.task_id = None,
                "link" => node.link = None,
                "text_color" | "textColor" => node.text_color = None,
                "color" => node.color = String::new(),
                "icon" => node.icon = String::new(),
                "note" => node.note = String::new(),
                other => {
                    return Err(err_tool(format!(
                        "unknown clear_field `{other}`; expected one of: assignee, task_id, link, text_color, color, icon, note"
                    )))
                }
            }
        }
    }
    node.updated_at = now_millis();
    Ok(())
}

fn apply_delete_node(map: &mut MindMap, op: &MindMapOp) -> Result<(), HarnessError> {
    let (node_id, cascade) = match op {
        MindMapOp::DeleteNode { node_id, cascade } => (node_id.as_str(), cascade.unwrap_or(true)),
        _ => unreachable!(),
    };
    let idx = node_index(map, node_id)
        .ok_or_else(|| HarnessError::NotFound(format!("node `{node_id}` not found")))?;
    if map.nodes[idx].parent_id.is_none() {
        return Err(err_tool(format!("cannot delete root node `{node_id}`")));
    }

    if cascade {
        let removed = collect_subtree(map, node_id);
        // 同步删除关联边。
        map.edges.retain(|e| !removed.contains(&e.source) && !removed.contains(&e.target));
        map.nodes.retain(|n| !removed.contains(&n.id));
    } else {
        let parent_id = map.nodes[idx].parent_id.clone();
        let children: Vec<String> = child_ids(map, node_id)
            .into_iter()
            .map(str::to_string)
            .collect();
        // 直接子节点提升到被删节点的父级（若父级存在）。
        let promote_target = parent_id.clone().unwrap_or_else(|| map.root_id.clone());
        for child_id in children {
            if let Some(c) = map.nodes.iter_mut().find(|n| n.id == child_id) {
                c.parent_id = Some(promote_target.clone());
            }
        }
        // 边：删掉与被删节点直接相连的边；提升子节点与被删节点的边一并删除。
        map.edges.retain(|e| e.source != node_id && e.target != node_id);
        map.nodes.retain(|n| n.id != node_id);
    }
    normalize_orders(map);
    Ok(())
}

fn apply_move_node(map: &mut MindMap, op: &MindMapOp) -> Result<(), HarnessError> {
    let (node_id, new_parent_id, index) = match op {
        MindMapOp::MoveNode {
            node_id,
            new_parent_id,
            index,
        } => (node_id.as_str(), new_parent_id.as_str(), index),
        _ => unreachable!(),
    };
    let idx = node_index(map, node_id)
        .ok_or_else(|| HarnessError::NotFound(format!("node `{node_id}` not found")))?;
    if map.nodes[idx].parent_id.is_none() {
        return Err(err_tool(format!("cannot move root node `{node_id}`")));
    }
    let _ = node_index(map, new_parent_id)
        .ok_or_else(|| HarnessError::NotFound(format!("parent node `{new_parent_id}` not found")))?;
    // 非法：新父节点是节点自己的后代（即节点是新父节点的祖先）。
    if is_descendant(map, new_parent_id, node_id) {
        return Err(err_tool(format!(
            "move would create a cycle: `{node_id}` cannot be moved under its descendant `{new_parent_id}`"
        )));
    }

    map.nodes[idx].parent_id = Some(new_parent_id.to_string());

    // 兄弟重排：按 order 读取新父级现有兄弟序列，移除节点后按 index 插入。
    let mut ordered: Vec<(u32, usize, String)> = map
        .nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| n.parent_id.as_deref() == Some(new_parent_id))
        .map(|(i, n)| (n.order, i, n.id.clone()))
        .collect();
    ordered.sort_by_key(|&(order, i, _)| (order, i));
    let mut siblings: Vec<String> = ordered.into_iter().map(|(_, _, id)| id).collect();
    siblings.retain(|id| id != node_id);
    let insert_at = clamp_index(*index, siblings.len());
    siblings.insert(insert_at, node_id.to_string());
    for (order, id) in siblings.iter().enumerate() {
        if let Some(n) = map.nodes.iter_mut().find(|n| n.id == *id) {
            n.order = order as u32;
        }
    }
    normalize_orders(map);
    Ok(())
}

fn apply_set_position(map: &mut MindMap, op: &MindMapOp) -> Result<(), HarnessError> {
    let (node_id, x, y) = match op {
        MindMapOp::SetPosition { node_id, x, y } => (node_id.as_str(), *x, *y),
        _ => unreachable!(),
    };
    check_finite(x, "position.x")?;
    check_finite(y, "position.y")?;
    let idx = node_index(map, node_id)
        .ok_or_else(|| HarnessError::NotFound(format!("node `{node_id}` not found")))?;
    map.nodes[idx].position = Some(Position { x, y });
    Ok(())
}

fn apply_clear_positions(map: &mut MindMap) -> Result<(), HarnessError> {
    for node in &mut map.nodes {
        node.position = None;
    }
    Ok(())
}

fn apply_add_edge(
    map: &mut MindMap,
    op: &MindMapOp,
    edge_counter: &mut u64,
    author: &OpAuthor,
) -> Result<(), HarnessError> {
    let (id, source, target, label, kind, style, color, arrow_start, arrow_end) = match op {
        MindMapOp::AddEdge {
            id,
            source,
            target,
            label,
            kind,
            style,
            color,
            arrow_start,
            arrow_end,
        } => (
            id.as_deref(),
            source.as_str(),
            target.as_str(),
            label.as_deref(),
            kind.as_deref(),
            style.as_deref(),
            color.as_deref(),
            arrow_start.unwrap_or(false),
            arrow_end.unwrap_or(true),
        ),
        _ => unreachable!(),
    };
    if map.edges.len() >= MAX_EDGES {
        return Err(err_tool(format!("at most {MAX_EDGES} edges per map")));
    }
    if node_index(map, source).is_none() {
        return Err(err_tool(format!("edge source `{source}` does not exist")));
    }
    if node_index(map, target).is_none() {
        return Err(err_tool(format!("edge target `{target}` does not exist")));
    }
    if source == target {
        return Err(err_tool("edge source and target must be different"));
    }
    if map.edges.iter().any(|e| e.source == source && e.target == target) {
        return Err(err_tool(format!("duplicate edge `{source}` -> `{target}`")));
    }
    let kind = kind.unwrap_or("relation");
    let style = style.unwrap_or("solid");
    check_enum(kind, "edge.kind", EDGE_KINDS)?;
    check_enum(style, "edge.style", EDGE_STYLES)?;
    if let Some(label) = label {
        check_len(label, "edge.label", MAX_LABEL_LEN)?;
    }
    if let Some(color) = color {
        check_len(color, "edge.color", MAX_COLOR_LEN)?;
    }

    let new_id = gen_edge_id(edge_counter, id, map)?;
    map.edges.push(MindMapEdge {
        id: new_id,
        source: source.to_string(),
        target: target.to_string(),
        label: label.unwrap_or_default().to_string(),
        kind: kind.to_string(),
        style: style.to_string(),
        color: color.map(|s| s.to_string()),
        arrow_start,
        arrow_end,
        created_by: author.kind.clone(),
        updated_at: now_millis(),
    });
    Ok(())
}

fn apply_update_edge(map: &mut MindMap, op: &MindMapOp) -> Result<(), HarnessError> {
    let (edge_id, label, kind, style, color, arrow_start, arrow_end, clear_fields) = match op {
        MindMapOp::UpdateEdge {
            edge_id,
            label,
            kind,
            style,
            color,
            arrow_start,
            arrow_end,
            clear_fields,
        } => (
            edge_id.as_str(),
            label.as_deref(),
            kind.as_deref(),
            style.as_deref(),
            color.as_deref(),
            arrow_start,
            arrow_end,
            clear_fields.as_deref(),
        ),
        _ => unreachable!(),
    };
    let idx = edge_index(map, edge_id)
        .ok_or_else(|| HarnessError::NotFound(format!("edge `{edge_id}` not found")))?;
    if let Some(kind) = kind {
        check_enum(kind, "edge.kind", EDGE_KINDS)?;
    }
    if let Some(style) = style {
        check_enum(style, "edge.style", EDGE_STYLES)?;
    }
    if let Some(label) = label {
        check_len(label, "edge.label", MAX_LABEL_LEN)?;
    }
    if let Some(color) = color {
        check_len(color, "edge.color", MAX_COLOR_LEN)?;
    }

    let edge = &mut map.edges[idx];
    if let Some(label) = label {
        edge.label = label.to_string();
    }
    if let Some(kind) = kind {
        edge.kind = kind.to_string();
    }
    if let Some(style) = style {
        edge.style = style.to_string();
    }
    if let Some(color) = color {
        edge.color = Some(color.to_string());
    }
    if let Some(arrow_start) = arrow_start {
        edge.arrow_start = *arrow_start;
    }
    if let Some(arrow_end) = arrow_end {
        edge.arrow_end = *arrow_end;
    }
    if let Some(fields) = clear_fields {
        for field in fields {
            match field.as_str() {
                "color" => edge.color = None,
                "label" => edge.label = String::new(),
                other => {
                    return Err(err_tool(format!(
                        "unknown clear_field `{other}`; expected one of: color, label"
                    )))
                }
            }
        }
    }
    edge.updated_at = now_millis();
    Ok(())
}

fn apply_delete_edge(map: &mut MindMap, op: &MindMapOp) -> Result<(), HarnessError> {
    let edge_id = match op {
        MindMapOp::DeleteEdge { edge_id } => edge_id.as_str(),
        _ => unreachable!(),
    };
    let idx = edge_index(map, edge_id)
        .ok_or_else(|| HarnessError::NotFound(format!("edge `{edge_id}` not found")))?;
    map.edges.remove(idx);
    Ok(())
}

fn apply_update_map(map: &mut MindMap, op: &MindMapOp) -> Result<(), HarnessError> {
    let (title, description, layout, theme, settings) = match op {
        MindMapOp::UpdateMap {
            title,
            description,
            layout,
            theme,
            settings,
        } => (
            title.as_deref(),
            description.as_deref(),
            layout.as_deref(),
            theme.as_ref(),
            settings.as_ref(),
        ),
        _ => unreachable!(),
    };
    if let Some(title) = title {
        let t = trim_required(title, "map.title", MAX_TITLE_LEN)?;
        map.title = t.to_string();
    }
    if let Some(description) = description {
        check_len(description, "map.description", MAX_DESC_LEN)?;
        map.description = description.to_string();
    }
    if let Some(layout) = layout {
        check_enum(layout, "map.layout", LAYOUTS)?;
        map.layout = layout.to_string();
    }
    if let Some(theme) = theme {
        let merged = theme.apply_to(&map.theme);
        validate_theme(&merged)?;
        map.theme = merged;
    }
    if let Some(settings) = settings {
        let merged = settings.apply_to(&map.settings);
        validate_settings(&merged)?;
        map.settings = merged;
    }
    Ok(())
}

fn apply_set_tree(
    map: &mut MindMap,
    op: &MindMapOp,
    node_counter: &mut u64,
) -> Result<(), HarnessError> {
    let (keep_root, tree) = match op {
        MindMapOp::SetTree { keep_root, tree } => (keep_root.unwrap_or(true), tree),
        _ => unreachable!(),
    };

    // 先在输入树上做完整校验与计数，超限再整批失败。
    count_tree_nodes(tree, 0)?;

    let mut new_nodes: Vec<MindMapNode> = Vec::new();
    let now = now_millis();

    let root_id = if keep_root {
        map.root_id.clone()
    } else {
        let id = format!("n-{node_counter}");
        *node_counter += 1;
        id
    };

    let mut next_order = 0u32;
    build_tree_nodes(
        map,
        tree,
        Some(root_id.clone()),
        None,
        &mut new_nodes,
        node_counter,
        &mut next_order,
        now,
    )?;

    if new_nodes.len() > MAX_NODES {
        return Err(err_tool(format!("at most {MAX_NODES} nodes per map")));
    }

    // 重建：清空旧 edges / position；根保留 id。
    map.root_id = root_id;
    map.nodes = new_nodes;
    map.edges = Vec::new();
    normalize_orders(map);
    Ok(())
}

fn count_tree_nodes(tree: &TreeNodeInput, depth: usize) -> Result<(), HarnessError> {
    if depth > MAX_TREE_DEPTH {
        return Err(err_tool(format!(
            "tree nesting is too deep (max depth {MAX_TREE_DEPTH})"
        )));
    }
    trim_required(&tree.text, "tree.text", MAX_TEXT_LEN)?;
    if let Some(note) = &tree.note {
        check_len(note, "tree.note", MAX_NOTE_LEN)?;
    }
    if let Some(tags) = &tree.tags {
        normalize_tags(tags, "tree.tags")?;
    }
    if let Some(progress) = tree.progress {
        if progress > 100 {
            return Err(err_tool("tree.progress must be between 0 and 100"));
        }
    }
    if let Some(children) = &tree.children {
        for child in children {
            count_tree_nodes(child, depth + 1)?;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn build_tree_nodes(
    map: &MindMap,
    tree: &TreeNodeInput,
    node_id: Option<String>,
    parent_id: Option<String>,
    out: &mut Vec<MindMapNode>,
    node_counter: &mut u64,
    next_order: &mut u32,
    now: u64,
) -> Result<(), HarnessError> {
    let id = match node_id {
        Some(id) => id,
        None => {
            let id = format!("n-{node_counter}");
            *node_counter += 1;
            id
        }
    };
    let text = trim_required(&tree.text, "tree.text", MAX_TEXT_LEN)?.to_string();
    let tags = tree
        .tags
        .as_ref()
        .map(|t| normalize_tags(t, "tree.tags"))
        .transpose()?;
    let order = *next_order;
    *next_order += 1;

    let node = MindMapNode {
        id: id.clone(),
        parent_id: parent_id.clone(),
        text,
        note: tree.note.clone().unwrap_or_default(),
        order,
        icon: tree.icon.clone().unwrap_or_default(),
        color: tree.color.clone().unwrap_or_default(),
        text_color: None,
        shape: "rounded".to_string(),
        status: tree.status.clone().unwrap_or_else(|| "none".to_string()),
        priority: tree.priority.clone().unwrap_or_else(|| "none".to_string()),
        progress: tree.progress.unwrap_or(0),
        collapsed: false,
        tags: tags.unwrap_or_default(),
        assignee: None,
        task_id: None,
        link: None,
        position: None,
        created_by: map.created_by.clone(),
        updated_at: now,
    };
    out.push(node);

    if let Some(children) = &tree.children {
        let mut child_order = 0u32;
        for child in children {
            build_tree_nodes(
                map,
                child,
                None,
                Some(id.clone()),
                out,
                node_counter,
                &mut child_order,
                now,
            )?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 批量原子应用
// ---------------------------------------------------------------------------

/// 批量应用操作：在 clone 上执行，全部成功才提交；整批只 +1 revision。
pub fn apply_ops(
    state: &mut MindMapState,
    map_id: &str,
    expected_revision: u64,
    author: &OpAuthor,
    label: &str,
    ops: &[MindMapOp],
) -> Result<ApplyResult, HarnessError> {
    if ops.is_empty() {
        return Err(err_tool("ops must not be empty"));
    }
    if ops.len() > MAX_BATCH_OPS {
        return Err(err_tool(format!("a batch may contain at most {MAX_BATCH_OPS} ops")));
    }

    let idx = state
        .maps
        .iter()
        .position(|m| m.id == map_id)
        .ok_or_else(|| HarnessError::NotFound(format!("mind map `{map_id}` not found")))?;
    let current_revision = state.maps[idx].revision;
    if expected_revision != current_revision {
        return Err(stale_error(expected_revision, current_revision));
    }

    let mut work = state.maps[idx].clone();
    let mut node_counter = state.next_node_number;
    let mut edge_counter = state.next_edge_number;
    let mut created: Vec<CreatedNode> = Vec::new();

    for op in ops {
        match op {
            MindMapOp::AddNode { .. } => {
                apply_add_node(&mut work, op, &mut node_counter, &mut created, author)?;
            }
            MindMapOp::UpdateNode { .. } => apply_update_node(&mut work, op)?,
            MindMapOp::DeleteNode { .. } => apply_delete_node(&mut work, op)?,
            MindMapOp::MoveNode { .. } => apply_move_node(&mut work, op)?,
            MindMapOp::SetPosition { .. } => apply_set_position(&mut work, op)?,
            MindMapOp::ClearPositions => apply_clear_positions(&mut work)?,
            MindMapOp::AddEdge { .. } => apply_add_edge(&mut work, op, &mut edge_counter, author)?,
            MindMapOp::UpdateEdge { .. } => apply_update_edge(&mut work, op)?,
            MindMapOp::DeleteEdge { .. } => apply_delete_edge(&mut work, op)?,
            MindMapOp::UpdateMap { .. } => apply_update_map(&mut work, op)?,
            MindMapOp::SetTree { .. } => apply_set_tree(&mut work, op, &mut node_counter)?,
        }
    }

    // 全部成功：把变更前快照压入工作副本（不含栈自身），清空 redo。
    let snapshot = build_snapshot(&state.maps[idx], author, label);
    work.undo_stack.push(snapshot);
    if work.undo_stack.len() > MAX_HISTORY {
        work.undo_stack.remove(0);
    }
    work.redo_stack.clear();

    // 提交工作副本。
    work.revision = current_revision + 1;
    work.updated_at = now_millis();
    work.updated_by = author.kind.clone();
    push_activity(&mut work, author, "ops", label, created.first().map(|c| c.id.as_str()));

    state.next_node_number = node_counter;
    state.next_edge_number = edge_counter;
    state.maps[idx] = work.clone();
    state.updated_at = now_millis();

    Ok(ApplyResult {
        map: work,
        created,
        applied: ops.len(),
    })
}

// ---------------------------------------------------------------------------
// undo / redo
// ---------------------------------------------------------------------------

fn check_cas(map: &MindMap, expected: Option<u64>) -> Result<(), HarnessError> {
    if let Some(expected) = expected {
        if expected != map.revision {
            return Err(stale_error(expected, map.revision));
        }
    }
    Ok(())
}

/// 撤销：恢复快照（不恢复 activity），+1 revision 并记录 activity。
pub fn undo(
    state: &mut MindMapState,
    map_id: &str,
    expected_revision: Option<u64>,
    author: &OpAuthor,
) -> Result<MindMap, HarnessError> {
    let idx = state
        .maps
        .iter_mut()
        .position(|m| m.id == map_id)
        .ok_or_else(|| HarnessError::NotFound(format!("mind map `{map_id}` not found")))?;
    check_cas(&state.maps[idx], expected_revision)?;
    if state.maps[idx].undo_stack.is_empty() {
        return Err(HarnessError::Other("undo stack is empty".to_string()));
    }

    let current_snapshot = build_snapshot(&state.maps[idx], author, "undo");
    let popped = state.maps[idx].undo_stack.pop().expect("checked above");

    let label = popped.label.clone();
    restore_snapshot(&mut state.maps[idx], popped);

    state.maps[idx].redo_stack.push(current_snapshot);
    if state.maps[idx].redo_stack.len() > MAX_HISTORY {
        state.maps[idx].redo_stack.remove(0);
    }
    state.maps[idx].revision += 1;
    state.maps[idx].updated_at = now_millis();
    state.maps[idx].updated_by = author.kind.clone();
    push_activity(&mut state.maps[idx], author, "undo", &label, None);
    state.updated_at = now_millis();
    Ok(state.maps[idx].clone())
}

/// 重做：与 undo 对称。
pub fn redo(
    state: &mut MindMapState,
    map_id: &str,
    expected_revision: Option<u64>,
    author: &OpAuthor,
) -> Result<MindMap, HarnessError> {
    let idx = state
        .maps
        .iter_mut()
        .position(|m| m.id == map_id)
        .ok_or_else(|| HarnessError::NotFound(format!("mind map `{map_id}` not found")))?;
    check_cas(&state.maps[idx], expected_revision)?;
    if state.maps[idx].redo_stack.is_empty() {
        return Err(HarnessError::Other("redo stack is empty".to_string()));
    }

    let current_snapshot = build_snapshot(&state.maps[idx], author, "redo");
    let popped = state.maps[idx].redo_stack.pop().expect("checked above");

    let label = popped.label.clone();
    restore_snapshot(&mut state.maps[idx], popped);

    state.maps[idx].undo_stack.push(current_snapshot);
    if state.maps[idx].undo_stack.len() > MAX_HISTORY {
        state.maps[idx].undo_stack.remove(0);
    }
    state.maps[idx].revision += 1;
    state.maps[idx].updated_at = now_millis();
    state.maps[idx].updated_by = author.kind.clone();
    push_activity(&mut state.maps[idx], author, "redo", &label, None);
    state.updated_at = now_millis();
    Ok(state.maps[idx].clone())
}

// ---------------------------------------------------------------------------
// 可选辅助：children -> JSON 树
// ---------------------------------------------------------------------------

/// 把 `TreeNodeInput` 列表转成 `serde_json::Value` 树（供导入 / 视图复用）。
pub fn build_tree_from_children(children: &[TreeNodeInput]) -> serde_json::Value {
    serde_json::to_value(children).unwrap_or(serde_json::Value::Null)
}

// ===========================================================================
// 测试
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fresh_state() -> MindMapState {
        ensure_state(None)
    }

    fn user() -> OpAuthor {
        OpAuthor::user()
    }

    /// 取 HarnessError 内部消息（绕过 Display 的类型前缀）。
    fn inner_message(err: &HarnessError) -> String {
        match err {
            HarnessError::Tool(m)
            | HarnessError::Other(m)
            | HarnessError::Provider(m)
            | HarnessError::Config(m)
            | HarnessError::PermissionDenied(m)
            | HarnessError::NotFound(m) => m.clone(),
            _ => err.to_string(),
        }
    }

    fn create_one(state: &mut MindMapState, template: &str) -> MindMap {
        create_map(state, "测试导图", template, &user()).unwrap()
    }

    /// 按 order 排序的同一父级子节点（测试用）。
    fn sorted_children<'a>(map: &'a MindMap, parent_id: &str) -> Vec<&'a MindMapNode> {
        let mut out: Vec<&MindMapNode> = map
            .nodes
            .iter()
            .filter(|n| n.parent_id.as_deref() == Some(parent_id))
            .collect();
        out.sort_by_key(|n| n.order);
        out
    }

    fn add_node_op(parent: Option<&str>, text: &str) -> MindMapOp {
        MindMapOp::AddNode {
            id: None,
            parent_id: parent.map(|s| s.to_string()),
            index: None,
            text: text.to_string(),
            note: None,
            icon: None,
            color: None,
            status: None,
            priority: None,
            progress: None,
            tags: None,
            assignee: None,
            task_id: None,
            link: None,
            shape: None,
            collapsed: None,
        }
    }

    // --- serde camelCase 往返 ------------------------------------------------

    #[test]
    fn serde_camel_case_round_trip() {
        let mut state = fresh_state();
        let map = create_one(&mut state, "blank");
        let value = serde_json::to_value(&state).unwrap();
        assert!(value["nextMapNumber"].is_number());
        assert!(value["activeMapId"].is_string());
        assert!(value["maps"][0]["rootId"].is_string());
        assert!(value["maps"][0]["nodeCount"].is_null());
        let node = &value["maps"][0]["nodes"][0];
        assert!(node["parentId"].is_null());
        assert!(node["textColor"].is_null());
        let back: MindMapState = serde_json::from_value(value).unwrap();
        assert_eq!(back.maps.len(), 1);
        assert_eq!(back.maps[0].root_id, map.root_id);
        assert_eq!(back.maps[0].nodes[0].text, "测试导图");
    }

    #[test]
    fn update_map_theme_and_settings_are_partial_patches() {
        let mut state = fresh_state();
        let map = create_one(&mut state, "blank");
        let before_theme = map.theme.clone();
        let before_settings = map.settings.clone();
        let op: MindMapOp = serde_json::from_value(json!({
            "op": "update_map",
            "theme": { "preset": "ocean", "accent": "#2563eb" },
            "settings": { "autoLayout": false, "connection": "elbow", "nodeWidth": 240 }
        }))
        .unwrap();
        let res = apply_ops(&mut state, &map.id, map.revision, &user(), "local", &[op]).unwrap();
        let (after_theme, after_settings, after_revision) = {
            let after = find_map(&state, &map.id).unwrap();
            (after.theme.clone(), after.settings.clone(), after.revision)
        };
        // 补丁里出现的字段生效。
        assert_eq!(after_theme.preset, "ocean");
        assert_eq!(after_theme.accent, "#2563eb");
        assert_eq!(after_settings.auto_layout, false);
        assert_eq!(after_settings.connection, "elbow");
        assert_eq!(after_settings.node_width, 240);
        // 未出现在补丁里的字段保持原值，而不是被清零成默认值。
        assert_eq!(after_theme.font, before_theme.font);
        assert_eq!(after_theme.background, before_theme.background);
        assert_eq!(after_theme.scale, before_theme.scale);
        assert_eq!(after_theme.shadows, before_theme.shadows);
        assert_eq!(after_theme.rounded, before_theme.rounded);
        assert_eq!(after_settings.grid, before_settings.grid);
        assert_eq!(after_settings.show_minimap, before_settings.show_minimap);
        assert_eq!(after_settings.show_notes, before_settings.show_notes);
        // 非法值仍被拒绝。
        let bad: MindMapOp = serde_json::from_value(json!({
            "op": "update_map",
            "theme": { "font": "" }
        }))
        .unwrap();
        let err = apply_ops(&mut state, &map.id, after_revision, &user(), "local", &[bad]).unwrap_err();
        assert!(inner_message(&err).contains("theme.font"));
    }

    #[test]
    fn op_serializes_snake_case_with_tag() {
        let op = add_node_op(Some("n-1"), "分支");
        let value = serde_json::to_value(&op).unwrap();
        assert_eq!(value["op"], json!("add_node"));
        assert_eq!(value["parentId"], json!(null));
        // ops 层字段为 snake_case。
        let op2 = MindMapOp::SetPosition {
            node_id: "n-2".to_string(),
            x: 1.5,
            y: 2.0,
        };
        let v2 = serde_json::to_value(&op2).unwrap();
        assert_eq!(v2["op"], json!("set_position"));
        assert_eq!(v2["nodeId"], json!(null));
    }

    // --- 创建 / 模板 / 上限 --------------------------------------------------

    #[test]
    fn create_templates_have_expected_branches() {
        for (template, expected_branches) in [
            ("blank", 0usize),
            ("team", 5),
            ("project", 5),
            ("study", 4),
            ("meeting", 5),
            ("brainstorm", 3),
        ] {
            let mut state = fresh_state();
            let map = create_map(&mut state, "导图", template, &user()).unwrap();
            assert_eq!(map.nodes.len(), 1 + expected_branches, "{template}");
            assert_eq!(map.activity.len(), 1);
            assert_eq!(map.revision, 1);
            assert_eq!(state.active_map_id, Some(map.id.clone()));
        }
    }

    #[test]
    fn create_default_title_and_unknown_template() {
        let mut state = fresh_state();
        let map = create_map(&mut state, "   ", "does-not-exist", &user()).unwrap();
        assert_eq!(map.title, "未命名导图");
        assert_eq!(map.nodes.len(), 1); // 回退 blank
        assert!(enabled_templates().contains(&"brainstorm"));
    }

    #[test]
    fn create_map_respects_max_maps() {
        let mut state = fresh_state();
        for _ in 0..MAX_MAPS {
            create_map(&mut state, "m", "blank", &user()).unwrap();
        }
        let err = create_map(&mut state, "m", "blank", &user()).unwrap_err();
        assert!(err.to_string().contains("at most 24"));
    }

    #[test]
    fn default_theme_is_paper() {
        let theme = default_theme("paper");
        assert_eq!(theme.accent, "#d97757");
        assert_eq!(theme.background, "#faf9f5");
        let unknown = default_theme("custom-xyz");
        assert_eq!(unknown.preset, "paper");
        let ocean = default_theme("ocean");
        assert_eq!(ocean.preset, "ocean");
    }

    // --- add / update / clear fields ----------------------------------------

    #[test]
    fn add_node_appends_and_records_created() {
        let mut state = fresh_state();
        let map = create_one(&mut state, "blank");
        let root = map.root_id.clone();
        let result = apply_ops(
            &mut state,
            &map.id,
            1,
            &user(),
            "新增节点",
            &[add_node_op(Some(&root), "子节点")],
        )
        .unwrap();
        assert_eq!(result.created.len(), 1);
        assert_eq!(result.applied, 1);
        assert_eq!(result.map.nodes.len(), 2);
        assert_eq!(result.map.revision, 2);
        let child = &result.map.nodes[1];
        assert_eq!(child.parent_id, Some(root));
        assert_eq!(child.order, 0);
    }

    #[test]
    fn add_node_honors_index_and_keeps_sibling_order() {
        let mut state = fresh_state();
        let map_id = create_one(&mut state, "blank").id;
        let root = find_map(&state, &map_id).unwrap().root_id.clone();
        // 依次追加 A、B、C：应得到 0,1,2 的顺序（回归：曾因新节点 order 恒为 0 而插入到第二位）。
        let mut rev = 1;
        for text in ["A", "B", "C"] {
            let done = apply_ops(
                &mut state,
                &map_id,
                rev,
                &user(),
                "新增",
                &[add_node_op(Some(&root), text)],
            )
            .unwrap();
            rev = done.map.revision;
        }
        let cur = find_map(&state, &map_id).unwrap();
        let siblings: Vec<&str> = sorted_children(cur, &root).iter().map(|n| n.text.as_str()).collect();
        assert_eq!(siblings, vec!["A", "B", "C"]);

        // 指定 index=0 插入 D：D 应排到最前，其余顺延。
        let mut head_insert = add_node_op(Some(&root), "D");
        if let MindMapOp::AddNode { index, .. } = &mut head_insert {
            *index = Some(0);
        }
        let done = apply_ops(&mut state, &map_id, rev, &user(), "头插", &[head_insert]).unwrap();
        rev = done.map.revision;
        assert_eq!(done.created[0].index, 0);
        let siblings: Vec<&str> = sorted_children(&done.map, &root).iter().map(|n| n.text.as_str()).collect();
        assert_eq!(siblings, vec!["D", "A", "B", "C"]);

        // 指定 index=2 插入 E：应落在 B 之前。
        let mut mid_insert = add_node_op(Some(&root), "E");
        if let MindMapOp::AddNode { index, .. } = &mut mid_insert {
            *index = Some(2);
        }
        let done = apply_ops(&mut state, &map_id, rev, &user(), "中插", &[mid_insert]).unwrap();
        assert_eq!(done.created[0].index, 2);
        let siblings: Vec<&str> = sorted_children(&done.map, &root).iter().map(|n| n.text.as_str()).collect();
        assert_eq!(siblings, vec!["D", "A", "E", "B", "C"]);
        for (order, n) in sorted_children(&done.map, &root).iter().enumerate() {
            assert_eq!(n.order as usize, order);
        }
    }

    #[test]
    fn update_node_applies_only_present_fields() {
        let mut state = fresh_state();
        let map = create_one(&mut state, "blank");
        let root = map.root_id.clone();
        apply_ops(
            &mut state,
            &map.id,
            1,
            &user(),
            "加子节点",
            &[add_node_op(Some(&root), "旧文本")],
        )
        .unwrap();
        let child_id = state.maps[0].nodes[1].id.clone();
        let op = MindMapOp::UpdateNode {
            node_id: child_id.clone(),
            text: Some("新文本".to_string()),
            note: None,
            icon: None,
            color: None,
            text_color: None,
            shape: None,
            status: Some("doing".to_string()),
            priority: None,
            progress: Some(50),
            collapsed: None,
            tags: None,
            assignee: Some("张三".to_string()),
            task_id: None,
            link: None,
            clear_fields: None,
        };
        let result = apply_ops(&mut state, &map.id, 2, &user(), "更新", &[op]).unwrap();
        let node = result.map.nodes.iter().find(|n| n.id == child_id).unwrap();
        assert_eq!(node.text, "新文本");
        assert_eq!(node.status, "doing");
        assert_eq!(node.progress, 50);
        assert_eq!(node.assignee, Some("张三".to_string()));
    }

    #[test]
    fn clear_fields_null_or_empty() {
        let mut state = fresh_state();
        let map = create_one(&mut state, "blank");
        let root = map.root_id.clone();
        apply_ops(
            &mut state,
            &map.id,
            1,
            &user(),
            "加子节点",
            &[add_node_op(Some(&root), "x")],
        )
        .unwrap();
        let child_id = state.maps[0].nodes[1].id.clone();
        let op = MindMapOp::UpdateNode {
            node_id: child_id,
            text: None,
            note: Some("备注".to_string()),
            icon: Some("📌".to_string()),
            color: Some("#abc".to_string()),
            text_color: Some("#111".to_string()),
            shape: None,
            status: None,
            priority: None,
            progress: None,
            collapsed: None,
            tags: None,
            assignee: Some("张三".to_string()),
            task_id: Some("task-1".to_string()),
            link: Some("https://example.com".to_string()),
            clear_fields: Some(vec![
                "assignee".to_string(),
                "task_id".to_string(),
                "link".to_string(),
                "text_color".to_string(),
                "color".to_string(),
                "icon".to_string(),
                "note".to_string(),
            ]),
        };
        let result = apply_ops(&mut state, &map.id, 2, &user(), "清空", &[op]).unwrap();
        let node = &result.map.nodes[1];
        assert_eq!(node.assignee, None);
        assert_eq!(node.task_id, None);
        assert_eq!(node.link, None);
        assert_eq!(node.text_color, None);
        assert_eq!(node.color, "");
        assert_eq!(node.icon, "");
        assert_eq!(node.note, "");
    }

    #[test]
    fn clear_field_unknown_is_rejected() {
        let mut state = fresh_state();
        let map = create_one(&mut state, "blank");
        let op = MindMapOp::UpdateNode {
            node_id: map.root_id.clone(),
            text: None,
            note: None,
            icon: None,
            color: None,
            text_color: None,
            shape: None,
            status: None,
            priority: None,
            progress: None,
            collapsed: None,
            tags: None,
            assignee: None,
            task_id: None,
            link: None,
            clear_fields: Some(vec!["text".to_string()]),
        };
        let err = apply_ops(&mut state, &map.id, 1, &user(), "x", &[op]).unwrap_err();
        assert!(err.to_string().contains("unknown clear_field"));
    }

    // --- 删除：级联 / 提升 ----------------------------------------------------

    #[test]
    fn delete_node_cascade_removes_descendants_and_edges() {
        let mut state = fresh_state();
        let map = create_one(&mut state, "blank");
        let root = map.root_id.clone();
        apply_ops(
            &mut state,
            &map.id,
            1,
            &user(),
            "建两层",
            &[
                add_node_op(Some(&root), "A"),
                add_node_op(Some(&root), "B"),
            ],
        )
        .unwrap();
        let a = state.maps[0].nodes.iter().find(|n| n.text == "A").unwrap().id.clone();
        let b = state.maps[0].nodes.iter().find(|n| n.text == "B").unwrap().id.clone();
        apply_ops(
            &mut state,
            &map.id,
            2,
            &user(),
            "加 A 的子节点",
            &[add_node_op(Some(&a), "A1")],
        )
        .unwrap();
        let edge = MindMapOp::AddEdge {
            id: None,
            source: a.clone(),
            target: b.clone(),
            label: None,
            kind: None,
            style: None,
            color: None,
            arrow_start: None,
            arrow_end: None,
        };
        apply_ops(&mut state, &map.id, 3, &user(), "加边", &[edge]).unwrap();

        let op = MindMapOp::DeleteNode {
            node_id: a.clone(),
            cascade: Some(true),
        };
        let result = apply_ops(&mut state, &map.id, 4, &user(), "级联删除", &[op]).unwrap();
        assert!(result.map.nodes.iter().all(|n| n.id != a && n.text != "A1"));
        assert!(result.map.edges.is_empty());
    }

    #[test]
    fn delete_node_non_cascade_promotes_children() {
        let mut state = fresh_state();
        let map = create_one(&mut state, "blank");
        let root = map.root_id.clone();
        apply_ops(
            &mut state,
            &map.id,
            1,
            &user(),
            "建两层",
            &[add_node_op(Some(&root), "P")],
        )
        .unwrap();
        let p = state.maps[0].nodes.iter().find(|n| n.text == "P").unwrap().id.clone();
        apply_ops(
            &mut state,
            &map.id,
            2,
            &user(),
            "加 P 子节点",
            &[add_node_op(Some(&p), "C1"), add_node_op(Some(&p), "C2")],
        )
        .unwrap();
        let op = MindMapOp::DeleteNode {
            node_id: p.clone(),
            cascade: Some(false),
        };
        let result = apply_ops(&mut state, &map.id, 3, &user(), "提升", &[op]).unwrap();
        assert!(result.map.nodes.iter().all(|n| n.id != p));
        for child in ["C1", "C2"] {
            let n = result.map.nodes.iter().find(|n| n.text == child).unwrap();
            assert_eq!(n.parent_id, Some(root.clone()));
        }
    }

    #[test]
    fn delete_root_is_rejected() {
        let mut state = fresh_state();
        let map = create_one(&mut state, "blank");
        let op = MindMapOp::DeleteNode {
            node_id: map.root_id.clone(),
            cascade: Some(true),
        };
        let err = apply_ops(&mut state, &map.id, 1, &user(), "删根", &[op]).unwrap_err();
        assert!(err.to_string().contains("cannot delete root"));
    }

    // --- move 防环 / 重排 ----------------------------------------------------

    #[test]
    fn move_node_reparent_and_anti_cycle() {
        let mut state = fresh_state();
        let map = create_one(&mut state, "blank");
        let root = map.root_id.clone();
        apply_ops(
            &mut state,
            &map.id,
            1,
            &user(),
            "建树",
            &[add_node_op(Some(&root), "A"), add_node_op(Some(&root), "B")],
        )
        .unwrap();
        let a = state.maps[0].nodes.iter().find(|n| n.text == "A").unwrap().id.clone();
        let b = state.maps[0].nodes.iter().find(|n| n.text == "B").unwrap().id.clone();
        apply_ops(
            &mut state,
            &map.id,
            2,
            &user(),
            "A 下加子",
            &[add_node_op(Some(&a), "A1")],
        )
        .unwrap();
        let a1 = state.maps[0].nodes.iter().find(|n| n.text == "A1").unwrap().id.clone();

        // 合法：B 移到 A 下。
        let ok = MindMapOp::MoveNode {
            node_id: b.clone(),
            new_parent_id: a.clone(),
            index: None,
        };
        let result = apply_ops(&mut state, &map.id, 3, &user(), "移动", &[ok]).unwrap();
        let bnode = result.map.nodes.iter().find(|n| n.id == b).unwrap();
        assert_eq!(bnode.parent_id, Some(a.clone()));

        // 非法：A 移到自己的后代 B 下（B 现在是 A 后代）。
        let bad = MindMapOp::MoveNode {
            node_id: a.clone(),
            new_parent_id: b.clone(),
            index: None,
        };
        let err = apply_ops(&mut state, &map.id, 4, &user(), "环", &[bad]).unwrap_err();
        assert!(err.to_string().contains("cycle"));

        // 非法：节点移到自己下面。
        let self_cycle = MindMapOp::MoveNode {
            node_id: a1.clone(),
            new_parent_id: a1.clone(),
            index: None,
        };
        let err = apply_ops(&mut state, &map.id, 4, &user(), "自环", &[self_cycle]).unwrap_err();
        assert!(err.to_string().contains("cycle"));
    }

    #[test]
    fn move_reorders_siblings_and_normalizes_order() {
        let mut state = fresh_state();
        let map = create_one(&mut state, "blank");
        let root = map.root_id.clone();
        apply_ops(
            &mut state,
            &map.id,
            1,
            &user(),
            "加三子",
            &[
                add_node_op(Some(&root), "X"),
                add_node_op(Some(&root), "Y"),
                add_node_op(Some(&root), "Z"),
            ],
        )
        .unwrap();
        let x = state.maps[0].nodes.iter().find(|n| n.text == "X").unwrap().id.clone();
        let op = MindMapOp::MoveNode {
            node_id: x.clone(),
            new_parent_id: root.clone(),
            index: Some(2),
        };
        let result = apply_ops(&mut state, &map.id, 2, &user(), "重排", &[op]).unwrap();
        let mut siblings: Vec<&MindMapNode> = result
            .map
            .nodes
            .iter()
            .filter(|n| n.parent_id == Some(root.clone()))
            .collect();
        siblings.sort_by_key(|n| n.order);
        let orders: Vec<u32> = siblings.iter().map(|n| n.order).collect();
        assert_eq!(orders, vec![0, 1, 2]);
    }

    // --- position ------------------------------------------------------------

    #[test]
    fn set_position_and_clear_positions() {
        let mut state = fresh_state();
        let map = create_one(&mut state, "blank");
        let root = map.root_id.clone();
        apply_ops(
            &mut state,
            &map.id,
            1,
            &user(),
            "加节点",
            &[add_node_op(Some(&root), "A")],
        )
        .unwrap();
        let a = state.maps[0].nodes.iter().find(|n| n.text == "A").unwrap().id.clone();
        let op = MindMapOp::SetPosition {
            node_id: a.clone(),
            x: 120.5,
            y: 80.0,
        };
        let result = apply_ops(&mut state, &map.id, 2, &user(), "定位", &[op]).unwrap();
        let n = result.map.nodes.iter().find(|n| n.id == a).unwrap();
        assert_eq!(n.position, Some(Position { x: 120.5, y: 80.0 }));

        let clear = MindMapOp::ClearPositions;
        let result = apply_ops(&mut state, &map.id, 3, &user(), "清空位置", &[clear]).unwrap();
        assert!(result.map.nodes.iter().all(|n| n.position.is_none()));
    }

    // --- edges ---------------------------------------------------------------

    #[test]
    fn edges_add_update_delete_and_validation() {
        let mut state = fresh_state();
        let map = create_one(&mut state, "blank");
        let root = map.root_id.clone();
        apply_ops(
            &mut state,
            &map.id,
            1,
            &user(),
            "加节点",
            &[add_node_op(Some(&root), "A"), add_node_op(Some(&root), "B")],
        )
        .unwrap();
        let a = state.maps[0].nodes.iter().find(|n| n.text == "A").unwrap().id.clone();
        let b = state.maps[0].nodes.iter().find(|n| n.text == "B").unwrap().id.clone();

        let add = MindMapOp::AddEdge {
            id: None,
            source: a.clone(),
            target: b.clone(),
            label: Some("依赖".to_string()),
            kind: Some("dependency".to_string()),
            style: Some("dashed".to_string()),
            color: None,
            arrow_start: Some(false),
            arrow_end: Some(true),
        };
        let result = apply_ops(&mut state, &map.id, 2, &user(), "加边", &[add]).unwrap();
        assert_eq!(result.map.edges.len(), 1);
        let edge_id = result.map.edges[0].id.clone();

        // 重复边拒绝。
        let dup = MindMapOp::AddEdge {
            id: None,
            source: a.clone(),
            target: b.clone(),
            label: None,
            kind: None,
            style: None,
            color: None,
            arrow_start: None,
            arrow_end: None,
        };
        let err = apply_ops(&mut state, &map.id, 3, &user(), "重复", &[dup]).unwrap_err();
        assert!(err.to_string().contains("duplicate edge"));

        // 端点不存在拒绝。
        let dangling = MindMapOp::AddEdge {
            id: None,
            source: a.clone(),
            target: "n-ghost".to_string(),
            label: None,
            kind: None,
            style: None,
            color: None,
            arrow_start: None,
            arrow_end: None,
        };
        let err = apply_ops(&mut state, &map.id, 3, &user(), "悬空", &[dangling]).unwrap_err();
        assert!(err.to_string().contains("does not exist"));

        // 自环拒绝。
        let self_edge = MindMapOp::AddEdge {
            id: None,
            source: a.clone(),
            target: a.clone(),
            label: None,
            kind: None,
            style: None,
            color: None,
            arrow_start: None,
            arrow_end: None,
        };
        let err = apply_ops(&mut state, &map.id, 3, &user(), "自环", &[self_edge]).unwrap_err();
        assert!(err.to_string().contains("different"));

        // 更新边。
        let upd = MindMapOp::UpdateEdge {
            edge_id: edge_id.clone(),
            label: Some("新标签".to_string()),
            kind: Some("flow".to_string()),
            style: None,
            color: Some("#222".to_string()),
            arrow_start: None,
            arrow_end: None,
            clear_fields: None,
        };
        let result = apply_ops(&mut state, &map.id, 3, &user(), "改边", &[upd]).unwrap();
        let e = &result.map.edges[0];
        assert_eq!(e.label, "新标签");
        assert_eq!(e.kind, "flow");
        assert_eq!(e.color, Some("#222".to_string()));

        // 删除边。
        let del = MindMapOp::DeleteEdge {
            edge_id: edge_id.clone(),
        };
        let result = apply_ops(&mut state, &map.id, 4, &user(), "删边", &[del]).unwrap();
        assert!(result.map.edges.is_empty());
    }

    // --- set_tree -------------------------------------------------------------

    #[test]
    fn set_tree_rebuilds_and_keeps_root() {
        let mut state = fresh_state();
        let map = create_one(&mut state, "blank");
        let root_before = map.root_id.clone();
        let tree = TreeNodeInput {
            text: "新根".to_string(),
            note: None,
            icon: None,
            color: None,
            status: None,
            priority: None,
            progress: None,
            tags: None,
            children: Some(vec![
                TreeNodeInput {
                    text: "子一".to_string(),
                    note: None,
                    icon: None,
                    color: None,
                    status: None,
                    priority: None,
                    progress: None,
                    tags: None,
                    children: None,
                },
                TreeNodeInput {
                    text: "子二".to_string(),
                    note: None,
                    icon: None,
                    color: None,
                    status: None,
                    priority: None,
                    progress: None,
                    tags: None,
                    children: Some(vec![TreeNodeInput {
                        text: "孙".to_string(),
                        note: None,
                        icon: None,
                        color: None,
                        status: None,
                        priority: None,
                        progress: None,
                        tags: None,
                        children: None,
                    }]),
                },
            ]),
        };
        let op = MindMapOp::SetTree {
            keep_root: Some(true),
            tree,
        };
        let result = apply_ops(&mut state, &map.id, 1, &user(), "重建树", &[op]).unwrap();
        assert_eq!(result.map.root_id, root_before);
        assert_eq!(result.map.nodes.len(), 4);
        assert!(result.map.edges.is_empty());
        assert!(result.map.nodes.iter().all(|n| n.position.is_none()));
        let root = result
            .map
            .nodes
            .iter()
            .find(|n| n.id == root_before)
            .unwrap();
        assert_eq!(root.text, "新根");
    }

    #[test]
    fn set_tree_keep_root_false_regenerates_root_id() {
        let mut state = fresh_state();
        let map = create_one(&mut state, "blank");
        let root_before = map.root_id.clone();
        let tree = TreeNodeInput {
            text: "新根".to_string(),
            note: None,
            icon: None,
            color: None,
            status: None,
            priority: None,
            progress: None,
            tags: None,
            children: None,
        };
        let op = MindMapOp::SetTree {
            keep_root: Some(false),
            tree,
        };
        let result = apply_ops(&mut state, &map.id, 1, &user(), "重建", &[op]).unwrap();
        assert_ne!(result.map.root_id, root_before);
        assert_eq!(result.map.nodes.len(), 1);
    }

    // --- CAS stale ------------------------------------------------------------

    #[test]
    fn stale_revision_message_format() {
        let mut state = fresh_state();
        let map = create_one(&mut state, "blank");
        let op = add_node_op(None, "x");
        let err = apply_ops(&mut state, &map.id, 7, &user(), "x", &[op]).unwrap_err();
        let text = inner_message(&err).to_string();
        assert!(text.starts_with("stale revision:"), "got: {text}");
        assert!(text.contains("expected 7"));
        assert!(text.contains("current 1"));
    }

    // --- 批量原子性 ------------------------------------------------------------

    #[test]
    fn batch_is_atomic_on_midway_failure() {
        let mut state = fresh_state();
        let map = create_one(&mut state, "blank");
        let root = map.root_id.clone();
        let ops = vec![
            add_node_op(Some(&root), "成功节点"),
            MindMapOp::AddEdge {
                id: None,
                source: root.clone(),
                target: "n-ghost".to_string(), // 失败：端点不存在
                label: None,
                kind: None,
                style: None,
                color: None,
                arrow_start: None,
                arrow_end: None,
            },
        ];
        let err = apply_ops(&mut state, &map.id, 1, &user(), "半批", &ops).unwrap_err();
        assert!(err.to_string().contains("does not exist"));
        // 状态未被部分修改：仍只有根节点，revision 不变。
        let after = find_map(&state, &map.id).unwrap();
        assert_eq!(after.nodes.len(), 1);
        assert_eq!(after.revision, 1);
        assert!(after.edges.is_empty());
    }

    #[test]
    fn empty_ops_and_overfull_batch_rejected() {
        let mut state = fresh_state();
        let map = create_one(&mut state, "blank");
        let err = apply_ops(&mut state, &map.id, 1, &user(), "空", &[]).unwrap_err();
        assert!(err.to_string().contains("ops must not be empty"));
        let overfull: Vec<MindMapOp> = (0..MAX_BATCH_OPS + 1).map(|_| add_node_op(None, "x")).collect();
        let err = apply_ops(&mut state, &map.id, 1, &user(), "满", &overfull).unwrap_err();
        assert!(err.to_string().contains("200"));
    }

    // --- undo / redo ----------------------------------------------------------

    #[test]
    fn undo_redo_multiple_steps_and_empty_stack() {
        let mut state = fresh_state();
        let map = create_one(&mut state, "blank");
        let root = map.root_id.clone();
        apply_ops(
            &mut state,
            &map.id,
            1,
            &user(),
            "第一步",
            &[add_node_op(Some(&root), "节点1")],
        )
        .unwrap();
        apply_ops(
            &mut state,
            &map.id,
            2,
            &user(),
            "第二步",
            &[add_node_op(Some(&root), "节点2")],
        )
        .unwrap();
        assert_eq!(state.maps[0].nodes.len(), 3);

        let undone = undo(&mut state, &map.id, None, &user()).unwrap();
        assert_eq!(undone.nodes.len(), 2);
        assert_eq!(undone.revision, 4);
        assert!(undone.activity.iter().any(|a| a.kind == "undo"));

        let undone2 = undo(&mut state, &map.id, None, &user()).unwrap();
        assert_eq!(undone2.nodes.len(), 1);

        // 再 undo 应为空栈错误。
        let err = undo(&mut state, &map.id, None, &user()).unwrap_err();
        assert!(err.to_string().contains("undo stack is empty"));

        let redone = redo(&mut state, &map.id, None, &user()).unwrap();
        assert_eq!(redone.nodes.len(), 2);
        let redone2 = redo(&mut state, &map.id, None, &user()).unwrap();
        assert_eq!(redone2.nodes.len(), 3);
        let err = redo(&mut state, &map.id, None, &user()).unwrap_err();
        assert!(err.to_string().contains("redo stack is empty"));
    }

    #[test]
    fn undo_does_not_restore_activity() {
        let mut state = fresh_state();
        let map = create_one(&mut state, "blank");
        let root = map.root_id.clone();
        apply_ops(
            &mut state,
            &map.id,
            1,
            &user(),
            "改动",
            &[add_node_op(Some(&root), "A")],
        )
        .unwrap();
        let activity_before = state.maps[0].activity.len();
        undo(&mut state, &map.id, None, &user()).unwrap();
        // activity 只增不减（撤销记录自身也在）。
        assert!(state.maps[0].activity.len() >= activity_before);
        assert!(state.maps[0].activity.iter().any(|a| a.kind == "undo"));
    }

    #[test]
    fn undo_respects_cas() {
        let mut state = fresh_state();
        let map = create_one(&mut state, "blank");
        apply_ops(
            &mut state,
            &map.id,
            1,
            &user(),
            "改动",
            &[add_node_op(None, "A")],
        )
        .unwrap();
        let err = undo(&mut state, &map.id, Some(99), &user()).unwrap_err();
        assert!(inner_message(&err).starts_with("stale revision:"));
    }

    // --- duplicate ------------------------------------------------------------

    #[test]
    fn duplicate_map_remaps_ids_and_title() {
        let mut state = fresh_state();
        let map = create_one(&mut state, "project");
        let src_node_ids: HashSet<String> = map.nodes.iter().map(|n| n.id.clone()).collect();
        let dup = duplicate_map(&mut state, &map.id, None, &user()).unwrap();
        assert!(dup.title.ends_with("副本"));
        assert_eq!(dup.nodes.len(), map.nodes.len());
        let dup_node_ids: HashSet<String> = dup.nodes.iter().map(|n| n.id.clone()).collect();
        assert!(src_node_ids.is_disjoint(&dup_node_ids));
        assert_ne!(dup.root_id, map.root_id);
        assert_eq!(dup.revision, 1);
        assert_eq!(state.active_map_id, Some(dup.id.clone()));
        // 父子关系保持。
        let root = dup.nodes.iter().find(|n| n.parent_id.is_none()).unwrap();
        let child = dup.nodes.iter().find(|n| n.parent_id == Some(root.id.clone())).unwrap();
        assert!(dup_node_ids.contains(&child.id));
    }

    #[test]
    fn duplicate_map_respects_max_maps() {
        let mut state = fresh_state();
        for _ in 0..MAX_MAPS {
            create_map(&mut state, "m", "blank", &user()).unwrap();
        }
        let dup_id = state.maps[0].id.clone();
        let err = duplicate_map(&mut state, &dup_id, None, &user()).unwrap_err();
        assert!(err.to_string().contains("at most 24"));
    }

    // --- delete map ------------------------------------------------------------

    #[test]
    fn delete_map_falls_back_to_first_or_none() {
        let mut state = fresh_state();
        let a = create_map(&mut state, "A", "blank", &user()).unwrap();
        let b = create_map(&mut state, "B", "blank", &user()).unwrap();
        delete_map(&mut state, &b.id, None).unwrap();
        assert_eq!(state.active_map_id, Some(a.id.clone()));
        delete_map(&mut state, &a.id, None).unwrap();
        assert_eq!(state.active_map_id, None);
    }

    #[test]
    fn delete_map_cas_stale() {
        let mut state = fresh_state();
        let a = create_map(&mut state, "A", "blank", &user()).unwrap();
        let err = delete_map(&mut state, &a.id, Some(5)).unwrap_err();
        assert!(inner_message(&err).starts_with("stale revision:"));
    }

    // --- activity 上限 ---------------------------------------------------------

    #[test]
    fn activity_capped_at_max() {
        let mut state = fresh_state();
        let map = create_one(&mut state, "blank");
        for i in 0..MAX_ACTIVITY + 10 {
            touch_activity(&mut state, &map.id, &user(), "ops", &format!("第{i}条"), None).unwrap();
        }
        let after = find_map(&state, &map.id).unwrap();
        assert_eq!(after.activity.len(), MAX_ACTIVITY);
    }

    // --- 异常输入 ---------------------------------------------------------------

    #[test]
    fn invalid_enum_values_rejected() {
        let mut state = fresh_state();
        let map = create_one(&mut state, "blank");
        let op = MindMapOp::UpdateNode {
            node_id: map.root_id.clone(),
            text: None,
            note: None,
            icon: None,
            color: None,
            text_color: None,
            shape: None,
            status: Some("weird".to_string()),
            priority: None,
            progress: None,
            collapsed: None,
            tags: None,
            assignee: None,
            task_id: None,
            link: None,
            clear_fields: None,
        };
        let err = apply_ops(&mut state, &map.id, 1, &user(), "x", &[op]).unwrap_err();
        assert!(err.to_string().contains("invalid node.status"));
    }

    #[test]
    fn empty_and_overlong_text_rejected() {
        let mut state = fresh_state();
        let map = create_one(&mut state, "blank");
        let blank = add_node_op(None, "   ");
        let err = apply_ops(&mut state, &map.id, 1, &user(), "空", &[blank]).unwrap_err();
        assert!(err.to_string().contains("non-empty"));

        let long: String = "x".repeat(MAX_TEXT_LEN + 1);
        let overlong = add_node_op(None, &long);
        let err = apply_ops(&mut state, &map.id, 1, &user(), "长", &[overlong]).unwrap_err();
        assert!(err.to_string().contains("exceeds"));
    }

    #[test]
    fn nan_and_infinite_position_rejected() {
        let mut state = fresh_state();
        let map = create_one(&mut state, "blank");
        let op = MindMapOp::SetPosition {
            node_id: map.root_id.clone(),
            x: f64::NAN,
            y: 0.0,
        };
        let err = apply_ops(&mut state, &map.id, 1, &user(), "nan", &[op]).unwrap_err();
        assert!(err.to_string().contains("finite"));

        let op = MindMapOp::SetPosition {
            node_id: map.root_id.clone(),
            x: 0.0,
            y: f64::INFINITY,
        };
        let err = apply_ops(&mut state, &map.id, 1, &user(), "inf", &[op]).unwrap_err();
        assert!(err.to_string().contains("finite"));
    }

    #[test]
    fn progress_out_of_range_rejected() {
        let mut state = fresh_state();
        let map = create_one(&mut state, "blank");
        let op = MindMapOp::UpdateNode {
            node_id: map.root_id.clone(),
            text: None,
            note: None,
            icon: None,
            color: None,
            text_color: None,
            shape: None,
            status: None,
            priority: None,
            progress: Some(101),
            collapsed: None,
            tags: None,
            assignee: None,
            task_id: None,
            link: None,
            clear_fields: None,
        };
        let err = apply_ops(&mut state, &map.id, 1, &user(), "进度", &[op]).unwrap_err();
        assert!(err.to_string().contains("0 and 100"));
    }

    #[test]
    fn node_count_limit_enforced() {
        let mut state = fresh_state();
        let map = create_one(&mut state, "blank");
        let mut revision = 1u64;
        let mut nodes = 1usize;
        // 分批（每批 ≤200）把节点数顶到上限。
        while nodes < MAX_NODES {
            let room = MAX_NODES - nodes;
            let batch: Vec<MindMapOp> = (0..MAX_BATCH_OPS.min(room))
                .map(|_| add_node_op(None, "节点"))
                .collect();
            let result = apply_ops(&mut state, &map.id, revision, &user(), "批量", &batch).unwrap();
            revision = result.map.revision;
            nodes = result.map.nodes.len();
        }
        assert_eq!(nodes, MAX_NODES);
        let err = apply_ops(
            &mut state,
            &map.id,
            revision,
            &user(),
            "再加",
            &[add_node_op(None, "超限")],
        )
        .unwrap_err();
        assert!(err.to_string().contains("at most 512"));
    }

    #[test]
    fn summaries_carry_counts() {
        let mut state = fresh_state();
        let map = create_one(&mut state, "project");
        let summaries = list_summaries(&state);
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].node_count, map.nodes.len());
        assert_eq!(summaries[0].edge_count, 0);
        assert_eq!(summaries[0].layout, "right");
    }

    #[test]
    fn active_and_find_map() {
        let mut state = fresh_state();
        assert!(active_map(&state).is_none());
        let map = create_one(&mut state, "blank");
        assert_eq!(active_map(&state).unwrap().id, map.id);
        assert!(find_map(&state, "nope").is_none());
    }

    #[test]
    fn build_tree_from_children_returns_json() {
        let children = vec![TreeNodeInput {
            text: "A".to_string(),
            note: None,
            icon: None,
            color: None,
            status: None,
            priority: None,
            progress: None,
            tags: None,
            children: None,
        }];
        let value = build_tree_from_children(&children);
        assert_eq!(value[0]["text"], json!("A"));
    }
}
