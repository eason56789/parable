//! 侧栏：终端渲染 / 部署页 / 侧边对话（side chat 浮窗，含附件、发送、停止、工作区条）。
//!
//! 移植自 legacy-js.txt 22549–23166：
//! `spRenderTerminal` `spRenderDeploy` `spDeployLoad` `spSideChatInit` `sideWkPaint`
//! `sideWkStop` `spRenderSideChat` `spSideSync` `spSideChrome` `spSideBind`
//! `spSideAddFiles` `spSideAtts` `spSideSend` `floatMenu` `pickMenu` `sigStopSide`。

use crate::api;
use crate::chat_msg;
use crate::dom::{self, El};
use crate::i18n;
use crate::icons;
use crate::md;
use crate::models_page;
use crate::session_ops;
use crate::settings;
use crate::state;
use crate::tools_ui;
use crate::ui_kit;
use crate::util;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;
use web_sys::{File, FileList, HtmlElement, HtmlInputElement, RequestInit};

// ------------------------------------------------------------------ 标签对象

/// 侧栏标签（legacy JS `{ id, kind, title, st }`）。`st` 为可变会话状态，
/// 用 `Rc<RefCell<Value>>` 共享，便于在事件闭包内读写。
#[derive(Clone, Default)]
pub struct SpTab {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub st: Rc<RefCell<Value>>,
}

impl SpTab {
    pub fn new(id: &str, kind: &str, title: &str, st: Value) -> Self {
        SpTab {
            id: id.to_string(),
            kind: kind.to_string(),
            title: title.to_string(),
            st: Rc::new(RefCell::new(st)),
        }
    }
}

// ------------------------------------------------------------------ 模块状态

crate::gcell!(active_id: String = String::new());
/// 骨架消息节点的身份签名缓存（下标 → signature），对应 JS `n.__m`。
crate::gcell!(node_sig: HashMap<usize, String> = HashMap::new());

fn is_active(tab: &SpTab) -> bool {
    active_id() == tab.id
}

// ── 暂未落地的兄弟模块接线（GAP；集成阶段替换为真实跨模块调用，签名见汇报）──
fn sp_save() {}
fn model_ok() -> bool {
    !settings::s().model.is_empty()
}
fn lvl_name(n: f64) -> String {
    format!("{}", n as i64)
}
fn level_options() -> Vec<f64> {
    vec![0.0, 1.0, 2.0]
}
fn pb_render_bar(_bar: Option<&El>, _chip: Option<&El>, _git: Option<&El>, _show: bool) {}
fn pb_open(_anchor: &El) {}
fn pb_close() {}
fn pb_open_git() {}
fn pk_render_into(_root: &El) {}
fn tp_render() {}
fn render_mm() {}
fn branch_chat(_sid: &str, _at: f64, _title: &str) {}
fn sp_side_pending(_host: &El, _tab: &SpTab) {}
fn sp_side_idx(_tab: &SpTab, i: usize) -> f64 {
    i as f64
}
fn sp_side_regen(_tab: &SpTab, _i: usize, _at: f64) {}
fn sp_side_edit(_tab: &SpTab, _i: usize, _at: f64, _n: &El, _m: &Value) {}
fn sp_side_del(_tab: &SpTab, _i: usize, _at: f64) {}

// ------------------------------------------------------------------ 小工具

fn st_str(tab: &SpTab, k: &str) -> String {
    util::vstr(&tab.st.borrow(), k)
}
fn st_num(tab: &SpTab, k: &str, d: f64) -> f64 {
    util::vnum(&tab.st.borrow(), k, d)
}
fn st_bool(tab: &SpTab, k: &str, d: bool) -> bool {
    util::vbool(&tab.st.borrow(), k, d)
}
fn st_arr(tab: &SpTab, k: &str) -> Vec<Value> {
    util::varr(&tab.st.borrow(), k)
}

fn cid() -> String {
    let t = (dom::now_ms() as u64).to_string();
    let r = (js_sys::Math::random() * 1e6) as u64;
    format!("term_c{}{}", t, r)
}

fn insert_before(parent: &El, child: &El, anchor: Option<&El>) {
    let p: &web_sys::Node = parent.unchecked_ref();
    let c: &web_sys::Node = child.unchecked_ref();
    let a = anchor.map(|x| x.unchecked_ref::<web_sys::Node>());
    let _ = p.insert_before(c, a.as_deref());
}

// ================================================================== 终端面板

/// `spRenderTerminal(host, tab)`
pub fn sp_render_terminal(host: &El, tab: &SpTab) {
    {
        let mut st = tab.st.borrow_mut();
        if st.get("out").map(|v| v.is_null()).unwrap_or(true) {
            st["out"] = Value::String(String::new());
        }
        if st.get("run_id").map(|v| v.is_null()).unwrap_or(true) {
            st["run_id"] = Value::Null;
        }
    }
    dom::html(
        host,
        "<div class=\"spterm\"><div class=\"log\" id=\"spt-log\"></div>\
         <div class=\"cmd\"><span class=\"pr\">$</span>\
         <input id=\"spt-in\" spellcheck=\"false\" autocomplete=\"off\"></div></div>",
    );
    if let Some(l) = dom::qs_in(host, "#spt-log") {
        dom::text(&l, &st_str(tab, "out"));
    }
    if let Some(inp) = dom::qs_in(host, "#spt-in") {
        let host_c = host.clone();
        let tab_c = tab.clone();
        let inp_c = inp.clone();
        dom::on_keydown(&inp, move |e| {
            if e.key() == "Enter" {
                let (h, t, i) = (host_c.clone(), tab_c.clone(), inp_c.clone());
                api::spawn(async move { terminal_run(&h, &t, &i).await });
            }
        });
    }
}

async fn terminal_run(host: &El, tab: &SpTab, inp: &El) {
    let cmd = dom::val(inp).trim().to_string();
    if cmd.is_empty() {
        return;
    }
    dom::set_val(inp, "");
    {
        let mut st = tab.st.borrow_mut();
        let mut out = util::vstr(&st, "out");
        out.push_str("$ ");
        out.push_str(&cmd);
        out.push('\n');
        st["out"] = Value::String(out);
    }
    if let Some(l) = dom::qs_in(host, "#spt-log") {
        dom::text(&l, &st_str(tab, "out"));
        dom::set_scroll_top(&l, dom::scroll_height(&l));
    }
    let id = cid();
    tab.st.borrow_mut()["run_id"] = Value::String(id.clone());

    match api::post("/term/exec", json!({"command": cmd, "call_id": id})).await {
        Ok(res) => {
            let mut st = tab.st.borrow_mut();
            let mut out = util::vstr(&st, "out");
            if let Some(e) = res.get("error") {
                out.push_str(&util::to_str(e));
                out.push('\n');
            } else if let Some(o) = res.get("stdout") {
                let so = util::to_str(o);
                out.push_str(so.trim_end_matches('\n'));
                out.push('\n');
            }
            out.push('\n');
            st["out"] = Value::String(out);
            st["run_id"] = Value::Null;
        }
        Err(e) => {
            let mut st = tab.st.borrow_mut();
            let mut out = util::vstr(&st, "out");
            out.push_str(&e);
            out.push('\n');
            st["out"] = Value::String(out);
            st["run_id"] = Value::Null;
        }
    }

    // 异步操作期间用户可能切到别的标签，别把后台标签写进当前面板。
    if is_active(tab) {
        if let Some(body) = dom::by_id("spbody") {
            if let Some(l2) = dom::qs_in(&body, "#spt-log") {
                dom::text(&l2, &st_str(tab, "out"));
                dom::set_scroll_top(&l2, dom::scroll_height(&l2));
            }
        }
    }
}

// ================================================================== 部署面板

/// `spRenderDeploy(host)`
pub fn sp_render_deploy(host: &El) {
    let h = util::esc(&i18n::t("sp_deploy"));
    let hd = util::esc(&i18n::t("sp_deploy_h"));
    let hint = util::esc(&i18n::t("dep_hint"));
    dom::html(
        host,
        &format!(
            "<div class=\"spl\"><h2>{h}</h2><p>{hd}</p>\
             <div id=\"spdep\" class=\"spdep\"><div class=\"pload\"></div></div>\
             <p class=\"spdhint\">{hint}</p></div>"
        ),
    );
    let host_c = host.clone();
    api::spawn(async move { sp_deploy_load(&host_c).await });
}

/// `spDeployLoad(host)` —— 数据源：/git/status、/term/list、/fs/tree，离线按空态渲染。
pub async fn sp_deploy_load(host: &El) {
    let Some(box_el) = dom::qs_in(host, "#spdep") else { return };

    let g = api::get("/git/status").await;
    let tm = api::get("/term/list").await;
    let tr = api::get("/fs/tree?path=").await;

    let gs: Option<Value> = g.as_ref().ok().and_then(|v| v.get("status").cloned());
    let jobs: Vec<Value> = tm.as_ref().ok().map(|v| util::varr(v, "jobs")).unwrap_or_default();
    let entries: Vec<Value> = tr.as_ref().ok().map(|v| util::varr(v, "entries")).unwrap_or_default();

    if !box_el.is_connected() {
        return;
    }

    let row = |k: &str, v: &str| {
        format!(
            "<div class=\"spdr\"><span>{}</span><b>{}</b></div>",
            util::esc(k),
            util::esc(v)
        )
    };

    let mut rows: Vec<String> = Vec::new();
    let repo = gs.as_ref().map(|s| util::vbool(s, "is_repo", false)).unwrap_or(false);
    if repo {
        let branch = gs.as_ref().map(|s| util::vstr(s, "branch")).unwrap_or_default();
        let branch = if branch.is_empty() { "HEAD".to_string() } else { branch };
        let files = gs.as_ref().map(|s| util::varr(s, "files")).unwrap_or_default();
        rows.push(row(&i18n::t("dep_branch"), &branch));
        rows.push(row(&i18n::t("dep_changes"), &files.len().to_string()));
    } else {
        rows.push(row(&i18n::t("dep_branch"), &i18n::t("dep_not_repo")));
    }

    let names: Vec<String> = entries
        .iter()
        .map(|e| {
            let n = util::vstr(e, "name");
            if n.is_empty() { util::vstr(e, "path") } else { n }
        })
        .collect();
    let build = if names.iter().any(|n| n == "Cargo.toml") {
        "cargo build --release"
    } else if names.iter().any(|n| n == "package.json") {
        "npm run build"
    } else if names.iter().any(|n| n == "Makefile") {
        "make"
    } else if names.iter().any(|n| n == "pyproject.toml") {
        "python -m build"
    } else {
        ""
    };
    rows.push(row(
        &i18n::t("dep_build"),
        &if build.is_empty() {
            i18n::t("dep_build_none")
        } else {
            build.to_string()
        },
    ));

    let running = jobs
        .iter()
        .filter(|j| util::vstr(j, "status") == "running")
        .count();
    rows.push(row(
        &i18n::t("dep_terms"),
        &format!("{} / {}", running, jobs.len()),
    ));

    let cmd = if build.is_empty() {
        String::new()
    } else {
        format!("<div class=\"spdcmd\">$ {}</div>", util::esc(build))
    };
    dom::html(&box_el, &format!("{}{}", rows.join(""), cmd));
}

// ================================================================== 辅助对话

/// `spSideChatInit(tab)` —— fork 主对话创建侧聊会话。
pub async fn sp_side_chat_init(tab: &SpTab) {
    let src = state::conv_id();
    let mut body = json!({"title": i18n::t("sp_sidechat"), "side": true});
    let path = if src.is_empty() { "/session/new" } else { "/session/fork" };
    if !src.is_empty() {
        body["session_id"] = Value::String(src);
    }
    match api::post(path, body).await {
        Ok(res) => {
            if let Some(s) = res.get("session") {
                tab.st.borrow_mut()["sid"] = Value::String(util::vstr(s, "id"));
            }
            let forked = util::vnum(&res, "forked_at", 0.0);
            tab.st.borrow_mut()["forked"] = Value::from(forked);
            sp_save();
        }
        Err(e) => ui_kit::toast(&e),
    }
}

/// `sideWkPaint(a, t0)` —— 顶部状态行「工作中 x 秒」走光。
pub fn side_wk_paint(a: &El, t0: f64) {
    let Some(el) = dom::qs_in(a, ".wktop") else { return };
    dom::add_cls(&el, "on");
    dom::rm_cls(&el, "done");
    if let Some(tx) = dom::qs_in(&el, ".wkx") {
        let dur = chat_msg::fmt_dur(dom::now_ms() - t0);
        dom::text(&tx, &format!("{} {}", i18n::t("working"), dur));
        if !dom::has_cls(&tx, "shim") {
            dom::add_cls(&tx, "shim");
            chat_msg::shim_sync(&tx);
        }
    }
}

/// `sideWkStop(a, ms)` —— 收尾定格「已工作 x 秒」开合头。
pub fn side_wk_stop(a: &El, ms: Option<f64>) {
    let Some(el) = dom::qs_in(a, ".wktop") else { return };
    dom::rm_cls(&el, "on");
    dom::add_cls(&el, "done");
    if let Some(tx) = dom::qs_in(&el, ".wkx") {
        dom::rm_cls(&tx, "shim");
        dom::style_rm(&tx, "backgroundPosition");
        dom::style_rm(&tx, "--spread");
        if let Some(ms) = ms {
            let label = i18n::tf("worked_done", &[("t", &chat_msg::fmt_dur(ms))]);
            chat_msg::wk_set_label(a, &label);
        }
    }
    let folded = chat_msg::fold_turn_process(a) != 0;
    dom::cls(a, "nofold", !folded);
}

/// `spRenderSideChat(host, tab)`
pub fn sp_render_side_chat(host: &El, tab: &SpTab) {
    {
        let mut st = tab.st.borrow_mut();
        if st.get("msgs").map(|v| !v.is_array()).unwrap_or(true) {
            st["msgs"] = Value::Array(Vec::new());
        }
        if st.get("atts").map(|v| !v.is_array()).unwrap_or(true) {
            st["atts"] = Value::Array(Vec::new());
        }
    }

    // 骨架只建一次：流式期间只增量改消息节点，避免输入框闪一下、丢焦点。
    if dom::data(host, "sc") != tab.id {
        dom::set_data(host, "sc", &tab.id);
        let att_title = if settings::s().lang == "zh" {
            "添加附件"
        } else {
            "Add attachment"
        };
        let ph = util::esc(&i18n::t("ph2"));
        let skeleton = format!(
            "<div class=\"spsc empty\">\
               <div class=\"spc-empty\" id=\"spc-empty\" hidden>\
                 <div class=\"gr\"><h1 id=\"spc-gt\"></h1></div>\
               </div>\
               <div class=\"msgs\" id=\"spc-msgs\"></div>\
               <div id=\"spc-perm\"></div>\
               <div class=\"projbar\" id=\"spc-projbar\" hidden>\
                 <button class=\"pb-chip\" id=\"spc-chip\" type=\"button\" aria-haspopup=\"true\" aria-expanded=\"false\">\
                   <span class=\"pb-ic\" data-ic=\"folder\"></span><span class=\"pb-name\"></span>\
                   <span class=\"pb-chev\" data-ic=\"chev\"></span>\
                 </button>\
                 <button class=\"pb-git\" id=\"spc-git\" type=\"button\" hidden title=\"\"></button>\
               </div>\
               <div class=\"box\">\
                 <div id=\"spc-atts\"></div>\
                 <textarea id=\"spc-in\" rows=\"1\" placeholder=\"{ph}\"></textarea>\
                 <div class=\"tools\">\
                   <button class=\"ib\" id=\"spc-att\" title=\"{att_title}\">{ic_clip}</button>\
                   <button class=\"ms\" id=\"spc-pm\">{ic_tune}<span id=\"spc-pml\"></span></button>\
                   <span class=\"fl\"></span>\
                   <button class=\"ms\" id=\"spc-lv\"><span id=\"spc-lvl\"></span>{ic_chev}</button>\
                   <button class=\"ms\" id=\"spc-ml\"><span id=\"spc-mltx\"></span>{ic_chev}</button>\
                   <button class=\"send\" id=\"spc-send\"></button>\
                 </div>\
               </div>\
               <div class=\"chips\" id=\"spc-chips\"></div>\
               <div class=\"sbar spcbar\">\
                 <button class=\"sbtn\" id=\"spc-sb-stats\">{ic_clock}<span id=\"spc-stats-tx\">0 {u_turns} 0 {u_steps}</span></button>\
                 <button class=\"sbtn\" id=\"spc-sb-token\">{ic_db}<span id=\"spc-token-tx\">0 tok</span></button>\
                 <button class=\"sbtn\" id=\"spc-sb-ctx\">{ic_circle}<span id=\"spc-ctx-tx\">0%</span></button>\
               </div>\
             </div>",
            ic_clip = icons::ic("clip"),
            ic_tune = icons::ic("tune"),
            ic_chev = icons::ic("chev"),
            ic_clock = icons::ic("clock"),
            ic_db = icons::ic("db"),
            ic_circle = icons::ic("circle"),
            u_turns = util::esc(&i18n::t("u_turns")),
            u_steps = util::esc(&i18n::t("u_steps")),
        );
        dom::html(host, &skeleton);
        icons::hydrate_icons(host);
        sp_side_bind(host, tab);
    }
    sp_side_sync(host, tab);
    sp_side_chrome(host, tab);
    sp_side_atts(host, tab);
}

/// `spSideSync(host, tab)` —— 消息列表增量渲染，不重建容器、不重复追加正文。
pub fn sp_side_sync(host: &El, tab: &SpTab) {
    if host.id() == "spbody" && !is_active(tab) {
        return;
    }
    let Some(box_el) = dom::qs_in(host, "#spc-msgs") else { return };
    let list = st_arr(tab, "msgs");

    if let Some(wrap) = dom::qs_in(host, ".spsc") {
        dom::cls(&wrap, "empty", list.is_empty());
    }

    let mut children = dom::children(&box_el);
    while children.len() > list.len() {
        if let Some(last) = children.pop() {
            dom::remove(&last);
        }
    }

    let streaming = st_bool(tab, "streaming", false);
    let t0 = st_num(tab, "t0", 0.0);

    for (i, m) in list.iter().enumerate() {
        let mut n = dom::children(&box_el).into_iter().nth(i);
        if n.is_none() {
            let el = dom::create("div");
            dom::append(&box_el, &el);
            n = Some(el);
        }
        let n = n.unwrap();
        let role = util::vstr(m, "role");
        let cls = if role == "user" {
            "msg u"
        } else if role == "error" {
            "msg err"
        } else {
            "msg a"
        };
        if n.class_name() != cls {
            n.set_class_name(cls);
        }

        // 身份变了必须整块重建：否则操作条闭包还抓着旧消息对象。
        let sig = format!(
            "{}|{}|{}|{}",
            role,
            util::vstr(m, "text"),
            util::varr(m, "tools").len(),
            util::vnum(m, "ts", 0.0)
        );
        let cached = node_sig().get(&i).cloned().unwrap_or_default();
        if cached != sig {
            with_node_sig(|h| {
                h.insert(i, sig);
            });
            dom::html(&n, "");
            dom::rm_attr(&n, "data-init");
            dom::rm_attr(&n, "data-tx");
            dom::rm_attr(&n, "data-editing");
        }

        // 就地编辑中：跳过，别冲掉 textarea 和保存/取消按钮。
        if dom::data(&n, "editing") == "1" {
            continue;
        }

        if role == "assistant" {
            let has_wktop = dom::qs_in(&n, ".wktop").is_some();
            let has_ab = dom::qs_in(&n, ".ab").is_some();
            let has_arow = dom::qs_in(&n, ".arow").is_some();
            if dom::data(&n, "init") != "1" || !has_wktop || !has_ab || !has_arow {
                dom::html(
                    &n,
                    &format!(
                        "<div class=\"wktop on\"><span class=\"wkd\"></span><span class=\"wkx\"></span>\
                         <span class=\"wkchev\">{chev}</span></div>\
                         <div class=\"ab\"><div class=\"abtx\"></div></div>\
                         <div class=\"arow\"><div class=\"acts\"></div><span class=\"ts\"></span></div>",
                        chev = icons::ic("chev"),
                    ),
                );
                dom::set_data(&n, "init", "1");
                dom::rm_attr(&n, "data-tx");
                chat_msg::bind_wk_top(&n);
            }

            let ab = dom::qs_in(&n, ".ab").unwrap();
            let abtx = dom::qs_in(&ab, ":scope > .abtx");
            if let Some(abtx) = &abtx {
                let text = util::vstr(m, "text");
                if dom::data(abtx, "tx") != text {
                    dom::set_data(abtx, "tx", &text);
                    dom::html(abtx, "");
                    md::render_blocks(abtx, &text);
                }
            }

            // 工具卡排在正文前面（先调工具、再出结论）。
            for t in util::varr(m, "tools") {
                let tid = util::vstr(&t, "id");
                let tname = util::vstr(&t, "name");
                let args = util::vget(m, "args");
                let mut card = dom::qsa_in(&ab, "[data-call]")
                    .into_iter()
                    .find(|el| dom::data(el, "call") == tid);
                if card.is_none() {
                    let title = session_ops::tool_desc(&tname, &args);
                    let c = tools_ui::tool_card(&ab, &tid, &tname, &title);
                    if let Some(abtx) = &abtx {
                        insert_before(&ab, &c, Some(abtx));
                    }
                    dom::set_data(
                        &c,
                        "args",
                        &serde_json::to_string(&args).unwrap_or_else(|_| "{}".to_string()),
                    );
                    dom::rm_cls(&c, "msg");
                    card = Some(c);
                }
                if let Some(card) = &card {
                    if let Some(disp) = t.get("display") {
                        let ok = util::vbool(&t, "ok", true);
                        let title = util::vstr(&t, "title");
                        tools_ui::fill_tool_card(card, disp, ok, &title, false);
                    }
                }
            }

            let running = streaming && i == list.len() - 1;
            if running {
                side_wk_paint(&n, t0);
            } else {
                chat_msg::compact_tool_runs(&ab);
                chat_msg::tg_settle(&n);
                side_wk_stop(&n, Some(util::vnum(m, "doneMs", 0.0)));
            }

            // 操作行：按钮靠左、时间靠右。
            let mut ar = dom::qs_in(&n, ".arow");
            if ar.is_none() {
                let el = dom::create("div");
                el.set_class_name("arow");
                dom::html(&el, "<div class=\"acts\"></div><span class=\"ts\"></span>");
                dom::append(&n, &el);
                ar = Some(el);
            }
            let ar = ar.unwrap();
            {
                let tab_c = tab.clone();
                let n_c = n.clone();
                let m_c = m.clone();
                let i_c = i;
                dom::on_click(&ar, move |ev| {
                    let Some(b) = dom::target_el(&ev).and_then(|e| dom::closest(&e, "[data-sa]")) else { return };
                    let k = dom::data(&b, "sa");
                    if k == "copy" {
                        let _ = chat_run_copy_text(&util::vstr(&m_c, "text"));
                        return;
                    }
                    let at = sp_side_idx(&tab_c, i_c);
                    match k.as_str() {
                        "re" => sp_side_regen(&tab_c, i_c, at),
                        "edit" => sp_side_edit(&tab_c, i_c, at, &n_c, &m_c),
                        "del" => sp_side_del(&tab_c, i_c, at),
                        "branch" => {
                            let bidx = sp_side_idx(&tab_c, i_c) + 1.0;
                            let sid = if state::conv_id().is_empty() {
                                st_str(&tab_c, "sid")
                            } else {
                                state::conv_id()
                            };
                            let base = if !tab_c.title.is_empty() {
                                tab_c.title.clone()
                            } else if settings::s().lang == "zh" {
                                "辅助对话".to_string()
                            } else {
                                "Side chat".to_string()
                            };
                            let btitle = if settings::s().lang == "zh" {
                                format!("{} · 分支", base)
                            } else {
                                format!("{} · Branch", base)
                            };
                            branch_chat(&sid, bidx, &btitle);
                        }
                        _ => {}
                    }
                });
            }

            let acts = dom::qs_in(&ar, ".acts");
            if let Some(acts) = &acts {
                if dom::data(acts, "built") != "1" {
                    dom::set_data(acts, "built", "1");
                    dom::html(
                        acts,
                        &format!(
                            "<button class=\"ib\" data-sa=\"copy\" title=\"{t_copy}\">{ic_copy}</button>\
                             <button class=\"ib\" data-sa=\"re\" title=\"{t_regen}\">{ic_retry}</button>\
                             <button class=\"ib\" data-sa=\"edit\" title=\"{t_edit}\">{ic_edit}</button>\
                             <button class=\"ib\" data-sa=\"branch\" title=\"{t_branch}\">{ic_branch}</button>\
                             <button class=\"ib danger\" data-sa=\"del\" title=\"{t_del}\">{ic_trash}</button>",
                            t_copy = i18n::t("copy"),
                            t_regen = i18n::t("regen"),
                            t_edit = i18n::t("editmsg"),
                            t_branch = i18n::t("branch"),
                            t_del = i18n::t("delmsg"),
                            ic_copy = icons::ic("copy"),
                            ic_retry = icons::ic("retry"),
                            ic_edit = icons::ic("edit"),
                            ic_branch = icons::ic("branch"),
                            ic_trash = icons::ic("trash"),
                        ),
                    );
                }
                let ts = dom::qs_in(&ar, ".ts");
                if running {
                    dom::rm_cls(acts, "show");
                    if let Some(ts) = &ts {
                        dom::add_cls(ts, "hide");
                    }
                } else {
                    dom::add_cls(acts, "show");
                    if let Some(ts) = &ts {
                        let ts_v = util::vnum(m, "ts", 0.0);
                        if ts_v != 0.0 {
                            dom::text(ts, &chat_msg::fmt_when(ts_v));
                        }
                        dom::rm_cls(ts, "hide");
                    }
                }
            }
        } else if role == "error" {
            let text = util::vstr(m, "text");
            if dom::get_text(&n) != text {
                dom::text(&n, &text);
            }
        } else {
            // 用户气泡：与主对话同一个 .ub（按内容收缩、贴右）。
            let mut ub = dom::qs_in(&n, ".ub");
            if ub.is_none() {
                dom::html(&n, "<div class=\"ub\"></div>");
                ub = dom::qs_in(&n, ".ub");
            }
            if let Some(ub) = &ub {
                let text = util::vstr(m, "text");
                if dom::get_text(ub) != text {
                    dom::text(ub, &text);
                }
            }
        }
    }

    // 空态：问候 + 建议 chips（点击填入输入框）。
    if let Some(empty) = dom::qs_in(host, "#spc-empty") {
        let hide = !list.is_empty();
        dom::set_hidden(&empty, hide);
        if !hide {
            if let Some(gt) = dom::qs_in(host, "#spc-gt") {
                dom::text(&gt, &settings::greet());
            }
            if let Some(chips) = dom::qs_in(host, "#spc-chips") {
                let arr = i18n::t_arr("chips");
                let cj = format!("{}|{}", settings::s().lang, arr.join("|"));
                if dom::data(&chips, "cj") != cj {
                    dom::set_data(&chips, "cj", &cj);
                    let html = arr
                        .iter()
                        .enumerate()
                        .map(|(i, c)| {
                            format!("<button data-p=\"{}\">{}</button>", i, util::esc(c))
                        })
                        .collect::<Vec<_>>()
                        .join("");
                    dom::html(&chips, &html);
                }
            }
        }
    }

    sp_side_pending(host, tab);

    let at_bottom = dom::scroll_top(&box_el) + dom::client_height(&box_el)
        >= dom::scroll_height(&box_el) - 80.0;
    if at_bottom || streaming {
        dom::set_scroll_top(&box_el, dom::scroll_height(&box_el));
    }
}

/// `spSideChrome(host, tab)` —— 输入框外观：权限胶囊、模型胶囊、发送键。
pub fn sp_side_chrome(host: &El, tab: &SpTab) {
    if host.id() == "spbody" && !is_active(tab) {
        return;
    }
    let projbar = dom::qs_in(host, "#spc-projbar");
    let chip = dom::qs_in(host, "#spc-chip");
    let git = dom::qs_in(host, "#spc-git");
    let show = st_arr(tab, "msgs").is_empty();
    pb_render_bar(projbar.as_ref(), chip.as_ref(), git.as_ref(), show);

    if let Some(pml) = dom::qs_in(host, "#spc-pml") {
        dom::text(&pml, &i18n::t(&format!("p_{}", settings::s().perm)));
    }
    if let Some(mtx) = dom::qs_in(host, "#spc-mltx") {
        dom::text(&mtx, &models_page::model_label());
        if let Some(parent) = mtx.parent_element() {
            dom::cls(&parent, "todo", !model_ok());
        }
    }
    if let Some(lvx) = dom::qs_in(host, "#spc-lvl") {
        dom::text(&lvx, &lvl_name(settings::s().lvl));
    }

    let inp = dom::qs_in(host, "#spc-in");
    if let Some(inp) = &inp {
        inp.set_attribute("placeholder", &i18n::t("ph2")).ok();
    }
    if let Some(sd) = dom::qs_in(host, "#spc-send") {
        let streaming = st_bool(tab, "streaming", false);
        dom::html(&sd, &icons::ic(if streaming { "stop" } else { "send" }));
        let empty_in = inp.as_ref().map(|i| dom::val(i).trim().is_empty()).unwrap_or(true);
        let has_att = !st_arr(tab, "atts").is_empty();
        dom::set_disabled(&sd, !streaming && empty_in && !has_att);
    }
}

/// `spSideBind(host, tab)` —— 绑定输入框自适应、键盘、发送、菜单、附件、项目条。
pub fn sp_side_bind(host: &El, tab: &SpTab) {
    let Some(inp) = dom::qs_in(host, "#spc-in") else { return };
    let inp_c = inp.clone();

    let fit = {
        let inp_f = inp_c.clone();
        move || {
            dom::style(&inp_f, "height", "0px");
            let h = (dom::scroll_height(&inp_f) as f64).max(24.0).min(200.0);
            dom::style(&inp_f, "height", &format!("{}px", h));
        }
    };

    let fit_c = fit.clone();
    let host_c = host.clone();
    let tab_c = tab.clone();
    dom::on_input(&inp, move |_v| {
        fit_c();
        sp_side_chrome(&host_c, &tab_c);
    });

    // 首帧布局稳定后再归位，避免空输入框被量成大气球。
    dom::raf({
        let inp_r = inp_c.clone();
        let fit_r = fit.clone();
        move || {
            if dom::val(&inp_r).trim().is_empty() {
                dom::style(&inp_r, "height", "24px");
            } else {
                fit_r();
            }
        }
    });

    let host_k = host.clone();
    let tab_k = tab.clone();
    dom::on_keydown(&inp, move |e| {
        if e.key() == "Enter" && !e.shift_key() && !e.is_composing() {
            e.prevent_default();
            sp_side_send(&host_k, &tab_k);
        }
    });

    if let Some(sd) = dom::qs_in(host, "#spc-send") {
        let h = host.clone();
        let t = tab.clone();
        dom::on_click0(&sd, move || sp_side_send(&h, &t));
    }

    // 模型选择：分组下拉浮动菜单。
    if let Some(ml) = dom::qs_in(host, "#spc-ml") {
        dom::on_click(&ml, move |ev| {
            dom::stop(&ev);
            if let Some(anchor) = dom::current_target_el(&ev) {
                pk_render_into(&float_menu(&anchor));
            }
        });
    }

    // 权限档位。
    if let Some(pm) = dom::qs_in(host, "#spc-pm") {
        let host_pm: El = host.clone();
        let tab_pm: SpTab = tab.clone();
        dom::on_click(&pm, move |ev| {
            dom::stop(&ev);
            let anchor = match dom::current_target_el(&ev) {
                Some(a) => a,
                None => return,
            };
            let groups = vec![MenuGroup {
                title: i18n::t("permT"),
                items: PK
                    .iter()
                    .map(|k| MenuItem {
                        v: k.to_string(),
                        label: i18n::t(&format!("p_{}", k)),
                        sub: i18n::t(&format!("d_{}", k)),
                        on: settings::s().perm == *k,
                    })
                    .collect(),
            }];
            let h = host_pm.clone();
            let t = tab_pm.clone();
            pick_menu(&anchor, groups, move |v| {
                settings::set_s(|s| s.perm = v);
                settings::apply(true);
                tp_render();
                render_mm();
                sp_side_chrome(&h, &t);
            });
        });
    }

    // 思考强度档位。
    if let Some(lv) = dom::qs_in(host, "#spc-lv") {
        let host_lv: El = host.clone();
        let tab_lv: SpTab = tab.clone();
        dom::on_click(&lv, move |ev| {
            dom::stop(&ev);
            let anchor = match dom::current_target_el(&ev) {
                Some(a) => a,
                None => return,
            };
            let groups = vec![MenuGroup {
                title: i18n::t("lvlT"),
                items: level_options()
                    .iter()
                    .map(|n| MenuItem {
                        v: n.to_string(),
                        label: lvl_name(*n),
                        sub: String::new(),
                        on: settings::s().lvl == *n,
                    })
                    .collect(),
            }];
            let h = host_lv.clone();
            let t = tab_lv.clone();
            pick_menu(&anchor, groups, move |v| {
                let n = v.parse::<f64>().unwrap_or(0.0);
                settings::set_s(|s| s.lvl = n);
                settings::apply(true);
                render_mm();
                sp_side_chrome(&h, &t);
            });
        });
    }

    // 附件：与主输入框同一个上传接口，落在本标签自己的 st.atts。
    let fi = dom::create("input");
    let fi_el = fi.dyn_ref::<HtmlInputElement>().unwrap();
    fi_el.set_type("file");
    fi_el.set_multiple(true);
    dom::style(&fi, "display", "none");
    dom::append(host, &fi);
    if let Some(att) = dom::qs_in(host, "#spc-att") {
        let fi_c = fi.clone();
        dom::on_click0(&att, move || {
            fi_c.dyn_ref::<HtmlInputElement>().unwrap().click();
        });
    }
    let host_f = host.clone();
    let tab_f = tab.clone();
    let fi_f = fi.clone();
    dom::on_event(&fi, "change", move |_ev| {
        let files = fi_f
            .dyn_ref::<HtmlInputElement>()
            .unwrap()
            .files()
            .map(|f| f.into())
            .unwrap_or(JsValue::UNDEFINED);
        sp_side_add_files(&host_f, &tab_f, files);
        fi_f.dyn_ref::<HtmlInputElement>().unwrap().set_value("");
    });

    // 项目条：chip 打开项目浮层，Git 徽标跳 Git 面板。
    if let Some(chip) = dom::qs_in(host, "#spc-chip") {
        let chip_c = chip.clone();
        dom::on_click(&chip, move |ev| {
            dom::stop(&ev);
            pb_close();
            pb_open(&chip_c);
        });
    }
    if let Some(git) = dom::qs_in(host, "#spc-git") {
        dom::on_click(&git, move |ev| {
            dom::stop(&ev);
            pb_open_git();
        });
    }

    // 建议 chips：点击填入输入框（不直接发送）。
    if let Some(chips) = dom::qs_in(host, "#spc-chips") {
        let h = host.clone();
        let t = tab.clone();
        let fit_c2 = fit.clone();
        dom::on_event(&chips, "click", move |ev| {
            let Some(b) = dom::target_el(&ev).and_then(|e| dom::closest(&e, "[data-p]")) else { return };
            let p: usize = dom::data(&b, "p").parse().unwrap_or(0);
            let cp = i18n::t_arr("cp");
            let val = cp.get(p).cloned().unwrap_or_default();
            if let Some(inp2) = dom::qs_in(&h, "#spc-in") {
                dom::set_val(&inp2, &val);
                fit_c2();
                dom::focus(&inp2);
            }
            sp_side_chrome(&h, &t);
        });
    }

    fit();
}

/// `spSideAddFiles(host, tab, files)`
pub async fn sp_side_add_files(host: &El, tab: &SpTab, files: JsValue) {
    let list = files
        .dyn_ref::<FileList>()
        .map(|fl| (0..fl.length()).filter_map(|i| fl.get(i)).collect::<Vec<File>>())
        .unwrap_or_default();

    for f in list {
        {
            let atts = st_arr(tab, "atts");
            if atts.len() >= 6 {
                break;
            }
        }
        let name = file_name(&f);
        let size = f.size() as f64;
        let att = json!({"name": name, "size": size, "path": "", "loading": true});
        {
            let mut st = tab.st.borrow_mut();
            if let Some(arr) = st.get_mut("atts").and_then(|v| v.as_array_mut()) {
                arr.push(att.clone());
            }
        }
        sp_side_atts(host, tab);

        let qname = js_sys::encode_uri_component(&name);
        let url = format!("/api/attachments?name={}", qname);
        let init = RequestInit::new();
        init.set_method("POST");
        let headers = web_sys::Headers::new().unwrap();
        let _ = headers.set("X-Parable-Token", &api::token());
        init.set_headers(&headers);
        init.set_body(&JsValue::from(f));

        let upload = async {
            match JsFuture::from(dom::win().fetch_with_str_and_init(&url, &init)).await {
                Ok(r) => {
                    let res: web_sys::Response = r.dyn_into().unwrap();
                    let ok = res.ok();
                    let status = res.status();
                    let tx = JsFuture::from(res.text().unwrap())
                        .await
                        .ok()
                        .and_then(|t| t.as_string())
                        .unwrap_or_default();
                    let data: Value = serde_json::from_str(&tx).unwrap_or(Value::Null);
                    let path = util::vstr(&data, "path");
                    if !ok || path.is_empty() {
                        let e = util::vstr(&data, "error");
                        Err(if e.is_empty() {
                            format!("{} {}", status, res.status_text())
                        } else {
                            e
                        })
                    } else {
                        Ok(path)
                    }
                }
                Err(e) => Err(js_err(e)),
            }
        }
        .await;

        match upload {
            Ok(path) => {
                let mut st = tab.st.borrow_mut();
                if let Some(arr) = st.get_mut("atts").and_then(|v| v.as_array_mut()) {
                    if let Some(a) = arr.iter_mut().find(|x| util::vstr(x, "name") == name) {
                        a["path"] = Value::String(path);
                        a["loading"] = Value::Bool(false);
                    }
                }
            }
            Err(e) => {
                let mut st = tab.st.borrow_mut();
                if let Some(arr) = st.get_mut("atts").and_then(|v| v.as_array_mut()) {
                    arr.retain(|x| util::vstr(x, "name") != name);
                }
                ui_kit::toast(&format!("{}{}", i18n::t("att_fail"), e));
            }
        }
        sp_side_atts(host, tab);
    }
    sp_side_chrome(host, tab);
}

/// `spSideAtts(host, tab)` —— 渲染附件芯片。
pub fn sp_side_atts(host: &El, tab: &SpTab) {
    if host.id() == "spbody" && !is_active(tab) {
        return;
    }
    let Some(el) = dom::qs_in(host, "#spc-atts") else { return };
    let atts = st_arr(tab, "atts");
    let html = atts
        .iter()
        .enumerate()
        .map(|(i, a)| {
            let loading = util::vbool(a, "loading", false);
            let cls = if loading { "att upl" } else { "att" };
            let upl = if loading { "<span class=\"upltxt\">…</span>" } else { "" };
            format!(
                "<span class=\"{}\">{ic_file}<b>{}</b>{}<span class=\"x\" data-sx=\"{}\">×</span></span>",
                cls,
                util::esc(&util::vstr(a, "name")),
                upl,
                i,
                ic_file = icons::ic("file"),
            )
        })
        .collect::<Vec<_>>()
        .join("");
    dom::html(&el, &html);

    let host_c = host.clone();
    let tab_c = tab.clone();
    for x in dom::qsa_in(&el, "[data-sx]") {
        let idx: usize = dom::data(&x, "sx").parse().unwrap_or(0);
        let h = host_c.clone();
        let t = tab_c.clone();
        dom::on_click0(&x, move || {
            let mut st = t.st.borrow_mut();
            if let Some(arr) = st.get_mut("atts").and_then(|v| v.as_array_mut()) {
                if idx < arr.len() {
                    arr.remove(idx);
                }
            }
            sp_side_atts(&h, &t);
            sp_side_chrome(&h, &t);
        });
    }
}

/// `spSideSend(host, tab)`
pub fn sp_side_send(host: &El, tab: &SpTab) {
    if !model_ok() {
        ui_kit::toast(&i18n::t("select_model"));
        sp_side_chrome(host, tab);
        return;
    }
    let inp = dom::qs_in(host, "#spc-in");
    let text = inp.as_ref().map(|i| dom::val(i).trim().to_string()).unwrap_or_default();

    if st_bool(tab, "streaming", false) {
        sig_stop_side(tab);
        return;
    }
    if text.is_empty() && st_arr(tab, "atts").is_empty() {
        return;
    }
    if st_str(tab, "sid").is_empty() {
        ui_kit::toast(&i18n::t("sp_sidechat_placeholder"));
        return;
    }

    if let Some(inp) = &inp {
        dom::set_val(inp, "");
        dom::style(inp, "height", "24px");
    }

    let user_msg = json!({"role": "user", "text": text});
    let ai_msg = json!({"role": "assistant", "text": ""});
    {
        let mut st = tab.st.borrow_mut();
        if let Some(arr) = st.get_mut("msgs").and_then(|v| v.as_array_mut()) {
            arr.push(user_msg.clone());
            arr.push(ai_msg.clone());
        }
        st["cur"] = ai_msg.clone();
        st["streaming"] = Value::Bool(true);
        st["t0"] = Value::from(dom::now_ms());
    }

    // 清理旧的秒级刷新定时器。
    let old_wkt = st_num(tab, "wkt", 0.0) as i32;
    if old_wkt != 0 {
        dom::clear_interval(old_wkt);
    }
    {
        let t = tab.clone();
        let wkt = dom::set_interval(1000, move || {
            let streaming = st_bool(&t, "streaming", false);
            if !streaming {
                let id = st_num(&t, "wkt", 0.0) as i32;
                if id != 0 {
                    dom::clear_interval(id);
                }
                t.st.borrow_mut()["wkt"] = Value::from(0);
                return;
            }
            if is_active(&t) {
                if let Some(body) = dom::by_id("spbody") {
                    sp_side_sync(&body, &t);
                }
            }
        });
        tab.st.borrow_mut()["wkt"] = Value::from(wkt);
    }

    sp_side_sync(host, tab);
    sp_side_chrome(host, tab);

    let atts: Vec<Value> = st_arr(tab, "atts")
        .into_iter()
        .filter(|a| !util::vstr(a, "path").is_empty())
        .map(|a| {
            json!({"path": util::vstr(&a, "path"), "name": util::vstr(&a, "name"), "size": util::vnum(&a, "size", 0.0)})
        })
        .collect();

    let body = json!({
        "session_id": st_str(tab, "sid"),
        "text": text,
        "attachments": atts,
        "model": settings::s().model,
        "permission_mode": settings::s().perm,
        "thinking_level": settings_core_clamp_lvl(),
    });

    let h = host.clone();
    let t = tab.clone();
    api::spawn(async move {
        match api::post("/chat", body).await {
            Ok(_) => {
                t.st.borrow_mut()["atts"] = Value::Array(Vec::new());
                sp_side_atts(&h, &t);
            }
            Err(e) => {
                let old_wkt = st_num(&t, "wkt", 0.0) as i32;
                if old_wkt != 0 {
                    dom::clear_interval(old_wkt);
                }
                let mut st = t.st.borrow_mut();
                st["streaming"] = Value::Bool(false);
                st["cur"] = Value::Null;
                st["wkt"] = Value::from(0);

                // 回滚两条乐观消息，把文字还给输入框；附件还在 st.atts。
                let mut msgs = util::varr(&st, "msgs");
                if let Some(ai_idx) = msgs.iter().position(|m| m == &ai_msg) {
                    if util::vstr(&msgs[ai_idx], "text").trim().is_empty() {
                        msgs.remove(ai_idx);
                    }
                }
                if let Some(ui_idx) = msgs.iter().position(|m| m == &user_msg) {
                    msgs.remove(ui_idx);
                }
                msgs.push(json!({"role": "error", "text": e}));
                st["msgs"] = Value::Array(msgs);
                drop(st);

                if let Some(inp) = dom::qs_in(&h, "#spc-in") {
                    if dom::val(&inp).trim().is_empty() {
                        dom::set_val(&inp, &text);
                    }
                }
                sp_side_sync(&h, &t);
                sp_side_chrome(&h, &t);
            }
        }
    });
}

/// `sigStopSide(tab)` —— 侧聊停止：同一中断接口，不碰主对话 busy 状态。
pub fn sig_stop_side(tab: &SpTab) {
    let sid = st_str(tab, "sid");
    let old_wkt = st_num(tab, "wkt", 0.0) as i32;
    {
        let mut st = tab.st.borrow_mut();
        st["streaming"] = Value::Bool(false);
        st["cur"] = Value::Null;
        if old_wkt != 0 {
            dom::clear_interval(old_wkt);
        }
        st["wkt"] = Value::from(0);
    }
    if sid.is_empty() {
        return;
    }
    let sid_c = sid;
    api::spawn(async move {
        let _ = api::post("/interrupt", json!({"session_id": sid_c})).await;
    });
}

// ================================================================== 浮动菜单

const PK: [&str; 3] = ["ask", "ws", "full"];

struct MenuItem {
    v: String,
    label: String,
    sub: String,
    on: bool,
}
struct MenuGroup {
    title: String,
    items: Vec<MenuItem>,
}

/// `floatMenu(anchor)` —— 贴触发胶囊往上弹的选择菜单。
pub fn float_menu(anchor: &El) -> El {
    for x in dom::qsa(".pickm") {
        dom::remove(&x);
    }
    for p in dom::qsa(".pop.open") {
        dom::rm_cls(&p, "open");
    }

    let box_el = dom::create("div");
    box_el.set_class_name("pop open pickm");
    dom::style(&box_el, "width", "max-content");
    dom::style(&box_el, "max-width", "calc(100vw - 16px)");
    dom::append(&dom::body(), &box_el);

    // 点菜单外部关闭：延迟一帧再挂捕获监听，避免本次点击立刻把它关掉。
    let box_c = box_el.clone();
    let off = Closure::<dyn FnMut(web_sys::Event)>::new(Box::new(move |_e: web_sys::Event| {
        dom::remove(&box_c);
    }));
    dom::set_timeout(0, move || {
        let _ = dom::doc().add_event_listener_with_callback("click", off.as_ref().unchecked_ref());
    });

    place_box(&box_el, anchor);
    let box_r = box_el.clone();
    let anchor_r = anchor.clone();
    dom::raf(move || place_box(&box_r, &anchor_r));

    // GAP: ResizeObserver 跟随内容宽度重贴 + window resize 一次性重摆，集成阶段补。

    let box_c2 = box_el.clone();
    dom::on_event(&box_el, "click", move |ev| {
        dom::stop(&ev);
    });

    box_el
}

fn place_box(box_el: &El, anchor: &El) {
    let r = anchor.get_bounding_client_rect();
    let h_el: &HtmlElement = box_el.unchecked_ref();
    let w = h_el.offset_width().max(560);
    let h = h_el.offset_height().max(300);
    let inner = dom::win().inner_width().ok().and_then(|v| v.as_f64()).unwrap_or(1200.0);
    let left = 8.0f64.max(r.left().min(inner - w as f64 - 8.0));
    let top = 8.0f64.max(r.top() - h as f64 - 8.0);
    dom::style(box_el, "left", &format!("{}px", left));
    dom::style(box_el, "top", &format!("{}px", top));
}

/// `pickMenu(anchor, groups, onPick)`
pub fn pick_menu(anchor: &El, groups: Vec<MenuGroup>, on_pick: impl Fn(String) + 'static) {
    let box_el = float_menu(anchor);
    let html = groups
        .iter()
        .map(|g| {
            let items = g
                .items
                .iter()
                .map(|it| {
                    let check = if it.on { icons::ic("check") } else { String::new() };
                    let sub = if it.sub.is_empty() {
                        String::new()
                    } else {
                        format!("<small>{}</small>", util::esc(&it.sub))
                    };
                    format!(
                        "<div class=\"mi\" data-pv=\"{}\"><div><div>{}</div>{}</div>{}</div>",
                        util::esc(&it.v),
                        util::esc(&it.label),
                        sub,
                        check,
                    )
                })
                .collect::<Vec<_>>()
                .join("");
            format!("<div class=\"gl\">{}</div>{}", util::esc(&g.title), items)
        })
        .collect::<Vec<_>>()
        .join("");
    dom::html(&box_el, &html);

    let box_c = box_el.clone();
    dom::on_click(&box_el, move |ev| {
        let Some(it) = dom::target_el(&ev).and_then(|e| dom::closest(&e, "[data-pv]")) else { return };
        on_pick(dom::data(&it, "pv"));
        dom::remove(&box_c);
    });

    place_box(&box_el, anchor);
}

// ------------------------------------------------------------------ 附件 / 辅助小工具

fn file_name(f: &File) -> String {
    js_sys::Reflect::get(f, &JsValue::from_str("name"))
        .ok()
        .and_then(|v| v.as_string())
        .unwrap_or_default()
}

fn js_err(e: JsValue) -> String {
    js_sys::Reflect::get(&e, &JsValue::from_str("message"))
        .ok()
        .and_then(|v| v.as_string())
        .or_else(|| e.as_string())
        .unwrap_or_else(|| "Failed to fetch".to_string())
}

fn chat_run_copy_text(s: &str) -> bool {
    // 侧聊复制走同步剪贴板 API；异步版 copy_text 仅用于聊天流消息的带提示复制。
    let _p = dom::copy_to_clipboard(s);
    true
}

fn settings_core_clamp_lvl() -> i32 {
    crate::settings_core::clamp_lvl()
}

/// 模块顶层接线（本段旧 JS 无顶层可执行语句）。
pub fn init() {}
