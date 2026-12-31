# 架构说明

面向二次开发。后端是 `crates/harness`（Rust/axum）；前端自 0.6 起改为 **Rust → WebAssembly 单页应用**
（`crates/ui`，由 `scripts/build-ui.sh` 编到 `web/pkg/`），`web/index.html` 只剩视觉层（CSS）与静态 DOM 壳、
外加一个加载 `/pkg/app.js` 的 module script。视觉层（CSS/静态 DOM）仍是既定资产，不要重写；
JS 行为已逐段移植成 Rust，详见 `docs/rust-ui-porting.md`。以下是后端与接线的模块边界。

---

## 1. 事件契约（前后端唯一接口）

所有状态变化经 `EventHub`（`tokio::sync::broadcast`）fan-out 到每个 SSE 连接。
事件形如 `{type, sessionId, seq, ts, ...payload}`，`seq` 单调递增。

| type | payload | 前端动作 |
|---|---|---|
| `hello` | — | 握手，确认管道存活 |
| `session.start` | `title, workspace` | 建侧栏项，进入 chat 态 |
| `turn.start` | `turnId, model` | 建助手消息壳 |
| `reasoning.delta` | `text` | 追加进 `.th` 思考块（流式时保持展开） |
| `text.delta` | `text` | `swrite()` 增量写入 `.ab` |
| `tool.call` | `callId, tool, title, args` | 建工具卡片（`.ec`），置为运行中 |
| `tool.progress` | `callId, chunk` | shell 的流式输出 |
| `tool.result` | `callId, ok, title, display, output` | `fillToolCard()` 按 `display.kind` 渲染 |
| `permission.request` | `callId, tool, path, risk, diffPreview` | 在卡片上展开 `.pm` 三按钮面板 |
| `permission.resolved` | `callId, decision` | 收起面板 |
| `question` | `callId, question, options` | 展开提问输入框 |
| `status` | `turns, steps, tps, tokens{}, context{}` | 更新底部三栏 + 三个弹层 |
| `turn.end` | `ms, usage, stopReason` | `foldFlow()` 折叠成「已工作 Xs」 |
| `error` | `message, fatal` | 非致命进消息流，致命进 toast |

`display` 是工具卡片的结构化渲染载荷，`kind` 取 `read | diff | shell | ask | todo | plain`。
它随 `tool.result` 下发，也随消息持久化（`StoredMessage.displays`），这样重开会话能还原当时的卡片。

---

## 2. 模块边界

### `agent.rs` — 循环
```
loop {
  estimate_request() → 发 status
  provider.stream_chat(req) → 消费 StreamChunk
  累积 text/think/tool_calls → 推 history
  若有 tool_calls:
    只读工具 tokio::spawn 并行，写类严格串行
    每个工具：ToolCtx::authorize() → Registry::execute()
    全部结果合成「一条 user 消息」回填（Anthropic 要求）
  否则 break
}
```
- **取消**：`CancellationToken`，`tokio::select!` 穿插在流消费里
- **只读可并行**：`read_file / glob / grep / list_dir / web_fetch`
- **写类串行**：避免并发写冲突

### `provider/` — 协议适配
中立格式 `Msg::{User,Assistant}` + `AsstPart::{Text,Thinking,ToolUse}` + `UserPart::{Text,ToolResult}`。
每个 provider 负责转成自己的 wire format：

- `anthropic.rs`：`content_block_start/delta/stop`，`input_json_delta` 累积成完整 args，
  `signature_delta` 存 thinking 签名（回放 thinking 块必须带签名，否则丢弃该块）
- `openai.rs`：`chat/completions` 与 `responses` 两个变体共用 `OpenAiBase`，
  容忍 `reasoning_content` / 缺 `id` 等第三方差异

**流式生命周期**：`resp.bytes_stream()` → spawn 任务 → `mpsc` channel → `ReceiverStream`。
这样返回的 stream 是 `'static`，规避 reqwest stream 的生命周期推断问题。

### `tools/` — 执行与安全边界
所有路径经 `fs::resolve_within()`：`..` 归一化后必须落在工作区内，已存在路径再 `canonicalize()`
复查符号链接逃逸。工具返回 `ToolOutcome{ok, title, display, for_model}` ——
`title` 给卡片折叠行，`display` 给前端渲染，`for_model` 给模型（长输出截断但保留头尾并注明）。

### `permission.rs` — 网关
`auto_allow(mode, tool, path, workspace)` 先查规则表（`permissions.toml`），未命中再按 mode 判定。
需确认时 `oneshot` channel 挂起该 tool_call，HTTP `POST /api/permission` 唤醒。
`始终允许` 写规则表；5 分钟超时按拒绝；每次决策进 `logs/audit-<date>.jsonl`。

### `plugin.rs` — 自建工具 / 插件
清单存放在 `~/.parable/plugins/<id>/plugin.json`：斜杠命令 `commands`、可调用工具
`tools`、追加到 system prompt 的 `prompt`。`tools[]` 既可以给 shell `command` 模板
（`{{args.x}}`），也可以给内联 `code` + `language`；后者由 `PluginStore::write_script`
落到 `<plugin>/scripts/`，清单同时记录生成的 `command` 与 `script` 路径。运行时
`run_plugin_tool` 对脚本走“解释器 + 独立 argv”，参数 JSON 放 `PARABLE_TOOL_ARGS`；
`Registry.plugin_tools` 是 `RwLock`，`plugin_admin` 成功后调用 `reload_plugins()`
并清 schema memo，因此 agent 新建的工具在同一 turn 的下一步就能调用。斜杠命令与
prompt 段仍在下一 turn 生效。

---

## 3. 鉴权

- 服务绑定 `127.0.0.1:0`（随机端口），每次启动生成 32 位 token
- `check_auth()` 在每个 handler 顶部执行，接受 `X-Parable-Token` 头或 `?token=` 查询（SSE 需要）
- `GET /` 注入 `window.__PARABLE_TOKEN`，前端所有 `fetch` 带头
- API Key 只在 `config.rs` 内流转，`get_config` / `get_providers` 输出前 `mask_key()`
- `merge_provider()` 收到含 `…`/`•` 的 key 会跳过写入，避免掩码回传覆盖真实密钥

---

## 4. 前端（Rust/WASM）

`crates/ui`（crate `parable-ui`，`cdylib`）编译为 `wasm32-unknown-unknown`，经
`wasm-bindgen --target web` 输出 `web/pkg/app.js` + `web/pkg/app_bg.wasm`，由 `web/index.html`
末尾的 `<script type="module">` 加载。依赖版本与根 `Cargo.lock` 精确对齐
（`wasm-bindgen =0.2.130` / `wasm-bindgen-futures =0.4.80` / `js-sys =0.3.107` / `web-sys =0.3.107`）。

| 层 | 文件 | 说明 |
|---|---|---|
| 内核 | `dom.rs` `util.rs` `i18n.rs` `icons.rs`(+`icons_data.rs`) `settings.rs` `api.rs` `ui_kit.rs` `state.rs` | DOM 助手、转义/JSON 取值、i18n 表(zh/en)、61 个 SVG 图标、设置状态机、`/api/*` fetch 与 SSE 封装、toast/confirm/prompt/弹层/页面路由、跨模块全局状态（`gcell!` 宏） |
| 启动 | `boot.rs` `lib.rs` | 按旧源码顺序调用各模块 `init()`，再异步：`GET /config` → 设置合并 → `apply` → 连接 SSE → 加载会话/模型/服务器状态 |
| 功能模块 | `md.rs` `stream.rs` `chat_msg.rs` `tools_ui.rs` `chat_perm.rs` `chat_queue.rs` `events.rs` `chat_run.rs` `image.rs` `msg_edit.rs` `voice.rs` `sidebar.rs` `session.rs` `session_ops.rs` `cmdk.rs` `settings_core.rs` `mcp.rs` `pages_misc.rs` `models_page.rs` `memory_skills.rs` `prompt_archive.rs` `usage_page.rs` `pages_auto_plugins.rs` `pages_team.rs` `dk_panel.rs` `sp_core.rs` `sp_git.rs` `sp_browser.rs` `sp_sidechat.rs` `sp_agent.rs` `select_enh.rs` `workspace.rs` `plan.rs` `shell_init.rs` | 一一对应旧 `web/index.html` 的 `<script>` 函数段，逐段机械移植；`init()` 负责旧顶层语句的接线 |

接线要点：

- 鉴权：`api::init_token()` 读取页面注入的 `window.__PARABLE_TOKEN`，`api::req/get/post/...` 自动带 `X-Parable-Token`；
  SSE 用 `/api/events?token=`。
- 事件：`events::connect_events()` 用 `EventSource` 封装建流，`events::dispatch(ev)` 按 `ev.type` 路由
  （`text.delta` → `stream::swrite`、`tool.call`/`tool.result` → `tools_ui::tool_card/fill_tool_card`、
  `permission.request` → `chat_perm::show_perm_panel`、`status` → `events::apply_status` 等）。
- 静态资源：harness `server.rs` 的 `/pkg/{file}` 路由只放行 `app.js`（`text/javascript`）与 `app_bg.wasm`
  （`application/wasm`），优先读磁盘 `web/pkg/`，缺失时回退到 `include_str!`/`include_bytes!` 内嵌副本；
  HTML 的 CSP 追加 `'wasm-unsafe-eval'` 才允许 WebAssembly 实例化。
- 页面壳：`web/index.html` 由 `scripts/gen_ui_shell.py` 从原单文件 `web/index.html` 生成（CSS 与 `<body>`
  原样保留，内联 `<script>` 整体移除）。
- 构建：`scripts/build-ui.sh`（`CARGO_TARGET_DIR=target-ui cargo build -p parable-ui --target wasm32-unknown-unknown --release -j1`
  + `wasm-bindgen --target web --no-typescript --out-dir web/pkg --out-name app`）。
- 思维导图（`web/mm/*.js`）：**未移植到 Rust，仍以静态 JS 留在仓库**（`/mm/{file}` 白名单路由与既有测试不变）。
  旧前端里 MM 画布实际已被团队大纲取代——`legacy-js.txt` 全文没有任何 `MM.app.mount` 调用，只有
  `MM.app.unmount / refreshTeam / onSse` 的防御式判断（`if (window.MM && MM.app ...)`）；新壳因此不再
  引入 `/mm/*.js`（旧壳里的 5 条 `<script src="/mm/...">` 已随内联脚本一起去掉），团队大纲由
  `pages_team.rs` 的 `to_mount / to_render` 纯 Rust 实现。`ui_kit::go` 离开 team 页时仍保留一句
  `try{window.MM&&MM.app&&MM.app.unmount&&MM.app.unmount()}catch(e){}`，对没有 MM 的新壳是 no-op。
- 冒烟验证（2026-12-27，Linux + headless Chromium 1280×820）：真实 harness（`parable --workspace ... --port 7799 --token ...`）
  挂载新壳后 `window.__PARABLE_UI === 'rust'`，`pageerror` 0 条、控制台错误仅离线环境下 GitHub release 检查的 403；
  设置页 21 个标签页（含 `phone` 配对二维码）、插件 / 自动化 / 团队三整页、新对话 / 回聊天页 / 附件 /
  命令面板 / 侧栏面板初始态均渲染正常。

`window.__PARABLE_TOKEN` 或 `?token=` 都可作为凭据来源，便于浏览器调试；`window.__PARABLE_UI === 'rust'`
可用于确认当前承载的是 Rust/WASM 前端。

---

## 5. 原生桌面端（`crates/desktop`，egui / eframe 0.38）

`crates/desktop`（crate `parable-desktop`，bin `parable-desktop`）是**纯 Rust GUI 桌面端**——不加载任何
WebView / HTML / CSS / JS，直接以 egui 0.38 + eframe 0.38（glow 后端）绘制界面。它与 `crates/app`（Tauri 壳）、
`crates/ui`（WASM 前端）并列，共享同一套 `/api/*` 契约，**不重写** agent 循环 / 工具 / 会话存储。

### 进程模型

```
main.rs (clap: --port --workspace --token --smoke-frames)
  └─ backend::start(workspace, port, token) → Harness { port, token, rt }
        ├─ Config::ensure_home() / load()           （空 workspace 回退 ~/.parable/workspace）
        ├─ tokio Runtime (2 worker)
        └─ rt.block_on(harness::server::serve(token, Arc<RwLock<Config>>, port))  // 127.0.0.1 随机端口
  └─ eframe::run_native → ui::App::new(cc, smoke_frames)
         ├─ events::boot()      GET /config → SSE pump → /models · /status · /sessions → 恢复上次会话
         ├─ net::spawn(...)     HTTP 请求都走共享 runtime，完成后 ctx.request_repaint()
         └─ 窗口关闭 → Harness::shutdown()（rt.shutdown_timeout，中断运行中的 turn 并停掉服务）
```

- 鉴权：`X-Parable-Token` 头（`net.rs` 自动附带）；SSE 用 `/api/events?token=&since=<last_seq>`。
- 断线重连：`sse.rs` 退避 400ms→4s 重连，按 `last_seq` 续传；收到 `events.lost` 时 toast 并重拉消息/会话列表。
- 纯逻辑状态机 `events::apply_event(&mut AppState, &Value)` 与网络 I/O 解耦，有 9 个单测覆盖
  （流式文本/思考、工具生命周期、seq 去重、跨会话隔离、自动绑定新会话 sid、权限/提问/计划事件、取消提示、
  实时统计与错误、`parse_stored_messages` 折叠 tool_result）。

### 前端模块

| 层 | 文件 | 说明 |
|---|---|---|
| 内核 | `state.rs` `events.rs` `net.rs` `sse.rs` `backend.rs` `theme.rs` `i18n.rs` `qr.rs` `util.rs` | `AppState` 全局互斥（`with`/`with_mut`）、事件归约 + 会话操作编排、HTTP 客户端、SSE 泵、进程内 harness、CJK 字体 + 深浅主题 + `Palette`、zh/en 文案（复用 `crates/ui/src/i18n.json`，缺失 key 用 `t_or`）、配对二维码、工具函数 |
| UI 内核 | `ui/mod.rs` `ui/widgets.rs` `ui/markdown.rs` `ui/statusbar.rs` | 顶栏 / 侧栏面板 / 底部状态栏 / CentralPanel 分发 + 浮层（设置、命令面板、统计、确认、toast）、通用控件、Markdown 渲染（标题/围栏代码/表格/引用/列表/行内样式）、统计浮层 |
| 页面 | `ui/sidebar.rs` `ui/chat_flow.rs` `ui/chat_msg.rs` `ui/chat_tools.rs` `ui/chat_perm.rs` `ui/composer.rs` `ui/cmdk.rs` `ui/settings.rs` `ui/plugins.rs` `ui/automation.rs` `ui/team.rs` `ui/usage.rs` | 侧栏会话列表 / 聊天流 / 消息与附件 / 工具卡片与 display 渲染（read·diff·shell·ask·todo·search·image）/ 权限审批·提问·计划审阅 / 输入框（IME 安全 Enter、模型、权限模式、思考强度、附件、拖放）/ Ctrl+K 命令面板 / 设置 21 tab + 手机配对二维码 / 插件页 / 自动化页 / 团队大纲 + 智能体定义 / 使用统计 |

### 与其他 crate 的关系

- 依赖 `harness`（路径依赖）：`windows` 目标默认特性（含 `opencode-free`/wreq/BoringSSL）；
  **非 Windows 目标**用 `default-features = false`，`harness` 里仅 Windows 可用的模块（Office 文档工具 `docs`、
  桌面抓屏 `desktop::encode_png`、`cmd /C raw_arg` 等）以 `#[cfg(windows)]` / 桩函数隔离，使 Linux 上可
  `cargo check/build/test` 桌面端（Linux 上 `opencode-free` 通道与 Office/抓屏工具返回「仅 Windows」错误；
  Windows 构建行为不变）。
- `crates/app` 与 `crates/ui` **未改动**。
- egui/eframe 固定在 0.38（`glow` + `x11` + `wayland` + `default_fonts` + `clipboard` + `links`）；
  各依赖版本内联在 `crates/desktop/Cargo.toml`。egui 0.38 的 API 与旧教程差异（`eframe::App::ui`、`egui::Panel`、
  `Ui` 无 `input/data_mut` 等）记在 `crates/desktop/README.md`。

### 验证

- `cargo check -p parable-desktop --all-targets` / `cargo build -p parable-desktop`（Linux）。
- `cargo test -p parable-desktop`：内核单测（`events.rs` / `markdown.rs` / `qr.rs` / `i18n.rs` 等）+ `tests/backend_smoke.rs`
  （在测试进程内启动真实 harness（临时 `PARABLE_HOME`），走 `/api/config`、`/api/status`、`/api/models`、`/api/sessions`、
  `/api/pairing`、`POST /api/session/new`、`PATCH`/`DELETE`、401 鉴权、未知路由报错、SSE `hello` 帧，
  并把合成 SSE 帧灌入 `sse::handle_event` 验证流式 → 工具 → 权限 → `turn.end` 的完整状态机与后续刷新，最后验证
  shutdown 后端口关闭）。
- xvfb 渲染冒烟：`xvfb-run -a target/debug/parable-desktop --smoke-frames 40`（`--smoke-frames N` 自动渲染 N 帧后关窗并停 harness）。
- Windows 实机运行 / 安装包由发布流程另行验证。
