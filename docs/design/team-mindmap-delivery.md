# Parable「智能体团队 → 思维导图」交付说明文档

> 面向维护者与用户。本文所有功能、接口、数量与测试结果均对照本地源码核对；契约见 `docs/design/team-mindmap.md`，MeowCode 参考对照见 `docs/design/meowcode-mindmap-reference.md`。
> 核对范围：`crates/harness/src/mindmap.rs`、`crates/harness/src/server/routes/mindmap.rs`、`crates/harness/src/tools/mod.rs`、`crates/harness/src/agent.rs`、`web/mm/*.js`、`web/index.html`、`tests/mindmap-e2e.mjs`、`tests/mindmap-ui.mjs`、`tests/screenshots/`、`crates/app/tauri.conf.json`、`docs/Tauri-Desktop.md`。
> 标注「未验证」的条目表示本次未在源码或运行结果中找到直接证据。

## 1. 功能总览

> **0.5.58 全局团队大纲**：团队页顶部仍为 **团队大纲（默认）** 与 **智能体库** 两个 tab，但「团队大纲」已改为**不依赖任何会话的全局数据**（`GET/PUT /api/team-outline`，落盘 `<PARABLE_HOME>/team-outline.json`）。页面可包含多支顶级队伍，每支队伍可继续分叉出任意层级子队伍；队伍中的节点直接引用智能体库定义（`scope + agentId`，每个节点有独立 `id`），同一智能体可跨队伍、跨节点重复使用，界面显示「复用 ×N」与选择器「已使用 N 次」。支持新建/重命名/删除队伍、添加子队伍、从智能体库搜索添加/移出智能体、折叠展开；自动保存带乐观锁（409 冲突自动载入最新）。页面不再挂载 `MM.app` 画布/旧会话导图；旧 `/api/mindmaps`、`/mm/*` 与 AI 工具保留供其它入口使用。
>
> **0.5.57 简化说明**：按用户要求，团队页已精简为 **团队大纲（默认）** 与 **智能体库** 两个 tab；不再在团队页暴露图形画布、任务板和右侧三面板。团队大纲以全宽树形列表呈现导图，支持切换/新建/重命名导图、添加子节点/同级节点、双击或新建后内联重命名、删除、撤销/重做，底层仍用同一套导图数据与 AI 工具。下文第 2–5 节保留完整画布模式（`web/mm/canvas.js` 等仍随 `/mm/*` 提供，`MM.app.mount(..., { outlineOnly: true })` 时只挂载大纲）的实现记录供维护参考。

原「思维导图」完整工作区（现已不挂在团队页）。完整模式下团队页顶部曾有 **思维导图（默认）**、任务板、智能体库三个 tab。

- **多导图管理**：左侧导图 rail 列表，支持新建（选模板）、切换、重命名、复制、删除、从团队任务生成、导出；无导图时挂载后自动创建一张默认导图（有团队任务用 `team` 模板，否则 `blank`）。
- **画布**：无限世界坐标，点阵/网格/纯色背景，滚轮以光标为中心缩放，空白拖拽/中键/空格+拖拽平移，小地图单击定位，缩放控件（− / 百分比 / + / 适应画布 / 100% / 聚焦选中）。
- **右侧三面板**（tab 切换）：**节点属性**、**大纲**、**AI 编辑**。
  - 节点属性：文本、备注（Markdown，可编辑/预览）、图标、超链接、形状、颜色/文字色、状态、优先级、进度、负责人、关联任务、标签、节点操作；多选时批量改状态/优先级/颜色/标签；选中关系边时编辑标签/类型/线型/颜色/箭头；未选中时显示导图属性（标题、描述、布局、连接线型、背景网格、自动布局、吸附、缩略图/大纲/备注开关、紧凑模式、节点宽度、主题预设、字体、缩放、阴影/圆角、统计信息）。
- **AI 副驾**：指令输入、「携带选中节点」上下文开关、10 个快捷动作 chips、最近活动列表、AI 运行状态；可一键复制指令到对话。
- **演示模式**：全屏画布，隐藏 rail/toolbar/side/statusbar/小地图/缩放控件与页面头部，方向键在节点间移动并聚焦，Esc 退出。
- **导入导出**：
  - 导出：JSON、Markdown、OPML、SVG、PNG（2×）、复制 Markdown 到剪贴板。
  - 导入：JSON / Markdown 大纲 / OPML（文件选择或粘贴文本，按内容识别）。
- **模板（6 套）**：空白 `blank`、团队协作 `team`、项目 `project`、学习 `study`、会议 `meeting`、头脑风暴 `brainstorm`。
- **布局（6 种）**：向右 `right`、向左 `left`、双侧 `both`、组织结构 `org`、放射 `radial`、鱼骨 `fishbone`。
- **主题预设（6 套）**：paper、ocean、forest、sunset、mono、night；另有 14 色调色板、50 个内置 emoji 图标、6 种形状（rounded/pill/rect/underline/cloud/card）、5 种状态（none/todo/doing/done/blocked）、5 种优先级（none/low/medium/high/urgent）。
- **关系边**：树边由父子关系派生；额外关系线（relation/dependency/flow，solid/dashed/dotted，颜色、起止箭头）可由端口拖拽或端口单击点选创建；任务徽标按 `taskId` 匹配团队任务状态显示。
- **协作同步**：所有改动经 SSE `team.mindmap` 事件实时推送到其他标签页/会话；CAS 版本冲突可刷新重试；服务端撤销/重做栈随会话持久化。

## 2. 界面布局与模块划分

前端为经典脚本，IIFE 挂载到 `window.MM`，加载顺序 `core → canvas → inspector → ai → app`（在 `web/index.html` L3892–3896 引入）：

| 文件 | 角色 |
|---|---|
| `web/mm/core.js` | 纯函数：模型归一化、查询、本地 ops、6 种布局算法、导入导出、搜索、统计 |
| `web/mm/canvas.js` | 画布控制器：视口、节点/边渲染、选择、拖拽、连线、内联编辑、小地图、SVG 导出 |
| `web/mm/inspector.js` | 右侧属性面板 + 大纲面板 |
| `web/mm/ai.js` | AI 副驾面板：指令、快捷动作、活动列表、busy 状态、SSE 处理 |
| `web/mm/app.js` | 主控制器：数据拉取、乐观更新、工具栏/rail/菜单/演示模式/导入导出、host 能力 |

DOM 骨架：`.mm-shell` → `.mm-rail`（导图列表）+ `.mm-main`（`.mm-toolbar`、`.mm-stage` 画布、`.mm-statusbar`）+ `.mm-side`（`.mm-tabs`：props/outline/ai）。

## 3. 操作与快捷键

### 3.1 鼠标操作（按 `web/mm/canvas.js` 实际绑定）

| 操作 | 行为 |
|---|---|
| 单击节点 | 选中该节点（单选）；Ctrl/Cmd/Shift 单击切换多选 |
| 单击关系边 | 选中边（hit 区为不可见粗 stroke） |
| 单击空白 | 清空选择 |
| 空白按下拖拽 | 框选（marquee）；空格按住 / 鼠标中键（button=1）时为平移 |
| 滚轮 | 以光标为中心缩放（0.2–3.0） |
| 拖拽节点 | 拖动选中节点组；拖到另一节点上松手按落点重挂载（防环）；拖到兄弟间隙重排；Alt 拖动或手动位置模式下自由移动 |
| 节点右侧端口 `.mm-port` | 拖拽到目标节点创建关系边；端口单击进入点选连线模式，再点目标节点成边 |
| 双击节点 | 进入内联编辑；双击关系边打开边右键菜单 |
| 右键节点/边 | 打开上下文菜单（节点/边两类） |
| 小地图单击 | 定位视口到对应位置 |

### 3.2 键盘快捷键（`canvas.js` `onKeyDown`；输入框/编辑态下不触发）

| 按键 | 作用 |
|---|---|
| `Tab` | 为选中节点添加子节点（无选中时挂到根） |
| `Enter` | 在选中节点后添加同级节点 |
| `F2` / 双击 | 编辑选中节点 |
| `Delete` / `Backspace` | 删除选中（节点/边） |
| `Esc` | 取消连线模式 / 清空选择 / 退出演示模式 |
| `+` / `=` | 放大 1.2× |
| `-` / `_` | 缩小 1/1.2 |
| `0` | 适应画布（fit） |
| `1` | 缩放到 100% |
| `?` | 打开快捷键帮助弹窗 |
| 方向键 ↑←↓→ | 在相邻节点间移动选择（按布局方向与距离选最近节点） |
| `Ctrl/Cmd+Z` | 撤销 |
| `Shift+Ctrl/Cmd+Z` / `Ctrl/Cmd+Y` | 重做 |
| `Ctrl/Cmd+C` / `V` / `D` | 复制 / 粘贴 / 创建副本 |
| `Ctrl/Cmd+A` | 全选可见节点 |
| `Ctrl/Cmd+F` | 聚焦搜索框 |
| 空格（按住） | 临时平移画布（keyup 释放） |

内联编辑框内：`Enter` 提交；`Ctrl/Cmd+Enter` 提交并新增同级；`Tab` 提交并添加子节点；`Esc` 取消；失焦自动提交。

> 帮助弹窗（`app.js` `openShortcutsModal`）另列了 `Ctrl/Cmd+X` 剪切与 `L` 连线模式；当前画布快捷键表未绑定 `X` 与 `L`（见第 8 节已知限制）。

演示模式下（`app.js` 全局 keydown）：`→`/`↓` 下一个节点，`←`/`↑` 上一个节点，`Esc` 退出。

## 4. 数据与接口

### 4.1 持久化与字段约定

- 导图状态挂在根会话 `Session.mindmaps`（`#[serde(default)]`，老会话缺省为 `None`）；子会话经 `root_of` 定位根会话。
- **文档 JSON 字段使用 camelCase**；**ops 层字段使用 snake_case**（`#[serde(tag = "op", rename_all = "snake_case")]`）。
- 时间戳毫秒 `u64`；`revision` 为 CAS 前置版本号；`expected_revision` 必须等于当前版本，冲突错误文案以 `stale revision:` 开头。
- 一次批量 ops 原子提交：clone 上执行，全部成功才落盘；**整个 batch 成功后 `revision` 只 +1**（不是每条 op +1）。

### 4.2 容量与校验上限（`crates/harness/src/mindmap.rs`）

| 常量 | 值 | 说明 |
|---|---|---|
| `MAX_MAPS` | 24 | 导图数量上限 |
| `MAX_NODES` | 512 | 每图节点上限 |
| `MAX_EDGES` | 512 | 每图关系边上限 |
| `MAX_HISTORY` | 24 | 撤销/重做快照栈上限 |
| `MAX_ACTIVITY` | 80 | 活动日志保留条数 |
| `MAX_BATCH_OPS` | 200 | 单批 ops 上限 |
| 标题 | 120 字符 | 导图标题 trim 后非空 |
| 节点文本 | 4000 字符 | trim 后非空 |
| 备注 | 20000 字符 | |
| 标签 | 32 字符 × 最多 16 个 | |
| 超链接 | 2000 字符 | |
| 描述 | 2000 字符 | |
| 节点宽度 | 180–320 | 主题缩放 0.75–1.5 |

其他校验：每图恰好一个根；非根 `parentId` 必须存在且不能成环；`order` 同级归一化；边端点存在且不同、同对不重复；删除根节点报错；`cascade=false` 时直接子节点提升到被删节点父级。

### 4.3 REST endpoints（挂载于 `/api`；鉴权由路由层 `auth_guard` 统一完成）

| 方法 | 路径 | 请求体 / 查询 | 响应 | 错误码 |
|---|---|---|---|---|
| GET | `/mindmaps?session=` | query: `session` | `{ sessionId, root, activeMapId, maps, map }`；无状态返回空列表 + `map: null`（不落盘） | 400 缺 `session` |
| POST | `/mindmaps` | `{ session_id, title?, template? }` | `{ map, maps, activeMapId }`；发布 `team.mindmap` action=`create` | 400/409/500 见下方映射 |
| GET | `/mindmaps/{id}?session=` | query: `session` | `{ map, maps }` | 404 导图不存在 |
| PATCH | `/mindmaps/{id}` | `{ session_id, expected_revision, title?, description? }`（走 `update_map` op） | `{ map, maps }` | 400/404/409 |
| DELETE | `/mindmaps/{id}?session=&expected_revision=` | query: `session`, `expected_revision?` | `{ ok, activeMapId, maps }`；发布 `deleted:true` | 400/404/409 |
| POST | `/mindmaps/{id}/ops` | `{ session_id, expected_revision, label?, ops[] }` | `{ map, maps, created, applied }` | 400/404/409 |
| POST | `/mindmaps/{id}/undo` | `{ session_id, expected_revision? }` | `{ map, maps }`；空栈报错 | 400/404/409 |
| POST | `/mindmaps/{id}/redo` | `{ session_id, expected_revision? }` | `{ map, maps }`；空栈报错 | 400/404/409 |
| POST | `/mindmaps/{id}/duplicate` | `{ session_id, title? }` | `{ map, maps, activeMapId }`；节点 id 重新分配 | 400/404/409 |
| POST | `/mindmaps/from-team` | `{ session_id, title? }` | `{ map, maps, activeMapId }`；按看板状态分「待认领/可开始/进行中/已完成」四支 | 400/500 |
| POST | `/mindmaps/{id}/ai` | `{ session_id, instruction, node_id?, action? }` | `{ ok, agentId, label:"思维导图编辑师", mapId }` | 400 指令空/超 8000 字；404 导图不存在；500 |

错误映射（`routes/mindmap.rs` `map_err`）：`NotFound` → 404；错误文本含 `stale revision` → 409（文案保留）；`Tool`/`Other` → 400；Provider/Permission/Config/Io/Http/Json → 500。

### 4.4 `MindMapOp` 全部 op（snake_case）

| op 名 | 关键字段 | 用途 |
|---|---|---|
| `add_node` | `id?`, `parent_id?`, `index?`, `text`, `note?`, `icon?`, `color?`, `status?`, `priority?`, `progress?`, `tags?`, `assignee?`, `task_id?`, `link?`, `shape?`, `collapsed?` | 新增节点；`parent_id` 缺省挂根；`index` 按兄弟 order 排序后插入（0=最前，缺省末尾），后续兄弟顺延；id 由服务端生成 |
| `update_node` | `node_id`, `text?`, `note?`, `icon?`, `color?`, `text_color?`, `shape?`, `status?`, `priority?`, `progress?`, `collapsed?`, `tags?`, `assignee?`, `task_id?`, `link?`, `clear_fields?` | 只应用出现的字段；`clear_fields` 把可空字段置空 |
| `delete_node` | `node_id`, `cascade?` | 删除节点；默认级联删除后代与关联边 |
| `move_node` | `node_id`, `new_parent_id`, `index?` | 重挂载或同级重排；防环 |
| `set_position` | `node_id`, `x`, `y` | 写入手动自由位置 |
| `clear_positions` | — | 清空全部节点手动位置 |
| `add_edge` | `id?`, `source`, `target`, `label?`, `kind?`, `style?`, `color?`, `arrow_start?`, `arrow_end?` | 创建关系边 |
| `update_edge` | `edge_id`, `label?`, `kind?`, `style?`, `color?`, `arrow_start?`, `arrow_end?`, `clear_fields?` | 编辑关系边 |
| `delete_edge` | `edge_id` | 删除关系边 |
| `update_map` | `title?`, `description?`, `layout?`, `theme?`（局部补丁）, `settings?`（局部补丁） | 更新导图级属性 |
| `set_tree` | `keep_root?`, `tree`（递归 `TreeNodeInput`） | 整树重建；复用根 id（默认），清空旧边与旧位置 |

### 4.5 SSE `team.mindmap` 事件

- payload：`{ mapId, revision, action, by, byName, label, nodeId?, deleted? }`。
- `action` 取值：`create`、`ops`、`undo`、`redo`、`delete`、`duplicate`、`from_team`。
- `by`：`user` | `ai`；删除事件带 `deleted: true`（删除前 mapId）。
- 前端 `MM.app.onSse(ev)` 接收：当前导图匹配且 revision 更新时拉取最新 map 重渲染；`nodeId` 节点闪动；`subagent.end` 且 label 匹配「思维导图编辑师」时清除 AI busy 状态。

## 5. AI 集成

### 5.1 `mindmap_*` 工具（10 个，`crates/harness/src/tools/mod.rs`）

| 工具名 | 用途 | 鉴权 |
|---|---|---|
| `mindmap_list` | 列出会话树内导图（id/标题/版本/节点边数/布局/是否当前选中） | 读（info gate） |
| `mindmap_get` | 读取导图；`format=tree`（默认）递归大纲，`format=full` 完整 JSON | 读（info gate） |
| `mindmap_create` | 新建导图；可选 `tree` 创建后 `set_tree` 重建 | 写 `Risk::Write` |
| `mindmap_apply` | 批量原子应用 ops（CAS：`expected_revision` 必填） | 写 `Risk::Write` |
| `mindmap_add_node` | 便捷新增节点；`expected_revision` 缺省自动取当前版本 | 写 `Risk::Write` |
| `mindmap_update_node` | 便捷更新节点属性；`clear_fields` 置空 | 写 `Risk::Write` |
| `mindmap_delete_node` | 便捷删除节点；`cascade` 默认 true | 写 `Risk::Write` |
| `mindmap_move_node` | 便捷重挂载/重排；防环 | 写 `Risk::Write` |
| `mindmap_set_tree` | 便捷整树重建 | 写 `Risk::Write` |
| `mindmap_link_nodes` | 在两节点间加关系边（树边由父子派生，不用此工具） | 写 `Risk::Write` |

工具层流程：解析 root → 持 `ctx.store.mindmap_lock(&root)` 临界区 → 读写 `get_mindmaps/set_mindmaps` → 写操作鉴权 → 成功后发布 `team.mindmap`（`by:"ai"`，`byName` 为调用方 agent 名，带 `nodeId`）。`mindmap_list/get` 已加入 `GATED_INFO_TOOLS`。

### 5.2 `mindmap_policy` 注入策略

- 位置：`crates/harness/src/agent.rs` `compose_system`；每轮先解析 `team_root`，统计 `maps.len()`，**仅当导图数 > 0 时**追加策略段（与团队模式是否启用无关）。
- 策略内容（英文）：先 `mindmap_get` 读现状，再用 `mindmap_*` 直接编辑，不要只给文字建议；结构化大改用 `mindmap_set_tree`/`mindmap_apply`，小改用便捷工具；保留未要求删除的内容；节点文本简洁；改动实时同步到 UI 可撤销；最后简短汇报。
- 只使用导图数量，不把标题/revision/节点内容写进 system prompt（保前缀缓存友好）。

### 5.3 AI 编辑子代理（`POST /api/mindmaps/{id}/ai`）

- 校验：`instruction` trim 非空、≤ 8000 字符；导图不存在 404。
- 通过 `state.subagents.spawn` 启动受限子代理：
  - `label: "思维导图编辑师"`，`seed_history:false`，`delivery: Caller`，`model` 留空。
  - 工具白名单（10 个）：`mindmap_list`、`mindmap_get`、`mindmap_create`、`mindmap_apply`、`mindmap_add_node`、`mindmap_update_node`、`mindmap_delete_node`、`mindmap_move_node`、`mindmap_set_tree`、`mindmap_link_nodes`。
  - system_prompt：只能使用 `mindmap_*` 工具编辑导图，不调用其他工具，不改动导图以外内容。
  - prompt 内含：会话根、导图 id、revision、选中节点、用户指令；操作要求（先 get 后改、必须实际调用工具、尽量批量、保留未要求删除的内容、完成后简短总结）。
- 前端 AI 副驾 10 个快捷动作（`web/mm/ai.js`，点击后填入/直接发送对应 instruction）：

| 动作 id | 中文名 | 说明要点 |
|---|---|---|
| `generate` | 生成完整导图 | 4–7 个一级分支，每支 2–4 子节点，保留现有结构 |
| `expand` | 扩展选中节点 | 围绕选中节点生成 3–6 个子节点（需要选中节点） |
| `organize` | 整理归类 | 按 MECE 归类去重、调整归属与顺序 |
| `simplify` | 精简压缩 | 合并重复、压缩长文本、删冗余空节点 |
| `enrich` | 补充细节 | 增加做法/验收标准/依赖条件等可落地子节点 |
| `translate` | 翻译成英文 | 保留结构与属性，note 可保留原中文 |
| `todos` | 生成待办清单 | 要点转 todo 动作节点，动词开头 |
| `review` | 复盘总结 | 新增「进展/风险/下一步」复盘分支 |
| `color` | 自动配色 | 按一级分支着色并协调 priority |
| `gaps` | 检查遗漏 | 列出未覆盖的目标/依赖/风险/负责人/验收标准 |

## 6. 测试与验证

### 6.1 可复现命令与最近结果

| 命令 | 结果 | 覆盖范围 |
|---|---|---|
| `cargo test -p harness` | **600 passed; 0 failed**（lib） + 4 bin tests | 全部 Rust 单测（含导图引擎/工具/路由、`/mm` 静态资源回归测试、CSP 头单测、全局团队大纲 4 个新用例） |
| `cargo test -p harness mindmap` | **42 passed** | 名称含 `mindmap` 的用例：`mindmap.rs` 40 个 + `tools/mod.rs` 2 个声明/schema 测试 |
| `node --test web/mm/core.test.mjs` | **35 passed** | 纯函数：ops、布局、防环、导入导出往返、搜索、统计 |
| `node tests/mindmap-e2e.mjs 8899 testtoken` | **105 passed / 0 failed / 0 skipped** | HTTP API 层：创建/模板、ops、CAS、原子性、undo/redo、复制/改名/删除、from-team、SSE 事件、AI 端点、`/mm/*` 真实静态资源 MIME/内容与未知路径 404 |
| `node tests/mindmap-ui.mjs 8977 uitoken` | **49 passed / 0 failed / 0 console errors** | 真实 Edge headless（CDP）DOM 交互：无会话打开团队大纲、多顶级队伍、子队伍分叉缩进、从智能体库搜索/添加节点、同一智能体跨队伍复用与「复用 ×2 / 已使用 1 次」提示、重命名、折叠展开、删除确认、整页刷新后持久化、智能体库 tab、无旧画布/无 JS 运行时错误 |
| 已安装 `0.5.56`（WebView2 CDP 验收） | **19 passed / 0 failed / 0 console errors** | 真机安装版：仓库根目录工作目录 & 无 `web/` 独立工作目录各跑一遍，均确认团队页默认思维导图挂载、`/mm/core.js` 与 `/mm/style.css` 返回真实模块 |
| 已安装 `0.5.57`（WebView2 CDP 验收） | **21 passed / 0 failed / 0 console errors** | 简化团队页真机安装版：两个 tab、默认「团队大纲」、全宽大纲行与操作条、无画布、`/mm/core.js` 与 `/mm/style.css` 返回真实模块 |
| 已安装 `0.5.58`（WebView2 CDP 验收） | **24 passed / 0 failed / 0 console errors** | 真机安装版只读验收：`GET /api/team-outline`、无会话直接打开团队页、标题「团队大纲」、两个 tab、默认大纲、无旧 MM/画布、空态/队伍数匹配服务端、保存状态、`.to-page` 样式生效、智能体库 tab 可切换、`/mm/*` 静态资源与索引代码校验 |

### 6.2 先决条件

- **后端二进制**：`target/debug/parable.exe`（harness bin `parable`）；e2e 脚本按 `$PARABLE_BIN` → `target-mm/release/parable.exe` → `target/debug/parable.exe` → `target/release/parable.exe` 顺序查找。
- **UI 脚本浏览器**：Edge `C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe`；CDP 端口 = 端口 + 1000。
- **隔离环境**：两个脚本都用临时 `PARABLE_HOME`（`os.tmpdir()` 下 `parable-mm-e2e-*` / `parable-mm-ui-*`），不写用户真实数据目录；使用独立端口（8899 / 8977），不干扰正在运行的已安装实例。
- e2e 脚本自起一个隔离 mock Anthropic LLM（端口 = 端口 + 1），并监听 `/api/events` 的 `team.mindmap` / `subagent.start` 事件。
- 前端语法检查：`node --check web/mm/*.js`（模块同时支持 `module.exports` 供 Node 测试）。

### 6.3 截图清单（`tests/screenshots/`，共 12 张）

| 文件 | 对应界面 |
|---|---|
| `mindmap-01-default.png` | 默认团队页：思维导图 tab、rail 自动创建的「团队脑图」、工具栏、画布、小地图、导图属性面板 |
| `mindmap-02-added-child.png` | 工具栏「添加子节点」后画布新增节点并落盘（revision ≥ 2） |
| `mindmap-03-edited.png` | 双击内联编辑、Enter 提交后的节点文本（已持久化） |
| `mindmap-04-props.png` | 右侧「节点属性」面板（文本/备注/形状/状态/优先级/进度/组织/标签） |
| `mindmap-05-outline.png` | 「大纲」面板树形列表（状态点、任务徽标、折叠计数） |
| `mindmap-06-ai.png` | 「AI 编辑」面板：上下文开关、指令框、10 个快捷动作 chips、最近活动 |
| `mindmap-07-templates.png` | 新建导图模板弹窗：空白/团队/项目/学习/会议/头脑风暴 6 套 |
| `mindmap-08-template-map.png` | 由模板生成的第二张导图，画布已切换到新图 |
| `mindmap-09-present.png` | 演示模式全屏画布；导图自身面板/控件隐藏，宿主页面右上角全局状态图标保留 |
| `team-outline.png` | 0.5.58 全局团队大纲：无会话下两支顶级队伍「红队」「蓝队」、红队下分叉「红队-前端」子队伍、同一智能体 Coder 跨队伍复用并显示「复用 ×2」 |
| `team-outline-child.png` | 子队伍「前端组」折叠后隐藏其智能体节点、保留父级层级与折叠箭头 |
| `team-outline-picker.png` | 从智能体库选择智能体的弹窗：搜索框过滤、显示作用域与「未使用/已使用 N 次」 |

### 6.4 独立代码审查与修复记录

两轮只读独立审查（后端/AI 工具层、前端/集成层）结论：**无 P0 阻断**。已修复项：

- **后端 P1**：`add_node` 忽略 `index` 且新节点 `order` 恒为 0 导致第 3 个起兄弟乱序——改为按兄弟 `order` 排序后真实插入 `nodes` 序列、后续兄弟顺延，并新增回归测试 `add_node_honors_index_and_keeps_sibling_order`；`move_node` 读取兄弟序列也改为先按 `order` 排序。
- **后端 P2**：`duplicate_map` 对损坏存档的下标直取改为返回 `HarnessError`；`set_tree` 增加最大嵌套深度 64；`node.link` 服务端限制 `http://`/`https://`/`mailto:`；`/mindmaps/{id}/ai` 启动失败走统一 `map_err` 分类；`mindmap_add_node` 补齐 `shape/collapsed`、`mindmap_link_nodes` 补齐 `color/arrow_start/arrow_end` schema 与 dispatch。
- **前端 P1**：操作队列失败后不再“中毒”（内部链始终 settle，后续编辑照常提交）；`undo/redo` 纳入同一串行队列并在 stale 后刷新重试；Canvas 补 `editNode/isEditing/resize` 别名（新增节点自动进入编辑、SSE 编辑保护、容器 resize 生效）；SSE 刷新在编辑中改为循环延后直到提交结束；修复 `cancelEdit` 重入导致 `removeChild` 抛 `NotFoundError`。
- **前端 P2**：`REPLAYABLE_OPS` 补 `add_node`；导入畸形 JSON 捕获提示；AI 复制到聊天改为纯文本（不 HTML 转义）；`freshEdgeId` 对边表查重；`normalizeMap` 校验 position 有限数并过滤非法链接协议；节点超链接可点击（经宿主 `openLink` → 系统浏览器/邮件）；`unmount` 关闭残留弹窗/菜单并复位队列与选择；`host.confirmBox` 对齐。

本轮复测结果：`cargo test -p harness` **600 passed**（lib）+ 4 bin tests、`cargo test -p harness mindmap` **42 passed**、`node --test web/mm/core.test.mjs` **35 passed**、`node tests/mindmap-e2e.mjs` **105 passed**、`node tests/mindmap-ui.mjs` **49 passed / 0 console errors**（0.5.58 全局团队大纲版本）。

### 6.7 0.5.58 全局团队大纲：多级队伍 + 可复用智能体节点

- **数据与接口**：新增 `crates/harness/src/team_outline.rs`（文档模型、校验/规范化、原子写盘）和 `crates/harness/src/server/routes/team_outline.rs`；`GET /api/team-outline` → `{outline}`，`PUT /api/team-outline` ← `{expected_revision?, teams}` → `{outline}`；不依赖会话，落盘 `state.home_dir/team-outline.json`（`AppState.home_dir` 由 `serve_in` 的 home 初始化，测试完全隔离），`AppState.team_outline_lock` 串行化读-改-写。重复 `expected_revision` 返回 409 与当前文档；校验要求所有队伍/智能体节点 `id` 全局唯一、人数/节点数/深度有上限（500/5000/32），名称 trim 截断到 80 字、scope 规范为 `user|project`。
- **数据模型**：`teams[{id,name,note?,collapsed?,teams:[递归子队伍],agents:[{id,agentId,scope}]}]`；智能体节点只存智能体库引用，每个节点有独立 `id`，同一智能体可跨队伍/跨节点重复出现，删除节点或队伍不删除智能体库定义。
- **前端**：团队页标题改为「团队大纲」，不再挂载 `MM.app`；空态/有数据都不要求先打开会话（`conv=null` 可完整使用）。顶部操作条显示队伍/智能体节点统计、`已保存 · rev N` 与「新建队伍」；队伍行支持「＋子队伍」「＋智能体」、内联重命名（Enter 提交 / Esc 取消 / blur 提交）、删除确认、折叠展开；智能体行显示头像/名称/model/scope 与「复用 ×N」，可从智能体库弹窗搜索添加（显示「已使用 N 次」）并移出节点；保存队列串行化，409 冲突自动载入最新并提示。样式位于 `web/mm/style.css` 第 14 节 `.to-*`。
- **UI 验收**：`tests/mindmap-ui.mjs` 在**不创建任何会话**的隔离服务 + Edge headless 中验证：空态、多顶部队伍、子队伍缩进、从智能体库添加、同一智能体跨队伍复用、搜索、重命名、折叠展开、删除确认、刷新后持久化、智能体库 tab 与零 console error，**49 passed**。
- **已知边界**：AI 工具/旧 `/api/mindmaps`、`/mm/*` 完整画布模块保留不变；智能体库定义若被删除，大纲中对应节点显示「智能体已不存在」占位（不会自动删除节点）。

### 6.6 0.5.57 团队页简化：保留团队大纲 + 智能体库（历史）

- 团队页顶部只保留两个 tab：**团队大纲（默认）** 与 **智能体库**；图形画布、任务板和右侧属性/AI 面板不再在团队页展示。
- `MM.app.mount(host, { outlineOnly: true })`：同一套数据加载、CAS 乐观队列、SSE 同步、撤销/重做，只挂载全宽树形大纲。
- 大纲顶部操作条：导图下拉切换、点击标题重命名导图、新建空白导图、添加子节点/同级节点、删除、撤销/重做、保存状态与 revision。
- 大纲行：折叠/展开、状态点、关联任务徽标、子节点计数、选中高亮；双击或新建后内联重命名（Enter 提交 / Esc 取消）。
- 修复 `Outline.commitRename` 在 Enter 提交后乐观重绘触发 blur 二次提交导致的 `NotFoundError`。

### 6.5 0.5.56 实机回归：旧安装版导图空白修复

- **现场根因**：已安装的旧版 `0.5.55` 二进制从含 `web/` 的工作目录启动时，`load_index()` 磁盘优先读到新版 `web/index.html`；旧二进制没有 `/mm/{file}` 路由，`/mm/core.js`、`/mm/style.css` 被 fallback 返回 `index.html`（`text/html`），脚本不执行、`window.MM` 为空，团队页报「思维导图模块加载失败」。
- **修复**：版本升至 `0.5.56` 并重新打包安装；新增 `server.rs` 回归测试 `mm_assets_are_real_modules_not_index_fallback`（`/mm/core.js` 200 + JS MIME + 非 HTML 且含 `MM.core`；`/mm/style.css` 200 + `text/css` + 非 HTML 且含 `.mm-shell`；未知 `/mm/*` 404 且非 HTML），`tests/mindmap-e2e.mjs` 第 12 节同步改为硬断言。
- **桌面壳 CSP**：页面由本机 axum 下发，不经过 Tauri 自动注入的 CSP；在响应头与 `web/index.html` 的 meta CSP 中同时放行 `ipc:` / `http://ipc.localhost`，桌面端启动不再出现 `browser_rect` / `glass_native` 被 CSP 拦截的 console error。
- **安装包验证**：`Parable_0.5.56_x64-setup.exe`（NSIS 简体中文引导）静默覆盖安装到 `%LOCALAPPDATA%\Parable`；安装后 exe 版本 `0.5.56`，与 `target/release/parable-app.exe` 仅差 Tauri 注入的 3 字节 bundle 类型标记（`NSIS`），其余字节一致；无 `web/` 目录时 `/mm/core.js` 返回内嵌模块（200，`text/javascript; charset=utf-8`，60,536 字节，含 `MM.core`）。

## 7. 构建与安装

### 7.1 本机 Windows 构建环境

- TLS 依赖（`btls-sys` / `wreq`）需要 CMake + Ninja：先设 `$env:CMAKE_GENERATOR='Ninja'`，并把 VS BuildTools 的 `CMake\bin` 与 `CMake\Ninja` 加入 `PATH`（具体路径按本机安装位置）。
- Rust 工具链与 `cargo` 在 `%USERPROFILE%\.cargo\bin`；工作区根目录执行。

### 7.2 开发/调试二进制

```powershell
# 调试服务器二进制（harness crate，bin = parable）
cargo build -p harness --bin parable

# 桌面壳（app crate，bin = parable-app，Tauri v2 窗口内嵌本地服务器）
cargo build -p app --bin parable-app
```

产物：`target/debug/parable.exe`（服务器/浏览器版）、`target/debug/parable-app.exe`（桌面壳）。

### 7.3 发布/打包

打包流程以仓库现有配置与 `docs/Tauri-Desktop.md` 为准（仓库根无 `package.json`、无 `scripts/` 目录）：

```powershell
$env:PATH="$env:USERPROFILE\.cargo\bin;$env:PATH"
npx --yes @tauri-apps/cli@2.12.4 build --config crates/app/tauri.conf.json --bundles nsis --ci --no-sign
```

- 产物：`target/release/parable-app.exe` 与 `target/release/bundle/nsis/Parable_<version>_x64-setup.exe`。
- `crates/app/tauri.conf.json`：`productName=Parable`，`identifier=com.eason56789.parable`，`bundle.targets=["nsis"]`。
- **NSIS 安装引导语言已固化为简体中文**：`bundle.windows.nsis.languages=["SimpChinese"]`，`displayLanguageSelector=false`（不显示语言选择器）；改动打包语言时先改该配置。
- `--no-sign` 仅用于本地测试包；正式分发需要代码签名证书。

### 7.4 运行与验证纪律

- 不要关闭/覆盖正在运行的已安装 Parable 实例（经用户明确授权修复现场旧版本时除外）；UI 验证一律使用独立端口 + 临时 `PARABLE_HOME`。
- 桌面壳固定监听 `127.0.0.1:7789`（避开开发浏览器 7788），每次运行生成独立 token；页面与浏览器版共用同一 HTTP/SSE 链路。桌面壳专属能力（`browser_rect` / `glass_native` 等）走 Tauri IPC（`ipc:` / `http://ipc.localhost`），响应头与 meta CSP 均已显式放行。
- 改完 `web/` 静态资源后重新构建才会进入安装包（`load_index` 磁盘优先，编译期 `include_str!` 兜底）。

## 8. 已知限制与后续可做

以下条目以源码/审查可确认的为准；标注「未验证」的需后续运行或代码复查确认。

1. **Shift 范围选择未实现**：Ctrl/Cmd/Shift 单击仅做多选切换（additive toggle）；框选可多选，但从起点到终点的区间范围选择未做。
2. **触摸手势未实现**：画布无 `touchstart/touchmove/touchend` 处理；双指缩放、触摸平移均不可用（仅鼠标指针 + 滚轮）。
3. **小地图不支持拖拽平移**：`minimap` 仅 `pointerdown` 单击定位，无 pointermove 跟随拖拽。
4. **SVG 导出多行文本未换行**：`exportSvg` 节点文本输出单个 `<text>`，未按宽度拆 `<tspan>`；长文本在 SVG/PNG 中可能溢出节点矩形。
5. **关系箭头 `context-stroke` 兼容**：屏幕渲染的关系色箭头使用 `fill="context-stroke"`；部分旧浏览器或离线 SVG 渲染兼容有限。导出 SVG 已改为显式 stroke 色（`ex-arrow` marker），但屏幕侧 marker 仍依赖 `context-stroke`。
6. **大纲面板不支持拖拽重排**：仅点击选中/聚焦、双击改名、折叠展开；同级拖拽排序未做。
7. **`from-team` 回填匹配限制**：第二批 `update_node` 按「分支文本 + 任务标题顺序」匹配节点回填 `taskId/assignee`；标题重复时可能匹配到首个同标题节点；文本不一致则跳过该任务回填。
8. **f64 有限性校验位置**：serde 反序列化层不对 `x/y/scale` 做 NaN/Infinity 校验；有限性检查在引擎入口 `check_finite`（`set_position`/主题缩放等路径）；前端 `normalizeMap` 会把非法 `position` 置空。节点 `link` 的协议白名单在前后端双重校验（仅 `http://`/`https://`/`mailto:`）。
9. **未处理的 P2 审查建议**：`mindmap_locks` 锁表按 root 单调增长未回收（与既有 `team_locks` 同模式）；子代理工具白名单仅模型清单层过滤、dispatch 层未二次校验（既有架构问题，导图子代理只暴露 10 个 `mindmap_*`）；`from-team` 超长任务文本未前置裁剪；关系边标签双击编辑、大纲拖拽重排、SVG 导出多行文本等见上。
10. **帮助文案与快捷键绑定存在出入**：帮助弹窗列了 `Ctrl/Cmd+X` 剪切与 `L` 连线模式，但当前画布快捷键表未绑定 `X` 与 `L`；连线入口为工具栏「连线」按钮、端口拖拽、端口单击点选。剪切能力 `cutSelection` 在 app 层已实现，仅缺画布快捷键绑定。
11. **演示模式保留宿主全局图标**：导图模块自身的 rail/toolbar/side/statusbar/小地图/缩放控件与页面头部在演示模式隐藏；宿主页面右上角全局状态图标（人员/插件/会话/计数）不属于本模块，未在演示模式中单独隐藏（见截图 09）。
12. **其他待核实项（未验证）**：关系边标签双击编辑、节点右键菜单全量动作、导入合并/替换策略在边界文本下的表现、窄屏抽屉响应式在真机上的表现，建议后续补 UI 走查。

## 9. MeowCode 参考实现对应关系

- 详细对照（源码文件、行号、机制差异）见 `docs/design/meowcode-mindmap-reference.md`。
- 主要继承自 MeowCode 架构图编辑器：世界坐标 + viewport 平移缩放数学、滚轮以光标为中心缩放、空白拖拽平移、拖拽期间直写 DOM 松手提交、节点/边 hit 区、右侧 Inspector 分区、点阵画布与玻璃节点卡片风格。
- 思维导图语义增强：树边由 `parentId` 派生、6 种自动布局、折叠/展开、状态/优先级/进度/标签/负责人/任务徽标、服务端 CAS + 撤销/重做 + 活动日志、AI 工具与受限子代理、导入导出（JSON/Markdown/OPML/SVG/PNG）、演示模式。
- 后端对照 MeowCode `routes_harness.rs` / `harness_document.rs`：结构校验、重复 id、边端点存在性、数值校验、metadata/updatedAt、create/rename/save 对应到本仓 `crates/harness/src/mindmap.rs` 与 `server/routes/mindmap.rs`。

## 10. 源码索引

| 模块 | 路径 |
|---|---|
| 引擎/模型/校验/撤销重做 | `crates/harness/src/mindmap.rs` |
| HTTP 路由 | `crates/harness/src/server/routes/mindmap.rs` |
| 路由注册与静态资源白名单 | `crates/harness/src/server.rs`（`/mindmaps*`、`/mm/{file}`） |
| AI 工具定义/dispatch/鉴权/SSE | `crates/harness/src/tools/mod.rs`（`mindmap_*`、`mindmap_tool`） |
| 策略注入 | `crates/harness/src/agent.rs`（`mindmap_policy`） |
| 会话存储与锁 | `crates/harness/src/session.rs`（`mindmaps`、`mindmap_lock`） |
| 前端纯函数/布局/导入导出 | `web/mm/core.js` |
| 画布交互/渲染/导出 | `web/mm/canvas.js` |
| 属性/大纲面板 | `web/mm/inspector.js` |
| AI 副驾 | `web/mm/ai.js` |
| 主控制器/集成 | `web/mm/app.js` |
| 团队页挂载与 SSE 分发 | `web/index.html`（`TM_TAB='outline'`、`MM.app.mount(..., { outlineOnly: true })`、`team.mindmap`） |
| 后端 E2E | `tests/mindmap-e2e.mjs` |
| 浏览器 UI 验证 | `tests/mindmap-ui.mjs` |
| 截图 | `tests/screenshots/mindmap-01..09-*.png` |
| 契约文档 | `docs/design/team-mindmap.md` |
| 参考对照 | `docs/design/meowcode-mindmap-reference.md` |
