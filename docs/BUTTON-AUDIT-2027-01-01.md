# Parable「发送键点不动」排查 + 全前端按钮点击测试与修复（2027-01-01）

对象：Parable v0.5.58（`D:\Parable\workspace\parable-rust`，Rust/WASM 前端 `crates/ui` + Rust 原生壳 `crates/app`）。
产出：新前端 WASM、新原生 `parable-app.exe`、新 NSIS 简体中文安装包，并已 `/S` 静默替换安装、启动验证。

---

## 一、结论摘要

- **安装版发送键点不动**：不是命中区域/遮挡问题——按钮可点、事件也到了 `send()`，但 `chat_run.rs::send()` 只移植了「停止 / 排队追发 / 斜杠命令 / 斜杠插件命令」分支，**普通消息分支缺失**，于是点击后什么也不发生。已补普通消息路径：清空 `#ta` → `fit()` → `cmdk::sl_close()` → `run(qq)`。
- 顺着这条线对全前端可交互按钮做了系统化点击测试（真实鼠标坐标经 CDP 派发 + DOM 断言 + JS 异常捕获 + 命中/遮挡/禁用扫描），**共定位并修复 14 项缺陷**，其中 5 项会导致按钮「看起来在但点了没用」：发送键、设置搜索框/搜索结果、顶栏 3 个按钮未接线、设置关闭时 `#setdrag` 盖住顶栏、消息操作条整体未接线。
- 修复后重建：WASM、原生 exe、NSIS 安装包，`/S` 静默安装退出码 0，安装目录 `parable-app.exe` 已替换为与 `target\release` 完全一致的哈希；启动安装版截图、关于页 v0.5.58、顶栏命中、隔离配置下的真实点击发送全部通过。

---

## 二、发送键根因与修复

| 项 | 内容 |
|---|---|
| 现象 | 安装版输入文字后点发送（↑）无任何反应；此前「优化+打包」轮次实测发送正常（见 `docs/INSTALL-2027-01-01.md`），本轮回归将其列为头号缺陷 |
| 排查 | ① `#sd` 命中测试：中心点 `elementFromPoint` 就是按钮内 `<path>`，`.send` 无遮挡、无 `pointer-events:none`；② 点击后 `#sd.disabled` 由 true→false（`sync()` 正常）；③ 点击确实进入 `send()`，但 `#ta` 没被清空、没建会话、没发请求 |
| 根因 | `crates/ui/src/chat_run.rs::send()` 缺失普通消息分支（`run(qq)` 从未被调用） |
| 修复 | 在 `builtin` 判定为 `None` 后补：`#ta` 置空 → `fit()` → `cmdk::sl_close()` → `run(qq)` |
| 验证 | 隔离配置（`uitest-home`）CDP 实点：`ta:""`、`feed` +2（用户消息 + 助手回合）；安装版在隔离 `PARABLE_HOME` 下实点：输入 `安装版发送键回归 ping` → 真鼠标点击 → 输入框清空、`msgs:2`（u1+a1）、用户气泡显示原文、助手回合启动并向假端点发起请求（预期失败） |

---

## 三、本轮修复清单（14 项）

| # | 现象 | 根因 | 修复位置 |
|---|---|---|---|
| 1 | **发送键点不动** | `send()` 缺普通消息分支 | `chat_run.rs` |
| 2 | 设置内搜索关键词不切页；点搜索结果被吞（第一次点击无效） | 用 `prop_str(b,"display")` 读取内联 `display`（计算值恒为 block/grid 等）→ `style_display`；点结果清空 `nav_q` 后 `nav()` 重建又把搜索词丢了 | `settings_core.rs` |
| 3 | 设置关闭后顶栏 `#r2-env-btn`、`#plan-btn` 被 `div#setdrag` 盖住点不到 | `#setdrag` 拖拽带 `position:fixed` 常驻可命中 | `web/index.html` 加 `#modal:not(.open) #setdrag{pointer-events:none}` |
| 4 | 顶栏 `#spbtn`（收起侧栏）、`#r2-ws-btn`（工作区面板）、`#r2-env-btn`（Environment 面板）点了没反应 | 迁移到 Rust 前端后从未绑 click | `boot.rs::wire_shell_ids()` 补 `dom::on_click0` |
| 5 | 会话右键菜单 `#cm` 按 Esc 不关闭 | 未注册 Esc 处理 | `session_ops.rs::init()` document keydown → `close_chat_menu()` |
| 6 | 设置内 `.selx` 下拉按 Esc 会把整个设置一起关掉 | 全局 Esc 处理先于下拉守卫触发 | `select_enh.rs` 改捕获阶段 + `stop_immediate_propagation`；`events.rs` 全局 Esc 前加 `.selx-pop.open` 守卫 |
| 7 | 思考强度分段（关闭/低/中/高）永不显示选中态 | `paint_ct` 用 `a == v` 比较：配置值是 f64 `2.0`，选项是整数 `2`，JSON 不等 | `pages_misc.rs::paint_ct` 改数值比较 |
| 8 | **用户消息操作条（重试/编辑/复制/删除）与助手消息操作条（复制/分支/重新生成/编辑/删除）全部点了没反应** | 两条操作条在 Rust 前端没有任何点击处理（只有 CSS 显隐） | `msg_edit.rs::init()` 在 `#feed` 上委托 `click` → `on_feed_click`；新增 `agent_plain_text` 提取助手正文（`data-raw` 或拼接 `.ab` 非过程子节点） |
| 9 | 助手消息「创建分支」返回 `422 Unprocessable Entity` | `/session/fork` 的 `at: Option<usize>` 经 `json!(a)` 变成 `1.0` 浮点，被服务端 serde 拒绝 | `session_ops.rs::branch_chat` 改 `json!(a.round() as u64)` |
| 10 | 分支会话标题成了「· 分支」 | `vstr(&state::conv_field("title"),"title")` 对字符串值再取 `title` 键恒为空 | 改 `.as_str()`；空标题回退「未命名对话 / Untitled chat」 |
| 11 | Esc 关闭 `#medit` 消息编辑弹窗 / `#injm` 提示词注入弹窗 / `#cfm` 确认框时抛 `closure invoked recursively or after being dropped` | 同步回调里 `take()`/`drop` 正在执行的 Esc 闭包 | 三处改 `dom::set_timeout(0, …)` 延后一拍（`msg_edit.rs`、`prompt_archive.rs`、`ui_kit.rs`） |
| 12 | 上述异常在「弹窗开→关→再开→再按 Esc」时仍复现；退出确认框开过一次后 Esc 被全局吞掉 | 弹窗的 document `keydown` 监听以 `capture=true` 注册，移除却用默认 `removeEventListener`（bubble）→ 监听永不摘除，Closure 已 drop 仍被回调 | 新增 `dom::doc_off(ev,&JsValue)` 同时按 bubble/capture 移除；替换 19 处（`memory_skills`、`models_page`、`msg_edit`、`pages_auto_plugins`、`pages_team`、`prompt_archive`、`sp_browser`、`ui_kit`、`workspace`、`shell_init`） |
| 13 | 用户消息点「编辑」→ 取消后，再点「编辑」无反应 | `finish_edit` 里 `rm_attr(el,"editing")` 移除的是 `editing` 而非 `data-editing`，`data-editing="1"` 残留导致入口守卫直接 return | `msg_edit.rs::finish_edit` 改 `"data-editing"` |
| 14 | 侧栏两处 `data-*` 属性永久残留 | `sidebar.rs` 的 `rm_attr(&d,"pinAt")` / `rm_attr(&el,"wkbase")` 同样少了 `data-` 前缀 | 改 `"data-pinAt"` / `"data-wkbase"` |

> 非缺陷认定：消息操作条的「金额/用量」为 hover/focus 浮层（移开即隐）；新对话建议 chips（写作/学习/编程/生活/Parable 的选择）为 `body` 级委托 `[data-p]`（填入提示词并聚焦输入框），自动化审计报「无 handler」是启发式误报；设置内「钩子」删除曾误报行数不减，实测 `1→2→1→0` 正常（测试选择器问题）。

---

## 四、按钮点击测试覆盖清单

方法：`audit.mjs / audit2.mjs` 枚举可见按钮并做命中/遮挡/禁用/绑定扫描（快照 `uitest\audit2\*.json`，含「主界面 / 各浮层 / 设置 22 个分页 / 插件·自动化·团队」共 50+ 视图）；`suite_*.mjs` 逐控件用 CDP `Input.dispatchMouseEvent` 真点 + DOM 断言 + `Runtime.exceptionThrown` 捕获。

### 1. 顶栏与窗口（主界面）
| 控件 | 验证结果 |
|---|---|
| `#tgl` 折叠/展开侧栏 | 通过 |
| `#cmdbtn`（Ctrl K 命令面板） | 通过 |
| `#spbtn` 侧栏开关 | 本轮接线；命中 true，点击切换 `body.sp0` |
| `#r2-ws-btn` 工作区面板 / `#r2-env-btn` Environment 面板 | 本轮接线 + 修复 `#setdrag` 遮挡；命中 true |
| `#plan-btn` 计划审阅面板 / `#plan-x` 关闭 / `#planflag` | 通过（安装版命中 true） |
| `#mb` 模型菜单、`#tb2` 权限菜单、`#tp [data-pk]` 权限选项、`#minflag` | 通过 |
| 顶栏安装版实测命中 | `#spbtn/#tgl/#r2-ws-btn/#r2-env-btn/#plan-btn/#cmdbtn/#mb/#tb2/#setnav/#sd` 全部 `hit:true` |

### 2. 侧栏
| 控件 | 结果 |
|---|---|
| 主导航：新对话、插件、自动化、团队、（底部）设置 `#setnav` | 通过 |
| 任务列表：`#sbtabs`（项目/分组/时间线）、`#sbfind` 搜索、`.sbmore` 展开、`.sbph` 分组头 | 通过 |
| 会话行 `.rc` 单击切换、`.rc.on` 高亮 | 通过 |
| 会话右键菜单 `#cm` 8 项：归档 / 置顶 / 重命名 / 创建分支 / 复制对话 ID / 文件回退… / 设置 / 删除 | 逐项点击通过；**Esc 关闭**（本轮修复） |
| 新对话空态：工作区选择浮层 `#pml/#pb-chip`（仅新对话空态显示，旧对话隐藏）、建议 chips `[data-p]` | 通过 |

### 3. 聊天输入区
| 控件 | 结果 |
|---|---|
| **发送 `#sd`** | 空输入 `disabled:true`；输入后 `disabled:false`；点击 → 清空并开轮（**本轮修复**，隔离 home 与安装版均实测） |
| 停止 / 排队·引导切换、`#ta` 自动增高、`@` 引用浮层 `#atref`、斜杠面板 `#sl .cmdi[data-si]`（/new、/clear、/status … 点击直接执行） | 通过（`/status` 输出服务状态消息） |
| 附件、权限 `#tb2`、模型 `#mb`、极简 `#minflag`、深度/思考强度分段 | 通过（思考强度选中态**本轮修复**） |
| 命令面板 `#cmdk`：`#cmdin` 输入过滤、20 个 `.cmdi[data-ci]`、首项「新建对话」执行 | 通过 |

### 4. 对话消息与工具调用
| 控件 | 结果 |
|---|---|
| 助手消息 `.acts`：复制 / 创建分支 / 重新生成 / 编辑这条消息 / 删除这条消息 | **本轮接线**；复制→toast「已复制」、分支→toast「已创建分支会话」+ 新会话标题「<原标题> · 分支」、编辑→打开 `#medit` 弹窗（含工具组）或内联编辑、删除→`#cfm` 确认 |
| 用户消息 `.macts`：重试 `[data-ur]` / 编辑 `[data-ue]` / 复制 `[data-uc]` / 删除 `[data-ud]` | **本轮接线**；复制→「已复制」、删除→`#cfm`（Esc 可关）、编辑→内联 textarea +「保存/关闭」，取消后 `data-editing` 正确清除、可再次进入（**本轮修复**） |
| 费用/用量浮层 `.costwrap`（hover/focus tooltip） | 非缺陷：hover 显示、移开隐藏 |
| 工具调用组 `.tgrp` 折叠/展开、`.chg` 变更条 → `.chg-t` 展开 → 「审查 / 打开」 | 通过（审查→打开右侧面板，`#spbtn` 可关） |

### 5. 设置各页（`#snav [data-t]` 22 个分页 + 搜索 + 返回）
| 分页 | 覆盖的按钮 / 结果 |
|---|---|
| 导航/搜索/返回 | 搜索输入与结果点击切页（**本轮修复**）、`[data-back]` 返回关闭 |
| 通用 `g` | 语种、字号/行距/密度分段、开关、输入框 — 通过 |
| 外观 `s` | 主题 深色↔跟随系统、强调色/宽度等 — 通过 |
| 个性化背景 `bg` / 动画 `a` | 动画开关 `.tg`（逐字/界面模糊等）切换并恢复 — 通过 |
| 工作区 `ws` / 网络与隐私 `net` | 通过 |
| 手机连接 `phone` | `#ph-copy` 点击→「已复制」 — 通过 |
| 提示词 `p` | 正文 textarea、`#pr-full` 全屏编辑器（`.mdl.prfs`，`#prfs-ta` 18922 字、`[data-x]` 关闭）— 通过 |
| 提示词注入 `inj` | `#inj-add` 打开 `#injm` 弹窗：`#injm-en` 开关、`#injm-x/#injm-cancel` 取消、Esc 关闭且设置保持打开 — **本轮修复 Esc 异常，通过** |
| 模型 `m` | 思考强度分段（**本轮修复**）；模型行启用 `.tg[data-mpm]`；`.mp-eye` 密码显隐 password↔text；`select[data-mpf=api]` + `.selx` 下拉（openai↔responses；**Esc 只关下拉不关设置**，本轮修复）；`[data-mpmedit]` 打开 `.mdl` 模型编辑弹窗（取消/保存）；`[data-mpmdel]` → `#cfm` 确认；`[data-mpmtest]` 测试连接 — 通过 |
| 权限与思考 `sp` | 权限分段 `.ro` 读写↔完全访问、思考强度分段高亮切换 — 通过 |
| 记忆 `mem` | 添加→内联 `#mted` 表单→`[data-memcancel]` 取消；筛选按钮；删除/启停 — 通过 |
| MCP 服务器 `mcp` | 添加→内联表单→`[data-mcp-cancel]` 取消；刷新状态 — 通过 |
| 钩子 `hk` | `[data-hk-add]` 添加行 `1→2`，`[data-hk-del]` 删除 `2→1→0` — 通过 |
| Agent 行为 `bh` / 数据 `d` / 归档 `arch` | 通过 |
| 使用统计 `u` | 刷新按钮点击 → 「正在统计中…」→ 出数（累计 1194 万 Token 等）— 通过 |
| 关于 `ab` | 「检查更新」→ toast「已是最新版本（v0.5.58）。」；安装版实测页面显示 `Parable v0.5.58` 与本机服务地址 — 通过 |

### 6. 弹窗 / 浮层
| 弹窗 | 结果 |
|---|---|
| `#cfm` 确认框 | 确定/取消/背景/Esc 关闭；连续 开→Esc→开→取消→开→Esc 无 JS 异常（**本轮修复**） |
| `#medit` 编辑 Agent 消息弹窗 | 关闭按钮 / Esc 均关闭；连续三轮无 JS 异常（**本轮修复**） |
| `#injm` 提示词注入弹窗 | `#injm-x/#injm-cancel/#injm-en` 正常，关闭同时移除 `body.modal-open`，设置保持打开 |
| `#aum` 自动化编辑弹窗 | `#aum-x/#aum-cancel` 通过 |
| `.mdl` 模型编辑、`.mdl.prfs` 提示词全屏 | 通过 |
| 侧边对话框、右键菜单 `#cm`、`.selx` 下拉 | 通过 |

### 7. 页面：插件 / 自动化 / 团队
| 页面 | 覆盖 | 结果 |
|---|---|---|
| 插件页 | 标签页切换、卡片操作、安装/刷新按钮 | 通过（标签页 `[data-pltab]`、刷新 `#pl-refresh` 等） |
| 自动化页 | `#au-new` 打开 `#aum`、编辑/删除/启停、刷新 | 通过 |
| 团队页（含子视图） | 成员列表、添加、编辑/删除、团队大纲 | 通过（早期审计仅剩的「覆盖」项为滚动可视区域外元素，非缺陷） |

### 8. 右侧面板
审查面板（`#sdp` 打开/关闭）、工作区面板、Environment 面板、计划审阅面板（`#planpanel`）——打开/关闭与内部按钮通过。

---

## 五、重建与静默安装验证

| 项 | 值 |
|---|---|
| 前端 WASM | `web\pkg\app_bg.wasm` **2,629,326 B**（SHA-256 `FC369F9E6F8E1412…`）、`app.js` **85,847 B**（`25B3D0FC9E7A4E8B…`），`WebAssembly.validate = true` |
| 原生 exe | `target\release\parable-app.exe` **46,078,464 B**（43.94 MB），SHA-256 `4939242E130B9F033A4281DE644976D71564FF0144D18588E2A77FFD22753BF8`，构建 2027-01-01 04:49:04（`cargo build --release -p app --bin parable-app`，7m26s） |
| 安装包 | `D:\Parable\workspace\parable-rust\dist\Parable_0.5.58_x64-setup.exe` **21,161,427 B**（20.18 MB），SHA-256 `83380C1DF24A6872661CE69FA5FC761F4E94B203F63858CD2B7A2CE183D838C7`，04:49:37（NSIS 3.04 `makensis`） |
| 安装包语言资源 | `Language=简体中文(中国大陆)`，`ProductName=Parable`，`ProductVersion/FileVersion=0.5.58`，脚本单一 `MUI_LANGUAGE "SimpChinese"` |
| 静默安装 | `Parable_0.5.58_x64-setup.exe /S` → **ExitCode 0** |
| 安装前 | `%LOCALAPPDATA%\Parable\parable-app.exe` 45,959,680 B，SHA-256 `F909772B…E4CF`；`EstimatedSize=48558`；`Installer Language=2052` |
| 安装后 | 同路径 **46,078,464 B**，SHA-256 `4939242E…3BF8` —— 与 `target\release` **逐字节一致**；`uninstall.exe` 57,979 B 重写（04:49:44）；安装目录合计 **49,897,308 B（47.59 MB）**；`DisplayVersion=0.5.58`，`EstimatedSize=48674`，`Installer Language=2052` |

### 安装版启动与实测
- 启动 `C:\Users\Admin\AppData\Local\Parable\parable-app.exe`：进程存活、`Responding=True`、窗口标题 `Parable`、监听 `0.0.0.0:7789`、工作集 88 MB；最终以无调试参数正常启动留在后台（pid 19120）。
- 资源核实（7789 HTTP）：`/pkg/app_bg.wasm` 200，**2,629,326 B**，SHA-256 与 `web\pkg` 完全一致（`FC369F9E6F8E1412…`）；`/pkg/app.js` 200，85,847 B 一致；`/` 200、284,404 字符、含 `#modal:not(.open) #setdrag` 守卫与 `#injm` 标记 → 安装版运行的是本轮新前端。
- 界面/版本：主界面截图 `installed-final-main.png` / `installed-main-screen.png`；设置→关于截图 `installed-about.png`，可见 `Parable v0.5.58`、本机服务地址 `http://127.0.0.1:7789`。
- 关键功能（安装版 + 隔离 `PARABLE_HOME`，不污染用户数据、不调用真实模型）：输入文字 → 发送键由 `disabled:true` 变 `false` → 真实鼠标点击 `#sd` 中心点（命中 `<path>`）→ `#ta` 清空、`feed` 出现用户气泡「安装版发送键回归 ping」、助手回合启动（假端点 `127.0.0.1:9` 按预期失败），截图 `installed-send-after.png`。
- 顶栏 + 输入区命中扫描（安装版主界面）：`#spbtn #tgl #r2-ws-btn #r2-env-btn #plan-btn #cmdbtn #mb #tb2 #setnav #sd` 全部 `hit:true`。

---

## 六、遗留与说明

- `#cmdk` 条目右侧时间显示为「20818天」属历史遗留小瑕疵（非按钮可点性问题），本轮未改。
- 设置搜索「模型」停在「通用」页：通用页文本也含「模型」关键词，属匹配正常。
- 之前审计中「DEAD（button no handler）」的 chips 为 `body` 级委托 `[data-p]` 的启发式误报，已核实行为正常。
- 测试均使用隔离配置目录（`parable-opt\uitest-home`、`parable-opt\install-home`）；对用户真实数据只做只读检查与截图（关于页、命中测试）。
- 测试脚本与日志：`...\workspace\parable-opt\uitest\`（`audit2\*.json`、`suite_main.mjs`、`suite_final_{a,b,c}.mjs`、`suite_d.mjs`、`suite_d2.mjs`、`suite_e.mjs`、`diag_*.mjs`、`verify_installed.mjs`、`verify_topbar.mjs`、`verify_send.mjs`）；构建日志 `dist\installer\native-build.log`、`dist\installer\build-installer.log`。
