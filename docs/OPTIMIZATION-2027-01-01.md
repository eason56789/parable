# Parable 优化交付报告（2027-01-01）

范围：前端 WASM 体积与构建管线、前端运行时开销、静态资源 HTTP 交付、后端阻塞 IO / 内存回收、运行时只读审计与修复。
工作树：`D:\Parable\workspace\parable-rust`（v0.5.58，无 .git 快照）。

## 一、实测前后对比（总表）

| 指标 | 优化前 | 优化后 | 变化 |
|---|---:|---:|---:|
| `web/pkg/app_bg.wasm` 原始字节 | 6,449,168（6298 KB） | 2,526,958（2468 KB） | **−60.8%** |
| └ code section | 4,554,716 | 2,133,889 | −53.2% |
| └ custom:name（调试符号名） | 1,351,678（21%） | 0（已移除） | −100% |
| └ data section | 507,772 | 356,916 | −29.7% |
| wasm gzip / brotli | 1527.3 KB / 973.5 KB | 795.8 KB / 598.4 KB | −47.9% / −38.5% |
| wasm `WebAssembly.compile`（node，5 次均值） | 10.1 ms | 5.2 ms | −48.5% |
| `web/pkg/app.js` | 90,140 | 85,403 | −5.3% |
| `parable-app.exe`（release 原生，target/release） | 103,775,042（99.0 MB） | 45,959,680（43.83 MB） | **−55.7%** |
| `parable.exe`（harness headless bin，新构建） | — | 36,405,248（34.72 MB） | — |

### HTTP 实测（release `parable.exe`，隔离 `PARABLE_HOME`，端口 7799）

| 请求 | 优化前（7789，旧构建） | 优化后（7799，新构建） |
|---|---|---|
| `GET /pkg/app_bg.wasm` | 6,449,168 B，24.2 ms，`no-store`，无 ETag，带 gzip 仍 6.4 MB | 2,526,958 B，15.5 ms，`no-cache` + 强 ETag，`If-None-Match` → **304（0 B）**；`gzip` → 808,791 B 且解压校验一致；`Vary: Accept-Encoding` |
| `GET /pkg/app.js` | 90,140 B，`no-store` | 85,403 B，`no-cache` + ETag，304 生效；gzip 12,834 B |
| `GET /mm/core.js` | 60,536 B，`no-store` | 60,536 B，`no-cache` + ETag，304 生效；gzip 15,882 B |
| `GET /`（index.html） | 312,428 B，13.1 ms，`no-store`，无压缩 | 312,428 B，1.9 ms，仍 `no-store, must-revalidate`（带 token 的个性化 HTML 不做 ETag/缓存）；gzip → **79,707 B（−74.5%）**，`Vary: Accept-Encoding` |
| `GET /mm/style.css` | 63,394 B，`no-store` | 63,394 B，`no-cache` + ETag + 304；gzip 11,619 B |
| `GET /api/status` | 200 | 200（API 不受影响） |

> 服务端对 `/pkg/*`、`/mm/*`、`/` 按 `Accept-Encoding: gzip` 返回压缩体；未加全局压缩中间件（`/api/*/events` 的 SSE 流不受影响）。

## 二、改动清单

### A. 构建管线与体积（`Cargo.toml`、`scripts/build-ui.sh`、`web/pkg/*`）

- 根 `Cargo.toml` 新增 `[profile.ui-release]`（`inherits = "release"`，`opt-level = "z"`、`lto = true`、`codegen-units = 1`、`panic = "abort"`、`strip = true`、`debug = false`）；新增 `[profile.release]`（`lto = "thin"`、`codegen-units = 1`、`strip = "symbols"`，原生构建不降 opt-level、不 panic=abort）。
- `scripts/build-ui.sh`：改用 `--profile ui-release`；`wasm-bindgen` 加 `--remove-name-section --remove-producers-section`；检测到可用 `wasm-opt` 时自动 `-O1`（`WASM_OPT_LEVEL` 可覆盖），产物必须通过 `WebAssembly.validate` 且更小才替换，否则保留 wasm-bindgen 产物。
- 产物已用最终源码重建：`web/pkg/app_bg.wasm` 2,526,958 B、`web/pkg/app.js` 85,403 B；`WebAssembly.validate=true`，`app.js` 导出（`start` / default init / `app_bg.wasm` URL）与 ESM 语法校验通过。

### B. 前端运行时（`crates/ui/src`）

| 文件 | 改动 |
|---|---|
| `i18n.rs` | 去掉每次 `t()/t_arr()/pg()` 对整份 i18n.json（~2000 条字符串的 `Value` 树）的深克隆：改为 `with_l`/`with_pg` 闭包内共享 `&Value` 查表，只克隆命中项；公开签名与回退语义不变（1125 处调用点零改动） |
| `settings.rs` | 新增廉价只读访问器 `lang()`（只克隆 1 个 String）与 `with(|s| ...)`（借用不克隆整个 ~100 字段 Settings）；`s()/set_s()/take_s()` 不变 |
| `boot.rs` | `async_main` 启动时 `/config` 由串行请求两次改为一次；删除与 `dom_interval()` 重复的第二个 60s 会话时间刷新定时器 |
| `stream.rs` | 流式分块 `iwrite()` 与 `inline()` 每块/每次写入的 `settings::s()` 整表克隆改为 `settings::with` 借用 |
| `pages_misc.rs` | 设置→服务端页 1s 状态轮询定时器由“句柄丢弃”改为 `gcell srv_poll` 单例：重入先清旧、面板 detach 自清（原先每进一次页面累积一个空转定时器并拖住旧 DOM） |
| `dk_panel.rs` | 5s 轮询（每轮 3 个 GET）改为仅在停靠面板展开（`dk_tab().is_some()`）且页面可见时执行，原先面板关着也常驻轮询 |
| `api.rs` | 请求超时定时器改为只清理本请求自身的 id（原 `KEEP_TIMERS.drain(..)` 会误清并发在途请求的超时兜底），删除死字段 `tid_holder` 与全局列表 |

### C. 静态资源 HTTP 交付（`crates/harness/src/server.rs`、`crates/harness/Cargo.toml`）

- `pkg_asset` / `mm_asset`：嵌入字节 `Bytes::from_static` 零拷贝（原每次请求 `include_bytes!(...).to_vec()` 拷 6.4MB）；磁盘优先路径按 `(mtime, len)` 进程内缓存，冷读走 `spawn_blocking`（原 async handler 内同步 `fs::read` 整个 wasm）。
- `/pkg/*`、`/mm/*`：强 ETag（SHA-256 前 16 字节 hex）+ `If-None-Match` → 304；`Cache-Control: no-cache`；`Vary: Accept-Encoding`；按 `Accept-Encoding: gzip` 返回 gzip 体（OnceLock 缓存）。
- `/`（index）：保持 `no-store, must-revalidate` + `Pragma: no-cache`（含 token 的个性化 HTML 不做 ETag/缓存），新增 gzip（anon/auth 两版缓存，不每请求重压缩 300KB）。
- `crates/harness/Cargo.toml` 新增 `flate2 = "1"`（lock 内已有 1.1.11，离线解析）。

### D. 后端阻塞 IO 与内存回收（`crates/harness/src`）

- `server/routes/files.rs`：`fs_tree`、`fs_file`、`fs_browse`、`fs_search`、`git_status`、`git_diff`（git 子进程 + `wait_with_output`）及附件/图片上传落盘（`create_dir_all` + `fs::write`，上限 20MB）全部移入 `tokio::task::spawn_blocking`，不再阻塞 axum worker。
- `agent.rs` 新增 `forget_stats(session_id)`；`server/routes/sessions.rs` 的 `delete_session` 与 `clear_all_sessions` 删除成功后同步 `stats` 表，修复内存统计表随历史会话只增不减。

### E. 只读审计（Top 15，未全部落地项见下节）

审计报告：`C:\Users\Admin\AppData\Local\Doubao\User Data\Default\.doubao\agent_mode\workspace\parable-opt\audit-runtime.md`（Top 1/2/3/4/6/7/8/13 已在本轮修复）。

## 三、验证

- `cargo check -p parable-ui --target wasm32-unknown-unknown --profile ui-release --target-dir target-ui` → exit 0。
- `cargo build -p parable-ui --target wasm32-unknown-unknown --profile ui-release` + `wasm-bindgen` + `wasm-opt -O1` → 产物校验通过（上表数字）。
- `cargo test -p harness --lib` → **625 passed; 0 failed**（33.54s），含 S3 新增的 ETag/304/gzip/Vary/index no-store 测试。
- `cargo build --release -p app --bin parable-app` → exit 0，45,959,680 B；`cargo build --release -p harness --bin parable` → exit 0，36,405,248 B。（profile 变更后首次全量重建约 12.7 分钟，后续增量构建恢复正常。）
- 实跑 release `parable.exe`（`PARABLE_HOME` 指向测试目录、`--port 7799`）做 HTTP 探针（`verify_http.js`）：静态资源字节/耗时/响应头/304/gzip 往返全部通过；`/api/status` 200。

## 四、未做 / 后续建议

1. 原生 release 体积还能再压：`parable-app.exe` 43.8 MB 中仍含完整 `harness` 依赖（wreq/BoringSSL、rusqlite bundled、office 文档库等）；本轮只开了 thin LTO + strip，未改依赖 feature。
2. `crates/ui/Cargo.toml` 的 `web-sys` feature 列表未裁剪（收益小，风险是编译错误）。
3. 前端仍有约 191 处 `settings::s()` 整表克隆（多为 `settings::s().lang == "zh"` 只读比较），可逐文件机械替换为 `settings::lang()` / `settings::with`；`state::atts()` / `state::convs()` 同样每次深克隆 `Vec<Value>`，可加闭包只读访问器。
4. 审计未落地项：`sp_browser.rs` 每标签 6s 截图自循环（隐藏 12s）、`sp_core.rs` 1s `apply_rect` 常驻定时器、`pages_misc.rs` 语音安装 1s 整页 `render_voice_page`、`events.rs` 工具进度每条事件整段文本重建 + 强制布局、SSE 重连退避封顶 6s 无上限（建议指数退避）；`session.rs` `list()` 仍为 async 内同步目录遍历（可 `spawn_blocking`）。
5. `index` 未做 ETag/304（安全取舍，见 C 节）；未引入 brotli 压缩（br 可比 gzip 再小 ~25%，需额外依赖或预压缩产物）。
6. 已安装版 `C:\Users\Admin\AppData\Local\Parable\parable-app.exe` 仍为优化前构建；本次未静默安装/重启用户正在运行的应用（新二进制在 `target/release/parable-app.exe`，重装/替换后生效；MinGW 运行时 DLL 需与 exe 同目录，已复制到 `target/release`）。
