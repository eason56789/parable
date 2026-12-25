# MeowCode 架构图编辑器 → Parable 思维导图落地调研报告

> 调研对象：本地参考仓库 `parable-build/meowcode-ref`（React + Rust 复刻版 MeowCode 架构图编辑器）。
> 契约：`docs/design/team-mindmap.md`（共享契约 v1，下文简称「契约」）。
> 本报告所有结论均标注源码文件与行号/函数名；「MeowCode 已实现 / 思维导图需增强 / 落地注意点」三类逐条标注。
> 调研日期：2026-12-25。

## 0. 阅读的源码清单

前端（`meowcode-ref/desktop/src/components/architecture/`）：

| 文件 | 体量 | 角色 |
|---|---|---|
| `HarnessEditor.tsx` | 2104 行 | 画布控制器：视口、节点/边渲染、拖拽/平移/缩放、连接模式、Inspector 面板 |
| `HarnessEditor.css` | 845 行 | 画布点阵背景、节点卡片、连线/hit 区、Inspector 抽屉、暗色/毛玻璃变量 |
| `ArchitecturePage.tsx` | 334 行 | 左栏架构列表 + 子 Agent 列表、新建/重命名/删除入口 |
| `ArchitecturePage.css` | 5.2 KB | 左栏列表样式 |
| `desktop/src/api.ts` L2269–2426 | — | TS 类型 `HarnessNode/HarnessEdge/HarnessDocument` 与 5 个 API 封装 |

后端（`meowcode-ref/meowcode-rs/`）：

| 文件 | 角色 |
|---|---|
| `meow-server/src/routes_harness.rs` | GET/PUT `/harness`、POST `/harness/create`、`/harness/rename` 路由处理器 |
| `meow-server/src/routes.rs` L613–703 | GET `/harness/list`、DELETE `/harness/architecture` |
| `meow-store/src/harness_document.rs` | 结构校验 `validate_document`、种子补齐、`load/save/create/rename_architecture`、metadata/updatedAt、JS 风格 JSON 序列化 |
| `meow-store/src/harness.rs` | id 规则、内置档位、list/delete、数值排序、当前档位解析 |
| `meow-workflow/src/harness.rs` | 从文档推导门禁序列/角色绑定/工具与提示词覆盖（只读消费文档） |
| `meow-server/tests/harness_contract.rs` | 字节级契约测试（响应体 + 落盘文件树），40+ 用例 |
| `meowcode-rs/fixtures/harness/node/*` | 录制的请求/响应/文件树 fixtures（含各非法分支） |

文档：`ARCHITECTURE.md` L540、L577、L891；`docs/plan/rust-migration-status.md` L30、L532–541。

---

## A. 关键实现机制与源码位置

### A.1 世界坐标 / viewport 平移缩放数学

**MeowCode 已实现。** 源码：`HarnessEditor.tsx`。

- 常量：`NODE_W=288`、`NODE_H=80`、`WORLD_W=3200`、`WORLD_H=2400`、`MIN_ZOOM=0.35`、`MAX_ZOOM=2`（L41–46）。
- 视口类型 `Viewport = { x, y, zoom }`（L100）；交互类型 `PointerInteraction` 分为 `kind:"node"` 与 `kind:"pan"`（L102–130）。
- 视口状态双轨：React state `viewport`（L591）+ `viewportRef`（L596）。拖拽/平移期间直接写 DOM 与 ref，**松手才同步回 state**，避免每帧重渲染（注释 L592–595）。
- 世界层 DOM：`.mc-harness__world` 用 `left/top/zoom` 定位（L1518–1529）；CSS `transform-origin: 0 0`（`HarnessEditor.css` L108–113）。
- 滚轮以光标为中心缩放（`onWheel`，L717–741，`passive:false` 并 `preventDefault`）：
  - 缩放系数：`zoom = clamp(zoom * exp(-deltaY * 0.0015), MIN_ZOOM, MAX_ZOOM)`（L726–730）。
  - 光标中心保持公式（L732–736）：
    ```
    x = px - ((px - cur.x) / cur.zoom) * zoom
    y = py - ((py - cur.y) / cur.zoom) * zoom
    ```
  - `px/py` 为指针相对画布容器的客户区坐标（`getBoundingClientRect()`，L722–724）。
- 空白平移（`onCanvasPointerDown` L887–917；`onPointerMove` L990–992）：`next = { ...viewportRef.current, x: originX + dx, y: originY + dy }`；平移位移**不除 zoom**（平移是屏幕像素位移）。
- `applyPanDom`（L920–929）：直写 `world.style.left/top/zoom` 与画布 `backgroundPosition`（点阵背景跟随平移）。
- 适应画布 `fitToNodes`（L620–645）：取所有节点 position 的 bbox（`minX/minY/maxX+NODE_W/maxY+NODE_H`），`pad=64`，`zoom = clamp(min((cw-2pad)/w, (ch-2pad)/h), MIN_ZOOM, 1.15)`，再把 bbox 居中：
  ```
  x = (cw - width*zoom)/2 - minX*zoom
  y = (ch - height*zoom)/2 - minY*zoom
  ```
- 换图过渡：`fitAnimating` 开 280ms（L680–687），CSS 仅在 `[data-fit-anim="true"]` 时给 world 加 220ms `transition: transform`（CSS L159–161）；拖拽/缩放期间不加过渡，避免跟手迟滞。

**落地注意点（契约 §5.2 `MM.Canvas`）：**
- Parable 画布 `MM.Canvas` 应保留「state + ref 双轨、平移/拖拽直写 DOM、松手提交」的模式；缩放范围契约定为 `MIN_ZOOM=0.2`、`MAX_ZOOM=3`（契约 §5.2 末尾常量），节点宽默认 220。
- 视口需按导图 id 持久化（契约 §5.5 `viewByMap`）；MeowCode 不持久化视口，刷新后重新 fit。
- 滚轮缩放需同时支持 `ctrlKey` 滚轮；空白左键/中键拖拽平移，空格+拖拽平移（契约 §5.2）。

### A.2 节点 / 边数据结构与校验

**MeowCode 已实现（前端类型 + 后端校验两层）。**

前端类型（`api.ts` L2269–2313）：

```ts
HarnessNodeType = "agent" | "tier" | "gate" | "role";
HarnessNodeData { id?, name, description?, invariant?, onFail?, role?, systemPrompt?, instructions?, tools? }
HarnessNode { id, type, data: HarnessNodeData, position?: { x: number; y: number } }
HarnessEdge  { id, source, target, type?, order?: number }
HarnessDocument { version: 1, nodes: HarnessNode[], edges: HarnessEdge[], metadata?: { name?, createdAt?, updatedAt?, description? } }
```

后端校验 `validate_document`（`harness_document.rs` L352–575），逐条：

- 文档必须是 JSON object（L353–355）；`version` 必须数值等于 1，字符串 `"1"` 不算（L359–368）。
- `nodes`/`edges` 必须是数组（L369–379）；缺数组直接返回，不再继续校验。
- 节点必须 object；`id` 必须非空字符串；重复 id 报错 `Duplicate node id "<id>"`（L390–404）。
- `type` 必须在枚举内（L406–413）；`data` 必须 object 且含非空字符串 `name`（L415–425）。
- role 节点：`data.role` 若存在必须是字符串，且命中内置角色注册表；`systemPrompt`/`tools` 类型校验（L427–466）。
- tier：`instructions` 若存在必须字符串（L467–474）。
- gate：`onFail` 必须是 `"block"` 或以 `"loop-to:"` 开头的字符串（L475–490）。
- `position` 若存在必须是含数值 `x/y` 的 object（L491–504）。
- **loop-to 端点存在性**：第二轮遍历所有 gate 节点，`loop-to:<target>` 的 target 必须在节点 id 集合内（L507–530）。
- 边：必须 object；`id` 非空字符串；重复边 id 报错；`source/target` 必须存在于节点集合；`order` 若存在必须数值（L532–569）。
- 校验只做**结构契约**，不做业务语义限制（`ARCHITECTURE.md` L540：删掉某个 gate/role 是合法用户决定）。

**落地注意点（契约 §2/§4.1）：**
- Parable 导图节点字段见契约 §2 `MindMapNode`（parentId/order/note/icon/color/shape/status/priority/progress/collapsed/tags/assignee/taskId/link/position 等）；边见 `MindMapEdge`（source/target/label/kind/style/color/arrowStart/arrowEnd）。
- 后端 `mindmap.rs` 校验需覆盖契约 §2 约束：恰好一个根、非根 parentId 存在且不成环、`order` 兄弟内归一化、端点存在、source≠target、无序/有序对不重复、id 图内唯一、数量上限（24 图 / 512 节点 / 512 边）、文本长度上限、loop-to 类引用（契约导图里对应「防环」）。
- MeowCode 校验**不检查边自环、不检查重复边对、不检查 source=target**；Parable 必须补上（契约 §2「edges 的 source/target 必须存在且不同；同一无序/有序对不重复」）。

### A.3 edgePath 与箭头 / hit 区

**MeowCode 已实现。**

- `edgePath(from, to)`（`HarnessEditor.tsx` L176–187）：两端为节点左上角坐标；起点取右边缘中点 `(from.x+NODE_W, from.y+NODE_H/2)`，终点取左边缘中点 `(to.x, to.y+NODE_H/2)`；三次贝塞尔：
  ```
  d = M x1 y1 C mid y1, mid y2, x2-4 y2   // mid=(x1+x2)/2
  labelX = mid; labelY = (y1+y2)/2 - 6
  ```
- 箭头 marker：SVG `<defs>` 内 `marker id="mc-harness-arrow"`，`viewBox 0 0 8 8`、`refX=7 refY=4`、`orient="auto-start-reverse"`，路径 `M 0 0 L 8 4 L 0 8 z`（L1531–1535）；边组 `markerEnd="url(#mc-harness-arrow)"`（EdgeLine L340）。
- 每条边两条 path：上层透明 hit path `mc-harness__edgehit`（`stroke:transparent; stroke-width:14`，L339；CSS L206–210），下层可见带箭头 path；`pointer-events: stroke`（CSS L181–184）。
- 边类型推导 `edgeKindOf`（L136–149）：按 source/target 节点 type 查表，未命中返回 `"flow"`。
- 边标签：`tier-gate` 显示 `order`；`agent-tier/agent-role/gate-role` 显示固定通道名（admit/task/closeOut）；标签文字 `paint-order: stroke` 加底色描边（CSS L223–231）。
- 选中边：CSS `[data-selected="true"] path` 变 accent 色、`stroke-width:2.5`、opacity 1（CSS L200–204）。

**落地注意点（契约 §5.1 `edgePath`、§5.2 连线渲染）：**
- 契约要求 `MM.core.edgePath(from, to, style)` 支持 curve/elbow/straight/tapered 四种线型，并可接受矩形 `{x,y,w,h}` 或中心点；MeowCode 只实现右→左水平贝塞尔一种，Parable 需扩展。
- 树边由 `parentId` 派生，按 layout（right/left/both/org/radial/fishbone）选择出边侧（契约 §5.2）；关系边走 source/target 矩形中心到边缘。
- hit 区 14px 不可见 stroke 的做法可直接复用；箭头 marker 需支持 `arrowStart/arrowEnd` 双向开关。

### A.4 节点拖拽：DOM 直改 + ghost 预览 + 松手提交

**MeowCode 已实现。** 源码：`HarnessEditor.tsx`。

- 指针按下 `onNodePointerDown`（L821–885）：
  - 仅 `event.button === 0`；`stopPropagation`（L821–822）。
  - 连接模式下第二次点节点即成边（L825–848，见 A.6）。
  - `canvas.setPointerCapture(pointerId)`（L852）。
  - 起点坐标优先从 DOM 实测：`readTranslate(nodeEl)` 读 `getComputedStyle(el).transform` 的 `DOMMatrixReadOnly.e/f`（L167–173）；DOM 读不到再回退 `node.position`（L857–859）——避免文档与画面不同步时跳一下。
  - 收集与该节点相连的边及其 DOM 元素 `edgeEls`（L861–866）。
  - **zoom 必须读 `viewportRef.current.zoom`**（L877 注释：NodeCard 是 memo，闭包可能停留在旧渲染，闭包里的 viewport 是切图前旧缩放，会拖不动/飞出去）。
- 移动阈值：`Math.abs(dx)+Math.abs(dy) < 3` 视为未移动（L964）。
- 节点拖拽 `onPointerMove`（L966–987）：
  - 首次移动调 `beginGhostDrag`（L935–956）：真实边 `el.style.visibility="hidden"`，在 ghost SVG `<g>` 内为每条边新建一条 path（描边色/虚线/箭头复刻），`ghost.setAttribute("transform", translate(viewport) scale(zoom))`。
  - 世界坐标：`x = round(originX + dx / drag.zoom)`、`y = round(originY + dy / drag.zoom)`（L969–970）；直写 `nodeEl.style.transform`（L973–975）。
  - ghost path 的 `d` 用两端节点当前位置重算（L977–986）；未移动的另一端取 `nodeById.get(...).position`。
- 松手 `onPointerUp`（L995–1027）：
  - 释放指针捕获；恢复真实边 `visibility=""`，清空 ghost `innerHTML`（L1003–1008）。
  - 仅 `drag.moved` 才提交：`setDoc` 把 `position:{lastX,lastY}` 写回节点，`setDirty(true)`（L1010–1023）；拖拽过程零 React 重渲染。
  - 平移结束若 `moved` 才 `setViewport(viewportRef.current)`（L1026）。
- 性能配套：`NodeCard`（L200–301）与 `EdgeLine`（L307–363）均 `memo`，比较函数忽略回调引用；拖拽时只有被拖节点与其相连边重算。

**落地注意点（契约 §5.2 节点拖动 / 性能）：**
- 可直接复用「指针捕获 + DOM 实测起点 + ref 读 zoom + ghost 预览层 + 松手一次提交」整套。
- 契约增强：多选拖拽整组一起移动；拖拽到节点上方=重挂载父子关系（落点高亮），拖到兄弟间隙=插入线重排；Alt 或 `autoLayout=false` 时自由移动；`canMoveTo` 防环（契约 §5.2）。MeowCode 只支持单节点自由位置拖拽，无挂载/重排语义。
- 自由位置提交走 `set_position` op；若 `autoLayout=true`，需同时 `update_map settings.autoLayout=false`（契约 §5.2）。

### A.5 空白平移与滚轮缩放、fit 到节点

见 A.1。补充：

- 中键（`button===1`）也可平移，且 `preventDefault` 防中键滚动（`onCanvasPointerDown` L901–902）。
- 点空白只退出连接模式，**保留当前选中**，右侧 Inspector 不关闭（L903–904）。
- `fitToNodes` 空节点列表直接返回（L622）；工具栏「适应画布」按钮在 `doc` 存在时可点（L1468–1476），缩放百分比实时显示 `Math.round(zoom*100)%`（L1477）。
- 新节点落点 `addNode`（L748–784）：把画布中心换算成世界坐标 `((cw/2 - viewport.x)/zoom, (ch/2 - viewport.y)/zoom)`，再按节点数 `*18/*14` 错开，避免叠在一起。

### A.6 兜底坐标、选中 / 连接模式

**MeowCode 已实现。**

- 兜底坐标 `fallbackPositions`（L1075–1092）：没有 `position` 的节点（如设置页新建、尚未拖过）排到角色列最下方：`roleX` 取已定位 role 节点 x，缺省取 agent x+320；`maxY` 取已定位节点最大 y；缺漏节点依次 `maxY + 140 + index*(NODE_H+28)`。兜底坐标**只用于显示，不入文档**。
- 选中类型 `Selection = {kind:"node",id} | {kind:"edge",id} | null`（L98）；节点单击 `setSelection`（L850）；边选中 `selectEdge`（L812–818）。
- 连接模式：工具栏连线按钮切换 `connectFrom`（L1443–1457）；`connectFrom` 非空时点另一个节点：校验 source≠target、重复边不重复添加，按 `edgeKindOf` 定类型，生成 `uniqueId(`${source}-${target}`, …)`（L825–848）；`connectFrom` 节点在画布上高亮 `data-connecting`（L1573；CSS L265–267）。
- 连线预览：MeowCode **没有**从锚点拖拽拉线的过程，只有「先点按钮进入模式 → 点 source → 点 target」两步点选；也没有悬停锚点端口（port）。

**落地注意点（契约 §5.2）：**
- 契约增强：锚点端口 `.mm-port` 悬停显示，从锚点拖出预览线到目标节点松手创建关系边；支持 `L` 键/工具栏进入连接模式；关系边可点选、右键/双击编辑标签。
- 兜底坐标思路可复用：`layoutMap` 未排到的节点给显示位置；但 Parable 有自动布局，无 position 的节点默认走算法位置，兜底仅用于渲染防空。

### A.7 Inspector 属性面板分区、脏状态 / 保存 / 重置

**MeowCode 已实现。**

- 布局：选中才出现的右侧抽屉 `aside.mc-harness__inspector`，绝对定位右缘、宽 380px、`max-width: calc(100% - 24px)`、毛玻璃 `blur(10px)`（CSS L398–414）；头部图标 + 标题/副标题 + 关闭按钮（L1589–1609）。
- 面板分区按节点类型分支（L1611–2053）：
  - agent：名称、节点 id、描述、工具白名单 chip 网格（全选/清空/恢复默认）、系统提示词 textarea、调度通道只读展示。
  - role：角色类型下拉、显示名、描述、工具白名单、gate 绑定 chip、系统提示词。
  - gate：名称、invariant、`onFail` 下拉（rework / `loop-to:<gate>` / block）、closer 角色绑定下拉。
  - tier：名称、id、描述、层级提示词、gate 序列 chip。
  - 边 Inspector（L2056–2088）：只读展示 source→target、类型、`order` 数字输入；底部删除按钮（L2091–2096）。
- 自定义下拉 `HarnessSelect`：`createPortal` 到 body，避免被抽屉滚动容器裁切；点击外部/Escape/滚动/resize 关闭（L424–537）。
- 脏状态：`dirty`（L590）；`mutate` 任何文档改动即 `setDirty(true)`（L743–746）；保存成功清 dirty（L1037）；保存按钮 `data-dirty` 变色（CSS L48–51）；状态栏显示 dirty/saved/saving 文案（L1491–1494）。
- 保存 `saveDocument`（L1030–1045）：`setSaving(true)` → `saveHarness(workspace, profile, target)` → 成功清 dirty；错误显示 `error`。删除选择 `deleteSelection` 后**立即落盘**（注释 L786–789：设置页等其他视图读磁盘文档，只在画布删会出现「图里没了、设置里还在」）。
- 重置 `reset`（L1049–1067）：带 `seed=1` 重新拉内置种子，不改磁盘；清选中、`setDirty(true)`、重新 fit。
- 左栏改名同步：自定义架构主 Agent 节点名 = 架构名；画布改名回传左栏 `onArchitectureRename`（L1270–1290）；左栏改名也同步进文档避免下次保存覆盖（L702–711）。

**落地注意点（契约 §5.3 Inspector）：**
- 契约面板分区：内容（文本/备注/图标/链接）、样式（形状/颜色/文字色/状态/优先级/进度）、组织（负责人/关联任务/标签）、节点操作（加子/加同级/上移下移/升级降级/复制删除/聚焦/折叠）；多选批量操作；边面板（标签/类型/线型/颜色/箭头/删除）；未选中时导图属性面板（标题/描述/布局/连接线型/背景/自动布局/吸附/缩略图/大纲/紧凑/节点宽度/主题/统计/导入导出）。
- MeowCode 每个输入框 `onChange` 即时 `mutate`（无防抖/失焦提交）；契约 §5.3 要求文本 400ms 防抖或 blur 提交，不在每次按键写盘。
- MeowCode 无撤销重做；契约要求服务端快照栈 + Ctrl/Cmd+Z / Shift+Ctrl+Cmd+Z（契约 §1、§3、§4.1）。

### A.8 GET/PUT `/harness` 与 create/rename/delete 路由语义、错误码、落盘与 metadata

**MeowCode 已实现。** 路由：`routes_harness.rs`、`routes.rs`。

| 路由 | 处理器 | 成功 | 失败 | 落盘 / metadata |
|---|---|---|---|---|
| `GET /harness?workspace=&profile=&seed=1` | `harness_get` L40–95 | 200 `{workspace, profile, document, agentPrompt}` | 无会话 404 `no_session`（L44–47）；profile id 非法 400 `invalid_request`（L50–56） | 不写盘；`seed=1` 返回内置种子，自定义 profile 回 standard 种子（L63–70）；`agentPrompt`=根节点 systemPrompt 覆盖，空则回档位提示词（L74–80） |
| `PUT /harness` body `{workspace?, profile?, document}` | `harness_put` L98–159 | 200 `{workspace, profile, saved:true}` | body 解析失败/缺 workspace 400；profile 非法 400；document 非 object/array 400（L117–122）；**校验非法 400 `invalid_harness`**，errors 以 `\n` 拼接（L143–148） | `save_document` 校验通过才写盘；写 `.meowcode/harness/<id>.json`，2 空格 JSON + 换行；metadata 写入 `updatedAt` ISO 时间戳（`harness_document.rs` L911–930）；保存的是当前档位图才发 `HarnessChanged` 钩子（L150–152） |
| `POST /harness/create` body `{workspace?, name?, cloneFrom?}` | `harness_create` L162–201 | **201 CREATED** `{workspace, id, name, document}` | cloneFrom 非法 400；name 非字符串 400 | 取下一个空闲 `custom-N` id；默认克隆 standard；name 空白→`自定义 Agent`；metadata 写 `name/createdAt`（L944–990） |
| `POST /harness/rename` body `{workspace?, id, name?}` | `harness_rename` L204–250 | 200 `{workspace, id, renamed:true}` | 内置档拒绝 400；id 非法 400；**文档读不回/非法 404 `not_found`**（L243–246，`Ok(false)`） | 覆写同名文件，metadata `name/updatedAt`（L994–1031） |
| `GET /harness/list?workspace=` | `routes.rs` `harness_list` L613–636 | 200 `{workspace, architectures:[{id,name,builtin}]}` | 无会话 404 | 内置三档固定最前，自定义按数值排序；损坏文件 name=null 仍列出（`harness.rs` L47–81） |
| `DELETE /harness/architecture?id=` | `routes.rs` `harness_architecture_delete` L673–703 | 200（删除成功） | 缺 workspace 400；id 非法/内置档 400 `invalid_request` | `remove_file`；内置档拒绝（`harness.rs` L93–98） |

通用参数/错误细节：

- `parse_body`（L266–278）：空 body → `{}`；body 为 JSON `null` → 复刻 TypeError `Cannot read properties of null (reading 'workspace')`；JSON 解析失败 → `invalid JSON body`。
- `body_workspace`（L284–293）：`body.workspace ?? ""` 取 trim；非字符串复刻 TypeError 文本。
- `resolve_workspace`（L296–302）：query/workspace 非空用之，否则取当前会话 cwd；**没有第三层兜底**，取不到即 None。
- `query_param`（L320–330）：复刻 `URLSearchParams`，`+` 视为空格，百分号解码 UTF-8，同名取第一个。
- 错误体统一 `ErrorBody { code, message }`；`invalid_request` 兜底 400（L257–262）。
- 落盘 JSON 走 `node_json`（`harness_document.rs` L134–298）：复刻 `JSON.stringify` 键序与数字写法（`40.0→40`、`1e21→1e+21`）；契约测试比的是序列化字符串逐字节，不是 JSON 值相等（`harness_contract.rs` L8–12）。
- 文档元数据：`metadata.name` 非空字符串才取，trim 后空按「没有」；`with_metadata` 做浅合并（L859–870）；`now_iso` 输出 `YYYY-MM-DDTHH:mm:ss.sssZ`（L873–889）。

**落地注意点（契约 §4.3 路由）：**
- Parable 路由前缀 `/api/mindmaps`：list / create / get / patch title / delete / ops / undo / redo / duplicate / from-team / ai（契约 §4.3 全表）。
- 持久化位置不同：MeowCode 每图一个磁盘文件；Parable 整份 `MindMapState` 存在根 Session JSON（契约 §2 `Session.mindmaps`），经 `get_mindmaps/set_mindmaps` + `mindmap_lock` 读写（契约 §4.2/§4.3）。
- CAS：MeowCode **无 revision 概念**，整文档覆盖保存；Parable 必须实现 `expected_revision` CAS，冲突文案 `stale revision: expected {expected}, current {actual}`，409 或 400（契约 §2、§4.3）。
- 响应体 camelCase、body 顶层 snake_case（契约 §4.3）；写后发 SSE `team.mindmap`（契约 §4.3 payload 表）。
- 校验失败不落盘、不改状态；batch ops 在 clone 上执行，全部成功才提交（契约 §3）。

### A.9 内置 seed 与文档校验（重复 id、端点存在、position 数值、loop-to）

**MeowCode 已实现。**

- 种子：`builtin_seed(profile)`（`harness_document.rs` L582–）只内置 minimal/complex/standard 三张，未知 id 回 standard；种子 JSON 与角色注册表通过 `include_str!` 打包（L26–30）。
- `complete_roles`（L612–723）：按档位补齐缺失角色节点、避免 id 碰撞；`load_document`（L759–783）读磁盘文件，解析/校验失败则跳过并回退种子，legacy `harness.json` 仅 standard 兜底。
- 校验项汇总（对应 A.2）：重复节点 id、重复边 id、边端点存在、`position.x/y` 数值、`loop-to` 目标存在、`onFail` 枚举、role 注册表、字段类型。
- fixtures 证据：
  - `harness.put.invalid-duplicate-ids.json`：400，`code:"invalid_harness"`，message `Duplicate node id "general".\nDuplicate edge id "e1".`。
  - `harness.put.adds-metadata-when-absent.json`：200，落盘 `metadata.updatedAt="<ts>"`，无 name 时不写 name。
  - `harness.get.missing-file-falls-back-to-the-seed.json`：缺文件回种子。
  - `harness.put.invalid-keeps-the-existing-file.json`：校验非法时磁盘原文件不动。
  - 非法分支覆盖：document 非 object/null/缺字段、nodes 非数组、字段类型错、节点 shape 错、重复 id、角色引用非法、端点引用非法等（fixtures 目录 60+ 用例）。

**落地注意点（契约 §4.1 / §6）：**
- Parable 种子模板：blank/team/project/study/meeting/brainstorm（契约 §4.1 `enabled_templates`）；`create_map` 标题空白用「未命名导图」，未知模板回 blank。
- 后端单测需覆盖：创建/模板、增删改移动、防环、set_tree、边、CAS、undo/redo、级联/提升、上限、活动日志、serde 往返（契约 §4.1 末尾）。

---

## B. 逐项对照表：MeowCode 做法 → Parable 思维导图落地

### B.1 前端画布与交互

| # | MeowCode 做法（源码位置） | Parable 落地（契约章节/模块/字段） | 状态 |
|---|---|---|---|
| 1 | 世界坐标 + `{x,y,zoom}` 视口，state+ref 双轨，平移/拖拽直写 DOM（`HarnessEditor.tsx` L100、L591–596、L920–929） | `MM.Canvas` 工厂 `create(hostEl, host)`，`getViewport/setViewport/centerOn/zoomBy/setZoom`（§5.2）；视口按 map id 存 `viewByMap`（§5.5） | 复用并增强 |
| 2 | 滚轮光标中心缩放，`exp(-deltaY*0.0015)`，clamp 0.35–2（L717–741） | 缩放 0.2–3.0，`ctrlKey` 也缩放；`zoomBy(factor, center?)`（§5.2） | 复用公式 |
| 3 | 空白左键/中键拖拽平移，`applyPanDom` 直写 left/top/zoom 与背景位置（L887–929） | 左键/中键/空格+拖拽平移；触摸双指缩放可选（§5.2） | 复用 |
| 4 | 节点拖拽：指针捕获 + DOM 实测起点 + ref 读 zoom + ghost 预览层 + 松手提交（L821–1027） | 同模式；多选整组移动；Alt/手动模式自由位置；拖到节点=重挂载，拖到间隙=重排；`canMoveTo` 防环（§5.2） | 复用骨架，交互需增强 |
| 5 | `NodeCard`/`EdgeLine` memo 化，比较忽略回调；拖拽只重算被拖节点与其边（L200–363） | 事件委托到画布容器；节点/边组件 memo；数百节点不卡顿（§5.2 性能） | 复用 |
| 6 | 贝塞尔 `edgePath` 右→左，marker 箭头，14px 透明 hit 区（L176–187、L1531–1535、CSS L206–210） | `MM.core.edgePath(from,to,style)` 四线型；树边按 layout 选侧；关系边中心到边缘；双向箭头开关（§5.1、§5.2） | 复用 hit/arrow，路径需扩展 |
| 7 | 兜底坐标 `fallbackPositions` 只显示不入文档（L1075–1092） | `layoutMap` 输出位置；无 position 节点走算法；兜底仅防空（§5.1 `layoutMap`） | 思路复用 |
| 8 | 两步点选连接模式（工具栏开关 → 点 source → 点 target）（L825–848、L1443–1457） | 锚点端口拖拽拉线 + 连接模式两步点选；关系边预览线（§5.2） | 需增强 |
| 9 | 选中 `node|edge|null`，单选；点空白保留选中（L98、L903–904） | 单选 + Ctrl/Cmd/Shift 多选 + 框选 marquee + 点边选中 + 点空白清空（§5.2） | **需增强** |
| 10 | 适应画布 `fitToNodes` bbox+pad 64，zoom 上限 1.15（L620–645） | `fit()`、`focusNode(id)`、100%/聚焦选中（§5.2）；`0` 适应、`1` 100% 快捷键 | 复用 |
| 11 | 工具栏：加节点/连线/删除/适应/缩放%/重置/保存（L1427–1495） | 工具栏：加子/加同级/删除/撤销重做/连线/折叠展开/自动布局/适应/搜索/筛选/演示/导入导出/AI 开关（§5.5） | 需增强 |
| 12 | 画布点阵背景 `radial-gradient` 22px，随平移更新 `backgroundPosition`（CSS L96–98、L927） | 点阵/网格/纯色三档 `settings.grid`；背景随 pan 更新（§2、§5.6） | 复用 |
| 13 | Inspector 右抽屉 380px 毛玻璃，按类型分区（CSS L398–414；L1611–2053） | `MM.Inspector`：节点/多选/边/导图属性四态；分区见 §5.3 | 复用布局，字段需增强 |
| 14 | 输入即时 `mutate`，无防抖（L1623–1626 等） | 文本 400ms 防抖或 blur 提交；不在按键中写盘（§5.3） | **需增强** |
| 15 | 左栏架构列表：内置+自定义，双击改名，删除按钮，当前/只读徽章（`ArchitecturePage.tsx` L140–282） | `.mm-rail` 导图列表：标题/节点数/revision/当前高亮/新建/重命名/复制/删除/从团队生成/导出/搜索过滤（§5.5） | 复用列表形态 |
| 16 | 换图 280ms 过渡动画，平时拖拽不加（L680–687、CSS L159–161） | 动效克制 120–180ms，遵守 `prefers-reduced-motion`（§5.6） | 复用 |

### B.2 数据模型 / 后端 / 工具

| # | MeowCode 做法（源码位置） | Parable 落地（契约章节/模块/字段） | 状态 |
|---|---|---|---|
| 17 | 文档 `{version,nodes,edges,metadata}`，节点 `{id,type,data,position}`，边 `{id,source,target,type,order}`（`api.ts` L2287–2313） | `MindMapState/MindMap/MindMapNode/MindMapEdge/Theme/Settings/Activity/Snapshot`（§2）；camelCase、毫秒 u64 | 字段需重建 |
| 18 | 校验：version=1、id 唯一、端点存在、position 数值、loop-to 存在（`harness_document.rs` L352–575） | `mindmap.rs` 校验：根唯一、parentId 存在且无环、order 归一化、source≠target、边对不重复、上限与文本长度、tags/link 长度（§2、§4.1） | 需增强 |
| 19 | 整文档 PUT 覆盖，无 revision；保存成功清 dirty（`routes_harness.rs` L98–159） | `expected_revision` CAS；batch 在 clone 上原子应用，整批 +1 revision；冲突 `stale revision:` 文案（§2、§3、§4.1） | **需增强** |
| 20 | 每图一个磁盘文件 `.meowcode/harness/<id>.json`（`harness.rs` L21–27） | 整份 `Session.mindmaps` 存根 Session JSON；`get_mindmaps/set_mindmaps/mindmap_lock`（§4.2） | 持久化方式替换 |
| 21 | create 取下一个空闲 `custom-N`，默认克隆 standard，name 空白回默认（`harness_document.rs` L944–990） | `create_map(title, template, author)`；模板 6 种；标题空白「未命名导图」；创建后 `activeMapId` 指向新图（§4.1） | 复用思路 |
| 22 | rename 内置档拒绝；文档损坏/非法按 404；`Ok(false)` 语义（L994–1031） | `delete_map` 防删根；不存在 404；删除当前 active 选第一张或 None（§4.1、§4.3） | 复用错误语义 |
| 23 | list 内置最前 + 自定义数值排序，损坏文件 name=null（`harness.rs` L47–81） | `list_summaries` 返回 `{id,title,revision,nodeCount,edgeCount,layout,updatedAt,createdAt}`（§4.1） | 复用 |
| 24 | 钩子：仅保存当前档位图发 `HarnessChanged`（`routes_harness.rs` L150–152） | 每次成功 mutation 发 SSE `team.mindmap`，payload 含 mapId/revision/action/by/byName/nodeId（§4.3） | **需增强** |
| 25 | 工作流推导：门禁序列按 order 再 locale 排序、角色绑定、工具/提示词覆盖（`meow-workflow/src/harness.rs` L159–357） | Parable 无门禁语义；对应物是团队任务节点 `taskId/assignee/status` 徽标与 from-team 生成（§4.3 `/from-team`） | 不迁移 |
| 26 | 种子三档内置，`include_str!` 打包（`harness_document.rs` L26–30、L582） | 模板树生成说明 `TEMPLATES`；`createDraftMap` 本地草稿（§5.1） | 复用 |

### B.3 MeowCode 缺失、契约要求增强的部分与建议实现方式

| 能力 | MeowCode 现状 | 契约要求 | 建议实现方式 |
|---|---|---|---|
| 撤销/重做 | 无；只有「重置回种子」 | 服务端快照栈，用户/AI 改动可一并撤销，跨刷新保留；栈深 24；`undo/redo` 也 +1 revision 并记 activity（§1、§2、§3、§4.1） | `MindMapSnapshot{revision,at,by,byName,label,rootId,nodes,edges,title,description,layout,theme,settings}`；每次成功 mutation 前压栈（不含栈自身），清 redo 栈；`undo` 弹到当前并压 redo；空栈报错；`activity` 不随 undo 恢复 |
| 键盘操作 | 无任何快捷键（无 Delete/Esc/方向键） | Tab 加子、Enter 加同级、Delete/Backspace 删除、F2 编辑、Space 平移、方向键邻居导航、Ctrl/Cmd+Z/Y、Ctrl/Cmd+C/V/D、Ctrl/Cmd+A、Esc、`+/-`/`0`/`1`、Ctrl/Cmd+F、`?`（§5.2） | Canvas 内统一 keydown 委托；输入框/textarea 聚焦时不触发画布快捷键；命令表集中在 `core.js` 导出 |
| 多选 / 框选 | 单选 | Ctrl/Cmd/Shift 点选切换；空白拖拽 >4px 画 marquee；批量改色/状态/标签/删除/折叠（§1、§5.2、§5.3） | 选区 `{nodes:[],edges:[],primary}`；marquee 层 `.mm-marquee`，世界坐标求交；批量 op 一次 batch 提交 |
| 树形层级 | 自由 DAG，无父子/层级/折叠 | `parentId` 树 + `order` 兄弟排序；折叠/展开；升级/降级；同级重排；复制/剪切/粘贴子树；折叠后代不参与布局（§1、§2） | `childrenOf/parentId/order/canMoveTo/ancestorsOf/descendantsOf/isDescendant`（§5.1）；树边由 parentId 派生，不存进 edges；`move_node` 防环 |
| AI 工具编辑 | 无 AI 入口 | `mindmap_list/get/create/apply/add_node/update_node/delete_node/move_node/set_tree/link_nodes` 10 个工具；受限子代理只开放这些工具；主智能体也可直调（§4.4） | `mindmap_tool` 紧邻 `team_tool`；读 gate、写 `authorize(Risk::Write)`；成功后发 `team.mindmap`（by=ai）；`GATED_INFO_TOOLS` 加 list/get |
| AI 副驾面板 | 无 | 指令输入 + 快捷动作 chips + 上下文携带选中节点 + 最近活动 + busy 状态；`POST /mindmaps/{id}/ai`（§5.4、§4.3） | `MM.AI.create`；`subagent.end` label 匹配「思维导图编辑师」→ setBusy(false) + 刷新 |
| SSE 实时同步 | 无（本地磁盘文件，无多端同步） | `team.mindmap` 事件；CAS 冲突自动刷新重试（文本类）或提示；他人编辑切入时拉取（§1、§4.3、§5.5） | `MM.app.onSse(ev)`：mapId 匹配且 revision 更新则拉最新；内联编辑/拖拽中延迟到提交后；`deleted` 刷新列表 |
| 搜索/筛选/大纲/缩略图/演示/导入导出 | 无 | 搜索高亮 + 上下跳转；状态/标签/负责人/仅任务筛选；大纲树点击聚焦；缩略图；演示模式；JSON/Markdown/OPML/纯文本/SVG/PNG 导入导出（§1、§5.1、§5.5） | `searchNodes/treeOf/outlineText/markdownOf/parseMarkdownOutline/toOpml/fromOpml` 纯函数；`Canvas.exportSvg()` 独立 SVG 字符串；PNG 走 Image→canvas 2x→toBlob |
| 节点富属性 | 仅 name/description/role/onFail/instructions/tools | note/icon/color/textColor/shape/status/priority/progress/collapsed/tags/assignee/taskId/link/position（§2） | Inspector 分区（§5.3）；`update_node` + `clear_fields`；调色板 PALETTE 12+ 色 |
| 关系边属性 | 边类型固定，标签固定通道名 | label/kind(relation/dependency/flow)/style(solid/dashed/dotted)/color/arrowStart/arrowEnd，可编辑可删除（§2） | `update_edge` op；边 Inspector；`edgePath` 支持线型 |
| 自动布局 | 无（节点自由摆放） | 6 种布局 right/left/both/org/radial/fishbone；`autoLayout` 开关；手动 position 优先（§2、§5.1 `layoutMap`） | `layoutMap` 返回 `{positions,width,height,bounds}`；节点尺寸按文本行数估算；折叠后代不排列 |
| 模板 / 复制导图 | 仅克隆 standard 一张 | 6 种模板；`duplicate_map`；从团队任务生成导图（§4.1、§4.3 `/from-team`） | 模板树 `TreeNodeInput`；`set_tree` 重建整树；from-team 按任务状态分一级分支并映射 status |
| 撤销重做持久化 | 无 | undo/redo 栈随 Session 持久化（§2） | 快照进 `MindMapState.maps[*]`；`ensure_state` 兼容老会话缺省 None |
| 活动日志 | 无 | 最近 80 条 `{id,at,by,byName,kind,label,nodeId}`（§2） | `touch_activity`；新在前；AI 编辑/undo/redo/import/team 分类 |
| 暗色/毛玻璃/窄屏适配 | CSS 变量 + wallpaper 毛玻璃节点（CSS L822–840） | 沿用 Parable 变量；明暗主题；窄屏侧栏收起、属性面板底部抽屉、工具栏横滚（§1、§5.6） | `.mm-` 前缀；`--mm-node-w`；媒体查询 + 抽屉布局 |

---

## C. 容易踩的坑清单（给前端 / 后端子智能体）

### C.1 性能与渲染

1. **拖拽/平移期间不要每帧走 React 重渲染。** 照搬 MeowCode：state+ref 双轨，DOM 直改，松手提交（`HarnessEditor.tsx` L592–595、L990–992、L1010–1026）。每帧 `setState` 在数百节点时会明显掉帧。
2. **memo 比较函数要忽略回调引用。** MeowCode `NodeCard`/`EdgeLine` 的比较只比数据与选中态（L293–300、L356–362）；父层每次渲染新建回调不会击穿 memo。Parable 原生 JS 组件同理：用数据属性 + 事件委托，避免每帧重绑。
3. **ghost 预览层只画正在拖的几条边**，不要每帧重绘整块大 SVG（MeowCode L935–956、CSS L148–155）。
4. **事件委托绑在画布容器**，不要绑在每个 memo 节点上：子组件回调容易持有旧闭包（MeowCode L887–899 注释）。
5. **节点文本换行与高度**：MeowCode 节点固定 288×80，名称/描述单行 ellipsis（CSS L308–358）。思维导图节点文本可达 4000 字符、需多行换行，必须按文本行数动态估高（`nodeSize/estimateNodeSize`、`wrapText`，§5.1），否则边连到错误边缘、文字溢出。
6. **换图过渡只在切图时开**，拖拽/缩放期间加 CSS transition 会跟手迟滞（MeowCode L609、L680–687、CSS L159–161）。
7. **窗口 resize** 要重绘 minimap/重算 fit；卸载时清理指针/滚轮/键盘监听与计时器（§5.5 健壮性）。

### C.2 指针捕获与坐标

8. **指针捕获绑在画布容器**，`onPointerUp/onPointerCancel` 都要释放；按 `pointerId` 过滤，避免多指串扰（MeowCode L852、L995–1002）。
9. **起点坐标优先从 DOM 实测**（读 computed transform 的 matrix e/f），DOM 读不到再回退数据坐标，避免文档与画面不同步时跳一下（MeowCode L167–173、L857–859）。
10. **拖拽时 zoom 必须读 ref，不能读闭包 state。** memo 子组件回调可能停留在旧渲染，闭包里的 viewport 是切图前旧缩放：旧 zoom 会导致拖不动或飞出去（MeowCode L875–877 注释）。
11. **坐标换算别除错**：节点拖拽位移要除 zoom（世界坐标 `origin + dx/zoom`，L969–970）；平移位移不除 zoom（屏幕像素位移，L990）。屏幕→世界：`(screen - viewport)/zoom`；世界→屏幕反之。
12. **滚轮监听 `passive:false` 并 `preventDefault`**，否则页面/触控板滚动与画布缩放冲突（MeowCode L721、L739）。
13. **阈值判定**：移动 <3px 视为点击，不进入拖拽（MeowCode L964）；框选阈值 4px（§5.2）。
14. **中键平移**要 `preventDefault` 防中键自动滚动（MeowCode L901–902）。

### C.3 缩放 / 视口

15. **光标中心缩放公式**：`x = px - ((px-cur.x)/cur.zoom)*zoom`，缩放前后光标下的世界点保持不动（MeowCode L732–736）；不要只改 zoom 不改 x/y。
16. **缩放范围 clamp**：MeowCode 0.35–2；Parable 0.2–3（§5.2 常量）。`exp` 系数可沿用 `0.0015`，按手感微调。
17. **fit 空图防空**：节点列表为空直接返回（MeowCode L622）；bbox 宽高至少 1，除零保护（L630–631）。
18. **视口按导图保存/恢复**：切换导图先存当前 view，重置 selection（§5.5）；MeowCode 不持久化视口，刷新重新 fit，Parable 需补。

### C.4 数据一致性 / CAS / 落盘

19. **revision CAS**：MeowCode 整文档覆盖、无 revision；Parable 每个 batch 校验 `expected_revision`，不一致返回 `stale revision: expected {expected}, current {actual}`；batch 在 clone 上执行，全部成功才提交，整批只 +1 revision（§3、§4.1）。
20. **失败不得改状态**：校验非法不落盘、不改内存（MeowCode `save_document` L912–915；fixture `invalid-keeps-the-existing-file`）。Parable 后端任一 op 失败回滚整个 batch。
21. **锁粒度**：全程持 `mindmap_lock(&root)` 读-改-写；`root_of` 找根会话（§4.2、§4.3）。不要在锁外读 state 再写。
22. **序号不复用**：`nextMapNumber/nextNodeNumber` 自增，删除后不复用（§2）；MeowCode `custom-N` 是扫磁盘找空闲号，Parable 用内存计数器持久化。
23. **JSON 数字/键序**：MeowCode 复刻 `JSON.stringify` 处理 `40.0/1e21`（`harness_document.rs` L134–298）。Parable 用 serde_json 默认即可，但 position 是 f64，注意 `-0.0/NaN/Infinity` 不进 JSON；前端发 ops 前 number 先归一化。
24. **老会话兼容**：`Session.mindmaps` `#[serde(default)]` 缺省 None；`ensure_state` 把 None 转空 state（§4.1、§4.2 单测要求旧会话缺失字段仍加载）。
25. **校验边界**：除结构合法外，还要查上限（24 图/512 节点/512 边/200 ops/batch/24 快照/80 活动）、文本长度（标题 120、节点文本 4000、note 20000、tag 32×16、link 2000）、防环、根唯一、source≠target、边对不重复（§2）。MeowCode 这些都没查，不能照抄宽松度。

### C.5 安全 / XSS

26. **所有用户/AI 文本必须转义**；原生 JS 不要用 `innerHTML` 拼用户文本（契约 §5.2、§5.5）；MeowCode 是 React 自动转义，Parable 经典脚本需自己 `escHtml`，复用 ctx `esc`，不可靠时内部兜底。
27. **ghost 层 `innerHTML` 只清空/自建元素**（MeowCode L943、L1008），不要把文本插进 ghost；用户文本节点只走 textContent。
28. **链接白名单**：`link` 只允许 `http/https/mailto:`，其余过滤（§5.5）；`href` 不允许 `javascript:`。
29. **AI 产物同样按不可信输入处理**：AI 生成的节点文本/标签/链接与用户输入同一套转义与长度校验。
30. **工具入参校验**：后端对 `node_id/source/target/parent_id` 存在性逐一校验，报错明确；`link/tags` 长度上限在后端兜底，不只前端拦。

### C.6 样式 / 主题 / 窄屏

31. **暗色与毛玻璃**：全部走 Parable CSS 变量（`--bg --fg --fg2 --line --accent --input --hov`），不要写死颜色（§5.6）；MeowCode 壁纸毛玻璃节点用 `color-mix` + `backdrop-filter`（CSS L822–840），可参考但变量名替换。
32. **窄屏**：Inspector 绝对定位 380px 在窄屏会溢出；契约要求侧栏收起为顶部下拉、属性面板变底部抽屉、工具栏横向滚动（§5.5、§5.6）。
33. **长文本换行**：节点名称/描述 `min-width:0` + ellipsis 容器链要完整（CSS L301–358）；多行文本节点用 `white-space: pre-wrap; word-break: break-word`。
34. **选区/命中区在缩放下仍可用**：hit 区 stroke-width 14 是世界坐标，缩放后屏幕命中宽度随之变化；必要时 hit path 用屏幕坐标或放宽宽度。
35. **SVG 导出不依赖当前视口**：`exportSvg()` 按 layout bounds 包含全部节点，背景/主题/文本换行一并导出（§5.2）；MeowCode 无导出，需新写。PNG 2x 走离屏 canvas。
36. **动效降级**：遵守 `prefers-reduced-motion`；选中/悬停 120ms，面板滑入 180ms（§5.6）。

### C.7 给后端子智能体的额外提醒

37. **错误分类**：`NotFound`→404；`stale revision`→409（或 400，保留文案）；其余 `Tool/Other`→bad_request（§4.3）。错误体 `{code, message}`，与现有 `agents.rs` 风格一致。
38. **工具声明与测试**：`GATED_INFO_TOOLS` 加 `mindmap_list/get`；`team_tools_are_declared` 测试覆盖 mindmap 工具名；补 `mindmap_tool_schemas_are_declared`（§4.4）。
39. **system prompt 注入**：`mindmap_policy(map_count)` 只把数量放进 prompt，不带标题/revision，保前缀缓存；有 maps 才追加策略段（§4.4）。
40. **AI 子代理 spawn**：`tools` 白名单只含 10 个 `mindmap_*`；`delivery: Caller`；prompt 含 root/session、map id、revision、选中 nodeId、操作要求（先 get 后改、批量、保留未要求删除内容）（§4.3 `/ai`）。
41. **SSE payload**：`action ∈ create|ops|undo|redo|delete|duplicate|from_team`；delete 带删除前 mapId + `deleted:true`（§4.3）。
42. **from-team 容错**：无任务也生成带说明的根节点导图；status 映射 pending→todo / in_progress→doing / completed→done（§4.3）。

---

## D. 验收核对清单（给后续审查子智能体）

### D.1 后端模型与引擎（`crates/harness/src/mindmap.rs`）

- [ ] 常量 `MAX_MAPS=24 / MAX_NODES=512 / MAX_EDGES=512 / MAX_HISTORY=24 / MAX_ACTIVITY=80` 导出（§4.1）。
- [ ] `OpAuthor::user()/ai(name)`；`ensure_state/list_summaries/find_map/active_map/enabled_templates/create_map/duplicate_map/delete_map/apply_ops/undo/redo/touch_activity/default_theme` 签名与 §4.1 一致。
- [ ] `apply_ops` 空 ops 报错；单 batch ≤200 ops；batch 原子（失败不改状态）；整批 revision 只 +1。
- [ ] CAS：`expected_revision` 不符返回 `stale revision: expected {expected}, current {actual}`。
- [ ] 防环：`move_node` 不能把节点挂到自己后代下；删根节点报错；级联删除后代与关联边；`cascade=false` 提升直接子节点。
- [ ] `set_tree`：`keep_root` 复用 rootId；清旧 edges；根保留 id，其余重新生成 id；清旧 position；order 归一化。
- [ ] undo/redo：压栈/弹栈规则正确；undo/redo 也 +1 revision、记 activity；空栈报错；恢复 nodes/edges/title/description/layout/theme/settings/rootId，不恢复 activity。
- [ ] 校验：根唯一、parentId 存在且无环、order 兄弟归一化、端点存在、source≠target、边对不重复、id 唯一、上限与文本长度。
- [ ] 单测覆盖：创建/模板、增删改移动、防环、set_tree、edges、CAS、undo/redo、级联/提升、上限、活动日志、serde 往返（§4.1 末尾）。
- [ ] 所有失败返回 `HarnessError::Tool/Other`，不 panic；`#[cfg(test)] mod tests` 齐全。

### D.2 Session 集成（`session.rs`）

- [ ] `Session` 加 `#[serde(default)] pub mindmaps: Option<MindMapState>`；`SessionStore` 加 `mindmap_locks`，两个构造器初始化。
- [ ] `get_mindmaps/set_mindmaps/mindmap_lock` 方法齐备；round-trip、老会话缺字段加载、set 后 get 一致 单测通过（§4.2）。

### D.3 HTTP 路由（`server/routes/mindmap.rs`）

- [ ] 路由表与 §4.3 一致：list / create / get / patch / delete / ops / undo / redo / duplicate / from-team / ai。
- [ ] 全程持 `mindmap_lock`；读 root 用 `root_of`；写后 `hub.publish(root, "team.mindmap", …)`。
- [ ] 错误码：404 未找到；stale→409/400 保留文案；其余 bad_request；空 instruction 400；instruction ≤8000。
- [ ] `/ai` spawn 受限子代理：tools 白名单 10 个 mindmap 工具、`delivery: Caller`、prompt 含上下文与操作要求；返回 `{ok, agentId, label, mapId}`。
- [ ] 无 state 时 list 返回空列表 + map null，不写盘（§4.3）。

### D.4 AI 工具与策略（`tools/mod.rs`、`agent.rs`）

- [ ] 10 个工具 spec 声明、dispatch 分支、`mindmap_tool` 实现齐全；info 工具过 gate，写工具 `authorize(Risk::Write)`。
- [ ] `GATED_INFO_TOOLS` 含 `mindmap_list/get`；测试声明覆盖全部 mindmap 工具名。
- [ ] `mindmap_policy` 只带数量，不带标题/revision；有 maps 才追加策略段。
- [ ] 工具返回 `title` 中文短句 + revision/创建节点 id，便于模型继续操作。

### D.5 前端纯函数（`web/mm/core.js`）

- [ ] 导出 `VERSION/LAYOUTS/SHAPES/STATUSES/PRIORITIES/PALETTE/ICONS/TEMPLATES`；`normalizeMap/createDraftMap` 不改入参。
- [ ] 树查询：`childrenOf/nodeById/pathOf/ancestorsOf/descendantsOf/isDescendant/canMoveTo/siblingIndex/treeOf`。
- [ ] `applyLocalOps` 与后端语义一致，不修改入参；`layoutMap` 6 种布局不重叠，返回 `{positions,width,height,bounds}`；`autoLayout=false` 时手动 position 优先。
- [ ] 导入导出：`outlineText/markdownOf/parseMarkdownOutline/toOpml/fromOpml/copyBranchMarkdown`；`searchNodes` 支持 filters；`stats` 字段齐全。
- [ ] `edgePath` 四线型；`nodeSize/estimateNodeSize/wrapText`；`activityText/fmtTime/uid`。
- [ ] `core.test.mjs` 全绿：ops 与布局、导入导出、搜索、防环、6 布局不重叠、Markdown 往返（§5.1）。

### D.6 画布（`web/mm/canvas.js`）

- [ ] DOM 结构：`.mm-canvas > bg / world(svg 边层 + node 层) / ghost / marquee / minimap / zoom-ctl / breadcrumb / hint`（§5.2）。
- [ ] 视口：滚轮光标中心缩放 0.2–3；空白左键/中键/空格平移；`fit/focusNode/centerOn/zoomBy/setZoom/getViewport/setViewport`。
- [ ] 选择：单选、Ctrl/Cmd/Shift 多选、marquee、点边、点空白清空；选中态 class/data 属性齐全。
- [ ] 节点拖拽：多选整组；自由位置（Alt/手动模式）；重挂载落点高亮；间隙插入线；防环；ghost 预览；松手批量提交。
- [ ] 连接：端口锚点拖拽预览 + 两步点选；关系边选中/标签编辑；tree 边按 layout 选侧。
- [ ] 内联编辑：双击/F2/Enter 进入 textarea；Enter 提交、Shift+Enter 换行、Esc 取消、Ctrl/Cmd+Enter 加同级、Tab 加子；编辑时屏蔽画布快捷键。
- [ ] 快捷键表全覆盖（§5.2 清单）；折叠按钮/计数徽标；任务徽标匹配 `getTasks()` 状态；note/link/标签/进度条/优先级/AI 闪动 class。
- [ ] `exportSvg()` 独立 SVG，含全部节点边界；`NODE_W_DEFAULT=220 / MIN_ZOOM=0.2 / MAX_ZOOM=3` 导出。
- [ ] 空 div 可独立工作；错误走 `host.toast`；`node --check` 语法通过。

### D.7 Inspector / AI / 主控制器（`inspector.js`、`ai.js`、`app.js`、`style.css`）

- [ ] Inspector 四态：单节点分区（内容/样式/组织/操作）、多选批量、边面板、导图属性；防抖/blur 提交；`focusField`；大纲树点击聚焦。
- [ ] AI 面板：上下文携带开关、快捷动作 chips、活动列表、busy 状态、Ctrl/Cmd+Enter 发送；`onSse` 更新 busy。
- [ ] app.js：挂载拉 list + active map，无图自动建默认导图；列表/工具栏/状态栏/搜索/筛选/演示/导入导出/剪贴板/撤销重做/冲突重试排队串行。
- [ ] `onSse(ev)`：`team.mindmap` 按 revision 刷新；编辑/拖拽中延迟；`deleted` 刷新；`subagent.end` 匹配 label 清 busy。
- [ ] 样式：`.mm-` 前缀；Parable 变量；暗色适配；窄屏抽屉；无外部字体/图片 URL；图标内联 SVG/emoji。

### D.8 测试与端到端

- [ ] `cargo test -p harness mindmap` 与全量 `cargo test -p harness` 绿，不破坏现有测试（§6）。
- [ ] `node --test web/mm/core.test.mjs` 绿；`node --check web/mm/*.js` 通过。
- [ ] `tests/mindmap-e2e.mjs`：创建/模板、ops（增删改移动/边/set_tree）、CAS stale、undo/redo、from-team、SSE、AI 工具调用（mock LLM 或直 HTTP + 工具层单测）（§6）。
- [ ] UI 验证：独立端口 + 独立 `PARABLE_HOME` 实例；默认导图、加节点、拖拽、连线、属性面板、撤销重做、AI 面板、导入导出、刷新持久化；截图反馈；不干扰已安装 Parable 进程（§6、§7）。
- [ ] 代码审查两轮：对照契约与 MeowCode 参考查 bug/安全/性能/边界，修复后再审一遍（§6）。

---

## 附：关键源码索引（速查）

| 主题 | 文件:行号 |
|---|---|
| 视口常量/类型 | `HarnessEditor.tsx` L41–46、L98–130 |
| 光标中心缩放 | `HarnessEditor.tsx` L717–741 |
| fit 到节点 | `HarnessEditor.tsx` L620–645 |
| 节点拖拽状态机 | `HarnessEditor.tsx` L821–885、L959–1027 |
| ghost 预览层 | `HarnessEditor.tsx` L935–956；`HarnessEditor.css` L148–155 |
| edgePath / 箭头 marker | `HarnessEditor.tsx` L176–187、L1531–1535；`HarnessEditor.css` L206–210 |
| 兜底坐标 | `HarnessEditor.tsx` L1075–1092 |
| 脏状态/保存/重置 | `HarnessEditor.tsx` L743–746、L1030–1067 |
| 左栏列表/改名/删除 | `ArchitecturePage.tsx` L140–147、L168–245 |
| GET/PUT /harness | `routes_harness.rs` L40–159 |
| create / rename | `routes_harness.rs` L162–250 |
| list / delete | `routes.rs` L613–636、L673–703 |
| 文档校验 | `harness_document.rs` L352–575 |
| 落盘 / metadata / 时间戳 | `harness_document.rs` L859–930、L944–1031 |
| id 规则 / list / delete | `meow-store/src/harness.rs` L32–98 |
| 工作流推导（不迁移） | `meow-workflow/src/harness.rs` L159–357 |
| 契约测试装配 | `meow-server/tests/harness_contract.rs` L300–320、L486–495 |
