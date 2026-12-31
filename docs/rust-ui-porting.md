# Parable 前端 Rust/WASM 移植契约（porting contract）

> 本文件是所有参与移植的子智能体的唯一约定来源。动手前先读完本文件，再读自己要移植的 JS 片段。

## 0. 背景

- 仓库：`/home/user/Doubao/chats/38462049617174018/parable`（分支 `refactor/rust-fullstack`）。
- 旧前端：`web/index.html` 内联 JS（764 个函数，约 1.08MB）。**旧 JS 原文已归档**：
  - `/home/user/Doubao/chats/38462049617174018/legacy-js.txt`（纯 JS，1-based 行号；**下文所有行号都指它**）
  - `/home/user/Doubao/chats/38462049617174018/legacy-index.html`（完整旧页面：CSS 在 1–3523 行左右，`<body>` 静态 DOM 在 3526–3897 行）
- 新前端：`crates/ui`（crate 名 `parable-ui`），Rust + wasm-bindgen(0.2.130) + web-sys(0.3.107)，编译到 `wasm32-unknown-unknown`。
  - **静态 DOM + CSS 原样保留**（`web/index.html` 已由脚本生成壳页面，只加载 `/pkg/app.js`）。
  - 所有 JS 行为在 Rust 中重写：**逐段对照旧 JS 机械移植，保持 DOM id / class / innerHTML 结构 / 文案 key / 事件名 / API 路径一致**，不要重新设计 UI。
- 目标：功能不减、行为等价。旧 JS 的注释是需求说明，别忽略（尤其「为什么这么写」的细节，如竞态令牌、防抖、幂等）。

## 1. 目录与模块所有权

| Rust 文件（`crates/ui/src/`） | 旧 JS 行范围（legacy-js.txt） | 负责内容（旧函数名） |
|---|---|---|
| `dom.rs` `util.rs` `icons.rs` `i18n.rs` `settings.rs` `api.rs` `ui_kit.rs` `state.rs` `boot.rs` | 1–194, 1192–1920, 24149–24261 | **内核（已写好，不要改）** |
| `md.rs` + `stream.rs` | 3877–4817 + 10443–10538 | `inline` `mkInline` `iwrite` `iflush` `classifyBlock` `blankBoundary` `mkStream` `scanBoundary` `swrite` `scheduleRebuild` `codeText` `streamCode` `commitBlock` `rebuildBlock` `sflush` `splitBlocks` `mdInline` `isTable` `tableCells` `renderTable` `renderList` `renderCode` `renderBlock` `renderBlockInner` `renderBlocks` `flash` `numCode` `paint` `splitImages` `mdImage` `renderRichInline` |
| `tnav.rs` | 3732–3877 | `tnavBuild` `tnavPaint` `tnavTrack` `tnavPreview` `tnavCard` |
| `chat_msg.rs` | 4817–6128 | `fmtWhen` `attIcon` `revealFile` `uMsg` `deepseekPeakHour` `deepseekPricingFor` `fmtTok` `fmtYuan` `costPopover*` `attachTurnStats` `positionCostPop` `aMsg` `bindWkTop` `bgNote*` `wk*` `foldTurnProcess` `foldSettled` `stopSpin` `settleBubbleFlat` `tg*` `shim*` `compactToolRuns` `extTint` `buildChangeBar` `attachChangeBar` `openInFilesPane` `fmtDur` `fmtBytes` `thinkLabel` `finishThink` `foldSafe` `setActs` `tailVirtualFrom` `persisted` |
| `tools_ui.rs` | 6128–7284 | `toolCard` `putInBackground` `showArgsBody` `labelFor` `capNoteHtml` `capAllBtn` `capTextInto` `stopCmdAnim` `finishCmdLine` `buildCmdLine` `roll*` `diffLineCount` `editPreviewCounts` `previewDiffAdd` `partialJsonString` `applyToolArgsDelta` `showRetryLine` `hideRetryLine` `pf*` `parseMdLinkTarget` `fillToolCard` |
| `chat_perm.rs` | 7284–7568 | `qsReset` `qsCloseFor` `openAskSurface` `riskChip` `clearPermTimers` `showPermPanel`（权限/提问面板） |
| `chat_queue.rs` | 7568–8159 | `qLoad` `qFallbackHint` `qRender` `qUnlock` `qEditRow` `qBind` `sendPending` `qHeldChoice` `resetTurn` `startTurnUI` `fitThink` `bindThink` `renderReasoning` `replayEvent` `shadowPush` `qText` `flushText` `dropText` `finishAllTurn`（待发消息队列 / steering 状态机） |
| `events.rs` | 8159–9032 + 18693–18816 + 19166–19418 | `dispatch` `fmtMs` `dsh*` `fmtCacheHitPct` `tokenBucketsHitText` `applyStatus` `resetStatus` `escStopPress` `disarmBusyWatchdog` `stopTurnProbe` `startTurnProbe` `onEventsLost` `createEventStream` `connectEvents` `ensureEvents` `restorePending` `loadServerStatus` |
| `chat_run.rs` | 9032–9668 | `sync` `restorePendingEdit` `run` `syncSkillCmds` `loadSkillCmds` `applyPluginStyles` `loadPluginCmds` `runCompact` `clearConv` `runStatus` `goalStatusLabel` `runGoal` `refreshGoalBadge` `stopTurn` `freezeStream` `send` `copyText` `collapseGone` |
| `image.rs` | 9668–10443 | `imgWorkspacePath` `imgSrc` `imgLoad` `looksLikeImage` `openImage` `closeImage` `setFocusGuard` `iv*` `saveImageBytes` `ivMenu` `closeIvMenu` 等（图片灯箱） |
| `msg_edit.rs` | 10538–11055 | `deleteMsg` `editUser` `regenUser` `resendUser` `editAgent` `regenFrom` `openAgentEditor` |
| `voice.rs` | 11055–11542 | 语音输入 `v*` + 附件 `addFiles` `releaseFeedBlobs` `renderAtts` |
| `sidebar.rs` | 11542–12200 | `fmtAgo` `sbSave` `wsName` `sb*` `renderSidebar` `sortRcs` `refreshTimes` `addRc` `loadSessions` `dotClass` `refreshDots` `consumeDot` `ensureWorkBar` `finishTurnBubble` `tidyTurnFooters` `applyDoneTurn` `isCompactSummaryParts` `fetchCompactionArchives` `cmpEntryEl` `renderArchivedMsgs` `dropPersistedShadow` |
| `session.rs` | 12200–13016 | `openSession` `restamp` `foldEarlyTurns` `expandFolded` `discardFold` `reconcileTail` `sliceAfterNormalizedPrefix` `normParts` |
| `session_ops.rs` | 13016–13557 | `toolDesc` `toolTitle` `runLabel` `openChatMenu` `closeChatMenu` `openSessionPrompt` `openRewind` `renameChat` `deleteChat` `newChat` `branchChat` `exportChat` |
| `cmdk.rs` | 13557–14005 | `slashList` `sl*` `atTok` `at*` `cmdActions` `markExcerpt` `cmdSearchMessages` `renderCmd` `cmdPaint` `openCmd` `closeCmd` `openKbd` |
| `settings_core.rs` | 14005–14884 | `tpRender` `toggleMinimal` `syncCompShift` `modelLevels` `lvl*` `clampLvl` `levelOptions` `modelOk` `modelLabel` `refreshModelChip` `cycleModel` `loadModels` `pk*` `placeMM` `renderMM` `nav` `tabIndex` `navFilter` `markHits` `rulesLoad` `rulesSave` `rulesRender` |
| `mcp.rs` | 14884–15401 | `mcp*` `renderMcpPage` `srp*` |
| `pages_misc.rs` | 15401–16316 | `renderSearchPage` `renderVoicePage` `panel` + 设置页状态常量（`TAB` `TGRP` `SW` `SC` `TAB_KW` …） |
| `models_page.rs` | 16316–16692 | `openSet` `mpCur` `mpName` `loadProviders` `mpRow` `mpList` `mpDetail` `renderModelPage` `mpOpenEditor` `mpFetchUpstream` `mpPickUpstream` `pushProvider` `refreshModelCatalog` |
| `memory_skills.rs` | 16692–17437 | `fmtBig` `fmtUsd` `fmtLongMs` `fmtDay` `ugModelName` `spHead` `mem*` `renderMemoryPage` `renderSkillsPage` `sk*` `renderSkillHubPage` `hub*` |
| `prompt_archive.rs` | 17437–17984 | `prInsertVar` `renderPromptPage` `renderInjPage` `injOpen` `renderArchivePage` `archDraw` |
| `usage_page.rs` | 17984–18693 | `renderUsagePage` `loadUsage` `paintUsage` `ug*` `heat*` `drawTrend` |
| `dk_panel.rs` | 18816–19166 | `dkRunning` `dkCount` `dkSoon` `dkLoad` `dkPhaseLabel` `dkRow` `dkEmpty` `dkRender` `dkRunCmd` `dkEvent` `dkInit` |
| `sp_core.rs` | 19418–20706 | `spScopeId` `spStoreRead` `spStoreWrite` `spSnapSt` `spSave` `spSideReload` `spHydrate` `spKickRestore` `spRestore` `spConvSync` `spConvAdopt` `spChromeAll` `spbNextLabel` `spbTabWv` `spbEnsureNative` `spbReleaseTab` `spbCloseWebviews` `spbSetHarnessTab` `spbSyncHarnessActive` `spbPushRect` `spbApplyRect` `spbFreeze` `spSetW` `spDefaultW` `spInitDrag` `spShow` `spHide` `spToggleMax` `spAddTab` `openLink` `openExternal` `spOpen` `openSideChat` `spClose` `spSelect` `spRender` `spRenderLauncher` `spRenderFiles` `spFilesTree` `spFilesSearch` `spFilesOpen` `spRenderChanges` `spRenderReview` `paintReviewTree` `reviewCheckpointDiff` |
| `sp_git.rs` | 20706–21744 | `spGitDiff` `gz` `gl` `gDate` `gStateInfo` `gPickPaths` `spGitInit` `spRenderGit` `spGitRefresh` `spGitPaintAll` …（Git 面板全部） |
| `sp_browser.rs` | 21744–22549 | `spbHost` … `spRenderBrowser` `spbLoadText` `spCookieImport` `spCookiePaste` |
| `sp_sidechat.rs` | 22549–23166 | `spRenderTerminal` `spRenderDeploy` `spDeployLoad` `spSideChatInit` `sideWkPaint` `sideWkStop` `spRenderSideChat` `spSideSync` `spSideChrome` `spSideBind` `spSideAddFiles` `spSideAtts` `spSideSend` `floatMenu` `pickMenu` `sigStopSide` |
| `sp_agent.rs` | 23166–23875 | `openAgentChat` `spAgentFetch` `spRenderAgent` `spAgentChrome` `spAgentBind` `spAgentAtts` `spAgentAddFiles` `spAgentSend` `spAgentTranscript` `spSideIdx` `spSideText` `spSideRemap` `spSideRegen` `spSideEdit` `spSideDel` `spSideStats` `spSidePending` `spOnEvent` |
| `select_enh.rs` | 23875–24144 | 自定义下拉增强 IIFE（`__selxReady` … `enhanceAll`） |
| `workspace.rs` | 24261–25551 | `r2*` `ws*` `pb*` `renderPhonePage` `renderWorkspacePage` `r2Init` `r2SetWsW` `r2WsDragStart` |
| `plan.rs` | 25551–25660 | `planCurrent` `planHasData` `planBadgeText` `loadPlan` `renderPlan` `planApplyOpen` `openPlan` `closePlan` `planApprove` `planSubmitChanges` `planExitPlan` |
| `shell_init.rs` | 25660–26156 | 旧文件末尾的顶层接线：桌面壳窗口控制键 / 毛玻璃背板 / 关闭窗口 / 触屏拖动 / `armIdleTrim` 等 |
| `pages_auto_plugins.rs` | 1920–2700 | 自动化页 + 任务弹窗 + 插件与技能页 |
| `pages_team.rs` | 2700–3732 | 团队大纲 / 智能体库页（`to*` `ag*` `renderTeamPage` `bindTeamPage`） |

> 注意：`web/mm/*.js`（思维导图，约 1 万行）由另一批模块负责，**不在本表**。表里出现 `renderMM`/`placeMM`/`pk*` 的是设置页的「推理强度」旋钮/粒子，与思维导图无关。

## 2. 编译 / 检查

```bash
cd /home/user/Doubao/chats/38462049617174018/parable
export PATH=$HOME/.cargo/bin:$PATH
CARGO_TARGET_DIR=target-ui cargo check -p parable-ui --target wasm32-unknown-unknown -j1 2>&1 | tail -60
```
- **只改你自己的文件**（`crates/ui/src/<你的模块>.rs`），不要改内核/别人的文件/Cargo.toml。
- 其他模块可能正在被别的智能体同时改写，`cargo check` 里**别人文件的报错请忽略**；只需保证自己的文件没有报错（`--> crates/ui/src/<你的文件>.rs` 的 error 为 0）。
- 机器只有 2 核 / 4GB 内存，不要 `cargo build`，只 `cargo check -j1`，别循环狂刷。

## 3. 内核 API 速查（都已实现，直接 `use crate::...`）

### 3.1 `crate::dom`（DOM 助手，web-sys 的低摩擦封装）
```rust
pub type El = web_sys::Element;
by_id("id") -> Option<El>;  by_id_or("id") -> El;  qs("#a .b") -> Option<El>;  qsa(".x") -> Vec<El>;
qs_in(&root, sel); qsa_in(&root, sel); html(&el, "<b>hi</b>"); get_html(&el) -> String; text(&el, "hi"); get_text(&el) -> String;
val(&el) -> String;  set_val(&el, "v");  checked(&el) -> bool; check / set_checked(&el, bool); disabled(&el) / set_disabled(&el, bool);
attr(&el, "title", v); get_attr(&el, k) -> Option<String>; rm_attr(&el, k); data(&el, "id") -> String; set_data(&el, "k", v);
cls(&el, "open", true);  add_cls(&el, c); rm_cls(&el, c); has_cls(&el, c) -> bool;  body_cls("sc", true); body_has_cls("sc");
set_hidden(&el, bool); show(&el); hide(&el); is_hidden(&el);
style(&el, "--accent", "#fff"); style(&el, "background-image", "url(...)"); style_rm(&el, p);   // CSS 属性名（kebab-case）
body() -> El; root_el() -> El; create("div") -> El; append(&p, &c); remove(&el); parent/first_child/children/next_sibling/prev_sibling;
active_element() -> Option<El>; focus(&el); blur(&el); select_all(&el);
on_click(&el, move |ev: web_sys::Event| { ... });   // = el.onclick = fn（覆盖旧 handler，闭包随元素存活）
on_click0(&el, move || { ... });  clear_click(&el);
on_event(&el, "input", move |ev| { ... });  listen_click(&el, move |ev| { ... });   // addEventListener
on_input(&el, move |v: String| { ... });  on_change(&el, move |v: String| { ... });
on_keydown(&el, move |e: web_sys::KeyboardEvent| { ... });
delegate(&root, ".item", "click", move |matched_el: El, ev| { ... });  // ev.target.closest(sel)
target_el(&ev) -> Option<El>; current_target_el(&ev); closest(&el, sel) -> Option<El>; key_of(&ev) -> String; kbd(&ev);
prevent(&ev); stop(&ev);
window_str("__PARABLE_TOKEN") -> String; window_truthy("__PARABLE_DESKTOP") -> bool;
ls_get(k) -> Option<String>; ls_set(k, v); ls_rm(k); ss_get/ss_set;
now_ms() -> f64;  set_timeout(ms: i32, move || {...}) -> i32;  clear_timeout(id);  set_interval(ms, move || {...}) -> i32;  clear_interval(id);
raf(move || {...});  sleep(ms).await;  copy_to_clipboard(text) -> Promise;
```
> 闭包要求 `Fn`（可多次调用）+ `'static`：捕获的 `Element`/`String`/`Rc<Cell<..>>` 先 `clone()` 再 `move`。要修改可变状态用 `Rc<Cell<T>>` 或 `crate::gcell!` 的 `with_xxx(|v| ...)`。

### 3.2 `crate::util`
```rust
esc(&str) -> String;  no_emoji(&str) -> String;  strip_emoji_deep(&Value) -> Value;
sleep(ms).await;  parse_json(&str) -> Value;
vget(&v, "key") -> Value; vstr(&v, "key") -> String; to_str(&Value) -> String; vbool(&v,"k",def); vnum(&v,"k",def); varr(&v,"k") -> Vec<Value>;
truthy(&Value) -> bool; log_err(&str);
```

### 3.3 `crate::api`
```rust
api::get("/sessions?limit=200").await -> Result<serde_json::Value, String>;   // 返回已解析 JSON（空体 = Null）
api::post(path, serde_json::json!({...})).await;  api::patch(path, body).await;  api::put(path, body).await;
api::delete(path).await;  api::delete_body(path, body).await;  api::req("POST", path, opt_body, timeout_ms).await;
api::get_timeout(path, ms).await;
api::spawn(async move { ... });              // = spawn_local；事件回调里发起 async 一律用它
api::spawn_patch_config();                   // PATCH /api/config（settings::flush_settings 已内部调用）
api::open_sse(&format!("/api/events?token={}", api::token())) -> Option<EventSource>;
api::es_on_message(&es, move |data: String| {...}); api::es_on_error(&es, move || {...}); api::es_on_open(&es, move || {...});
api::close_sse(es); api::parse_event(&data) -> Value; api::token() -> String;
```
JS 里的 `api(path, {method:'POST', body})` 直接映射；`try { await api(...) } catch(e) {}` → `if let Ok(v) = api::post(..).await {}`，`catch` 有逻辑时用 `match ... { Ok(v)=>.., Err(e)=> { 用 &e 字符串 } }`。

### 3.4 `crate::settings` / `crate::i18n` / `crate::icons` / `crate::ui_kit` / `crate::state`
```rust
// settings
let s = settings::s();                  // 克隆整个 S（Settings 结构体，字段为 snake_case：s.lang, s.perm, s.anim_off ...）
settings::set_s(|s| { s.plan = true; }); // 改字段
settings::apply(true);                  // apply(pushToServer)
settings::apply_bg(); settings::flush_settings(); settings::save_local(); settings::settings_patch() -> Value;
settings::a_ms(300.0) -> f64;           // A(ms)，转 i32 用 `as i32`
settings::greet() -> String; settings::fmt_num(f64) -> String; settings::beep();
// i18n
i18n::t("key") -> String;  i18n::tf("worked", &[("t", "3s")]) -> String;   // t('worked').replace('{t}',..)
i18n::t_arr("chips") -> Vec<String>;   i18n::pg("chats") -> (String, String);
// icons
icons::ic("chev") -> String;  icons::hydrate_icons(&root);  icons::think_head_html(title) -> String;
// ui_kit
ui_kit::toast("msg");  ui_kit::toast("");
ui_kit::confirm_box("确定删除？", move |ok: bool| { if ok { ... } });              // 旧 danger 默认 true；回调式
ui_kit::confirm_box_opts("msg", false /*danger*/, None, None, move |ok| {...});     // ok/cancel 文案可选
ui_kit::prompt_box("名称", Some("旧值"), None, None, move |v: Option<String>| {...});
ui_kit::tk_open(call_id); ui_kit::tk_answer("allow"|"remember"|"deny"); ui_kit::tk_close();
ui_kit::go(Some("plugins".into()), false).await;  ui_kit::go_spawn(Some("auto"), true);  ui_kit::page_now();
// state（共享运行时状态）
state::conv() -> Option<Value>; state::set_conv(v); state::conv_id() -> String; state::conv_field("title") -> Value;
state::convs()/set_convs(Vec<Value>);  state::busy()/set_busy(bool);  state::bump_gen() -> u32; state::gen_now() -> u32;
state::last_seq()/set_last_seq(f64);   state::ignore_sid()/set_ignore_sid(&str);
state::atts()/set_atts(Vec<Value>);    state::is_narrow() -> bool;  state::MOBILE_Q
```
> JS 里的 Promise 风格弹窗（`confirmBox`/`promptBox`）在 Rust 里是**回调式**：把 `await` 之后的代码放进回调（回调里要 await 就再 `api::spawn(async move { ... })`）。

### 3.5 模块内全局状态：`crate::gcell!`
旧 JS 顶层 `let foo = ...` 在自己的模块里写：
```rust
crate::gcell!(foo: Option<Element> = None);        // 生成 foo() / set_foo(v) / with_foo(|f| ..)
crate::gcell!(TOKEN_STATE: Vec<Value> = Vec::new()); // 名字全大写也行，访问器是全小写：token_state() / set_token_state(...)
```
生成的是 thread_local `RefCell`，读返回 clone（Element/String/Vec/bool/Value 都便宜或可接受）。**不要在持有借用期间回调可能重入的函数**——先克隆需要的值再调用。
需要「共享可写句柄」时用 `Rc<RefCell<T>>` / `Rc<Cell<T>>` 放进 gcell 或闭包。

## 4. 移植约定（必须遵守）

1. **命名**：JS `function fooBar` → `pub fn foo_bar`（保持 JS 参数从左到右，去掉 opts bag 时把用到的选项展开成明确参数或 `Option<_>`）；`async function` → `pub async fn`。
2. **顶层可执行语句**（事件绑定、`const x = $('#x')` 缓存、初始调用）：放进本模块的 `pub fn init()`（按原顺序）。boot 会按源码顺序调用每个模块的 `init()`。状态初值用 `crate::gcell!` 声明在模块顶层（`thread_local!` 不需要 init()）。
3. **HTML 字符串**：用 `format!`。注意 `{`/`}` 要写成 `{{`/`}}`（CSS/JS 内联样式里很常见）。原始字符串 `r#"..."#` 仍会解析 `{}`。如果模板里 `{}` 太多，可用 `str::replace` 链或 `push_str` 分段拼，或 `concat!`。动态文本记得 `esc()`；把 `data-ic` 图标塞进 `innerHTML` 后可调用 `icons::hydrate_icons(&el)`（或直接 `icons::ic("name")` 内联）。
4. **DOM 选择器与结构保持原样**（id/class/data-*），对照 `legacy-index.html` 的 `<body>`（3526–3897 行）。找不到元素时 `if let Some(el) = ...` 优雅跳过，不要 panic。
5. **事件**：`el.onclick = fn` → `dom::on_click(&el, move |ev| {...})`；`el.oninput = ...` → `dom::on_input(&el, move |v| {...})`；`addEventListener` → `dom::on_event/listen_click/delegate`。注意闭包 `Fn`：内部可变状态用 `Rc<Cell<..>>`/`Rc<RefCell<..>>` 克隆进闭包。
6. **async**：`async fn` 只在 `.await` 处挂起；从同步回调里调用就 `api::spawn(async move { ... })`。
7. **错误处理**：`Result<Value, String>`；不要 `unwrap()` 网络结果。
8. **跨模块调用**：`crate::模块名::函数名(...)`。下节列了已约定的核心接口；其他 JS 同名函数直接按「snake_case + 原参数顺序」调用即可（若对方尚未写好/签名略有出入，集成阶段统一修，不需要你改别人文件）。**你新导出的函数一律加 `pub`**，并在最终汇报里列出 `pub fn` 签名清单（简表即可）。
9. **字符串/数字**：JS 的 `+` 拼接数字常是模板插值 → `format!`；布尔转 `"true"/"false"` 用 `if b {"true"} else {"false"}`；`x || default` → 注意 0/空串语义；`x ?? default` 只判 null。
10. **时间**：毫秒时间戳用 `dom::now_ms()`（f64），`Date` 解析/格式化可用 `js_sys::Date::new(&JsValue::from_f64(ts))` 的 `get_full_year()`/`get_month()` 等，或 `to_locale_string`。
11. **不要询问用户、不要停下来等确认**；遇到不确定实现就选最贴近旧 JS 的写法并在汇报里注明。
12. **不要改 `Cargo.toml`**；需要新 web-sys feature 时在汇报中说明（内核负责人会加）。尽量用 `dom.rs` 封装，必要时可直接 `web_sys`/`js_sys`（这些 crate 已是依赖）。
13. 旧 JS 里的 `console.log` 调试可删；`console.error` 用 `util::log_err`。
14. **保持行为细节**：防抖/节流 timer id、令牌（`++seq` 竞态保护）、`lastSeq` 幂等、`try/catch` 容错、无网降级等，都按原样保留。

## 5. 已约定的跨模块核心接口（按此签名调用，写作者按此导出）

```rust
// md / stream
md::render_blocks(host: &dom::El, text: &str)                      // renderBlocks(host, text)
md::render_rich_inline(text: &str) -> String                       // renderRichInline(text)
md::md_image(...) -> String                                        // 见旧实现
stream::mk_stream(...) / stream::swrite(...) / ...                  // 以旧 JS 形状为准，模块内自洽
stream::refresh_greet_if_idle();  stream::greet_anim().await;
// sidebar
sidebar::render_sidebar();  sidebar::refresh_times();  sidebar::load_sessions(first: bool).await
// session
session::open_session(id: &str, focus_msg: Option<String>).await   // await openSession(id, focusMsg)
// session_ops
session_ops::new_chat();
// chat_msg / tools_ui / chat_run / events / chat_queue / chat_perm
chat_run::sync();  chat_run::send(force: bool).await;  chat_run::stop_turn();
chat_run::run(q: Option<Value>).await;  chat_run::run_compact().await; chat_run::run_goal(arg: &str).await;
chat_run::refresh_goal_badge().await;
events::connect_events();  events::reset_status();  events::load_server_status().await;  events::dispatch(ev: Value); events::replay_event(ev: Value);
chat_msg::a_msg(...) / chat_msg::u_msg(...) 等以旧 JS 为准
tools_ui::tool_card(host: &dom::El, call_id: &str, tool: &str, title: &str);
tools_ui::fill_tool_card(e: &dom::El, display: &Value, ok: bool, title: &str, animate: bool);
// settings pages
settings_core::clamp_lvl() -> i32;  settings_core::refresh_model_chip();  settings_core::load_models().await;  settings_core::model_label() -> String;
models_page::model_label() -> String;  models_page::load_models().await;  models_page::open_set(tab: &str);
pages_misc::panel(host: &dom::El);            // 设置页右侧面板渲染分发（旧 panel()）
// workspace / plan / dk
workspace::pb_render();  workspace::r2_init();
plan::render_plan();  plan::load_plan().await;
dk_panel::dk_init();  dk_panel::dk_event(ev: &Value);  dk_panel::dk_render();
// sp_core (侧栏面板)
sp_core::sp_open(kind: &str);  sp_core::sp_close();  sp_core::sp_select(id: &str);  sp_core::sp_render();  sp_core::sp_hide();  sp_core::sp_tabs_empty() -> bool;
sp_core::sp_on_event(ev: &Value);             // 旧 spOnEvent 在 sp_agent.rs 里；由它调用 sp_core 的渲染
// image / voice
image::open_image(list: Vec<Value>, idx: usize);  voice::render_atts();  voice::add_files(paths/list: Value).await;
```
> 以上个别签名是为了解耦做了最小定型（`Option<String>` 等）；**以你在旧 JS 里读到的真实用法为准**，如发现签名不合理：按最自然的方式导出 `pub fn` 并在汇报里写清最终签名，集成阶段统一对齐。

## 6. 汇报格式（最终消息，≤ 200 词）

```
模块: <file>
行数: <Rust LOC>
导出: fn1(参数类型) -> 返回; fn2...   (只需跨模块会用到的 pub fn)
依赖缺口: <你调用了但还没写的 crate::x::y，或需要新增的 web-sys feature；没有就写「无」>
备注: <行为差异/未完成点/风险，1-3 条>
```
---

## 7. 完成状态（2026-12-27 收尾）

### 7.1 结果

- `CARGO_TARGET_DIR=target-ui cargo check -p parable-ui --target wasm32-unknown-unknown`：**0 error**（82 条 warning，均为 unused/未用变量类）。
- `scripts/build-ui.sh` 产出 `web/pkg/app.js`（~90 KB）+ `web/pkg/app_bg.wasm`（~6.6 MB）。
- `crates/ui/src` 共 46 个 `.rs`（内核 11：lib/boot/dom/util/i18n/icons/icons_data/settings/api/ui_kit/state + 功能模块 35：md/stream/chat_msg/tools_ui/chat_perm/chat_queue/events/chat_run/image/msg_edit/voice/sidebar/session/session_ops/cmdk/settings_core/mcp/pages_misc/models_page/memory_skills/prompt_archive/usage_page/pages_auto_plugins/pages_team/dk_panel/sp_core/sp_git/sp_browser/sp_sidechat/sp_agent/select_enh/workspace/plan/shell_init/tnav），约 **5.2 万行**。
- 空的 `crates/ui/src/modules/` 已删。
- 与上一轮 22 个模块合起来，旧 `web/index.html` 内联 JS（764 函数 / 约 1.08 MB）的行为已全部落到 Rust；
  `web/index.html` 只剩 CSS + 静态 DOM 壳 + 一行 `<script type="module">` 加载 `/pkg/app.js`。

### 7.2 本轮补的接线（旧 JS 顶层散落的 `$('#id').onclick`）

`crates/ui/src/boot.rs::wire_shell_ids()` 统一补了 7 个在各功能模块 init() 里没人接的 id 绑定
（legacy-js.txt 11052 / 13904 / 13912–13913 / 13970 / 25683 / 25695）：

| id | 行为 |
|---|---|
| `#nc` | 新对话（`session_ops::new_chat`） |
| `#tgl` / `#scr` | 折叠/展开侧栏；移动端遮罩收起抽屉 |
| `#spadd` | 侧栏面板新标签页（`sp_core::sp_add_tab`） |
| `#r2-scr` | 右栏遮罩关闭工作区/环境栏（`workspace::r2_close_all`） |
| `#r2-ws-ref` | 清树缓存 + 重拉目录树与 git 状态（`workspace::r2_ws_refresh_all`，本轮新增） |
| `#attbtn` + `#fileIn` | 回形针触发文件选择；选中后 `voice::add_files` 并清空 value |

另外 `pages_misc.rs` 的 `"phone"` 设置页原先是直接调用 async 的 `workspace::render_phone_page(&p)` 而没有
spawn，导致该页空白；已改为 `api::spawn(async move { render_phone_page(&p2).await })`。

### 7.3 明确边界 / 未做项

- **思维导图 `web/mm/*.js` 未移植**（core 1621 + canvas 1649 + inspector 1526 + ai 765 + app 2428 ≈ 8 千行）。
  依据：旧前端从未挂载过它——`legacy-js.txt` 里没有任何 `MM.app.mount` 调用，唯一的引用是
  `if (window.MM && MM.app ...)` 的 unmount / refreshTeam / onSse 防御式判断；团队大纲在旧版里就是
  `outlineMount()` 自己的 DOM 渲染（注释「不使用旧 MM 画布」），这一块已在 `pages_team.rs` 完整用 Rust 实现。
  所以新壳不再加载 `/mm/*.js`，`web/mm/*.js` 与 harness `server.rs` 的 `/mm/{file}` 白名单路由及测试原样保留。
- `ug_model_name`（`memory_skills.rs` / `usage_page.rs`）暂用裸模型 id：`settings_core::mprov()` 访问器仍是私有的，
  待后续开放 `pub fn mprov()` 后接供应商目录。
- `fmt_big/fmt_usd/fmt_long_ms/fmt_day` 在 `memory_skills.rs` 导出，`usage_page.rs` 内仍留有一份私有副本（行为一致，未去重）。
- `models_page.rs` 的编辑器草稿（`mp_prov/mp_sel/mp_models`）与 `settings_core` 的 `mprov/models` 目前是两份 cell，
  靠 `load_models/set_model_list` 同步；后续可合并为单一数据源。

### 7.4 验证记录

- 静态：`cargo check -p parable-ui --target wasm32-unknown-unknown` 0 error；`scripts/build-ui.sh` 0 exit。
- 真实 harness 冒烟（Linux 云主机）：`cargo check -p harness` 在 Linux 上因项目**既有** Windows-only 代码报 98 条错误
  （`docs.rs` 用 `docx_rs/lopdf/genpdf/calamine/quick_xml`、`desktop.rs::encode_png` 用 `png`、`plugin.rs` 用
  `std::os::windows::process::CommandExt::raw_arg`——这些 crate 与 API 只在 Windows 下可用，属既有问题，与本轮改动无关）。
  为跑冒烟，验证时在**工作区临时**（未提交、跑完已 `git checkout` 还原）做了 4 处 Linux 适配：`docs` 模块给
  `#[cfg(not(windows))]` 空桩、`encode_png` 加 `#[cfg(not(windows))]` 桩、`plugin.rs` 两行 `raw_arg` 改 `arg`、
  链接时用 `cargo rustc ... -- -C link-arg=-l:libssl.so.3 -C link-arg=-l:libcrypto.so.3`（否则 `btls-sys` 自带的
  BoringSSL `libssl.a` 会被 `-lssl` 抢先匹配，与 `reqwest/native-tls` 的系统 OpenSSL 符号混用，首次 HTTPS 请求即段错误）。
  同时也用 `HTTPS_PROXY=http://127.0.0.1:9` 阻断出站（离线环境）。
  冒烟脚本（Playwright headless Chromium，`--no-sandbox`）结果：
  - `/?token=...` 200，`/pkg/app.js` 200 `text/javascript`，`/pkg/app_bg.wasm` 200 `application/wasm`，`/pkg/nope` 404；
    CSP 含 `'wasm-unsafe-eval'`。
  - 页面 `window.__PARABLE_UI === 'rust'`，`pageerror` 0，failed request 0；唯一控制台错误是离线环境
    `https://api.github.com/repos/eason56789/parable/releases/latest` 返回 403（更新检查，属预期）。
  - 设置页 21 个 tab（`g s v net ws phone a bg n sp inj m p mem mcp hk bh u d arch ab`）全部渲染出内容，
    `phone` 页显示配对二维码卡片；Escape 可关闭设置。
  - 插件 / 自动化 / 团队（团队大纲）三整页渲染正常；点 `#nc` 能收掉整页回到聊天；输入框可输入；
    `#fileIn` 选文件后 composer 出现附件 chip；Ctrl+K 打开命令面板并能搜到「打开设置」。
- harness 端代码改动只有 `crates/harness/src/server.rs`（`/pkg/{file}` 路由 + CSP `'wasm-unsafe-eval'` + 内嵌
  `web/pkg` 副本），本次已在 Linux 上随之编过（含临时的 4 处适配），改动本身无 warning。
