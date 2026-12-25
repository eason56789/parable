# Parable 团队页思维导图系统 — 共享契约 v1

> 本文件是并行开发的唯一契约。所有子智能体先通读本文件，再直接阅读本地 MeowCode 参考源码。
> MeowCode 参考仓库：`C:\Users\eason\AppData\Local\Doubao\User Data\Default\.doubao\agent_mode\workspace\parable-build\meowcode-ref`
> Parable 仓库：`C:\Users\eason\AppData\Local\Doubao\User Data\Default\.doubao\agent_mode\workspace\parable-build\push-repo`

## 0. 必读参考（不得凭印象设计）

MeowCode 架构图编辑器（重点参考，落地时按思维导图语义改造并增强）：

- `desktop/src/components/architecture/ArchitecturePage.tsx`：左栏架构列表 + 画布 + 属性面板布局、自定义架构 create/rename/delete。
- `desktop/src/components/architecture/HarnessEditor.tsx`：世界坐标 + viewport（平移/缩放/适应画布）、`NodeCard` 节点卡片、SVG 连线/箭头/边标签、连接模式点选成边、拖拽节点（直接改 DOM + ghost 预览层，松手提交）、空白拖拽平移、滚轮以光标为中心缩放、节点兜底坐标、右侧 Inspector 字段分区、脏状态/保存/重置。
- `desktop/src/components/architecture/HarnessEditor.css`：画布点阵背景、玻璃节点卡片、选中态、连线样式、edge hit 区、inspector 布局、暗色主题变量。
- `desktop/src/components/architecture/HarnessEditor.tsx` 的 `edgeKindOf`、`uniqueId`、`edgePath`、`fallbackPositions`、`saveDocument` 等实现细节。
- 后端：`meowcode-rs/meow-server/src/routes_harness.rs`（GET/PUT `/harness`、POST `/harness/create`、`/harness/rename`；错误码、响应体、校验后写盘）、`meowcode-rs/meow-store/src/harness_document.rs`（`validate_document` 结构校验、重复 id、边端点存在、position 数值校验、metadata/updatedAt、create/rename/save、内置 seed）、`meowcode-rs/meow-store/src/harness.rs`、`meowcode-rs/meow-workflow/src/harness.rs`。
- 文档：`docs/plan/rust-migration-status.md`、`ARCHITECTURE.md`。
- 契约测试与 fixtures：`meowcode-rs/meow-server/tests/harness_contract.rs`、`meowcode-rs/fixtures/harness/node/*`。

Parable 现有实现（必须兼容、不得破坏）：

- `crates/harness/src/team.rs`：团队任务板模型与 CAS revision。
- `crates/harness/src/server/routes/agents.rs`：`/api/team`、`/api/team/mode`、`/api/team/tasks`、`/api/agents/defs/run`。
- `crates/harness/src/tools/mod.rs`：`team_task_*` 工具定义（约 L1262）、dispatch（约 L1840）、`team_tool`（约 L3303）、`GATED_INFO_TOOLS`（约 L734）、声明测试（约 L4523）。
- `crates/harness/src/agent.rs`：`team_policy`（约 L4287）与 `compose_system` 注入（约 L1676）。
- `crates/harness/src/session.rs`：`Session.team`、`get_team/set_team/team_lock`（约 L1808）、`SessionStore` 字段与构造（约 L520）。
- `crates/harness/src/server.rs`：routes 模块声明/路由注册（约 L24、L450+）、`index` / `load_index`（约 L656）、静态资源可仿照 `load_index` 做磁盘优先 + `include_str!` 兜底。
- `web/index.html`：`renderTeamPage()`（约 L6631）、`bindTeamPage()`（约 L6953）、`go()`（约 L5765）、`api()`（约 L5173）、`esc`（约 L4054）、`ic`（约 L3973）、`toast`（约 L5484）、SSE `switch (ev.type)`（约 L11971 `team.task`）。
- `tests/team-e2e.mjs`、`tests/mock-llm-team.mjs`：E2E 方式参考。

## 1. 产品目标

团队页默认展示「思维导图」工作区：左侧导图列表、中间可交互画布、右侧属性面板、AI 副驾面板、工具栏、缩略图、大纲、搜索/筛选、演示模式、导入导出。用户与 AI 都能编辑同一份持久化导图；AI 在对话中通过 `mindmap_*` 工具编辑，也可在导图页点「AI 编辑」启动受限的思维导图编辑子代理。所有改动带 revision CAS、操作来源（user/ai）、活动日志、服务端撤销/重做、SSE 实时同步。

功能丰富度对标并超过 MeowCode 架构图编辑器 + 主流思维导图（XMind / MindMeister）核心交互：

- 多导图管理：新建（空白/团队/项目/学习/会议/头脑风暴模板）、重命名、复制、删除、切换、自动选中、搜索。
- 画布：无限世界坐标、平移（空白拖拽/中键/空格+拖拽）、滚轮以光标为中心缩放、缩放按钮/百分比/适应画布/100%/聚焦选中、点阵/网格/纯色背景、缩略图（点击/拖动定位）、面包屑路径、小地图。
- 选择与操作：单选、Ctrl/Cmd/Shift 多选、框选（marquee）、选中边、多选批量改色/状态/标签/删除/折叠、键盘导航、右键菜单。
- 节点：内联编辑（双击/Enter/F2，多行文本）、拖拽固定位置、拖拽到节点上重新挂载父子关系（带落点高亮，禁止环）、同级重排、升级/降级、上移/下移、复制/剪切/粘贴子树、复制分支文本/Markdown、折叠/展开、展开全部/折叠到层级、自动布局（右/左/双侧/组织结构/放射/鱼骨）。
- 节点属性：文本、备注（Markdown）、图标（emoji/内置集合）、颜色/文字色/形状（圆角/胶囊/矩形/下划线/云朵/卡片）、状态（无/待办/进行中/已完成/阻塞）、优先级（无/低/中/高/紧急）、进度 0-100、标签、负责人（团队成员）、关联团队任务（显示任务状态徽标，可从节点创建任务/绑定/解绑）、超链接、自动换行宽度。
- 连线：树边自动生成（曲线/折线/直线/锥形），额外关系线可拖拽创建、编辑标签/类型（关联/依赖/流程）/线型（实线/虚线/点线）/颜色/箭头、删除；边可点选与属性面板编辑。
- 撤销/重做：服务端快照栈（用户与 AI 的改动可一并撤销/重做，跨刷新保留），工具栏按钮 + Ctrl/Cmd+Z / Shift+Ctrl/Cmd+Z。
- AI 编辑：右侧 AI 副驾（指令输入、快捷动作：生成完整导图/扩展选中/整理归类/精简压缩/补充细节/翻译/生成待办/复盘/自动配色/检查遗漏）、AI 状态与最近活动、可一键把选中节点作为上下文；后端启动仅开放 `mindmap_*` 工具的受限子代理；对话中主智能体也可直接调用工具。
- 协作同步：SSE `team.mindmap` 事件推送，其他窗口/标签页/AI 修改实时反映；CAS 冲突自动刷新重试（文本类）或提示；保存状态与 revision 指示。
- 导入导出：JSON、Markdown 大纲（缩进/`-`/`#`）、OPML、纯文本大纲、SVG、PNG（2x）、复制 Markdown；导入合并/替换。
- 演示模式：全屏画布、隐藏面板、方向键在节点间移动、缩放入选、Esc 退出。
- 外观：沿用 Parable CSS 变量（`--bg --fg --fg2 --line --accent --input --hov` 等），支持明暗主题与毛玻璃；适配窄屏（手机端侧栏收起、属性面板底部抽屉、工具栏横向滚动）。

## 2. 数据模型（持久化在根 Session JSON）

新增 `Session.mindmaps: Option<MindMapState>`，`#[serde(default)]`；老会话缺省为 `None`。**根会话持有整棵会话树唯一一份**；子会话通过 `root_of` 找到根。

所有文档 JSON 字段使用 **camelCase**。时间戳毫秒 `u64`。

```jsonc
MindMapState {
  "version": 1,
  "nextMapNumber": 1,
  "nextNodeNumber": 1,
  "maps": [ MindMap ],
  "activeMapId": "map-1" | null,
  "updatedAt": 1760000000000
}

MindMap {
  "id": "map-1",                    // 自增，删除后不复用
  "revision": 1,                    // 每次成功 mutation +1，CAS 前置条件
  "title": "团队规划",
  "description": "",
  "rootId": "n-1",
  "nodes": [ MindMapNode ],
  "edges": [ MindMapEdge ],         // 仅额外关系线；树边由 parentId 派生
  "layout": "right",                // right | left | both | org | radial | fishbone
  "theme": MindMapTheme,
  "settings": MindMapSettings,
  "activity": [ MindMapActivity ],  // 最近 80 条
  "undoStack": [ MindMapSnapshot ], // 最近 24 个快照，随 Session 持久化
  "redoStack": [ MindMapSnapshot ],
  "createdAt": 0, "updatedAt": 0,
  "createdBy": "user", "updatedBy": "user"
}

MindMapNode {
  "id": "n-2",
  "parentId": "n-1" | null,         // 仅根节点为 null
  "text": "节点文本",
  "note": "",
  "order": 0,                       // 同级排序 0..n-1，服务端每次结构变更后归一化
  "icon": "",                       // emoji 或 ""；前端也接受内置图标名
  "color": "accent",                // 调色板 key 或 #hex；""=默认
  "textColor": null,                // null 或 #hex
  "shape": "rounded",               // rounded | pill | rect | underline | cloud | card
  "status": "none",                 // none | todo | doing | done | blocked
  "priority": "none",               // none | low | medium | high | urgent
  "progress": 0,                    // 0..100
  "collapsed": false,
  "tags": [],
  "assignee": null,                 // 团队成员 name 或 session id
  "taskId": null,                   // 关联的团队任务 id，如 task-1
  "link": null,                     // 外部链接 URL
  "position": null,                 // null 或 {"x": 120, "y": 80}（手动自由位置）
  "createdBy": "user", "updatedAt": 0
}

MindMapEdge {
  "id": "e-1", "source": "n-2", "target": "n-4",
  "label": "", "kind": "relation",  // relation | dependency | flow
  "style": "solid",                 // solid | dashed | dotted
  "color": null, "arrowStart": false, "arrowEnd": true,
  "createdBy": "user", "updatedAt": 0
}

MindMapTheme {
  "preset": "paper",                // paper | ocean | forest | sunset | mono | night | custom
  "accent": "#d97757", "background": "#faf9f5", "nodeFill": "#ffffff",
  "textColor": "#141413", "lineColor": "#8a8880",
  "font": "sans",                   // sans | serif | mono | round
  "scale": 1.0,                     // 0.75..1.5
  "shadows": true, "rounded": true
}

MindMapSettings {
  "autoLayout": true,               // true=按 layout 算法计算位置，忽略 position；false=优先用 position，仅无 position 的节点走布局兜底
  "connection": "curve",            // curve | elbow | straight | tapered
  "grid": "dots",                   // dots | lines | none
  "snap": false,                    // 拖动吸附 8px 网格
  "showMinimap": true, "showOutline": false, "showNotes": true,
  "compact": false, "nodeWidth": 220
}

MindMapActivity { "id": "a-1", "at": 0, "by": "user" | "ai", "byName": "用户" | "agent名",
  "kind": "create|ops|undo|redo|import|ai|team", "label": "扩展「市场规模」", "nodeId": null }

MindMapSnapshot { "revision": 3, "at": 0, "by": "user", "byName": "用户", "label": "...",
  "rootId": "n-1", "nodes": [...], "edges": [...], "title": "...", "description": "",
  "layout": "right", "theme": {...}, "settings": {...} }
```

约束（后端必须校验并返回明确错误）：
- 最多 24 张图；每图最多 512 节点、512 边；标题 1..120 字符；节点文本 1..4000 字符（trim 后非空）；note ≤ 20000；tag ≤ 32 字符且最多 16 个；link ≤ 2000。
- 每图恰好一个根（`parentId == null` 且 id == rootId），所有非根 `parentId` 必须存在，不能成环；`order` 在兄弟内归一化为 0..n-1。
- 删除/移动节点时防环；删除根节点报错。删除节点级联删除后代与所有关联边；`cascade=false` 时把直接子节点提升到被删节点的父级同一位置。
- edges 的 source/target 必须存在且不同；同一无序/有序对不重复（至少 source+target 完全相同不可重复）；最多 512。
- nodes id / edges id 图内唯一。
- `revision` 严格 CAS：`expected_revision != map.revision` 时返回错误，文案以 `stale revision:` 开头（前端/工具依赖）。
- `undoStack` 每次成功 mutation 前压入当前快照（不含栈自身），清空 `redoStack`；`undo` 弹出到当前并压入 `redoStack`；`redo` 反之；`undo`/`redo` 也 +1 revision，并记录 activity / 持久化；空栈时返回错误。`undo` 恢复 nodes/edges/title/description/layout/theme/settings/rootId，`activity` 不恢复。
- `activity` 最多保留 80 条（倒序或正序皆可，建议新在前）。

## 3. 操作（Ops）— `snake_case` 字段，JSON 示例

批量原子应用：一个 batch 要么全部成功，要么不改任何状态（在 clone 上执行，成功后提交）。`expected_revision` 对应 batch 开始前 revision；整个 batch 成功后 map.revision 只 +1（不是每个 op +1）。**Rust 枚举字段保持 snake_case**（`#[serde(tag = "op", rename_all = "snake_case")]`）。

```jsonc
{ "op": "add_node", "id": "n-9"?, "parent_id": "n-1"?, "index": 0?, "text": "新节点",
  "note": ""?, "icon": ""?, "color": ""?, "status": "none"?, "priority": "none"?,
  "progress": 0?, "tags": []?, "assignee": null?, "task_id": null?, "link": null?, "shape": "rounded"?, "collapsed": false? }
// parent_id 缺省 = rootId。index 缺省 = 末尾。缺省 id 由服务端按 nextNodeNumber 生成（n-<n>）。返回 created: [{id,parent_id,index,text}]

{ "op": "update_node", "node_id": "n-2", "text"?, "note"?, "icon"?, "color"?, "text_color"?, "shape"?,
  "status"?, "priority"?, "progress"?, "collapsed"?, "tags"?, "assignee"?, "task_id"?, "link"?,
  "clear_fields"?: ["assignee","task_id","link","text_color","color","icon","note"] }
// 只应用出现的字段；clear_fields 把对应可空字段置 null / 字符串置 ""（文本不可清空）

{ "op": "delete_node", "node_id": "n-3", "cascade": true }
{ "op": "move_node", "node_id": "n-4", "new_parent_id": "n-2", "index": 1? }
{ "op": "set_position", "node_id": "n-2", "x": 120.5, "y": 80 }       // 设置手动 position
{ "op": "clear_positions" }                                           // 所有节点 position = null
{ "op": "add_edge", "id": "e-1"?, "source": "n-2", "target": "n-4", "label": "", "kind": "relation", "style": "solid", "color": null, "arrow_start": false, "arrow_end": true }
{ "op": "update_edge", "edge_id": "e-1", "label"?, "kind"?, "style"?, "color"?, "arrow_start"?, "arrow_end"?, "clear_fields"?: ["color","label"] }
{ "op": "delete_edge", "edge_id": "e-1" }
{ "op": "update_map", "title"?, "description"?, "layout"?, "theme"?: {..MindMapTheme 的部分字段补丁..}, "settings"?: {..MindMapSettings 的部分字段补丁..} }
// update_map 的 theme / settings 为「部分合并补丁」：只覆盖出现的字段，未出现的字段沿用当前值；合并后再 validate_theme / validate_settings。
// add_node 的 index：在当前兄弟按 order 排序后的序列中插入（0=最前，缺省=末尾），插入点之后的兄弟 order 顺延 +1。
{ "op": "set_tree", "keep_root": true, "tree": { "text": "根", "note"?, "icon"?, "color"?, "status"?, "priority"?, "tags"?, "children"?: [ ...递归同结构... ] } }
// set_tree 重建整棵树：keep_root=true 复用 rootId；清空旧 edges；所有节点重新生成 id（根保留 id）；清空所有旧 position（除非显式给 pos? 不支持）；order 归一化。
```

`ApplyResult`：`{ map: MindMap, created: [{ id, parentId, index, text }], applied: usize }`（JSON 输出 camelCase）。

## 4. Rust 模块契约

### 4.1 `crates/harness/src/mindmap.rs`（纯模型 + 操作引擎，无 IO）

必须导出（路径 `crate::mindmap::...`）：

```rust
pub const MAX_MAPS: usize = 24;
pub const MAX_NODES: usize = 512;
pub const MAX_EDGES: usize = 512;
pub const MAX_HISTORY: usize = 24;
pub const MAX_ACTIVITY: usize = 80;

pub struct OpAuthor { pub name: String, pub kind: String } // kind: "user" | "ai"
impl OpAuthor { pub fn user() -> Self; pub fn ai(name: impl Into<String>) -> Self; }

pub fn ensure_state(state: Option<MindMapState>) -> MindMapState; // None -> 默认空 state，version=1
pub fn list_summaries(state: &MindMapState) -> Vec<MindMapSummary>;
pub fn find_map<'a>(state: &'a MindMapState, id: &str) -> Option<&'a MindMap>;
pub fn active_map(state: &MindMapState) -> Option<&MindMap>;
pub fn enabled_templates() -> Vec<&'static str>; // blank/team/project/study/meeting/brainstorm
pub fn create_map(state: &mut MindMapState, title: &str, template: &str, author: &OpAuthor) -> Result<MindMap, HarnessError>;
pub fn duplicate_map(state: &mut MindMapState, map_id: &str, title: Option<&str>, author: &OpAuthor) -> Result<MindMap, HarnessError>;
pub fn delete_map(state: &mut MindMapState, map_id: &str, expected_revision: Option<u64>) -> Result<(), HarnessError>;
pub fn apply_ops(state: &mut MindMapState, map_id: &str, expected_revision: u64, author: &OpAuthor, label: &str, ops: &[MindMapOp]) -> Result<ApplyResult, HarnessError>;
pub fn undo(state: &mut MindMapState, map_id: &str, expected_revision: Option<u64>, author: &OpAuthor) -> Result<MindMap, HarnessError>;
pub fn redo(state: &mut MindMapState, map_id: &str, expected_revision: Option<u64>, author: &OpAuthor) -> Result<MindMap, HarnessError>;
pub fn touch_activity(state: &mut MindMapState, map_id: &str, author: &OpAuthor, kind: &str, label: &str, node_id: Option<&str>) -> Result<(), HarnessError>;
pub fn build_tree_from_children(children: &[TreeNodeInput]) -> serde_json::Value; // 可选
pub fn default_theme(preset: &str) -> MindMapTheme;
```

`MindMapSummary` 字段：`{ id, title, revision, nodeCount, edgeCount, layout, updatedAt, createdAt }`（camelCase）。
`MindMapOp`、`TreeNodeInput`（`text, note?, icon?, color?, status?, priority?, progress?, tags?, children?: Vec<TreeNodeInput>`）、`MindMapState/MindMap/MindMapNode/MindMapEdge/...` 字段严格按第 2 节。
`title` 空白时用 `"未命名导图"`（≤120 字符截断）；`template` 未知时回退 blank；创建后 `activeMapId = new.id`；删除当前 active 时选第一张或 None。
`apply_ops` 空 ops 报错（`ops must not be empty`）；单 batch 最多 200 ops。
每个失败必须返回 `HarnessError::Tool(...)` 或 `HarnessError::Other(...)`，不能 panic。
`stale revision` 错误格式：`stale revision: expected {expected}, current {actual}`。
必须包含 `#[cfg(test)] mod tests` 覆盖：创建/模板、add/update/delete/move/reparent/防环、set_tree、edges、CAS、undo/redo、删除级联/提升、校验上限、活动日志、serde 往返。

### 4.2 `crates/harness/src/session.rs` 追加（负责 session 的子智能体）

- `Session` 加 `#[serde(default)] pub mindmaps: Option<crate::mindmap::MindMapState>`。
- `SessionStore` 加 `mindmap_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>`（两个构造器初始化）。
- 方法（镜像 team）：
  - `pub async fn get_mindmaps(&self, id: &str) -> Option<crate::mindmap::MindMapState>`
  - `pub async fn set_mindmaps(&self, id: &str, state: Option<crate::mindmap::MindMapState>) -> Result<(), HarnessError>`
  - `pub async fn mindmap_lock(&self, id: &str) -> Arc<Mutex<()>>`
- 单测：round-trip、旧会话缺失字段仍加载、set 后 get 得到相同 state。
- 不修改其它文件（`lib.rs`、`server.rs` 由集成者处理）。

### 4.3 `crates/harness/src/server/routes/mindmap.rs`（HTTP 路由）

文件带 `use crate::server::*;`；集成者会在 `server.rs` 添加 `pub mod mindmap;`、`use routes::mindmap::*;` 与路由。处理器用 `State<SharedState>`、`Json`、`Query`、`Path`，遵循 `agents.rs` 风格与错误辅助 `bad_request/server_error/not_found`。

统一 helper：
- `root_of(&state, &sid)` 已从 `routes::agents` 导入（`use crate::server::*` 可见）。
- 读 root：`state.store.get_mindmaps(&root).await.unwrap_or_else(crate::mindmap::ensure_state)`；写：`state.store.set_mindmaps(&root, Some(state)).await`。
- 全程持 `let lock = state.store.mindmap_lock(&root).await; let _g = lock.lock().await;` 做读-改-写。
- 成功后 `state.hub.publish(&root, "team.mindmap", json!({...}))`。
- 错误：`HarnessError::NotFound`→404，`HarnessError::Tool/Other` 中 stale→409（或 400，但保留文案），其余 bad_request。

路由（全部 `/api` 下，body 顶层字段 snake_case）：
- `GET /mindmaps?session=` → `{ sessionId, root, activeMapId, maps: summaries, map: activeMap|null }`。无 state 返回空列表 + map null（不写盘）。
- `POST /mindmaps` `{ session_id, title?, template? }` → `{ map, maps, activeMapId }`（200）。发布 `team.mindmap` `{mapId, revision, action:"create"}`。
- `GET /mindmaps/{id}?session=` → `{ map, maps }`；不存在 404。
- `PATCH /mindmaps/{id}` `{ session_id, expected_revision, title?, description? }` → 用 `update_map` op 走 `apply_ops`，返回 `{ map, maps }`。
- `DELETE /mindmaps/{id}?session=&expected_revision=` → `{ ok:true, activeMapId, maps }`。
- `POST /mindmaps/{id}/ops` `{ session_id, expected_revision, label?, ops:[...] }` → `{ map, maps, created, applied }`。author=`OpAuthor { name:"user", kind:"user" }`。
- `POST /mindmaps/{id}/undo` `{ session_id, expected_revision? }` → `{ map, maps }`。
- `POST /mindmaps/{id}/redo` 同上。
- `POST /mindmaps/{id}/duplicate` `{ session_id, title? }` → `{ map, maps, activeMapId }`。
- `POST /mindmaps/from-team` `{ session_id, title? }` → 读取 `state.store.get_team(&root)` 与 `state.subagents.tree(&root)`；新建导图（标题默认 `团队任务导图`）。结构：根 = 标题；一级分支：`待认领`(pending 且未 ready)、`可开始`(pending+ready)、`进行中`(in_progress)、`已完成`(completed)；每个任务节点 `text=subject`, `note=description`（含 write scopes/依赖信息）, `status` 映射 pending→todo / in_progress→doing / completed→done, `taskId=id`, `assignee=ownerName`, `tags=writeScopes`。返回 `{ map, maps, activeMapId }`；发布 `team.mindmap`。若无任务也要生成一张带说明的根节点导图。
- `POST /mindmaps/{id}/ai` `{ session_id, instruction, node_id?, action? }` → 用 `state.subagents.spawn` 启动受限子代理：
  - `SpawnRequest { label:"思维导图编辑师", name:None, task:prompt, cwd:None, seed_history:false, model:String::new(), system_prompt:"你是 Parable 团队页的思维导图编辑师……只用 mindmap_* 工具", tools: vec!["mindmap_list","mindmap_get","mindmap_create","mindmap_apply","mindmap_add_node","mindmap_update_node","mindmap_delete_node","mindmap_move_node","mindmap_set_tree","mindmap_link_nodes"], delivery: Some(Delivery::Caller) }`
  - `starter = Arc::new(state.agent.clone()) as Arc<dyn TurnToolsStarter>`（参考 `run_agent_def` 的 `TurnStarter` 类型）。
  - prompt 必须含 root/session、map id、revision、选中 node_id、用户 instruction、操作要求（先 get 后改、必须实际调用工具、尽量批量、保留未要求删除的内容、完成后总结）。
  - 返回 `{ ok:true, agentId, label:"思维导图编辑师", mapId }`；空 instruction 400。
  - `instruction` 长度 ≤ 8000，`action` 仅作为 label 提示。

`team.mindmap` payload：`{ mapId, revision, action: "create"|"ops"|"undo"|"redo"|"delete"|"duplicate"|"from_team", by: "user"|"ai", byName, label, nodeId? }`（delete 用删除前 mapId + `deleted:true`）。

### 4.4 AI 工具（`crates/harness/src/tools/mod.rs` + `agent.rs`）

在 `tools/mod.rs`：
- `GATED_INFO_TOOLS` 增加 `"mindmap_list"`, `"mindmap_get"`。
- `ToolSpec` 增加（紧跟 team tools 之后）：
  - `mindmap_list`：无必填参数。列出当前会话树的导图（id/title/revision/nodeCount/active）。
  - `mindmap_get`：`map_id?`（缺省 active）、`format?: "tree"|"full"`（默认 tree；tree 保留 node id/parentId/note/status/priority/progress/tags/taskId/assignee/collapsed 与 children，另附 edges、layout、theme、settings、revision）。
  - `mindmap_create`：`title`, `template?`("blank"...), `tree?`（TreeNodeInput，给定时创建后 set_tree）。
  - `mindmap_apply`：`map_id?`, `expected_revision`, `label?`, `ops`（完整 op 数组，schema 用 description 说明第 3 节）。
  - `mindmap_add_node`：`map_id?`, `expected_revision?`, `parent_id?`, `text`, 可选 note/icon/color/status/priority/progress/tags/assignee/task_id/link/index。
  - `mindmap_update_node`：`map_id?`, `expected_revision?`, `node_id`, 可选字段 + `clear_fields?`。
  - `mindmap_delete_node`：`map_id?`, `expected_revision?`, `node_id`, `cascade?`。
  - `mindmap_move_node`：`map_id?`, `expected_revision?`, `node_id`, `new_parent_id`, `index?`。
  - `mindmap_set_tree`：`map_id?`, `expected_revision?`, `tree`, `keep_root?`。
  - `mindmap_link_nodes`：`map_id?`, `expected_revision?`, `source`, `target`, `label?`, `kind?`, `style?`。
- `dispatch`：`"mindmap_list" | "mindmap_get" | "mindmap_create" | "mindmap_apply" | ... => self.mindmap_tool(name, args, ctx).await`。
- 实现 `async fn mindmap_tool(...)`（紧邻 `team_tool`）：解析 root（复用 `team_root` helper），持 `ctx.store.mindmap_lock(&root)`，读写 `get_mindmaps/set_mindmaps`；`mindmap_list/get` 走 info gate（`ctx.gate_info` 已在 execute_inner 统一处理；如未自动，调用 `ctx.authorize(name, &root, Risk::Read)` 视现有工具约定）；写工具调用 `ctx.authorize(name, &root, Risk::Write).await?`。成功写后发布 `team.mindmap`（`by:"ai", byName = caller agent name, action`）。`expected_revision` 缺省的便捷工具在锁内取当前 map.revision。
- 工具返回 `ToolOutcome`：`title` 中文短句（如 `编辑思维导图「团队规划」`、`新增节点「市场规模」`），`display`/`for_model` 给出新 revision、创建节点 id 等，便于模型继续操作。
- `team_tools_are_declared` 测试改为同时覆盖 mindmap 工具名；补 `mindmap_tool_schemas_are_declared`。
- `agent.rs`：新增 `fn mindmap_policy(map_count: usize) -> String`，在 `compose_system` 的 team block 之后：若 `store.get_mindmaps(&team_root)` 有 maps（即使 team 未启用）追加策略：团队页有 AI 可编辑的思维导图，用户要求改导图时先 `mindmap_get`，用 `mindmap_*` 工具直接编辑，再用简短文字汇报；节点文本简洁，尊重已有结构，不删未要求删除的内容；导图变动会实时同步到 UI。`map_count` 仅用数量，不把标题/revision 放进 system prompt（保前缀缓存）。若测试断言 system prompt 长度/内容需相应调整。

### 4.5 集成者（主 Organizer）负责

- `lib.rs` 加 `pub mod mindmap;`。
- `server.rs` 的 `routes` 模块/use/路由注册；`/mm/{file}` 静态资源处理器（whitelist + 磁盘 `web/mm/<file>` 优先 + `include_str!` 兜底，`Content-Type: text/javascript; charset=utf-8` 或 `text/css; charset=utf-8`，`Cache-Control: no-store`）。
- `web/index.html`：head 引用 `/mm/style.css`，主脚本前按顺序引入 `/mm/core.js`、`/mm/canvas.js`、`/mm/inspector.js`、`/mm/ai.js`、`/mm/app.js`；团队页默认思维导图 tab 与旧任务板/智能体库 tab；SSE `team.mindmap` 交给 `MM.app.onSse(ev)`；旧 `team.task/team.mode` 刷新逻辑适配 tab；`bindTeamPage` 调 `MM.app.mount`。

## 5. 前端模块契约（`web/mm/*.js`，经典脚本，挂到 `window.MM`）

加载顺序：core → canvas → inspector → ai → app。每个文件用 IIFE，不得泄漏全局变量；可通过 `if (typeof module !== 'undefined') module.exports = ...` 支持 Node 测试。

`window.MM = window.MM || {};` 命名空间：`MM.core`, `MM.Canvas`, `MM.Inspector`, `MM.AI`, `MM.app`。

### 5.1 `web/mm/core.js` — 纯函数（无 DOM）

导出 `MM.core`：
- `VERSION`, `LAYOUTS`, `SHAPES`, `STATUSES`, `PRIORITIES`, `PALETTE`（12+ 色 key/hex）, `ICONS`（≥40 emoji/字符）, `TEMPLATES`（blank/team/project/study/meeting/brainstorm 的树生成说明）。
- `normalizeMap(raw)`：补全默认字段，不修改入参。
- `createDraftMap(template, title)`：本地草稿（带 id=n-1 根）用于导入/离线；服务端创建优先。
- `childrenOf(map,parentId)`, `nodeById(map)`, `pathOf(map,id)`, `ancestorsOf`, `descendantsOf`, `isDescendant`, `canMoveTo(map,nodeId,newParentId)`, `siblingIndex`, `treeOf(map,parentId?)`。
- `applyLocalOps(map, ops, ctx?)`：返回 `{map, created}`，不修改入参；实现第 3 节全部 op，用作乐观更新与离线测试（必须与后端语义一致；遇到本地无法校验的 id 时抛错）。
- `layoutMap(map)`：返回 `{positions: {id:{x,y}}, width, height, bounds}`。支持 6 种 layout：
  - `right` / `left` / `both`（双侧均衡按子树大小分左右）/ `org`（自上而下）/ `radial`（中心放射）/ `fishbone`（鱼骨，主轴+上下分支）。
  - 节点尺寸：宽 `settings.nodeWidth`（默认 220），高度按文本行数动态估算（Canvas 可复用 `MM.core.estimateNodeSize(node, settings)`）；折叠节点不排列其后代，但位置可给 0 或隐藏；同层间距充足不重叠。
  - `autoLayout=true` 时只用算法；`autoLayout=false` 时：无 `position` 的节点用算法位置；有 `position` 的节点用 `position`（若有重叠仍按手动位置）。
  - `layoutMap` 返回给 Canvas 与 minimap 使用；不要改变 map 本身。
- `edgePath(from, to, style)`：返回 SVG path `d`（curve/elbow/straight/tapered 或 Bezier），供 Canvas 与导出复用；接受矩形 `{x,y,w,h}` 或中心点。建议导出 `connectionPath(sourceRect,targetRect,connection,side)`。
- `outlineText(map)`, `markdownOf(map)`, `parseMarkdownOutline(text)`（返回 `{title?, tree}` 或 TreeNodeInput[]；支持 `#` 标题、`-`/`*`/`+`、数字列表、Tab/2/4 空格缩进、纯文本缩进行）、`toOpml(map)`, `fromOpml(xml)`（DOMParser 可用时；Node 下简单正则实现），`copyBranchMarkdown(map,nodeId)`.
- `searchNodes(map, query, filters?)`：匹配 text/note/tag，返回 `{ids:[], hits:[{id, field, path}]}`；`filters` 支持 `{status, priority, tag, assignee, taskOnly}`。
- `stats(map)`：`{nodes, edges, words, done, doing, todo, blocked, progressAvg, maxDepth}`。
- `activityText(item)`、`fmtTime(ts)`、`uid(prefix)`。
- `nodeSize(node, settings)` / `estimateNodeSize` 估算、`wrapText(text, maxChars)` 辅助。
- 必须附 `web/mm/core.test.mjs`（Node 内置 `node:test` + `assert`）验证：ops 与布局、导入导出、搜索、防环、undo 无关纯函数、6 种布局不重叠、Markdown 往返。

### 5.2 `web/mm/canvas.js` — 画布控制器

`MM.Canvas` 工厂：`MM.Canvas.create(hostEl, host)`，返回实例：
```js
{
  el, worldEl, svgEl, setData(map, view), render(patchOnly?), fit(), focusNode(id),
  zoomBy(factor, center?), setZoom(z), getViewport(), setViewport(v), centerOn(x,y),
  exportSvg(), getNodeEl(id), destroy(), setPresentation(bool), getSelectionRect()
}
```
`host` 由 app.js 提供（必须实现）：
- `getMap()` 当前 `MindMap`
- `getSelection()` `{ nodes: string[], edges: string[], primary: string|null }`
- `getView()` `{x,y,zoom}`（app 按 map id 保存）
- `setView(view)` 持久化当前视口（不自动触发重建）
- `setSelection(sel)`
- `applyOps(ops, opts?)` → Promise（乐观更新 + 落盘；opts `{label, history:boolean, retry:boolean}`）
- `refresh()` 拉取最新 map
- `getTasks()` 当前团队任务数组（`{id, subject, status, ownerName}`）
- `getMembers()` 成员数组
- `t(key, vars?)` 或 `lang` 用于双语（可简化为 `isZh`）
- `openContextMenu(kind, payload, clientX, clientY)`（app 提供菜单 UI，或 Canvas 调 `host.onContextMenu`）
- `editNodeRequest(nodeId)` optional（Canvas 可自己内联编辑）
- `onSearchJump`? 不需要

Canvas 必须实现：
- DOM 结构：
```
.mm-canvas
  .mm-canvas-bg (点阵/网格背景可随 pan 更新)
  .mm-world (transform: translate(x,y) scale(zoom))
    svg.mm-edge-layer (树边 + 关系边 + 箭头 marker + 连线预览)
    .mm-node-layer (每个节点 .mm-node[data-node-id]，含色条/图标/文本/状态/进度条/标签/任务徽标/折叠按钮/连接锚点)
  svg.mm-ghost (拖拽预览可选)
  .mm-marquee
  .mm-minimap (canvas 或 div 缩略图，按 settings.showMinimap)
  .mm-zoom-ctl (- % + fit 100% 聚焦)
  .mm-breadcrumb (选中节点路径)
  .mm-canvas-hint（空状态/加载）
```
- 视口：滚轮以鼠标为中心缩放（0.2..3.0），`ctrlKey` 也缩放；空白拖拽平移（左键/中键），空格+拖拽平移；触摸双指缩放可选。
- 选择：节点单击选中；Ctrl/Cmd/Shift 点击切换多选；Shift+点击可范围选择；空白按下拖动超过 4px 画框选；点边选中；点空白清空。
- 节点拖动：拖动已选节点组（多选一起移动）；按住 Alt 或 `settings.autoLayout === false` 时自由移动（px→世界坐标，吸附 `settings.snap` 8px），松手一次批量 `set_position` + 若 autoLayout 仍 true 则同时 `update_map settings.autoLayout=false`；拖动到另一节点上方（不按 Alt）显示落点高亮，松手 `move_node` 重新挂载（成为其子节点）；拖动到兄弟间隙显示插入线并 `move_node` 重排。若太复杂，至少实现：拖拽到节点=重挂载，拖拽空白/Alt=自由位置；两者都要有视觉反馈，且不能成环（调用 `core.canMoveTo`，不可则仅移动位置）。
- 拖拽连线：节点悬停/选中时显示右侧连接锚点 `.mm-port`；从锚点拖到另一节点形成预览线，松手创建关系边（`add_edge`）；也可从空白按 `L` 或工具栏「连线」进入连接模式，点 source 再点 target。关系边可点击选中；Shift+双击边或右键可编辑标签（简单 prompt 或 app 菜单）。
- 内联编辑：双击节点或 F2/Enter → 节点内出现 textarea（自动高度，Enter 提交并新建同级？规则：Enter 提交；Shift+Enter 换行；Esc 取消；Ctrl/Cmd+Enter 提交并新增同级；Tab 提交并添加子节点），提交 `update_node`。编辑时阻止画布快捷键。
- 折叠：节点有子节点时显示折叠按钮/子节点计数徽标，点击 `update_node collapsed`。
- 快捷键（在画布聚焦或页面内非输入状态）：Tab 加子节点，Enter 加同级，Delete/Backspace 删除选中，F2 编辑，Space 临时平移，方向键在相邻节点间移动选择（上/下/左/右按布局坐标寻找最近节点），Ctrl/Cmd+Z 撤销、Shift+Ctrl/Cmd+Z 重做（调 host.undo/redo），Ctrl/Cmd+C/V/D 复制/粘贴/副本（host 提供 clipboard 接口；或 Canvas 调 `host.copySelection()/pasteClipboard()/duplicateSelection()`），Ctrl/Cmd+A 全选，Escape 取消选择/退出连接，`+/-` 缩放，`0` 适应画布，`1` 100%，Ctrl/Cmd+F 聚焦搜索（host.focusSearch()），`?` 快捷键帮助（host.toggleShortcuts）。
- 节点渲染：根据 shape/color/textColor/status/priority/progress/collapsed/icon/tags/taskId/assignee/note/link/search 命中/选中状态加 class 与 data 属性；任务徽标文本由 taskId 匹配 host.getTasks() 状态（待认领/进行中/已完成）；折叠时隐藏后代节点与相连树边；显示 note 图标、link 图标、标签 chips（最多 3 个 + 计数）、进度条、优先级标记、AI 编辑闪烁动画（新变更节点 `.mm-node--flash`）。
- 连线渲染：树边从父节点右/下/左/上侧到子节点对应侧（依据 layout）；关系边使用 source/target 矩形中心到边缘；选中边高亮；边标签居中带底色；箭头 marker；`edge` 的 hit 区域 14px 不可见 stroke。
- 导出 SVG：`exportSvg()` 返回独立 `<svg>` 字符串（含节点矩形/文本换行/连线/背景/主题），用于 PNG 与下载；不依赖当前视口（包含全部节点边界）。
- 性能：节点拖动/平移期间直接改 DOM（参考 MeowCode `onNodePointerDown/onPointerMove/onPointerUp` 与 ghost 预览层）；松手提交；渲染数百节点不卡顿。避免 dangerouslySetInnerHTML（这是原生 JS）。
- 最小可用降级：`MM.Canvas.create` 必须能独立在空 div 上工作，不依赖 index.html 内部 helper；错误通过 host.toast 显示。
- 必须暴露 `MM.Canvas.NODE_W_DEFAULT = 220`、`MM.Canvas.MIN_ZOOM=0.2`、`MAX_ZOOM=3`。

### 5.3 `web/mm/inspector.js` — 右侧属性面板 + 大纲

`MM.Inspector.create(container, host)` → `{ render(), destroy(), focusField(name) }`。
- 当选中 1 个节点：分区（可折叠）：
  1. 内容：文本 textarea、备注 textarea（Markdown）、图标选择（内置 ICONS 网格 + 自定义输入）、超链接输入、备注 markdown 简单预览。
  2. 样式：形状选择、颜色 swatches（12+ + 自定义 color input）、文字色、字体大小/节点宽度?（nodeWidth 在 map 级）、状态按钮、优先级按钮、进度 slider + 数值。
  3. 组织：负责人（团队成员下拉，含「无」）、关联任务（团队任务下拉，含「无」；旁边按钮「从节点创建任务」调 host.createTaskFromNode(nodeId)）、标签 chips 增删。
  4. 节点操作：添加子节点、添加同级、上移/下移、升级/降级、复制/删除、聚焦、收起/展开。
- 多选：显示批量操作：批量状态/优先级/颜色/标签添加/折叠/删除/复制、已选数量。
- 选中 1 条边：标签、类型、线型、颜色、箭头开关、删除。
- 未选中：导图属性：标题（失焦提交 update_map）、描述、布局 6 选 1（立即应用）、连接线型、背景网格、自动布局 switch、吸附、显示缩略图/大纲/备注、紧凑模式、节点宽度 slider（180..320）、主题预设卡片（paper/ocean/forest/sunset/mono/night）+ accent 自定义、字体、缩放、阴影/圆角 switch、统计信息（节点/边/字数/平均进度/最大层级）、导入导出按钮（调 host）。
- 所有修改调用 `host.applyOps([...], {label:'...', history:true})`；输入框防抖/失焦提交，不在每次按键写盘（文本用 400ms 防抖或 blur）。
- 大纲面板：`MM.Inspector.renderOutline(container, host)` 或 Inspector 内部 `.mm-outline`：树形缩进列表（只显示未折叠层级可选「显示全部」），点击节点选中并聚焦；双击重命名（inline input → update_node）；可见状态/任务徽标；拖拽重排可选；空态提示。
- 动态读取 `host.getMap()/getSelection()`，不自己保存 map 状态；`host.on('change', ...)` 可订阅 app 事件（app 负责重渲染 Inspector）。为简化：app 每次状态变化调用 `inspector.render()`；Inspector 自己管理折叠分区本地状态。

### 5.4 `web/mm/ai.js` — AI 副驾

`MM.AI.create(container, host)` → `{ render(), setBusy(bool), onSse(ev), destroy() }`。
- 面板内容：标题「AI 编辑」、说明、当前上下文（当前导图 + 选中节点文本，可开关「携带选中节点」）、指令 textarea、发送按钮（Ctrl/Cmd+Enter）、快捷动作 chips（`生成完整导图`, `扩展选中节点`, `整理归类`, `精简压缩`, `补充细节`, `翻译成英文`, `生成待办清单`, `复盘总结`, `自动配色`, `检查遗漏`；点击后填入/直接发送不同 instruction）、最近活动列表（来自 `map.activity`，显示 by user/ai、时间、label、可点击定位 nodeId）、AI 运行状态（发送后显示「思维导图编辑师正在编辑…」，收到对应 `subagent.end` label 或首个 `team.mindmap` 后更新/清除）。
- 发送：`host.aiEdit({instruction, action, nodeId})` → app 调 `POST /api/mindmaps/{id}/ai`，成功后清空输入并 setBusy(true)；错误显示在面板。
- 也提供「复制指令到对话」按钮（把带上下文的指令复制到剪贴板），以及「在对话中继续」提示。
- 快捷动作的 instruction 文案需具体、包含输出结构要求（例如生成完整导图时要求 4-7 个一级分支、每支 2-4 子节点）。
- 可折叠/移动端为底部抽屉；与 Inspector 并列（app 决定布局：右侧 inspector + AI 抽屉或 tab）。AI 面板宽度约 300px，可收起。

### 5.5 `web/mm/app.js` — 主控制器与团队页集成

`MM.app` 对外：
```js
{
  mount(rootEl, ctx) -> Promise,   // rootEl 是团队页中的思维导图 pane 容器；ctx 提供 api/esc/toast/confirmBox/lang/ic/sessionId，可选用
  unmount(),
  onSse(ev),                       // 处理 team.mindmap / subagent.end
  isMounted(),
  openMap(mapId),
  getMap(),
  refreshTeam(),
  showShortcuts()
}
```
`ctx`（由 index.html 传入）：
```js
{
  api(path, opts),               // 已带 token 的 Parable api()
  esc(str), toast(msg), confirmBox(msg),
  ic(name), lang: 'zh'|'en',
  sessionId: conv?.id || '',
  rootSession?: '',
  onOpenChat?: fn
}
```
状态与行为：
- 挂载后调 `GET /api/mindmaps?session=` 取 state + active map，同时并行 `GET /api/team?session=` 取 tasks/members（失败不阻塞）。无地图时自动创建一个默认导图（标题「团队脑图」/「Team Map」，template 依据是否有任务：有任务 `team`，否则 `blank`）并选中；加载中显示骨架/占位。
- 布局：`.mm-shell`（左侧 `.mm-rail` 导图列表 + 主区 `.mm-main`（`.mm-toolbar`, `.mm-stage`（Canvas + Outline 悬浮/侧栏）, `.mm-statusbar`） + 右侧 `.mm-side`（`.mm-tabs` 节点/大纲/AI 切换或并排 Inspector + AI））。窄屏：rail 可收起为顶部下拉，side 变底部抽屉/隐藏切换按钮。
- 导图列表：每项标题、节点数、revision 小字、当前高亮；点击切换（GET map，或使用 state 缓存）；+ 新建（弹窗选模板/标题）；... 菜单：重命名、复制、删除、从团队任务生成、导出；搜索框过滤（>8 张时显示）。
- 工具栏：
  - 左侧：导图标题（可点击重命名）+ 保存状态（已保存/保存中/AI 编辑中/revision）。
  - 中：添加子节点、添加同级、删除、撤销/重做、连线、折叠/展开、自动布局下拉、适应画布。
  - 右：搜索（输入过滤高亮 + 结果计数/上下跳转）、筛选（状态/标签/负责人/仅任务）、演示模式、导入、导出菜单、AI 副驾开关、大纲开关、全屏。
  - 按钮都带 `title` 提示与快捷键（可加 `data-tip`）。
- 操作（host 能力给 Canvas/Inspector/AI）：
  - `applyOps(ops, opts)`：乐观更新（`MM.core.applyLocalOps` 生成临时 map，立即 render）→ `POST /mindmaps/{id}/ops`（带 `expected_revision`）；成功用返回 map 覆盖并更新 maps 摘要、push 到历史/活动；若错误 `stale revision`：`GET /mindmaps/{id}` 刷新后，对非破坏性、可重放的 op（update_node 文本/样式、set_position、update_map、add_node）自动用新 revision 重试一次；否则 toast「导图已被其他人/AI 修改，已刷新到最新版本」；失败回滚到刷新后状态。维护 `saving` 状态、`error` 提示；保存期间同一导图的操作排队串行（promise chain）避免 revision 竞争。
  - `undo()/redo()`：调后端 `/undo` `/redo`，带当前 revision；更新 map；toast。快捷键由 Canvas/全局绑定。
  - `copySelection()/cutSelection()/pasteClipboard()/duplicateSelection()`：维护内部剪贴板（子树 JSON）；粘贴时把树用 `set_tree`? 不，用 `add_node` 批量递归生成（保留文本/属性），一次 batch。复制分支 Markdown 到剪贴板。
  - `createTaskFromNode(nodeId)`：调 `POST /api/team/tasks`（session_id, subject=node.text, description=node.note, write_scopes=node.tags 中形如路径? 可空）；成功后 `update_node task_id`；刷新 tasks；toast。若团队未开启，给出清晰 toast「请先开启团队模式」或自动开启？自动尝试 POST `/team/mode` enabled true 然后创建。
  - `aiEdit({instruction, action, nodeId})`：`POST /mindmaps/{id}/ai`；成功后 toast 并启动 AI busy 指示（`MM.AI.setBusy(true)`）；监听 SSE。若 `subagent.end` 且 label 匹配「思维导图编辑师」→ setBusy(false) + 刷新 map。
  - `onSse(ev)`：`team.mindmap`：若当前 mapId 匹配且非本人操作/或 revision 更新则 `GET /mindmaps/{id}` 拉最新并 render（若不是正在内联编辑/拖拽，直接替换；若正在编辑则延迟到提交/防抖后），更新 map 列表摘要、闪烁变更节点（`ev.nodeId` 或 diff 新节点）、AI busy=false；若 `deleted` 刷新列表。`subagent.end` label 匹配时 setBusy(false) 并刷新。其他人编辑的导图仅在切入时拉取。
  - 搜索：`MM.core.searchNodes` 高亮 + Canvas 方法 `highlight(ids)`（可通过 re-render 加类）；上/下一个结果聚焦。
  - 筛选：隐藏不匹配节点？至少高亮匹配并显示计数；筛选不匹配节点降低透明度（`.mm-dim`）。
  - 演示模式：给 `.mm-shell` 加 `.mm-present`，隐藏 rail/toolbar/side/status，Canvas 全屏，方向键切换 selected 邻居并聚焦，Esc 退出；点击节点也可。
  - 导入：文件选择或粘贴文本 → 格式识别（JSON/Markdown/OPML）→ 预览 → 替换当前导图（`set_tree` + `update_map`）或新建导图；错误 toast。
  - 导出：JSON（download .json，内容为完整 map 或文档）、Markdown、OPML、SVG、PNG（Canvas.exportSvg → Image → canvas 2x → toBlob 下载）；复制 Markdown。
  - 快捷键帮助弹窗（? 或按钮）：分组列出快捷键。
  - 拖拽图片/文本文件到画布导入（可选加分）。
- 渲染协调：`renderAll()` 调 Canvas.setData、Inspector.render、AI.render、工具栏状态；避免整个页面重建；事件委托。`ctx.esc` 不可靠时内部使用 `escHtml`。所有用户/AI 文本必须转义，防 XSS；链接只允许 http/https/mailto。
- 状态同步：`maps` 摘要数组、`activeId`、`map`、`selection`、`viewByMap`、`searchQuery`、`filters`、`aiOpen`、`presenting`、`sidebarTab`。切换导图先保存 view，重置 selection。
- 健壮性：无 session 时渲染空态「先打开一个会话…」；接口失败显示重试按钮；卸载清理事件监听/计时器；窗口 resize 重绘 minimap。

### 5.6 `web/mm/style.css`

- 所有选择器以 `.mm-` 为前缀（可少量 `.tm-` 用于团队页 tab）。使用 Parable 变量，暗色自动适配；`--mm-node-w` 等自定义属性。
- 参考 MeowCode `HarnessEditor.css`：点阵画布、节点卡片、选中光晕、edge 样式、inspector 分区、玻璃背景。整体精致、现代，不要土味；工具栏紧凑；移动端响应式。
- 风格与 Parable 现有团队页一致（圆角 10-12px、细边框 `var(--line)`、强调色 `var(--accent)`）；避免大面积高饱和色。
- 动效克制：选中/悬停/hover 120ms；AI 编辑节点闪动；面板滑入 180ms；遵守 `prefers-reduced-motion`。
- 无外部字体/图片 URL；图标用内联 SVG/emoji。

## 6. 测试与验收

- Rust：`cargo test -p harness mindmap` 与 `cargo test -p harness`（关键：新单测全绿，不破坏现有）。
- JS：`node --test web/mm/core.test.mjs` 全绿；`node --check web/mm/*.js` 语法通过。
- E2E：新增 `tests/mindmap-e2e.mjs`（参考 team-e2e），覆盖：创建导图/模板、ops（增删改移动、边、set_tree）、CAS stale、undo/redo、from-team、SSE 事件、AI 工具调用（可用 mock LLM 返回 tool_use 触发 `mindmap_apply`）——至少 HTTP API 层完整；若 mock LLM 复杂，则用直接 HTTP + 工具层单测覆盖。
- UI 验证：启动独立端口 + 独立 `PARABLE_HOME` 的实例，浏览器打开团队页检查：默认思维导图、加节点、拖拽、连线、属性面板、撤销重做、AI 面板、导入导出、刷新持久化；截图反馈（不干扰正在运行的已安装 Parable）。
- 代码审查：独立审查子智能体对照契约与 MeowCode 参考检查 bug/安全/性能/边界，修复后再审一遍。

## 7. 工作区与提交约定（并行子智能体）

- 每个子智能体在独立 worktree 工作（由 Organizer 预先创建并写入任务），只修改自己负责的文件；不要改共享文件（除自己负责的）。
- 完成后 `git add` 自己负责的文件并提交（commit message 说明模块），在最终回复里给出：分支/worktree 路径、commit hash、修改文件清单、测试命令与结果、未完成/风险。
- 不得向用户提问或等待确认；遇到契约歧义按本文件与 MeowCode 参考自行做合理决定，并在回复里注明。
- 不得关闭/覆盖当前正在运行的已安装 Parable 进程，不写用户真实数据目录（测试用临时 `PARABLE_HOME`）。