# Parable Desktop（原生 Rust 桌面端 · egui / eframe）

`parable-desktop` 是 Parable 的原生桌面客户端：**纯 Rust GUI（egui / eframe 0.38），没有 WebView / HTML / CSS / JS**。
它把现有 `harness` 服务器**在同一个进程里**拉起来（127.0.0.1 随机端口 + 每次启动随机 token），GUI 作为普通
HTTP + SSE 客户端调用与 Web UI 完全相同的 `/api/*` 接口——agent 循环、工具、供应商、会话存储、权限、
计划审阅、配对等后端能力**全部原样复用**，桌面端不重写任何后端逻辑。

```
┌───────────────────────── parable-desktop (单进程, 单二进制) ─────────────────────────┐
│  eframe / egui 0.38  (glow OpenGL, 经典标题栏, 窗口图标)                                │
│    App (src/ui/mod.rs)  ── 顶栏 / 侧栏 / 页面路由 / 状态栏 / 弹层                         │
│    ui::chat_flow, chat_msg, chat_tools, chat_perm, composer, sidebar,                   │
│    cmdk, settings, statusbar, plugins, automation, team, usage                          │
│        │  state::{with, with_mut}  (AppState, 全局互斥)                                  │
│        ▼                                                                                 │
│  net (reqwest rustls 客户端)   sse (自动重连 SSE 泵)   events (事件状态机 + 编排)          │
│        │ HTTP /api/*  (X-Parable-Token)        │ GET /api/events?token=&since=            │
│        ▼                                       ▼                                         │
│  harness::server::serve(token, config, 127.0.0.1:0)   ← 现有后端，tokio 2 worker 线程      │
│    agent loop · tools · providers · sessions · permissions · plans · schedule · pairing  │
└──────────────────────────────────────────────────────────────────────────────────────────┘
```

原有的 `crates/app`（Tauri 壳，仍负责网页/手机配对入口）与 `crates/ui`（WASM 版 Web UI）保持原样不动。

---

## 1. 构建与运行

```bash
# 仓库根目录
cargo run  -p parable-desktop            # 开发运行（Linux / Windows / macOS）
cargo build -p parable-desktop --release # 产物：target/release/parable-desktop(.exe)
```

命令行参数（`parable-desktop --help`）：

| 参数 | 说明 |
| --- | --- |
| `--port <u16>` | 进程内 harness 的监听端口（默认 `0` = 随机空闲端口；只绑 `127.0.0.1`） |
| `--workspace <dir>` | 覆盖新会话使用的工作区目录（默认取配置中的 `workspace`） |
| `--token <str>` | 覆盖 API token（默认每次启动随机 24 位十六进制） |
| `--smoke-frames <n>` | 隐藏冒烟开关：画完 n 帧后自动关窗退出（用于 CI / xvfb 冒烟） |

环境变量：

- `RUST_LOG`：日志级别（默认 `info,egui=warn,eframe=warn,...`，日志走 stderr）。
- `PARABLE_CJK_FONT=/path/to/font.ttf|ttc`：强制指定 CJK 字体（默认自动查找，见 §3）。

### 平台差异 / 构建注意

- **Windows**：`harness` 使用默认 features（含 OpenCode 免费通道所需的 `wreq`/BoringSSL）。
  构建该通道需要 `cmake` 与 `libclang`（`btls-sys` 的 bindgen 依赖），与既有 `crates/app` 的构建要求一致。
- **Linux（开发/验证机）**：`crates/desktop/Cargo.toml` 用 `harness = { path = "../harness", default-features = false }`
  关掉 `opencode-free`（`wreq`）这一个可选 feature，避免 BoringSSL 构建脚本依赖 libclang；其余 provider 不受影响，
  仅 OpenCode 免费通道会返回「未编译该 feature」错误。`harness` 里仅 Windows 可用的模块（Office 文档工具 `docs`、
  桌面抓屏 `png`、`cmd raw_arg`）已用 `#[cfg(windows)]` 隔开，非 Windows 下是返回「仅 Windows 可用」错误的小桩，
  Windows 构建行为不变。
- 需要系统 OpenGL（eframe `glow` 后端）；Linux 无头环境用 `xvfb-run`。

---

## 2. 源码地图（`crates/desktop/src`）

| 文件 | 职责 |
| --- | --- |
| `main.rs` | 解析参数 → `backend::start` 拉起进程内 harness → `eframe::run_native` 运行 `ui::App` → 退出时 `Harness::shutdown()` 停掉 harness（取消 server 与在跑 turn） |
| `backend.rs` | `harness::server::serve` 封装：`Config::ensure_home/load`、空 workspace 回退、`bind_addr=127.0.0.1`、随机端口与 token、tokio runtime（2 worker）、`net::init` |
| `net.rs` | async HTTP 客户端（reqwest + rustls，`no_proxy`）：`get/post/post_empty/patch/put/delete/delete_body/request`、`upload_attachment(name, bytes)`、`urlencode`、`spawn`（在共享 runtime 上派发并唤醒 UI）、`repaint`、`UsageAgg` |
| `sse.rs` | SSE 泵：`GET /api/events?token=&since=<last_seq>`，解析 `data:` 帧 → 去重 → `events::apply_event` → 跟进动作（`turn.end` 重读消息/会话、`events.lost` 重同步、`hello` 标记已连接）；断线自动重连，退避 400ms→4s |
| `events.rs` | **纯函数** `apply_event(&mut AppState, &Value)` 事件状态机（单测覆盖）；`parse_stored_messages` 把 `StoredMessage[]` 解析为聊天流（折叠 `ToolResult` 到工具卡片、跳过 `hidden`）；网络编排：`boot`、`open_session`、`reload_messages`、`refresh_sessions`、`load_models`、`load_status`、`load_config`、`patch_config(_then)`、`send_current`、`interrupt`、`answer_permission`、`answer_question`、`load_plan` |
| `state.rs` | `AppState`（全部 UI 状态）、`Page`、`MsgItem`、`Block`、`ToolBlock`、`ToolStatus`、`Att`、`AskReq`、`CmdItem`、`Toast`、`with/with_mut/try_with_mut`、配置读取 `cfg_str/cfg_bool/cfg_u32/cfg_f32`、持久化小偏好（`<home>/desktop-prefs.json`：`last_sid`/`model_sel`/`perm_mode`/`think_lvl`）、`model_label/model_thinking` |
| `i18n.rs` | 复用 Web UI 的 `crates/ui/src/i18n.json`（`include_str!`）：`set_lang/resolve_lang/lang/is_zh/t/tf/has/t_arr`；`lang=auto` 时按系统 locale，默认 `zh` |
| `theme.rs` | CJK 字体安装（`install_fonts` → `ctx.add_font`，最低优先级回退）、深浅/跟随系统主题（`ThemePreference`）、强调色 `accent`、字号 `size/code_size/ui_size`、密度 `density`、`palette(ctx, accent) -> Palette`（语义色板：气泡/卡片/代码块/diff 增删/ok/err/warn/muted） |
| `qr.rs` | `qrcode` 0.14 生成矩阵 → 用 egui 矩形自绘（配对二维码、任意链接） |
| `util.rs` | JSON 取值（`vstr/vnum/vu64/vbool/varr/vstr_or`）、时间格式（`now_ms/norm_ts/fmt_ago/fmt_date/fmt_clock/fmt_big/fmt_dur_ms`）、`parse_hex`、`looks_masked` |
| `ui/mod.rs` | `App`（eframe）：主题应用、快捷键（Ctrl+K 命令面板、Esc 关弹层）、顶栏（导航/标题/主题切换/设置/侧栏开关/工作区）、左侧栏容器、状态栏、中央页面路由、弹层（确认框/设置/命令面板/统计浮层/Toast）、窗口标题同步、退出关闭 |
| `ui/widgets.rs` | 通用控件：`card/card_plain/pill/chip/muted/section/dot/badge/sep/input_single/input_secret/row/modal/ask_confirm/show_confirm/show_toasts/collapsible` |
| `ui/markdown.rs` | 轻量 Markdown 渲染：段落、标题、围栏代码块（语言标签 + 复制 + 横向滚动）、列表/任务列表、引用、分割线、表格；行内 `code`/粗体/斜体/删除线/链接 |
| `ui/statusbar.rs` | 底部状态栏（连接点/运行中/模型/版本/统计摘要按钮）+ 统计浮层 `stats_popover`（实时 `status` 事件：轮次/步数/tps/tokens/缓存命中/ttft/上下文占用进度条 + 上一轮 + 累计） |
| `ui/sidebar.rs` | 左侧栏（见 §4.1） |
| `ui/chat_flow.rs` | 聊天页（见 §4.2） |
| `ui/chat_msg.rs` | 单条消息渲染（见 §4.2） |
| `ui/chat_tools.rs` | 工具卡片 / 思考块 / display 渲染（见 §4.2） |
| `ui/chat_perm.rs` | 权限审批 / 提问 / 计划审阅（见 §4.2） |
| `ui/composer.rs` | 输入框（见 §4.3） |
| `ui/cmdk.rs` | Ctrl+K 命令面板（见 §4.4） |
| `ui/settings.rs` | 设置窗口 21 个 tab + 手机配对二维码（见 §4.5） |
| `ui/plugins.rs` / `automation.rs` / `team.rs` / `usage.rs` | 插件页 / 自动化页 / 团队大纲页 / 使用统计页（见 §4.6） |

### 线程与锁约定（写 UI 代码必读）

- 全局状态只有一个锁：`state::with(|s| ...)` / `state::with_mut(|s| ...)`。
  **不要在持锁闭包里做网络请求或阻塞操作**；把需要的数据 `clone` 出来，解锁后再渲染 / 发请求。
- 所有网络工作在 `net::spawn(async move { ... })` 里做（共享 tokio runtime），完成后用
  `with_mut(|st| ...)` 写回，`net::repaint()`（`net::spawn` 结束时自动 repaint 一次）。
- 页面级数据缓存放各模块自己的 `OnceLock<Mutex<Cache>>`（不要塞进 `AppState`），首次渲染且未加载时 `net::spawn` 拉取。
- **egui 0.38 API 要点（和网上 0.2x/0.3x 教程差别很大，务必照此写）**：
  - `eframe::App` 只有 `fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame)`（没有 `update(ctx, ..)`），根 `ui` 铺满整个窗口。
  - 面板统一成 `egui::Panel`，而且 `show` 接 `&mut Ui` 而不是 `&Context`：
    `egui::Panel::top("id").frame(f).exact_size(46.0).show(ui, |ui| ...)`、
    `egui::Panel::left("id").resizable(true).default_size(264.0).min_size(210.0).max_size(460.0).frame(f).show(ui, |ui| ...)`、
    `egui::Panel::bottom("id").frame(f).show(ui, |ui| ...)`、`egui::CentralPanel::default().show(ui, |ui| ...)`（或 `CentralPanel::no_frame()` / `default_margins()`）。
    页面内部固定底栏同样用 `egui::Panel::bottom("composer_bar").show(ui, |ui| ...)`（在给定的 `ui` 上叠放，先进后叠）。
  - `Ui` 上没有 `input/data_mut/memory_mut`：用 `ui.ctx().input(|i| ...)`、`ui.ctx().data_mut(|d| ...)`、`ui.ctx().memory_mut(|m| ...)`。
  - `Context` 上没有 `style()`：读用 `ctx.global_style()` / `ui.style()` / `ui.visuals()`；`ctx.set_theme(ThemePreference)`、`ctx.set_visuals_of(Theme::Dark|Light, vis)`、`ctx.all_styles_mut(|s| ...)` 保留。
  - `Visuals` 里代码块底色是 `v.code.bg_color`（不再是 `code_bg_color`）；`Style::wrap_mode: Option<TextWrapMode>`。
  - 容器：`egui::Frame::new().fill(..).stroke(Stroke::new(1.0, c)).corner_radius(CornerRadius::same(8)).inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| ..)`（`Margin` 是 `i8`，`CornerRadius` 是 `u8`）。
  - 模态框：`egui::Modal::new(Id::new("x")).show(ctx, |ui| ...)` 仍接 `&Context`（`let ctx = ui.ctx().clone();`）；`Window`/`Area` 同样接 `&Context`。`Response::context_menu(|ui| ...)` 可用。
  - 文本输入：`ui.add(egui::TextEdit::multiline(&mut s).desired_rows(2).desired_width(f32::INFINITY).margin(Margin::symmetric(8, 6)))`；
    注意 `TextEdit::frame(..)` 在 0.38 里收 `egui::Frame`（不是 `bool`）——想去掉默认边框传 `Frame::NONE`，不写就用默认。
  - `RichText::new(x).strong().size(14.0).color(c).monospace()`；`egui::Label::new(WidgetText/LayoutJob/RichText).selectable(true).wrap()/.truncate()`。
  - 进度条 `egui::ProgressBar::new(frac).fill(color).desired_height(8.0)`；下拉 `egui::ComboBox::from_id_salt("id").selected_text(txt).show_ui(ui, |ui| { ui.selectable_value(&mut val, x, label); })`。
  - 滚动区 `egui::ScrollArea::vertical().id_salt("唯一id").auto_shrink([false, false]).show(ui, |ui| ...)`；自动滚到底：末尾 `ui.allocate_response(egui::vec2(1.0, 1.0), egui::Sense::hover()).scroll_to_me(Some(egui::Align::BOTTOM));`。
  - 复制：`ui.ctx().copy_text(String)`；模板里的 `Response::scroll_to_me`、`Response::on_hover_text`、`ui.make_persistent_id`、`ui.painter_at`、`ui.allocate_exact_size`、`egui::Grid::new(id).striped(true)`、`CollapsingHeader::new(t).id_salt(id).open(Some(b)).show(ui, ..)` 均可用。
  - 不要自己开顶层 panel：Side/Central 只在 `App::frame` 里；页面只画在自己的 `ui` 里。

---

## 3. 原生桌面细节

- **CJK 字体**：egui 自带字体无中文。`theme::install_fonts(ctx)` 按候选表查找并 `ctx.add_font(FontInsert{.., priority: Lowest})` 作为
  Proportional + Monospace 的回退（拉丁仍用 egui 默认字体）。Windows：`%WINDIR%\Fonts` 下 `msyh.ttc`(微软雅黑) → `Deng.ttf` → `simhei.ttf` → `simsun.ttc` …
  Linux：`NotoSansCJK-Regular.ttc` / `wqy-microhei.ttc` 等；macOS：`PingFang.ttc` 等；都没有时再深度遍历字体目录按文件名启发式找。
  可用 `PARABLE_CJK_FONT` 覆盖。没找到时日志会告警。
- **中文输入法 / 复制粘贴**：eframe 开启 `clipboard`、`links` feature；egui-winit 走系统 IME（Windows 下输入法组词窗口可用），
  TextEdit 原生支持 Ctrl+C/V/X/A 与右键菜单。Enter 发送只在非组词时触发（见 `composer.rs` 注释）。
- **链接**：`util::open_external(url)` 统一走系统默认浏览器（`open` crate，仅允许 http/https/mailto），不阻塞 UI 线程。
- **窗口**：经典系统标题栏 + 程序化绘制的 64×64 窗口图标（`main.rs::app_icon`）；最小化/最大化/关闭由系统标题栏提供；标题随当前会话标题同步（`{会话名} — Parable`）。
- **退出**：窗口关闭 → `eframe::run_native` 返回 → `Harness::shutdown()`（`Runtime::shutdown_timeout(1200ms)`，取消 server 与所有在跑 turn）。
- 毛玻璃 / 无边框 / 托盘 / 自动更新暂不在本版范围（后续可加）。

---

## 4. 模块契约（并行开发时各自实现自己的文件）

内核已固定以下入口签名（`ui/mod.rs` 直接调用）；模块内部可随意加辅助函数/私有子模块。
**只改自己的文件**；如确实需要改内核，在交付说明里写明，由集成者统一改。

### 4.1 `ui/sidebar.rs` → `pub fn render(ui: &mut egui::Ui, p: &Palette)`

- 顶部：品牌行 + **新对话**按钮（`events::new_chat()` 或等价：清空 `current_sid/items/title/...`，`page=Page::Chat`）。
- 导航：插件 / 自动化 / 团队 / 使用统计 / 设置（`with_mut` 设 `st.page` 或 `st.settings_open=true`；当前页高亮）。
- 会话列表（`st.sessions`，`GET /api/sessions` → `{sessions:[SessionSummary+state], total, limited}`）：
  - 分组视图切换（按项目/工作区 `workspace` 分组；按时间线 Today / Yesterday / 7 天 / 30 天 / 更早，用 `norm_ts(updated_at)` 与 `fmt_ago`）；
  - 每项：标题、状态点（`state`: running→accent/动画、waiting→warn、failed→err、ok→muted）、置顶标记、时间、消息/模型等次要信息；
  - 当前会话高亮；点击 → `events::open_session(id)`；
  - 右键/悬停菜单：重命名（`PATCH /api/sessions/{id} {title}`）、置顶（`{pinned}`）、归档（`POST /api/sessions/{id}/archive`；已归档的用 `/unarchive`）、分叉（`POST /api/session/fork` 见 `_api_contract.md`）、删除（`DELETE /api/sessions/{id}`，用 `widgets::ask_confirm` 确认）；操作后 `events::refresh_sessions()`；
  - 顶部筛选：搜索框（按标题/工作区过滤，纯客户端）、"已归档"开关（`GET /api/sessions?archived=true` 或按返回字段过滤）、每组可折叠；
  - 底部：刷新按钮（`events::refresh_sessions()`）、归档/回收入口、连接状态。参考 `crates/ui/src/sidebar.rs`、`session_ops.rs`。

### 4.2 聊天页

**`ui/chat_flow.rs` → `pub fn page(ui: &mut egui::Ui, p: &Palette)`**

- 自上而下填充 `ui`（CentralPanel 内）：
  1. 会话头：标题（空则「新对话」）、工作区 chip、计划模式标记、消息数；右侧小按钮：刷新消息（`events::load_plan(); events::reload_messages(&sid)`）、停止（`st.busy` 时）。
  2. `egui::Panel::bottom("composer_bar").show(ui, |ui| composer::render(ui, p))`（固定在底部；`let ctx = ui.ctx().clone();` 备用）。
  3. 再依次用 `egui::Panel::bottom("...").show(ui, ...)` 叠放固定面板（顺序：先开的在最下面，所以 composer 最先、计划/提问/审批后开，落在 composer 上方）：`chat_perm::render_perms(ui, p)`、`chat_perm::render_ask(ui, p)`、`chat_perm::render_plan(&ctx, ui, p)`（各自无内容时不要画任何东西、不占高度；需要 `show` 的闭包内直接调用即可）。
  4. 剩余区域 `ScrollArea::vertical().id_salt("chat_scroll").auto_shrink([false,false])`：渲染 `st.items`（`chat_msg::render_item(ui, &item, idx, p)`）；`st.scroll_bottom` 为 true 时在末尾 `allocate_response(vec2(1,1), Sense::hover()).scroll_to_me(Some(Align::BOTTOM))` 并清标志（流式文本/停止/切会话都会置位，见 `events.rs`）。
     空态：欢迎语 + 建议 chips（`i18n::t_arr("chips")`，点击填入 `st.input`）。
     流式但 assistant 还没有任何 block 时显示「思考中…」+ `ui.spinner()`。
     底部追加后台队列：`st.pending`（PendingInput 列表，每条显示摘要文本 + 类型 icon；支持发送/删除见 `_api_contract.md` pending 端点，至少只读展示）。

**`ui/chat_msg.rs` → `pub fn render_item(ui: &mut egui::Ui, item: &MsgItem, idx: usize, p: &Palette)`**

- User：右侧气泡（`p.bubble_user` 填充、圆角 10、最大宽度约 78% 可用宽）；文本走 `markdown::render`；附件 chips（`Att`：image → "🖼 name"、file → "📄 name size(fmt_big)"）；下方小字时间（`fmt_clock(item.ts)`）+ 复制按钮（`item.plain_text()`）。
- Assistant：气泡/卡片（`p.bubble_asst` 或透明），按 `item.blocks` 顺序：
  - `Block::Text(t)` → `markdown::render(ui, t, p)`；若 `item.streaming` 且这是最后一个 block → 末尾加 `▌` 光标（`ui.label("▌")` 同水平追加较难，可仅在 markdown 后跟一个 `ui.label(RichText::new("▌").color(p.accent))`）。
  - `Block::Thinking{text, ms, open}` → `chat_tools::render_thinking(ui, idx, text, ms, open, p)`（`open` 可变，折叠标题如「思考 · 1.2s」/「思考中…」，正文 `p.muted` 斜体/等宽小字）。
  - `Block::Tool(tb)` → `chat_tools::render_tool(ui, tb, p)`。
  - 尾部：`item.note`（错误/已停止，红/灰小字）；元信息行：模型名（`model_label` 或原始 `item.model`）、`fmt_clock(item.ts)`、复制正文按钮；若 `item.streaming` 显示 spinner。

**`ui/chat_tools.rs`**

- `render_thinking(ui, idx, text, ms, open, p)`：可折叠（默认收起），标题「💭 思考 · {fmt_dur_ms(ms)}」或「思考中…」（`ms==0`）；展开显示正文（限制高度/滚动）。
- `render_tool(ui, tb: &mut ToolBlock, p)`：
  - 折叠态**单行**：`▸/▾` + 工具图标（`tool_icon(&tb.name)`，用简单符号/emoji）+ **5–15 字中文摘要**（`tool_summary(tb)`，如「读取文件 · src/main.rs」「执行命令 · cargo check」「编辑文件 · lib.rs」「联网搜索 · 关键词」「抓取网页」「询问用户」「子代理 · 探索」）+ 状态：`ToolStatus::{Running→spinner/「运行中」, Ok→✓, Err→✗ 失败, Denied→「已拒绝」, Cancelled→「已取消」}` + 等待授权时 `tb.perm.is_some()` → 「等待授权…」。
  - 点击标题行切换 `tb.open`；展开后：参数摘要（shell 显示 `$ command`；read/write/edit 显示 path；其它 JSON 截断）→ `render_display(ui, &tb.display, &tb.output, p)`；Running 且有 `tb.progress` 时实时显示输出。
- `render_display(ui, display, output, p)` 按 `display.kind`：
  - `"read"`：`path`、`total` 行数；等宽行 `{n:>5} {text}`，超过 40 行折叠（"显示全部"用 `ui.data_mut` 临时状态）；空 lines 时退回 output。
  - `"diff"`：调 `render_diff(ui, display, p)`：`path` + `+added −removed` 徽标；逐行 `sign`：`+` 用 `p.diff_add_bg`，`-` 用 `p.diff_del_bg`，空号/上下文透明；显示旧/新行号 + `text`（等宽，`ui.painter()` 画背景条或 Frame 包裹）；超 60 行折叠。
  - `"shell"`：`$ command`、stdout、stderr（err 色）、退出码（0→ok 色，非 0→err 色）。
  - `"ask"`：question / options / answered+answer。
  - `"todo"`：`todos` 数组每项（取 `content`/`text`/`title` 任一，`done`/`completed`/`status=="completed"` → ☑ 否则 ☐）。
  - `"search"`：`query`/`provider`/`depth` + `items`（title/url/snippet 或按 JSON 字段取，逐条列出）。
  - `"image"`：显示占位 `[图片]`（不解码 base64）。
  - 其它 / Null：显示 `tb.progress`（运行中）与 `output`（截断 4000 字符 + "显示全部"开关），等宽小字。
- `render_diff(ui, display, p)` 独立公开（供 diff 展示复用）。

**`ui/chat_perm.rs`**

- `render_perms(ui, p)`：`with(|s| s.perm_asks.clone())`；为空直接返回。取第一条：卡片 `p.card` + 边框 `p.warn`/`p.accent`；标题「需要你的授权」+ 工具名 + 风险徽标（`risk` 字符串着色：shell/exec/danger→err，write/delete→warn，其余 muted）；`reason`；`path`（等宽、截断、hover 显示全路径）；`diffPreview`（非空则等宽代码块）；按钮行：**允许一次**（`events::answer_permission(&callId, "once")`）、**始终允许**（`"always"`）、**拒绝**（`"deny"`）；多条时显示「还有 N 个待处理」。跨会话的条目在标题旁标注会话 id 前 8 位。
- `render_ask(ui, p)`：`st.ask` 为 None 返回。卡片：问题文本；`options` 逐个按钮点击即 `events::answer_question(&call_id, opt)`；另有单行自由输入（文本存 `ui.data_mut` temp，key 含 call_id）+ 提交按钮。
- `render_plan(ctx, ui, p)`：`st.plan` 为 Null 或 `!active` 且无 versions → 返回。卡片：标题「计划审阅」+ 版本徽标（`versions` 每项 `{version, markdown, status: pending|approved|changes_requested, feedback, created_at, updated_at}`，高亮 current 版本）；渲染当前版本 `markdown::render`（放在带最大高度的 `ScrollArea::vertical().max_height(260.0)` 里）；若 `status=="changes_requested"` 显示 feedback；按钮：**批准并开始执行**（`POST /api/sessions/{sid}/plan/approve`，空 body `{}`）、**提出修改**（展开多行输入，提交 `POST .../plan/changes {feedback}`，非空才可点）、**退出计划模式**（`POST .../plan/exit`）；请求成功后 `events::load_plan()` 并 toast，失败 toast_err（409=有 turn 在跑）。计划模式开关本身在 composer。

### 4.3 `ui/composer.rs` → `pub fn render(ui: &mut egui::Ui, p: &Palette)`

- 外框：`p.card`/`p.bubble_asst` 圆角 12 卡片。
- 附件 chips 行（`st.atts`，可移除；右侧「＋ 附件」按钮 → `rfd::FileDialog::new().pick_files()` → 读文件 → `net::upload_attachment(name, bytes)` → 成功后 push `Att::from_json(resp)` 并 toast；也支持 `ui.ctx().input(|i| i.raw.dropped_files)` 拖放上传）。
- 多行输入 `TextEdit::multiline(&mut st.input).desired_rows(2).desired_width(f32::INFINITY).frame(false).hint_text(...)`；`st.focus_input` 时 `request_focus()` 并清零。
  Enter 发送 / Shift+Enter 换行 / Ctrl+Enter 也发送：`let enter = ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift);` 当 `resp.has_focus() && enter && !st.busy_or_not?` → `events::send_current()`；**输入法组词期间的 Enter 不能触发发送**：用 `ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Ime(_))))` 或检测 `!i.ime_enabled_composing`（以 egui 0.38 实际 API 为准，注释说明）。
- 底部工具行（`horizontal_wrapped`）：
  - 模型选择：按钮显示 `model_label(&st.models, &st.model_sel)`，点击开 `egui::ComboBox` 或弹出菜单列出 `st.models`（label + provider + context/thinking/vision 标记）；选中写 `st.model_sel` 并 `events::patch_config({"model": ...})` + 持久化 pref。
  - 权限模式：三个 `widgets::pill`：`ask` 每次询问 / `ws` 工作区内自动 / `full` 完全权限（i18n 无 key 就按 `is_zh()` 写）；切换写 `st.perm_mode`（发给 /chat，不必写 config）。
  - 思考强度：当 `model_thinking(&st.models, &st.model_sel)` 时显示 0..=3 滑块/分段（`st.think_lvl`）。
  - 计划模式：toggle pill（`st.plan_mode`）。
  - 发送 / 停止：`st.busy` 时显示「■ 停止」（`events::interrupt()`），否则「➤ 发送」（`events::send_current()`，禁用条件：文本与附件都空）；旁边小字：`Ctrl+K` 提示、字符数。
- 输入框为空且无会话/无消息时不需要特殊处理（欢迎态在 chat_flow）。

### 4.4 `ui/cmdk.rs` → `pub fn window(ctx: &egui::Context, p: &Palette)`

- `egui::Modal` 或顶部居中的 `egui::Window`（`st.palette_open` 为真时由 `App` 调用）；单行搜索框自动聚焦（`st.palette_q`，上下键切换 `st.palette_idx`，Enter 执行，Esc 关闭由内核处理也可以自己清 `palette_open`）。
- 命令列表（`items(&AppState) -> Vec<CmdItem>`，可按 `st.palette_q` 模糊子串过滤，title+keywords 匹配）至少包含：
  - 新对话、打开设置各 tab（g 通用/s 供应商/…）、切换主题（浅色/深色/跟随系统）、归档/取消归档当前会话、分叉当前会话、重命名当前会话、删除当前会话（确认框）、压缩上下文（`POST /api/sessions/{id}/compact`）、刷新会话列表、打开插件/自动化/团队/使用统计页、打开手机配对、退出应用（`ctx.send_viewport_cmd(ViewportCommand::Close)`）、以及切换模型（各 `st.models` 条目）、切换权限模式、打开最近 N 个会话。
- 执行后关闭面板（`st.palette_open=false`）并清空 query。

### 4.5 `ui/settings.rs` → `pub fn window(ctx: &egui::Context, p: &Palette)`

- `st.settings_open` 为真时由 `App` 调用；`egui::Modal` 大面板（约 940×640）：左侧 21 个 tab 列表（当前 `st.settings_tab`，可在 `st.settings_tab` 直接切换），右侧可滚动内容区，右上角关闭按钮（`st.settings_open=false`）。
- tab 顺序与 id 对齐 Web UI（`crates/ui/src/pages_misc.rs`）：`g` 通用、`s` 供应商/模型、`v` 语音、`net` 网络/搜索、`a` 外观、`bg` 背景、`n` 通知、`m` MCP、`p` 提示词、`ws` 工作区、`phone` 手机配对、`mem` 记忆、`u` 用量、`d` 数据/归档、`arch` 归档、`ab` 关于……（以 `pages_misc.rs` 的 21 个 tab 定义为准，名字用 `i18n::t` 或 `is_zh()` 文案；分组可参考 `s_base`）。
- 全部读写都走现有 API（参考 `crates/ui/src/pages_misc.rs`、`settings_core.rs`、`models_page.rs`、`memory_skills.rs`、`prompt_archive.rs`、`voice.rs`、`crates/ui/src/settings.rs` 的字段映射）：
  - 配置读写：`GET /api/config`（`st.config`，snake_case）；修改用 `events::patch_config(json!({...}))`（部分合并；打码值 `sk-…`/`••` 不回传）。`st.config` 在 PATCH 返回后由 `events::patch_config` 合并回状态（若返回体不带完整 config，则本地先乐观写入 `st.config`）。
  - `s`：`GET /api/providers`、`POST /api/providers/test`、`GET /api/providers/{id}/models`，编辑 `config.providers`（增删改：id/name/kind/base_url/api_key/models…）→ `PATCH /api/config {providers: [...]}`；模型启用/禁用、上下文、vision/thinking 能力等。
  - `phone`：`GET /api/pairing` → `{host, port, name, link, svg, remoteEnabled, allowedHosts}`；用 `qr::paint(ui, &link, 200.0)` 画二维码 + 显示 link/host/port 与复制按钮 + 远程开关（`PATCH /api/config {remote_enabled:...}` 若存在；以 `_api_contract.md` 与 config 为准）+ 刷新按钮。
  - `ab`：版本（`st.status.version`）、数据目录（`/api/environment` 或 status 中的 home）、检查更新/链接（用 `util::open_external` 打开 GitHub 页）等。
- 小控件用 `widgets::row/input_single/input_secret/pill/collapsible`；密文字段用 `input_secret`。每个 tab 自己管加载/保存状态（`OnceLock<Mutex<...>>`），保存成功 toast。

### 4.6 其他页面（每个都是 `page(ui, p)` / `usage::render(ui, p)`，整页可滚动）

- **`plugins.rs`**：`GET /api/plugins`（列出已装插件/扩展：名称、说明、状态、启用开关、详情、配置字段如有）+ 启停（按 `_api_contract.md` 的 plugin 端点/或 `PATCH /api/config`）+ 刷新；参考 `crates/ui/src/pages_auto_plugins.rs` 与 `crates/ui/src/pages_misc.rs` 中 plugins 部分。
- **`automation.rs`**：`GET /api/schedule`（定时/自动化任务列表：名称、cron/间隔、下次运行、启用状态、最近运行结果 `GET /api/schedule/runs`），新建/编辑（`POST /api/schedule` / `PATCH /api/schedule/{id}`：名称、提示词、cron 或间隔、工作区、模型…以 `_api_contract.md` §schedule 字段为准）、立即运行（`POST /api/schedule/{id}/run`）、删除（`DELETE`，确认框）；参考 `crates/ui/src/pages_auto_plugins.rs`。
- **`team.rs`**：团队大纲页：`GET /api/team-outline` → 大纲文本（markdown/JSON，按返回结构渲染/编辑），`PUT /api/team-outline` 保存；`GET /api/agents/defs` 列出代理定义（作用域 user/project、名称、描述、模型、工具、启用），支持新建/编辑/删除（`POST /api/agents/defs`、`DELETE /api/agents/defs/{scope}/{id}`）与立即运行（`POST /api/agents/defs/run`）；参考 `crates/ui/src/pages_team.rs` 与 `_api_contract.md`。
- **`usage.rs`**：使用统计页：`GET /api/usage`（若返回 404/空则）回退到聚合 `GET /api/sessions` 的 usage 字段（参考 `crates/ui/src/usage_page.rs`：按模型/按天汇总 tokens、缓存、费用估算、会话数）；画表格/条形图（egui 自绘）。

---

## 5. 验证

```bash
cargo check -p parable-desktop            # 类型检查（Linux 无头可跑）
cargo test  -p parable-desktop            # 单测：事件状态机 apply_event / StoredMessage 解析 / markdown / qr / i18n …
cargo build -p parable-desktop            # 完整二进制（Linux 上链接若受 btls/系统 OpenSSL 影响见下方注）
xvfb-run -a ./target/debug/parable-desktop --smoke-frames 40   # 无头起窗 + 画 40 帧 + 自动退出（验证 harness 启停、字体加载、首帧渲染不崩）
```

- 真实模型对话冒烟依赖有效供应商 key；无 key 时可用单元测试 / 接口层测试覆盖：`events.rs` 的 `apply_event` 单测（流式文本/思考/工具/权限/提问/计划/取消/统计）、`parse_stored_messages` 单测，
  以及针对进程内 harness 的接口层测试（启动 `backend::start` 后调用 `net::get("/api/config")`、`/api/sessions`、`/api/models`、`/api/status`、`/api/pairing` 等）。
- 已知限制：
  - 图像附件/工具图片只显示占位信息（不解码 base64 内嵌图）；
  - 终端（term.*）/接管（takeover.*）/子代理事件只做最基础展示（不弹独立面板）；
  - Markdown 中的链接做高亮但点击仅在独立 URL 行（或由命令面板/外部按钮）打开；完整渲染以内嵌 `markdown::render` 为准；
  - 毛玻璃/无边框/托盘/自动更新不在本版；
  - Linux 开发构建默认关闭 `opencode-free` 可选 feature（OpenCode 免费通道不可用）；Windows 构建不受影响。