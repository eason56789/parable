//! 右侧边栏面板核心（legacy-js.txt 19418–20706）。
//!
//! 移植自旧 JS 的 `SP` 状态、按对话持久化、原生子 WebView 矩形/冻结、拖拽宽度、
//! 标签开合/切换、外链路由，以及 launcher / files / changes / review 四个面板渲染器。
//! 标签模型复用 `crate::sp_sidechat::SpTab`；浏览器 / 终端 / deploy / sidechat /
//! agent / git 面板由对应模块渲染，这里只做分发。

use crate::api;
use crate::dom::{self, El};
use crate::icons;
use crate::i18n;
use crate::settings;
use crate::sp_sidechat::SpTab;
use crate::state;
use crate::ui_kit;
use crate::util::{self, vbool, vget, vnum, vstr, varr};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::rc::Rc;
use wasm_bindgen::prelude::*;
use wasm_bindgen::closure::Closure;

crate::gcell!(sp_tabs: Vec<SpTab> = Vec::new());
crate::gcell!(sp_active: String = String::new());
crate::gcell!(sp_open_flag: bool = true);
crate::gcell!(sp_seq: u32 = 0);
crate::gcell!(sp_save_t: i32 = 0);
crate::gcell!(sp_conv_id: String = String::new());
crate::gcell!(sp_width: i32 = 0);

// 原生浏览器视口（桌面壳）
crate::gcell!(spb_label_seq: u32 = 0);
crate::gcell!(spb_rect_last: String = String::new());
crate::gcell!(spb_frozen: bool = false);
crate::gcell!(spb_freezing: bool = false);
crate::gcell!(spb_ready: Vec<String> = Vec::new());
crate::gcell!(spb_pending: Vec<String> = Vec::new());
crate::gcell!(spb_active_label: String = String::new());

const SP_KEY: &str = "cd-sp";
const SP_NONE: &str = "__none__";
const SPW_KEY: &str = "parable.spw2";

fn zh() -> bool {
    settings::s().lang == "zh"
}

fn find_tab(id: &str) -> Option<SpTab> {
    sp_tabs().into_iter().find(|t| t.id == id)
}

fn active_tab() -> Option<SpTab> {
    let a = sp_active();
    if a.is_empty() { None } else { find_tab(&a) }
}

// ------------------------------------------------------- 面板类型展示信息

const SP_KIND: &[(&str, &str, &str, &str)] = &[
    ("changes", "edit", "sp_changes", "sp_changes_h"),
    ("files", "folder", "sp_files", "sp_files_h"),
    ("browser", "globe", "sp_browser", "sp_browser_h"),
    ("terminal", "terminal", "sp_term", "sp_term_h"),
    ("review", "git", "sp_review", "sp_review_h"),
    ("git", "git", "sp_git", "sp_git_h"),
    ("deploy", "art", "sp_deploy", "sp_deploy_h"),
    ("sidechat", "chat", "sp_sidechat", "sp_sidechat_h"),
    ("agent", "user", "sp_agent", "sp_agent_h"),
    ("launcher", "panel", "sp_title", "sp_title_h"),
];

fn kind_info(kind: &str) -> (&str, &str, &str) {
    for (k, ic, t, d) in SP_KIND {
        if *k == kind {
            return (ic, t, d);
        }
    }
    ("panel", "sp_title", "sp_title_h")
}

fn if_empty(s: String, def: &str) -> String {
    if s.is_empty() { def.to_string() } else { s }
}

fn vnull(v: Option<&Value>) -> bool {
    v.map(|x| x.is_null()).unwrap_or(true)
}

// ------------------------------------------------------- 持久化（按对话）

/// 当前侧边栏归属的对话 id（无会话时用 SP_NONE）。
pub fn sp_scope_id() -> String {
    let id = state::conv_id();
    if id.is_empty() { SP_NONE.to_string() } else { id }
}

fn sp_store_read() -> Value {
    let raw = dom::ls_get(SP_KEY).map(|s| util::parse_json(&s)).unwrap_or(Value::Null);
    if !raw.is_null() {
        if vbool(&raw, "v", false) && vget(&raw, "convs").is_object() {
            return raw;
        }
        // v1 是「全局一套」：升级时挂到当前会话名下，不丢用户已经开着的标签。
        let sc = sp_scope_id();
        let tabs = varr(&raw, "tabs");
        let active = vstr(&raw, "active");
        return json!({
            "v": 2,
            "open": vbool(&raw, "open", true),
            "max": vbool(&raw, "max", false),
            "w": vnum(&raw, "w", 0.0),
            "convs": { sc: { "tabs": tabs, "active": active } }
        });
    }
    json!({ "v": 2, "open": true, "max": false, "w": 0, "convs": {} })
}

fn sp_store_write(st: &Value) {
    dom::ls_set(SP_KEY, &st.to_string());
}

/// 只记录各标签的可序列化状态；函数/定时器/截图缓存不落盘。
fn sp_snap_st(tb: &SpTab) -> Value {
    let s = tb.st.borrow();
    match tb.kind.as_str() {
        "browser" => json!({ "url": vstr(&s, "url") }),
        "files" => json!({
            "path": vstr(&s, "path"),
            "previewOnly": vbool(&s, "previewOnly", false),
            "file": vstr(&s, "file")
        }),
        "sidechat" => json!({
            "sid": vstr(&s, "sid"),
            "forked": vnum(&s, "forked", 0.0),
            "title": vstr(&s, "title")
        }),
        "agent" => json!({
            "sid": vstr(&s, "sid"),
            "name": vstr(&s, "name"),
            "task": vstr(&s, "task"),
            "status": vstr(&s, "status")
        }),
        "changes" => json!({
            "sid": vstr(&s, "sid"),
            "turn": vstr(&s, "turn"),
            "path": vstr(&s, "path")
        }),
        "terminal" => json!({ "tid": vstr(&s, "tid"), "title": vstr(&s, "title") }),
        "git" => json!({ "view": if_empty(vstr(&s, "view"), "changes") }),
        _ => json!({})
    }
}

/// 落盘（默认去抖 200ms：拖动宽度时每帧都会调；切会话时用 sp_save(true) 立即写）。
pub fn sp_save(now: bool) {
    let run = || {
        let mut st = sp_store_read();
        st["open"] = json!(!dom::body_has_cls("sp0"));
        st["max"] = json!(dom::body_has_cls("spmax"));
        st["w"] = json!(sp_width());
        let cur = sp_scope_id();
        st["cur"] = json!(&cur);
        let conv_id = if sp_conv_id().is_empty() { cur.clone() } else { sp_conv_id() };
        let tabs: Vec<Value> = sp_tabs().iter().map(|t| {
            json!({ "id": t.id, "kind": t.kind, "title": t.title, "st": sp_snap_st(t) })
        }).collect();
        st["convs"][conv_id] = json!({ "tabs": tabs, "active": sp_active() });
        sp_store_write(&st);
    };
    let prev = sp_save_t();
    dom::clear_timeout(prev);
    if now {
        run();
    } else {
        let id = dom::set_timeout(200, run);
        set_sp_save_t(id);
    }
}

/// 侧聊重启恢复：把该 session 已落库的消息读回本地气泡（只读还原）。
pub async fn sp_side_reload(tab: SpTab) {
    let sid = vstr(&tab.st.borrow(), "sid");
    let loading = vbool(&tab.st.borrow(), "loading", false);
    if sid.is_empty() || loading {
        return;
    }
    tab.st.borrow_mut()["loading"] = json!(true);
    let mut msgs_out: Vec<Value> = Vec::new();
    let mut srv_count = 0;
    if let Ok(r) = api::get(&format!("/sessions/{}/messages", encode_uri(&sid))).await {
        let msgs = varr(&r, "messages");
        srv_count = msgs.len();
        for (i, m) in msgs.iter().enumerate() {
            let tx = crate::sp_agent::sp_side_text(m);
            let at = vnum(m, "ts", vnum(m, "at", vnum(m, "createdAt", 0.0)));
            let role = vstr(m, "role");
            if role == "user" {
                if !tx.is_empty() {
                    msgs_out.push(json!({ "role": "user", "text": tx, "ts": at, "si": i }));
                }
            } else if role == "assistant" {
                let tools: Vec<Value> = varr(m, "parts").iter()
                    .filter(|p| vstr(p, "k") == "tool_use")
                    .map(|p| json!({ "id": vstr(p, "id"), "name": vstr(p, "name"), "args": vget(p, "args") }))
                    .collect();
                if !tx.is_empty() || !tools.is_empty() {
                    msgs_out.push(json!({ "role": "assistant", "text": tx, "tools": tools, "ts": at, "si": i }));
                }
            }
        }
    }
    tab.st.borrow_mut()["msgs"] = json!(msgs_out);
    tab.st.borrow_mut()["srvCount"] = json!(srv_count);
    tab.st.borrow_mut()["loading"] = json!(false);
    let still = find_tab(&tab.id).is_some();
    if still && sp_active() == tab.id {
        sp_render();
    }
}

/// 把某个会话的存档装进当前 SP（只换标签，开合/宽度是全局的）。
pub fn sp_hydrate(bucket: &Value) {
    if spb_native() {
        spb_close_webviews(&sp_tabs());
    }
    let tabs = varr(bucket, "tabs");
    let mut out: Vec<SpTab> = Vec::new();
    let mut seq = sp_seq();
    for tb in tabs {
        let kind = vstr(&tb, "kind");
        if !SP_KIND.iter().any(|(k, _, _, _)| *k == kind) {
            continue;
        }
        let mut st = vget(&tb, "st");
        if !st.is_object() {
            st = json!({});
        }
        if let Some(o) = st.as_object_mut() {
            o.remove("wv");
        }
        let id = vstr(&tb, "id");
        let id = if id.is_empty() {
            seq += 1;
            format!("t{seq}")
        } else {
            id
        };
        let title = vstr(&tb, "title");
        let title = if title.is_empty() { i18n::t(kind_info(&kind).1) } else { title };
        out.push(SpTab::new(&id, &kind, &title, st));
    }
    // 每次打开/恢复/切会话都重新分配运行时 label（browser / browser-N）。
    if spb_native() {
        for tb in &out {
            if tb.kind == "browser" {
                tb.st.borrow_mut()["wv"] = json!(spb_next_label());
            }
        }
    }
    let mut max_n = seq;
    for tb in &out {
        let n = tb.id.trim_start_matches('t').parse::<u32>().unwrap_or(0);
        max_n = max_n.max(n);
    }
    set_sp_seq(max_n);
    set_sp_tabs(out);
    let active = vstr(bucket, "active");
    let tabs_now = sp_tabs();
    if tabs_now.is_empty() {
        set_sp_active(String::new());
        return;
    }
    let cur = tabs_now.iter().any(|t| t.id == active);
    let next = if cur {
        active
    } else {
        tabs_now.last().map(|t| t.id.clone()).unwrap_or_default()
    };
    set_sp_active(next);
}

/// 恢复后的异步补内容：侧聊拉历史、浏览器重开上次的页面。
pub fn sp_kick_restore() {
    for tb in sp_tabs() {
        let sid = vstr(&tb.st.borrow(), "sid");
        if tb.kind == "sidechat" && !sid.is_empty() && vget(&tb.st.borrow(), "msgs").is_null() {
            let t = tb.clone();
            api::spawn(async move { sp_side_reload(t).await });
        }
    }
    let btabs: Vec<SpTab> = sp_tabs().into_iter()
        .filter(|t| {
            let u = vstr(&t.st.borrow(), "url");
            t.kind == "browser" && (u.starts_with("http://") || u.starts_with("https://"))
        })
        .collect();
    if btabs.is_empty() {
        return;
    }
    if spb_native() {
        for tb in &btabs {
            let label = spb_tab_wv(tb);
            let url = vstr(&tb.st.borrow(), "url");
            if label.is_empty() {
                continue;
            }
            if let Some(p) = tauri_invoke("browser_load", &json!({ "tab": label, "url": url })) {
                let lbl = label.clone();
                api::spawn(async move {
                    let _ = wasm_bindgen_futures::JsFuture::from(p).await;
                    with_spb_ready(|r| r.push(lbl.clone()));
                    set_spb_rect_last(String::new());
                });
            }
        }
        let active = active_tab();
        let target = match &active {
            Some(a) if a.kind == "browser" => a.clone(),
            _ => btabs.first().cloned().unwrap_or_default(),
        };
        dom::set_timeout(800, move || {
            let t = target;
            if find_tab(&t.id).is_none() {
                return;
            }
            let label = spb_tab_wv(&t);
            spb_set_harness_tab(&label);
            let spb = crate::sp_browser::SpbTab::new(t.id.clone(), t.kind.clone());
            crate::sp_browser::spb_kick(&spb, Some(600), Some(1200));
            spb_apply_rect();
        });
        return;
    }
    let urls: Vec<String> = btabs.iter().map(|t| vstr(&t.st.borrow(), "url")).collect();
    dom::set_timeout(900, move || {
        for u in urls {
            api::spawn(async move {
                let _ = api::post("/browser/navigate", json!({ "url": u })).await;
            });
        }
        if let Some(bt) = sp_tabs().into_iter().find(|t| t.kind == "browser") {
            let spb = crate::sp_browser::SpbTab::new(bt.id, bt.kind);
            crate::sp_browser::spb_kick(&spb, Some(600), Some(1200));
        }
    });
}

/// 启动时还原：按上次所在会话取它的那一套。
pub fn sp_restore() -> bool {
    let st = sp_store_read();
    let cur = vstr(&st, "cur");
    let convs = vget(&st, "convs");
    let sp_cur = if !cur.is_empty() && convs.get(&cur).is_some() {
        cur
    } else {
        sp_scope_id()
    };
    set_sp_conv_id(sp_cur.clone());
    set_sp_open_flag(vbool(&st, "open", true));
    if vbool(&st, "max", false) {
        dom::add_cls(&dom::body(), "spmax");
    }
    dom::body_cls("sp0", !vbool(&st, "open", true));
    let bucket = convs.get(&sp_cur).cloned().unwrap_or(json!({}));
    sp_hydrate(&bucket);
    sp_kick_restore();
    sp_render();
    !sp_tabs().is_empty()
}

/// 对话切换：先把上一套写盘，再装新会话的那一套。开合状态保持不动。
pub fn sp_conv_sync() {
    sp_conv_sync_inner(false);
}

fn sp_conv_sync_inner(force: bool) {
    let id = sp_scope_id();
    if !force && id == sp_conv_id() {
        return;
    }
    if !sp_conv_id().is_empty() {
        sp_save(true);
    }
    set_sp_conv_id(id.clone());
    let bucket = sp_store_read()["convs"][id].clone();
    sp_hydrate(&bucket);
    sp_kick_restore();
    sp_render();
}

/// 新对话拿到 id 的瞬间：把 __none__ 这一套整体改名到该会话名下。
pub fn sp_conv_adopt(id: &str) {
    if id.is_empty() {
        return;
    }
    let mut st = sp_store_read();
    let from = if sp_conv_id().is_empty() { SP_NONE.to_string() } else { sp_conv_id() };
    if from != id {
        let cur = st["convs"][from.as_str()].clone();
        if !cur.is_null() {
            st["convs"][id] = cur;
            st["convs"][from.as_str()] = Value::Null;
        } else {
            let tabs: Vec<Value> = sp_tabs().iter().map(|t| {
                json!({ "id": t.id, "kind": t.kind, "title": t.title, "st": sp_snap_st(t) })
            }).collect();
            st["convs"][id] = json!({ "tabs": tabs, "active": sp_active() });
        }
    }
    st["cur"] = json!(id);
    sp_store_write(&st);
    set_sp_conv_id(id.to_string());
}

/// 刷新所有侧聊标签的工具条胶囊。
pub fn sp_chrome_all() {
    let host = match dom::by_id("spbody") {
        Some(h) => h,
        None => return,
    };
    for tb in sp_tabs() {
        if tb.kind != "sidechat" || tb.id != sp_active() {
            continue;
        }
        crate::sp_sidechat::sp_side_chrome(&host, &tb);
    }
}

// ------------------------------------------------------- 原生浏览器视口

fn spb_native() -> bool {
    if !dom::window_truthy("__PARABLE_DESKTOP") {
        return false;
    }
    js_sys::Reflect::get(&dom::win(), &JsValue::from_str("__TAURI_INTERNALS__"))
        .ok()
        .map(|v| !v.is_undefined())
        .unwrap_or(false)
}

fn tauri_invoke(cmd: &str, args: &Value) -> Option<js_sys::Promise> {
    let internals = js_sys::Reflect::get(&dom::win(), &JsValue::from_str("__TAURI_INTERNALS__")).ok()?;
    let invoke = js_sys::Reflect::get(&internals, &JsValue::from_str("invoke")).ok()?;
    if !invoke.is_function() {
        return None;
    }
    let arr = js_sys::Array::new();
    arr.push(&JsValue::from_str(cmd));
    let args_js = js_sys::JSON::parse(&args.to_string()).ok()?;
    arr.push(&args_js);
    let f: &js_sys::Function = invoke.unchecked_ref();
    let res: JsValue = js_sys::Reflect::apply(f, &internals, &arr).ok()?;
    res.dyn_into::<js_sys::Promise>().ok()
}

/// 下一个原生子 WebView label（browser / browser-1 …）。
pub fn spb_next_label() -> String {
    let n = spb_label_seq();
    let label = if n == 0 { "browser".to_string() } else { format!("browser-{n}") };
    set_spb_label_seq(n + 1);
    label
}

pub fn spb_tab_wv(tab: &SpTab) -> String {
    let wv = vstr(&tab.st.borrow(), "wv");
    if wv.is_empty() && spb_native() && tab.kind == "browser" {
        return spb_next_label();
    }
    wv
}

fn native_label_from_browser_tab(tab: &crate::sp_browser::SpbTab) -> String {
    tab.st.borrow().wv.clone()
}

/// 确保原生子 webview 已创建（供 sp_browser 模块调用）。
pub async fn spb_ensure_native(tab: Rc<crate::sp_browser::SpbTab>) -> Option<String> {
    if !spb_native() {
        return None;
    }
    if tab.kind != "browser" {
        return None;
    }
    let label = native_label_from_browser_tab(&tab);
    if label.is_empty() {
        return None;
    }
    if spb_ready().contains(&label) || spb_pending().contains(&label) {
        return Some(label);
    }
    let p = match tauri_invoke("browser_ensure", &json!({ "tab": label })) {
        Some(p) => p,
        None => return None,
    };
    with_spb_pending(|r| r.push(label.clone()));
    let lbl = label.clone();
    api::spawn(async move {
        let _ = wasm_bindgen_futures::JsFuture::from(p).await;
        with_spb_ready(|r| r.push(lbl.clone()));
        with_spb_pending(|r| r.retain(|l| l != &lbl));
        set_spb_rect_last(String::new());
    });
    Some(label)
}

fn spb_release_tab(tab: &SpTab) {
    if !spb_native() {
        return;
    }
    let label = vstr(&tab.st.borrow(), "wv");
    if label.is_empty() {
        return;
    }
    with_spb_ready(|r| r.retain(|l| l != &label));
    with_spb_pending(|r| r.retain(|l| l != &label));
    let _ = tauri_invoke("browser_close", &json!({ "tab": label }));
}

pub fn spb_close_webviews(tabs: &[SpTab]) {
    if !spb_native() {
        return;
    }
    for t in tabs {
        if t.kind == "browser" {
            spb_release_tab(t);
        }
    }
}

/// 激活标签 → harness CDP 绑定到该标签的 page target（串行，避免乱序）。
pub fn spb_set_harness_tab(label: &str) {
    if !spb_native() {
        return;
    }
    let label = label.to_string();
    if label == spb_active_label() {
        return;
    }
    set_spb_active_label(label.clone());
    let lbl = label.clone();
    api::spawn(async move {
        match api::post("/browser/active", json!({ "tab": lbl })).await {
            Ok(_) => {}
            Err(_) => {
                if spb_active_label() == lbl {
                    set_spb_active_label(String::new());
                }
            }
        }
    });
}

/// 当前 SP.active 是浏览器就切 harness 过去；否则退到其它浏览器标签或清空。
pub fn spb_sync_harness_active() {
    if !spb_native() {
        return;
    }
    let cur = active_tab();
    if let Some(c) = &cur {
        if c.kind == "browser" {
            spb_set_harness_tab(&spb_tab_wv(c));
            return;
        }
    }
    let still = sp_tabs().iter().any(|t| t.kind == "browser" && vstr(&t.st.borrow(), "wv") == spb_active_label());
    if !still {
        let bt = sp_tabs().into_iter().find(|t| t.kind == "browser");
        let label = bt.as_ref().map(|t| spb_tab_wv(t)).unwrap_or_default();
        spb_set_harness_tab(&label);
    }
}

fn spb_push_rect(tab: &str, x: f64, y: f64, w: f64, h: f64, visible: bool) {
    let key = format!("{},{},{},{},{},{}", tab, x.round() as i64, y.round() as i64, w.round() as i64, h.round() as i64, visible as u8);
    if key == spb_rect_last() {
        return;
    }
    set_spb_rect_last(key);
    let tv = if tab.is_empty() { Value::Null } else { Value::String(tab.to_string()) };
    let _ = tauri_invoke("browser_rect", &json!({
        "tab": tv, "x": x.round() as i64, "y": y.round() as i64,
        "w": w.round() as i64, "h": h.round() as i64, "visible": visible
    }));
}

/// 把当前布局推给原生 webview。
pub fn spb_apply_rect() {
    if !spb_native() {
        return;
    }
    if spb_freezing() {
        return;
    }
    let tab = active_tab();
    let host = dom::by_id("spb-host");
    let Some(t) = &tab else {
        spb_push_rect("", -4000.0, -4000.0, 900.0, 700.0, false);
        return;
    };
    let Some(host) = host else {
        spb_push_rect("", -4000.0, -4000.0, 900.0, 700.0, false);
        return;
    };
    if t.kind != "browser" {
        spb_push_rect("", -4000.0, -4000.0, 900.0, 700.0, false);
        return;
    }
    let r = host.get_bounding_client_rect();
    let menu = dom::by_id("spb-menu");
    let hint = dom::by_id("spb-hint");
    // 与浏览器视口相交的弹层必须先把原生挪到屏幕外。
    let mut covered = dom::body_has_cls("modal-open");
    if !covered {
        let overlays = dom::qsa(
            "#modal.open,#cfm.open,#pib.open,#qcm.open,#aum.open,#injm.open,#tkm.open,#cmdk.open,#kbd.open,#medit.open,.mdl.open,.pop.open",
        );
        for el in overlays {
            let rr = el.get_bounding_client_rect();
            if rr.width() < 1.0 || rr.height() < 1.0 {
                continue;
            }
            if rr.right() > r.left() && rr.left() < r.right() && rr.bottom() > r.top() && rr.top() < r.bottom() {
                covered = true;
                break;
            }
        }
    }
    let hidden = js_sys::Reflect::get(&dom::doc(), &JsValue::from_str("visibilityState"))
        .ok().and_then(|v| v.as_string()).unwrap_or_default() == "hidden";
    let menu_blocked = menu.as_ref().map(|m| !dom::is_hidden(m)).unwrap_or(false);
    let hint_blocked = hint.as_ref().map(|m| !dom::is_hidden(m)).unwrap_or(false);
    let blocked = covered || dom::body_has_cls("sp0") || dom::body_has_cls("setopen")
        || dom::body_has_cls("page-open") || hidden || menu_blocked || hint_blocked;
    let st = t.st.borrow().clone();
    if let Some(e) = dom::by_id("spb-empty") {
        dom::set_hidden(&e, !vstr(&st, "url").is_empty());
    }
    let on = !blocked && !vstr(&st, "url").is_empty() && r.width() > 8.0 && r.height() > 8.0;
    let label = spb_tab_wv(t);
    if on {
        spb_set_harness_tab(&label);
        if !spb_ready().contains(&label) {
            let tb = crate::sp_browser::SpbTab::new(t.id.clone(), t.kind.clone());
            let t2 = tb.clone();
            api::spawn(async move {
                let _ = spb_ensure_native(t2).await;
                if spb_native() && sp_active() == tb.id {
                    set_spb_rect_last(String::new());
                    spb_apply_rect();
                }
            });
        }
        // 原生回来了，冻结帧退场。
        if let Some(img) = dom::by_id("spb-img") {
            if spb_frozen() {
                dom::set_hidden(&img, true);
                set_spb_frozen(false);
            }
        }
    }
    let gutter = 6.0;
    spb_push_rect(
        if on { label.as_str() } else { "" },
        if on { r.left() + gutter } else { -4000.0 },
        if on { r.top() } else { -4000.0 },
        if on { (r.width() - gutter).max(0.0) } else { 900.0 },
        if on { r.height() } else { 700.0 },
        on,
    );
}

/// 让原生视图「优雅地」让位：先抓当前画面贴到 img 上，再收起原生。
pub async fn spb_freeze() {
    if !spb_native() {
        spb_apply_rect();
        return;
    }
    let tab = active_tab();
    let img = dom::by_id("spb-img");
    let Some(t) = &tab else { spb_apply_rect(); return };
    let img = match img {
        Some(i) => i,
        None => { spb_apply_rect(); return; }
    };
    if t.kind != "browser" || vstr(&t.st.borrow(), "url").is_empty() {
        spb_apply_rect();
        return;
    }
    set_spb_freezing(true);
    let st = t.st.borrow().clone();
    let fresh = !vstr(&st, "shotB64").is_empty() && dom::now_ms() - vnum(&st, "shotAt", 0.0) < 8000.0;
    let ok = async {
        if fresh {
            let mime = if_empty(vstr(&st, "shotMime"), "image/jpeg");
            dom::attr(&img, "src", &format!("data:{mime};base64,{}", vstr(&st, "shotB64")));
            dom::set_hidden(&img, false);
            set_spb_frozen(true);
            let img2 = img.clone();
            dom::raf(move || dom::raf(move || {}));
            let _ = img2;
            Ok::<(), String>(())
        } else {
            spb_set_harness_tab(&spb_tab_wv(t));
            let res = api::get_timeout("/browser/state", 5000).await?;
            let shot = vstr(&res, "screenshot");
            if !shot.is_empty() {
                let mime = if_empty(vstr(&res, "screenshotMime"), "image/jpeg");
                t.st.borrow_mut()["shotB64"] = json!(&shot);
                t.st.borrow_mut()["shotMime"] = json!(&mime);
                t.st.borrow_mut()["shotAt"] = json!(dom::now_ms());
                dom::attr(&img, "src", &format!("data:{mime};base64,{shot}"));
                dom::set_hidden(&img, false);
                set_spb_frozen(true);
                let img2 = img.clone();
                dom::raf(move || dom::raf(move || {}));
                let _ = img2;
            }
            Ok::<(), String>(())
        }
    };
    let _ = ok.await;
    set_spb_freezing(false);
    spb_apply_rect();
}

// ------------------------------------------------------- 宽度 / 开合 / 拖拽

fn sp_set_w(w: f64) -> i32 {
    let iw = dom::win().inner_width().map(|v| v.as_f64().unwrap_or(0.0)).unwrap_or(0.0);
    let max = (iw * 0.72).min(980.0);
    let v = (340.0_f64).max(max.min(w.round()));
    dom::style(&dom::root_el(), "--spw", &format!("{v}px"));
    set_sp_width(v as i32);
    spb_apply_rect();
    sp_save(false);
    v as i32
}

/// 默认宽度：把左侧任务栏以外的地方对半分。
fn sp_default_w() -> i32 {
    let body_w = dom::by_id("body").map(|b| client_width(&b)).unwrap_or_else(|| {
        dom::win().inner_width().map(|v| v.as_f64().unwrap_or(0.0) as i32).unwrap_or(0)
    });
    let side_w = dom::by_id("side").map(|s| offset_width(&s)).unwrap_or(280);
    let avail = (body_w - side_w) as f64;
    (avail / 2.0).round() as i32
}

fn offset_width(el: &El) -> i32 {
    js_sys::Reflect::get(el, &JsValue::from_str("offsetWidth"))
        .ok().and_then(|v| v.as_f64()).map(|f| f as i32).unwrap_or(0)
}

fn client_width(el: &El) -> i32 {
    js_sys::Reflect::get(el, &JsValue::from_str("clientWidth"))
        .ok().and_then(|v| v.as_f64()).map(|f| f as i32).unwrap_or(0)
}

pub fn sp_init_drag() {
    let saved = dom::ls_get(SPW_KEY).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
    sp_set_w(if saved > 0.0 { saved } else { sp_default_w() as f64 });
    // 没手动拖过的人，窗口变化时继续保持对半；拖过的尊重用户的选择。
    let resize = Closure::wrap(Box::new(move || {
        let has = dom::ls_get(SPW_KEY).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
        if has == 0.0 {
            sp_set_w(sp_default_w() as f64);
        }
    }) as Box<dyn Fn()>);
    let _ = dom::win().add_event_listener_with_callback("resize", resize.as_ref().unchecked_ref());
    resize.forget();

    let Some(h) = dom::by_id("spdrag") else { return };
    let on = Rc::new(RefCell::new(false));
    let on2 = on.clone();
    let down = Closure::wrap(Box::new(move |ev: web_sys::MouseEvent| {
        dom::prevent(&ev);
        *on2.borrow_mut() = true;
        dom::add_cls(&dom::body(), "spdrag");
    }) as Box<dyn Fn(web_sys::MouseEvent)>);
    let _ = h.add_event_listener_with_callback("mousedown", down.as_ref().unchecked_ref());
    down.forget();

    let on3 = on.clone();
    let move_ = Closure::wrap(Box::new(move |ev: web_sys::MouseEvent| {
        if !*on3.borrow() {
            return;
        }
        let iw = dom::win().inner_width().map(|v| v.as_f64().unwrap_or(0.0)).unwrap_or(0.0);
        sp_set_w(iw - ev.client_x() as f64);
    }) as Box<dyn Fn(web_sys::MouseEvent)>);
    let _ = dom::win().add_event_listener_with_callback("mousemove", move_.as_ref().unchecked_ref());
    move_.forget();

    let on4 = on.clone();
    let up = Closure::wrap(Box::new(move || {
        if !*on4.borrow() {
            return;
        }
        *on4.borrow_mut() = false;
        dom::rm_cls(&dom::body(), "spdrag");
        let w = sp_width();
        dom::ls_set(SPW_KEY, &w.to_string());
        crate::chat_run::follow();
    }) as Box<dyn Fn()>);
    let _ = dom::win().add_event_listener_with_callback("mouseup", up.as_ref().unchecked_ref());
    up.forget();

    let dbl = Closure::wrap(Box::new(move || {
        dom::ls_rm(SPW_KEY);
        sp_set_w(sp_default_w() as f64);
        crate::chat_run::follow();
    }) as Box<dyn Fn()>);
    let _ = h.add_event_listener_with_callback("dblclick", dbl.as_ref().unchecked_ref());
    dbl.forget();
}

/// 打开侧边栏（并保证至少有一个标签）。
pub fn sp_show() {
    if sp_tabs().is_empty() {
        sp_add_tab();
        return;
    }
    dom::rm_cls(&dom::body(), "sp0");
    set_sp_open_flag(true);
    sp_render();
    sp_save(false);
    spb_apply_rect();
    dom::set_timeout(480, spb_apply_rect);
}

/// 折叠侧边栏。
pub fn sp_hide() {
    dom::add_cls(&dom::body(), "sp0");
    set_sp_open_flag(false);
    sp_save(false);
    spb_apply_rect();
}

/// 在全屏与并排之间切换。
pub fn sp_toggle_max() {
    dom::cls(&dom::body(), "spmax", !dom::body_has_cls("spmax"));
    if let Some(b) = dom::by_id("spbtn") {
        let title = if dom::body_has_cls("spmax") { i18n::t("sp_unmax") } else { i18n::t("sp_max") };
        dom::attr(&b, "title", &title);
    }
}

/// 打开一个新的「新标签页」启动器标签。
pub fn sp_add_tab() {
    dom::rm_cls(&dom::body(), "sp0");
    set_sp_open_flag(true);
    let n = sp_seq() + 1;
    set_sp_seq(n);
    let id = format!("t{n}");
    let tab = SpTab::new(&id, "launcher", &i18n::t("sp_title"), json!({}));
    with_sp_tabs(|t| t.push(tab));
    set_sp_active(id);
    sp_render();
}

// ------------------------------------------------------------ 外链路由

/// v0.5.25：外链一律走系统默认浏览器（open_external）。
pub async fn open_link(url: &str, _opts: Option<Value>) {
    open_external(url);
}

fn copy_text_local(s: &str) {
    let win = dom::win();
    let nav = js_sys::Reflect::get(&win, &JsValue::from_str("navigator")).ok();
    let Some(nav) = nav else { return };
    let clipboard = js_sys::Reflect::get(&nav, &JsValue::from_str("clipboard")).ok();
    let Some(clip) = clipboard else { return };
    let write = js_sys::Reflect::get(&clip, &JsValue::from_str("writeText")).ok();
    if let Some(w) = write {
        let arr = js_sys::Array::new();
        arr.push(&JsValue::from(s));
        let f: &js_sys::Function = w.unchecked_ref();
        let _ = js_sys::Reflect::apply(f, &clip, &arr);
    }
}

/// 交给系统默认浏览器。
pub fn open_external(url: &str) {
    let url = url.trim().to_string();
    if !is_http_url(&url) {
        return;
    }
    if spb_native() {
        if let Some(p) = tauri_invoke("open_external", &json!({ "url": url.clone() })) {
            let url3 = url.clone();
            api::spawn(async move {
                match wasm_bindgen_futures::JsFuture::from(p).await {
                    Ok(_) => ui_kit::toast(&i18n::t("link_in_system")),
                    Err(_) => open_external_http(url3).await,
                }
            });
        } else {
            api::spawn(open_external_http(url));
        }
    } else {
        api::spawn(open_external_http(url));
    }
}

async fn open_external_http(url: String) {
    match api::post("/open-external", json!({ "url": url.clone() })).await {
        Ok(_) => ui_kit::toast(&i18n::t("link_in_system")),
        Err(_) => {
            copy_text_local(&url);
            ui_kit::toast(&i18n::t("link_copied"));
        }
    }
}

fn is_http_url(u: &str) -> bool {
    let l = u.to_ascii_lowercase();
    l.starts_with("http://") || l.starts_with("https://")
}

// ------------------------------------------------------------ 标签开合

/// 打开某个面板类型的新标签。
pub fn sp_open(kind: &str, opts: Option<Value>) -> Option<SpTab> {
    dom::rm_cls(&dom::body(), "sp0");
    set_sp_open_flag(true);
    // 浏览器版（非桌面壳）仍是同一个受控页面的截图镜像，保持复用；
    // 桌面壳下每个浏览器标签都是独立子 WebView2 + 独立 CDP target。
    if kind == "browser" && !spb_native() {
        let ex = sp_tabs().into_iter().find(|t| t.kind == "browser");
        if let Some(ex) = &ex {
            if let Some(opts) = &opts {
                if let Some(url) = opts.get("url") {
                    let url = vstr(url, "");
                    if !url.is_empty() {
                        let mut st = ex.st.borrow_mut();
                        st["url"] = json!(url);
                        st["shotSig"] = Value::Null;
                        st["shotB64"] = Value::Null;
                        st["textLoaded"] = json!(false);
                    }
                }
            }
            set_sp_active(ex.id.clone());
            sp_render();
            return Some(ex.clone());
        }
    }
    let mut st = opts.unwrap_or(json!({}));
    if !st.is_object() {
        st = json!({});
    }
    if kind == "browser" && spb_native() {
        st["wv"] = json!(spb_next_label());
    }
    let n = sp_seq() + 1;
    set_sp_seq(n);
    let id = format!("t{n}");
    let tab = SpTab::new(&id, kind, &i18n::t(kind_info(kind).1), st);
    with_sp_tabs(|t| t.push(tab.clone()));
    set_sp_active(id);
    sp_render();
    if kind == "sidechat" {
        let t = tab.clone();
        api::spawn(async move { crate::sp_sidechat::sp_side_chat_init(&t).await });
    }
    Some(tab)
}

/// `/side` 命令：打开侧边聊天，已开过就聚焦。
pub fn open_side_chat() {
    let ex = sp_tabs().into_iter().find(|t| t.kind == "sidechat");
    dom::rm_cls(&dom::body(), "sp0");
    set_sp_open_flag(true);
    if let Some(ex) = ex {
        set_sp_active(ex.id.clone());
        sp_render();
    } else {
        sp_open("sidechat", None);
    }
    dom::set_timeout(80, || {
        if let Some(i) = dom::by_id("spc-in") {
            dom::focus(&i);
        }
    });
}

/// 关闭标签。
pub fn sp_close(id: &str) {
    let idx = sp_tabs().iter().position(|t| t.id == id);
    let Some(idx) = idx else { return };
    let tab = sp_tabs()[idx].clone();
    {
        let mut st = tab.st.borrow_mut();
        // 清理定时器：侧聊 1s 定时器、浏览器 3s 实况轮询、两路轮询/滚轮合并/菜单外点监听。
        for k in ["wkt", "poll", "metaT", "shotT", "wheapT", "wheelT"] {
            let tv = st.get(k).and_then(|v| v.as_i64()).unwrap_or(0);
            if tv != 0 {
                if ["wkt", "poll"].contains(&k) {
                    dom::clear_interval(tv as i32);
                } else {
                    dom::clear_timeout(tv as i32);
                }
                st[k] = json!(0);
            }
        }
    }
    if tab.kind == "sidechat" {
        let sid = vstr(&tab.st.borrow(), "sid");
        if vbool(&tab.st.borrow(), "streaming", false) && !sid.is_empty() {
            api::spawn(async move {
                let _ = api::post("/interrupt", json!({ "session_id": sid })).await;
            });
        }
        tab.st.borrow_mut()["streaming"] = json!(false);
        tab.st.borrow_mut()["cur"] = Value::Null;
    }
    if tab.kind == "browser" {
        spb_release_tab(&tab);
    }
    with_sp_tabs(|t| t.remove(idx));
    if sp_active() == id {
        let rest = sp_tabs();
        let next = rest.last().map(|t| t.id.clone()).unwrap_or_default();
        set_sp_active(next);
    }
    if sp_tabs().is_empty() {
        sp_hide();
    } else {
        sp_render();
    }
    spb_sync_harness_active();
}

/// 切到某个标签。
pub fn sp_select(id: &str) {
    if sp_active() == id {
        return;
    }
    set_sp_active(id.to_string());
    sp_render();
}

/// 当前激活标签 id（供 sp_browser 判断是否仍在前台）。
pub fn sp_active_id() -> Option<String> {
    if sp_active().is_empty() { None } else { Some(sp_active()) }
}

/// 渲染标签栏与当前面板。
pub fn sp_render() {
    let Some(tl) = dom::by_id("sptl") else { return };
    let Some(body) = dom::by_id("spbody") else { return };
    let tabs = sp_tabs();
    let active = sp_active();
    let mut tl_html = String::new();
    for tb in &tabs {
        let (ic, _, _) = kind_info(&tb.kind);
        let on = if tb.id == active { " on" } else { "" };
        tl_html.push_str(&format!(
            "<button class=\"sptab{on}\" data-sp=\"{}\">{}<span class=\"t\">{}</span><span class=\"x\" data-spx=\"{}\">{}</span></button>",
            util::esc(&tb.id),
            icons::ic(ic),
            util::esc(&tb.title),
            util::esc(&tb.id),
            icons::ic("x")
        ));
    }
    dom::html(&tl, &tl_html);

    let cur = tabs.iter().find(|t| t.id == active).cloned();
    dom::html(&body, "");
    let is_native_browser = match &cur {
        Some(c) => spb_native() && c.kind == "browser",
        None => false,
    };
    dom::cls(&body, "spbfit", is_native_browser);
    dom::rm_cls(&body, "sphtmlfit");
    del_dataset(&body, "sc");

    // 标签点击 / 关闭
    let tl2 = tl.clone();
    dom::delegate(&tl2, ".sptab", "click", move |el, ev| {
        let id = dom::data(&el, "sp");
        if let Some(close) = dom::closest(&el, "[data-spx]") {
            dom::stop(&ev);
            sp_close(&dom::data(&close, "spx"));
            return;
        }
        sp_select(&id);
    });

    let Some(cur) = cur else {
        dom::html(&body, &format!("<div class=\"spempty\">{}</div>", util::esc(&i18n::t("sp_empty_conv"))));
        sp_save(false);
        spb_sync_harness_active();
        spb_apply_rect();
        return;
    };

    let known = SP_KIND.iter().any(|(k, _, _, _)| *k == cur.kind);
    if !known {
        dom::html(&body, &format!("<div class=\"spempty\">{}</div>", util::esc(&i18n::t("sp_empty_fs"))));
        sp_save(false);
        spb_sync_harness_active();
        spb_apply_rect();
        return;
    }
    dispatch_renderer(&body, &cur);
    sp_save(false);
    if spb_native() {
        spb_sync_harness_active();
    }
    spb_apply_rect();
    dom::raf(spb_apply_rect);
}

fn dispatch_renderer(host: &El, tab: &SpTab) {
    match tab.kind.as_str() {
        "launcher" => sp_render_launcher(host, tab),
        "changes" => {
            let t = tab.clone();
            let host = host.clone();
            api::spawn(async move { sp_render_changes(&host, &t).await });
        }
        "files" => sp_render_files(host, tab),
        "browser" => crate::sp_browser::sp_render_browser(
            host,
            crate::sp_browser::SpbTab::new(tab.id.clone(), tab.kind.clone()),
        ),
        "terminal" => crate::sp_sidechat::sp_render_terminal(host, tab),
        "review" => {
            let t = tab.clone();
            let host = host.clone();
            api::spawn(async move { sp_render_review(&host, &t).await });
        }
        "git" => crate::sp_git::sp_render_git(host, &tab.id),
        "deploy" => crate::sp_sidechat::sp_render_deploy(host),
        "sidechat" => crate::sp_sidechat::sp_render_side_chat(host, tab),
        "agent" => crate::sp_agent::sp_render_agent(host, tab),
        _ => {}
    }
}

// ------------------------------------------------------------ 启动器

fn sp_render_launcher(host: &El, _tab: &SpTab) {
    let kinds = ["files", "browser", "terminal", "review", "git", "deploy", "sidechat"];
    let mut cards = String::new();
    for k in kinds {
        let (ic, tkey, dkey) = kind_info(k);
        cards.push_str(&format!(
            "<button class=\"spcard\" data-spo=\"{k}\"><span class=\"spic\">{}</span><span class=\"spcd\"><b>{}</b><small>{}</small></span><span class=\"spop\">{}</span></button>",
            icons::ic(ic),
            util::esc(&i18n::t(tkey)),
            util::esc(&i18n::t(dkey)),
            util::esc(&i18n::t("sp_open"))
        ));
    }
    dom::html(host, &format!(
        "<div class=\"spl\"><h2>{}</h2><p>{}</p><div class=\"splg\">{}</div></div>",
        util::esc(&i18n::t("sp_title")),
        util::esc(&i18n::t("sp_title_h")),
        cards
    ));
    for b in dom::qsa_in(host, "[data-spo]") {
        let b2 = b.clone();
        dom::on_click(&b, move |_ev| {
            let k = dom::data(&b2, "spo");
            let tab = active_tab();
            // 从启动器打开面板：把启动器标签换成该面板。
            if k == "browser" && !spb_native() {
                let cur_id = tab.as_ref().map(|x| x.id.clone()).unwrap_or_default();
                let ex = sp_tabs().into_iter().find(|t| t.kind == "browser" && t.id != cur_id);
                if let Some(ex) = ex {
                    if let Some(cur) = &tab {
                        if cur.kind == "launcher" {
                            sp_close(&cur.id);
                        }
                    }
                    dom::rm_cls(&dom::body(), "sp0");
                    set_sp_open_flag(true);
                    set_sp_active(ex.id.clone());
                    sp_render();
                    return;
                }
            }
            if let Some(cur) = &tab {
                if cur.kind == "launcher" {
                    let mut b = cur.clone();
                    b.kind = k.clone();
                    b.title = i18n::t(kind_info(&k).1);
                    if k == "browser" && spb_native() {
                        b.st.borrow_mut()["wv"] = json!(spb_next_label());
                    }
                    let bid = b.id.clone();
                    with_sp_tabs(|tabs| {
                        if let Some(i) = tabs.iter().position(|x| x.id == bid) {
                            tabs[i] = b.clone();
                        }
                    });
                    sp_render();
                    if k == "sidechat" {
                        api::spawn(async move { crate::sp_sidechat::sp_side_chat_init(&b).await });
                    }
                } else {
                    sp_open(&k, None);
                }
            } else {
                sp_open(&k, None);
            }
        });
    }
}

// ------------------------------------------------------------ 文件面板

fn sp_render_files(host: &El, tab: &SpTab) {
    {
        let mut st = tab.st.borrow_mut();
        if vget(&st, "path").is_null() {
            st["path"] = json!("");
        }
    }
    // 从工作区文件树点进来的文件：侧栏只放文件正文。
    if vbool(&tab.st.borrow(), "previewOnly", false) {
        dom::html(host, "<div id=\"spf-file\"></div>");
        return;
    }
    dom::html(host, &format!(
        "<div class=\"spbar-file\"><input id=\"spf-q\" placeholder=\"{}\" spellcheck=\"false\" autocomplete=\"off\"><button class=\"spbtn\" id=\"spf-up\">↑</button></div><div class=\"sptree\" id=\"spf-tree\"></div><div id=\"spf-file\"></div>",
        util::esc(&i18n::t("sp_search_hint"))
    ));
    let q = dom::qs_in(host, "#spf-q");
    if let Some(q) = &q {
        dom::set_val(q, &vstr(&tab.st.borrow(), "q"));
        let tab2 = tab.clone();
        dom::on_input(q, move |v| {
            let t = tab2.clone();
            t.st.borrow_mut()["q"] = json!(&v);
            let prev = t.st.borrow().get("qt").and_then(|x| x.as_i64()).unwrap_or(0) as i32;
            dom::clear_timeout(prev);
            let t2 = t.clone();
            let id = dom::set_timeout(220, move || {
                api::spawn(async move { sp_files_tree(&t2).await });
            });
            t.st.borrow_mut()["qt"] = json!(id);
        });
    }
    let up = dom::qs_in(host, "#spf-up");
    if let Some(up) = up {
        let tab2 = tab.clone();
        dom::on_click(&up, move |_ev| {
            let t = tab2.clone();
            let path = vstr(&t.st.borrow(), "path");
            t.st.borrow_mut()["path"] = json!(parent_dir(&path));
            api::spawn(async move { sp_files_tree(&t).await });
        });
    }
    let t = tab.clone();
    api::spawn(async move { sp_files_tree(&t).await });
}

fn parent_dir(path: &str) -> String {
    match path.rfind('/') {
        Some(i) if i > 0 => path[..i].to_string(),
        _ => String::new(),
    }
}

fn sp_files_tree(tab: &SpTab) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + '_>> {
    Box::pin(async move {
    let Some(host) = dom::by_id("spbody") else { return };
    let Some(tree) = dom::qs_in(&host, "#spf-tree") else { return };
    if !vstr(&tab.st.borrow(), "q").is_empty() {
        sp_files_search(tab).await;
        return;
    }
    dom::html(&tree, "<div class=\"spempty\">…</div>");
    let path = vstr(&tab.st.borrow(), "path");
    let res = match api::get(&format!("/fs/tree?path={}", encode_uri(&path))).await {
        Ok(r) => r,
        Err(e) => {
            dom::html(&tree, &format!("<div class=\"spempty\">{}</div>", util::esc(&e)));
            return;
        }
    };
    if sp_active() != tab.id {
        return;
    }
    let mut rows = String::new();
    if !path.is_empty() {
        rows.push_str(&format!("<div class=\"sprow\" data-spup=\"1\">{}<span class=\"nm\">..</span></div>", icons::ic("back")));
    }
    for e in varr(&res, "entries") {
        let is_dir = vbool(&e, "is_dir", false);
        let name = vstr(&e, "name");
        let icon = if is_dir { "folder" } else if looks_like_image(&name) { "img" } else { "file" };
        let size = if is_dir {
            String::new()
        } else {
            format!("<span class=\"sz\">{}</span>", crate::chat_msg::fmt_bytes(vnum(&e, "size", 0.0)))
        };
        rows.push_str(&format!(
            "<div class=\"sprow\" data-spp=\"{}\" data-dir=\"{}\">{}<span class=\"nm\">{}</span>{}</div>",
            util::esc(&vstr(&e, "path")),
            if is_dir { "1" } else { "" },
            icons::ic(icon),
            util::esc(&name),
            size
        ));
    }
    if rows.is_empty() {
        rows = format!("<div class=\"spempty\">{}</div>", util::esc(&i18n::t("sp_no_files")));
    }
    dom::html(&tree, &rows);
    for r in dom::qsa_in(&tree, "[data-spp]") {
        let r2 = r.clone();
        let tab2 = tab.clone();
        dom::on_click(&r, move |_ev| {
            let t = tab2.clone();
            let p = dom::data(&r2, "spp");
            if !dom::data(&r2, "dir").is_empty() {
                t.st.borrow_mut()["path"] = json!(&p);
                t.st.borrow_mut()["q"] = json!("");
                api::spawn(async move { sp_files_tree(&t).await });
            } else {
                api::spawn(async move { sp_files_open(&t, &p, "").await });
            }
        });
    }
    if let Some(up) = dom::qs_in(&tree, "[data-spup]") {
        let tab2 = tab.clone();
        dom::on_click(&up, move |_ev| {
            let t = tab2.clone();
            let path = vstr(&t.st.borrow(), "path");
            t.st.borrow_mut()["path"] = json!(parent_dir(&path));
            api::spawn(async move { sp_files_tree(&t).await });
        });
    }
    })
}

async fn sp_files_search(tab: &SpTab) {
    let Some(host) = dom::by_id("spbody") else { return };
    let Some(tree) = dom::qs_in(&host, "#spf-tree") else { return };
    let q = vstr(&tab.st.borrow(), "q").trim().to_string();
    if q.is_empty() {
        sp_files_tree(tab).await;
        return;
    }
    dom::html(&tree, "<div class=\"spempty\">…</div>");
    let res = match api::get(&format!("/fs/search?q={}", encode_uri(&q))).await {
        Ok(r) => r,
        Err(e) => {
            dom::html(&tree, &format!("<div class=\"spempty\">{}</div>", util::esc(&e)));
            return;
        }
    };
    if sp_active() != tab.id {
        return;
    }
    let mut rows = String::new();
    for m in varr(&res, "matches") {
        let is_dir = vbool(&m, "is_dir", false);
        rows.push_str(&format!(
            "<div class=\"sprow\" data-spp=\"{}\" data-dir=\"{}\">{}<span class=\"nm\">{}</span></div>",
            util::esc(&vstr(&m, "path")),
            if is_dir { "1" } else { "" },
            icons::ic(if is_dir { "folder" } else { "file" }),
            util::esc(&vstr(&m, "path"))
        ));
    }
    if rows.is_empty() {
        rows = format!("<div class=\"spempty\">{}</div>", util::esc(&i18n::t("sp_no_files")));
    }
    dom::html(&tree, &rows);
    for r in dom::qsa_in(&tree, "[data-spp]") {
        let r2 = r.clone();
        let tab2 = tab.clone();
        dom::on_click(&r, move |_ev| {
            let t = tab2.clone();
            let p = dom::data(&r2, "spp");
            if !dom::data(&r2, "dir").is_empty() {
                t.st.borrow_mut()["path"] = json!(&p);
                t.st.borrow_mut()["q"] = json!("");
                api::spawn(async move { sp_files_tree(&t).await });
            } else {
                api::spawn(async move { sp_files_open(&t, &p, "").await });
            }
        });
    }
}

pub async fn sp_files_open(tab: &SpTab, path: &str, root: &str) {
    let Some(host) = dom::by_id("spbody") else { return };
    let Some(box_el) = dom::qs_in(&host, "#spf-file") else { return };
    dom::rm_cls(&host, "sphtmlfit");
    dom::rm_cls(&box_el, "sphtmlmode");
    dom::html(&box_el, "<div class=\"spempty\">…</div>");
    let root_q = if root.is_empty() { String::new() } else { format!("&root={}", encode_uri(root)) };
    let ext = tools_ui_pf_ext(path).to_lowercase();
    let is_html_path = matches!(ext.as_str(), "html" | "htm" | "xhtml");
    let limit_q = if is_html_path { "&limit=1000000".to_string() } else { String::new() };
    let res = match api::get(&format!("/fs/file?path={}{root_q}{limit_q}", encode_uri(path))).await {
        Ok(r) => r,
        Err(e) => {
            dom::html(&box_el, &format!("<div class=\"spempty\">{}</div>", util::esc(&e)));
            return;
        }
    };
    if sp_active() != tab.id {
        return;
    }
    let f = vget(&res, "file");
    if f.is_null() {
        dom::html(&box_el, &format!("<div class=\"spempty\">{}</div>", util::esc(&i18n::t("sp_empty_fs"))));
        return;
    }
    // 图片文件：可点开的预览。
    if vbool(&f, "image", false) {
        let fpath = vstr(&f, "path");
        tab.st.borrow_mut()["path"] = json!(&fpath);
        let src = format!("/api/fs/raw?path={}{root_q}", encode_uri(&fpath));
        let abs = r2_abs_path(&fpath, root);
        let size = vnum(&f, "size", 0.0);
        let name = vstr(&f, "name");
        dom::html(&box_el, &format!(
            "<div class=\"spfmeta spimgmeta\">{}<span>{}</span><span style=\"margin-left:auto\">{} · {}</span></div><div class=\"spimgwrap\"><img alt=\"{}\"></div>",
            icons::ic("img"),
            util::esc(&fpath),
            util::esc(&crate::chat_msg::fmt_bytes(size)),
            util::esc(&vstr(&f, "image").replace("image/", "").to_uppercase()),
            util::esc(&name)
        ));
        if let Some(im) = dom::qs_in(&box_el, ".spimgwrap img") {
            let im2 = im.clone();
            let src2 = src.clone();
            let name2 = name.clone();
            let abs2 = abs.clone();
            let size2 = size;
            dom::on_click(&im, move |_ev| {
                crate::image::open_image(vec![json!({ "src": src2, "name": name2, "path": abs2, "size": size2 })], 0);
            });
            dom::on_event(&im, "contextmenu", |ev| {
                dom::prevent(&ev);
                dom::stop(&ev);
                // 图片右键菜单：依赖 image 模块的 IV 状态句柄，待 image::iv_menu 暴露 pub 后接线。
            });
            let im3 = im.clone();
            dom::on_event(&im, "error", move |_ev| {
                if let Some(wrap) = dom::qs_in(&im3, ".spimgwrap") {
                    dom::html(&wrap, &format!("<div class=\"spempty\">{}</div>", util::esc(&i18n::t("iv_open_fail"))));
                }
            });
            let im4 = im.clone();
            api::spawn(async move {
                match crate::image::img_load(&src).await {
                    Ok(u) => { if el_connected(&im4) { dom::attr(&im4, "src", &u); } }
                    Err(_) => {
                        if let Some(wrap) = dom::qs_in(&im4, ".spimgwrap") {
                            dom::html(&wrap, &format!("<div class=\"spempty\">{}</div>", util::esc(&i18n::t("iv_open_fail"))));
                        }
                    }
                }
            });
        }
        return;
    }
    // HTML 文件：iframe 网页预览，可切换源码。
    let fname = vstr(&f, "name");
    let fpath = vstr(&f, "path");
    let ext2 = tools_ui_pf_ext(if fname.is_empty() { &fpath } else { &fname }).to_lowercase();
    let is_html = !vbool(&f, "binary", false) && matches!(ext2.as_str(), "html" | "htm" | "xhtml");
    if is_html {
        if vstr(&tab.st.borrow(), "htmlPath") != fpath {
            tab.st.borrow_mut()["htmlPath"] = json!(&fpath);
            tab.st.borrow_mut()["htmlView"] = json!("preview");
        }
        let t = tab.clone();
        let box2 = box_el.clone();
        let host2 = host.clone();
        let fpath2 = fpath.clone();
        let size2 = vnum(&f, "size", 0.0);
        let lines2 = vget(&f, "total_lines").as_i64().unwrap_or(0);
        let text2 = vstr(&f, "text");
        let paint = move || {
            let view = if vstr(&t.st.borrow(), "htmlView") == "source" { "source" } else { "preview" };
            let fit = view == "preview" && vbool(&t.st.borrow(), "previewOnly", false);
            dom::cls(&host2, "sphtmlfit", fit);
            dom::cls(&box2, "sphtmlmode", view == "preview");
            let lines = if lines2 == 0 { String::new() } else { format!(" · {lines2} 行") };
            let bar = format!(
                "<div class=\"spfmeta spfhtmlbar\"><span class=\"spfp\">{}</span><span class=\"spfsz\">{}{}</span><span class=\"sphtmlseg\"><button type=\"button\" data-spv=\"preview\"{}>{}</button><button type=\"button\" data-spv=\"source\"{}>{}</button></span></div>",
                util::esc(&fpath2),
                util::esc(&crate::chat_msg::fmt_bytes(size2)),
                lines,
                if view == "preview" { " class=\"on\"" } else { "" },
                util::esc(&i18n::t("sp_html_preview")),
                if view == "source" { " class=\"on\"" } else { "" },
                util::esc(&i18n::t("sp_html_source"))
            );
            if view == "preview" {
                dom::html(&box2, &format!(
                    "{bar}<div class=\"sphtmlwrap\"><iframe class=\"sphtmlframe\" title=\"{}\" sandbox=\"allow-scripts allow-forms allow-modals allow-popups allow-downloads allow-pointer-lock\" allow=\"autoplay; fullscreen; clipboard-write\" allowfullscreen referrerpolicy=\"no-referrer\"></iframe></div>",
                    util::esc(&format!("{} {fpath2}", i18n::t("sp_html_preview")))
                ));
                if let Some(fr) = dom::qs_in(&box2, ".sphtmlframe") {
                    dom::attr(&fr, "srcdoc", &text2);
                }
            } else {
                dom::html(&box2, &format!("<div class=\"spfile\"><pre>{}</pre></div>", r2_highlight(&text2)));
            }
            for btn in dom::qsa_in(&box2, "[data-spv]") {
                let b2 = btn.clone();
                let t3 = t.clone();
                let box3 = box2.clone();
                let text3 = text2.clone();
                dom::on_click(&btn, move |_ev| {
                    let nv = if dom::data(&b2, "spv") == "source" { "source" } else { "preview" };
                    if vstr(&t3.st.borrow(), "htmlView") == nv {
                        return;
                    }
                    t3.st.borrow_mut()["htmlView"] = json!(nv);
                    if nv == "preview" {
                        dom::html(&box3, "<div class=\"sphtmlwrap\"><iframe class=\"sphtmlframe\"></iframe></div>");
                        if let Some(fr) = dom::qs_in(&box3, ".sphtmlframe") {
                            dom::attr(&fr, "srcdoc", &text3);
                        }
                    } else {
                        dom::html(&box3, &format!("<div class=\"spfile\"><pre>{}</pre></div>", r2_highlight(&text3)));
                    }
                });
            }
        };
        paint();
        return;
    }
    let body_html = if vbool(&f, "binary", false) {
        format!("<div class=\"spempty\">{}</div>", util::esc(&i18n::t("sp_empty_fs")))
    } else {
        format!("<pre>{}</pre>", r2_highlight(&vstr(&f, "text")))
    };
    let lines = if vget(&f, "total_lines").is_null() { String::new() } else { format!(" · {} 行", vnum(&f, "total_lines", 0.0) as i64) };
    dom::html(&box_el, &format!(
        "<div class=\"spfmeta\">{} · {}{}</div><div class=\"spfile\">{}</div>",
        util::esc(&fpath),
        util::esc(&crate::chat_msg::fmt_bytes(vnum(&f, "size", 0.0))),
        lines,
        body_html
    ));
}

// ------------------------------------------------------------ 改动审查面板

async fn sp_render_changes(host: &El, tab: &SpTab) {
    let st = tab.st.borrow().clone();
    dom::html(host, "<div class=\"spch-files\"></div><div class=\"spch-view\"><div class=\"spempty\">…</div></div>");
    let Some(files_box) = dom::qs_in(host, ".spch-files") else { return };
    let Some(view) = dom::qs_in(host, ".spch-view") else { return };

    let sid = vstr(&st, "sid");
    let turn = vstr(&st, "turn");
    let ck = match api::get(&format!("/sessions/{sid}/checkpoints")).await {
        Ok(r) => varr(&r, "checkpoints").into_iter().find(|c| vstr(c, "turn") == turn),
        Err(e) => {
            dom::html(&view, &format!("<div class=\"spempty\">{}</div>", util::esc(&e)));
            return;
        }
    };
    if sp_active() != tab.id {
        return;
    }
    let files: Vec<Value> = ck.as_ref().map(|c| varr(c, "files")).unwrap_or_default()
        .into_iter()
        .filter(|f| {
            let s = vstr(f, "status");
            s != "unchanged" && s != "gone"
        })
        .collect();
    if files.is_empty() {
        dom::style(&files_box, "display", "none");
        dom::html(&view, &format!("<div class=\"spempty\">{}</div>", util::esc(&i18n::t("sp_changes_empty"))));
        return;
    }

    let active0 = vstr(&st, "path");
    let active = files.iter().find(|f| vstr(f, "path") == active0)
        .map(|f| vstr(f, "path"))
        .unwrap_or_else(|| vstr(&files[0], "path"));
    let active = Rc::new(RefCell::new(active));
    let files_rc = files.clone();
    let files_box2 = files_box.clone();
    let view2 = view.clone();
    let tab2 = tab.clone();

    let on_pick: Rc<dyn Fn()> = {
        let active = active.clone();
        let files = files_rc.clone();
        let view = view2.clone();
        let tab = tab2.clone();
        Rc::new(move || {
            let active = active.clone();
            let files = files.clone();
            let view = view.clone();
            let tab = tab.clone();
            api::spawn(async move {
                paint_changes_view(&view, &tab, &active, &files, zh()).await;
            });
        })
    };

    paint_changes_files(&active, &files_rc, &files_box2, Some(on_pick));
}

fn paint_changes_files(active: &Rc<RefCell<String>>, files: &[Value], files_box: &El, on_pick: Option<Rc<dyn Fn()>>) {
    let mut html = String::new();
    for f in files {
        let path = vstr(f, "path");
        let on = if path == active.borrow().as_str() { " on" } else { "" };
        let norm = path.replace('\\', "/");
        let nm = norm.rsplit('/').next().unwrap_or(&norm).to_string();
        let added = vnum(f, "added", 0.0) as i64;
        let removed = vnum(f, "removed", 0.0) as i64;
        html.push_str(&format!(
            "<button class=\"spch-file{on}\" data-p=\"{}\"><span class=\"fic\" style=\"color:{}\">{}</span><span class=\"nm\">{}</span>{}{}</button>",
            util::esc(&path),
            crate::chat_msg::ext_tint(&path),
            icons::ic("file"),
            util::esc(&nm),
            if added > 0 { format!("<span class=\"add\">+{added}</span>") } else { String::new() },
            if removed > 0 { format!("<span class=\"del\">-{removed}</span>") } else { String::new() }
        ));
    }
    dom::html(files_box, &html);
    for b in dom::qsa_in(files_box, ".spch-file") {
        let active2 = active.clone();
        let files2 = files.to_vec();
        let fb = files_box.clone();
        let on = on_pick.clone();
        let b2 = b.clone();
        dom::on_click(&b, move |_ev| {
            *active2.borrow_mut() = dom::data(&b2, "p");
            paint_changes_files(&active2, &files2, &fb, on.clone());
            if let Some(cb) = &on {
                cb();
            }
        });
    }
}

async fn paint_changes_view(
    view: &El,
    tab: &SpTab,
    active: &Rc<RefCell<String>>,
    files: &[Value],
    zh: bool,
) {
    let active_path = active.borrow().clone();
    let f = files.iter().find(|x| vstr(x, "path") == active_path).cloned();
    let norm = active_path.replace('\\', "/");
    let nm = norm.rsplit('/').next().unwrap_or(&norm).to_string();
    let status = match f.as_ref().map(|f| vstr(f, "status")).unwrap_or_default().as_str() {
        "created" => i18n::t("chg_created"),
        "modified" => i18n::t("chg_modified"),
        "deleted" => i18n::t("chg_deleted"),
        other => other.to_string(),
    };
    dom::html(view, &format!(
        "<div class=\"spch-head\"><b class=\"nm\">{}</b><span class=\"p\">{}</span><span class=\"st\">{}</span><span class=\"btns\"><button class=\"spbtn\" data-a=\"open\">{}</button></span></div><div class=\"spch-body\"><div class=\"spempty\">…</div></div>",
        util::esc(&nm),
        util::esc(&norm),
        util::esc(&status),
        util::esc(&i18n::t("sp_changes_open"))
    ));
    if let Some(op) = dom::qs_in(view, "[data-a=\"open\"]") {
        let active_path = active_path.clone();
        let root = tools_ui_pf_root();
        dom::on_click(&op, move |_ev| {
            crate::chat_msg::open_in_files_pane(&active_path, Some(&root));
        });
    }
    let Some(body) = dom::qs_in(view, ".spch-body") else { return };
    let sid = vstr(&tab.st.borrow(), "sid");
    let turn = vstr(&tab.st.borrow(), "turn");
    let d = match api::get(&format!(
        "/sessions/{sid}/checkpoint-diff?full=1&turn={}&path={}",
        encode_uri(&turn), encode_uri(&active_path)
    )).await {
        Ok(d) => d,
        Err(e) => {
            dom::html(&body, &format!("<div class=\"spempty\">{}</div>", util::esc(&e)));
            return;
        }
    };
    if sp_active() != tab.id {
        return;
    }
    let added = vnum(&d, "added", 0.0) as i64;
    let removed = vnum(&d, "removed", 0.0) as i64;
    let head = if zh {
        format!("快照 → 当前 · +{added} -{removed}")
    } else {
        format!("snapshot → current · +{added} -{removed}")
    };
    let mut lines = String::new();
    for l in varr(&d, "lines") {
        let sign = vstr(&l, "sign");
        let cls = match sign.as_str() { "+" => "p", "-" => "m", _ => "" };
        let no = if !vnull(l.get("new_no")) { vstr(&l, "new_no") }
        else if !vnull(l.get("old_no")) { vstr(&l, "old_no") } else { String::new() };
        lines.push_str(&format!(
            "<div class=\"dl {cls} nowrap\"><span class=\"sg\">{}</span><span class=\"no\">{}</span><span>{}</span></div>",
            util::esc(&sign), util::esc(&no), util::esc(&vstr(&l, "text"))
        ));
    }
    dom::html(&body, &format!("<div class=\"spdiff\"><div class=\"hh\">{}</div>{}</div>", util::esc(&head), lines));
}

// ------------------------------------------------------------ 审查面板

async fn sp_render_review(host: &El, tab: &SpTab) {
    dom::html(host, &format!(
        "<div class=\"spbar-file\"><button class=\"spbtn\" id=\"spg-ref\">↻</button><span style=\"flex:1;color:var(--fg2);font-size:11.5px\" id=\"spg-branch\"></span></div><div class=\"spgit\" id=\"spg-list\"></div><div id=\"spg-diff\"></div>"
    ));
    let host2 = host.clone();
    let tab2 = tab.clone();
    let refresh = dom::qs_in(host, "#spg-ref");
    if let Some(r) = refresh {
        dom::on_click(&r, move |_ev| {
            let h = host2.clone();
            let t = tab2.clone();
            api::spawn(async move { sp_render_review(&h, &t).await });
        });
    }
    let Some(list) = dom::qs_in(host, "#spg-list") else { return };
    let Some(box_el) = dom::qs_in(host, "#spg-diff") else { return };
    let branch = dom::qs_in(host, "#spg-branch");

    // 1) 优先聚合当前会话 checkpoints 已落盘的文件改动。
    let conv = state::conv();
    let conv_id = conv.as_ref().map(|c| vstr(c, "id")).unwrap_or_default();
    if !conv_id.is_empty() {
        let mut session_files: Vec<Value> = Vec::new();
        match api::get(&format!("/sessions/{conv_id}/checkpoints")).await {
            Ok(r) => {
                if sp_active() != tab.id {
                    return;
                }
                let mut by_path: std::collections::BTreeMap<String, Value> = std::collections::BTreeMap::new();
                for c in varr(&r, "checkpoints") {
                    for f in varr(&c, "files") {
                        let s = vstr(&f, "status");
                        if s == "unchanged" || s == "gone" {
                            continue;
                        }
                        let norm = vstr(&f, "path").replace('\\', "/");
                        let prev = by_path.get(&norm);
                        let added = prev.map(|p| vnum(p, "added", 0.0)).unwrap_or(0.0) + vnum(&f, "added", 0.0);
                        let removed = prev.map(|p| vnum(p, "removed", 0.0)).unwrap_or(0.0) + vnum(&f, "removed", 0.0);
                        by_path.insert(norm.clone(), json!({
                            "path": norm, "status": s, "turn": vstr(&c, "turn"),
                            "added": added, "removed": removed
                        }));
                    }
                }
                session_files = by_path.into_values().collect();
            }
            Err(_) => session_files = Vec::new(),
        }
        if !session_files.is_empty() {
            if let Some(branch) = &branch {
                let title = conv.as_ref().map(|c| {
                    let t = vstr(c, "title");
                    if t.is_empty() { vstr(c, "id") } else { t }
                }).unwrap_or_default();
                dom::text(branch, &title);
            }
            paint_review_tree(&list, &box_el, tab, session_files);
            return;
        }
    }

    // 2) 降级：git 工作区状态。
    dom::html(&list, "<div class=\"spempty\">…</div>");
    let res = match api::get("/git/status").await {
        Ok(r) => r,
        Err(e) => {
            dom::html(&list, &format!("<div class=\"spempty\">{}</div>", util::esc(&e)));
            return;
        }
    };
    if sp_active() != tab.id {
        return;
    }
    let st = vget(&res, "status");
    let is_repo = vbool(&st, "is_repo", false);
    if let Some(branch) = &branch {
        let br = if is_repo { vstr(&st, "branch") } else { String::new() };
        dom::text(branch, &br);
    }
    if !is_repo {
        dom::html(&list, &format!("<div class=\"spempty\">{}</div>", util::esc(&i18n::t("sp_not_repo"))));
        return;
    }
    let files = varr(&st, "files");
    if files.is_empty() {
        dom::html(&list, &format!("<div class=\"spempty\">{}</div>", util::esc(&i18n::t("sp_empty_git"))));
        return;
    }
    let mut html = String::new();
    for f in &files {
        let state = vstr(&f, "state");
        let cls = match state.as_str() { "untracked" => "new", "added" => "add", "deleted" => "del", _ => "mod" };
        let letter = match state.as_str() { "untracked" => "?", "added" => "A", "deleted" => "D", _ => "M" };
        html.push_str(&format!(
            "<div class=\"spgf {cls}\" data-spgp=\"{}\"><span class=\"chg-st\">{letter}</span><span class=\"nm\">{}</span></div>",
            util::esc(&vstr(f, "path")),
            util::esc(&vstr(f, "path"))
        ));
    }
    dom::html(&list, &html);
    for r in dom::qsa_in(&list, "[data-spgp]") {
        let r2 = r.clone();
        let tab = tab.clone();
        dom::on_click(&r, move |_ev| {
            let p = dom::data(&r2, "spgp");
            crate::sp_git::sp_git_diff(&tab.id, &p);
        });
    }
}

/// 会话变更文件树：按父目录分组，逐文件点击展开 checkpoint-diff。
fn paint_review_tree(list: &El, box_el: &El, tab: &SpTab, files: Vec<Value>) {
    let zh = zh();
    let mut dirs: std::collections::BTreeMap<String, Vec<Value>> = std::collections::BTreeMap::new();
    for f in &files {
        let path = vstr(f, "path");
        let idx = path.rfind('/').unwrap_or(0);
        let dir = if idx > 0 { path[..idx].to_string() } else { ".".to_string() };
        dirs.entry(dir).or_default().push(f.clone());
    }
    let total_a: f64 = files.iter().map(|f| vnum(f, "added", 0.0)).sum();
    let total_d: f64 = files.iter().map(|f| vnum(f, "removed", 0.0)).sum();
    let st_letter = |f: &Value| -> &str {
        match vstr(f, "status").as_str() { "created" => "A", "modified" => "M", "deleted" => "D", _ => "M" }
    };
    let sum = if zh {
        format!("本次会话 {} 个文件变更 · +{} −{}", files.len(), total_a as i64, total_d as i64)
    } else {
        format!("Session {} files · +{} −{}", files.len(), total_a as i64, total_d as i64)
    };
    let mut html = format!("<div class=\"spg-sum\">{}</div>", util::esc(&sum));
    for (dir, rows) in &dirs {
        let mut rows_html = String::new();
        let mut sorted = rows.clone();
        sorted.sort_by(|a, b| vstr(a, "path").cmp(&vstr(b, "path")));
        for f in &sorted {
            let path = vstr(f, "path");
            let nm = path.rsplit('/').next().unwrap_or(&path).to_string();
            let added = vnum(f, "added", 0.0) as i64;
            let removed = vnum(f, "removed", 0.0) as i64;
            rows_html.push_str(&format!(
                "<div class=\"spgf mod\" data-rvp=\"{}\" data-rvt=\"{}\"><span class=\"chg-st\">{}</span><span class=\"nm\">{}</span>{}{}</div>",
                util::esc(&path),
                util::esc(&vstr(f, "turn")),
                st_letter(f),
                util::esc(&nm),
                if added > 0 { format!("<span class=\"add\">+{added}</span>") } else { String::new() },
                if removed > 0 { format!("<span class=\"del\">-{removed}</span>") } else { String::new() }
            ));
        }
        html.push_str(&format!(
            "<div class=\"spg-dir\"><div class=\"spg-dirh\">▸ {}</div><div class=\"spg-rows\">{rows_html}</div></div>",
            util::esc(dir)
        ));
    }
    dom::html(list, &html);
    for h in dom::qsa_in(list, ".spg-dirh") {
        let h2 = h.clone();
        dom::on_click(&h, move |_ev| {
            if let Some(p) = dom::parent(&h2) {
                dom::cls(&p, "closed", !dom::has_cls(&p, "closed"));
            }
        });
    }
    for r in dom::qsa_in(list, "[data-rvp]") {
        let list2 = list.clone();
        let box_el2 = box_el.clone();
        let tab = tab.clone();
        let r2 = r.clone();
        dom::on_click(&r, move |_ev| {
            for x in dom::qsa_in(&list2, "[data-rvp]") {
                dom::rm_cls(&x, "on");
            }
            dom::add_cls(&r2, "on");
            let turn = dom::data(&r2, "rvt");
            let path = dom::data(&r2, "rvp");
            let box_el3 = box_el2.clone();
            let tab3 = tab.clone();
            api::spawn(async move {
                review_checkpoint_diff(&box_el3, &tab3, &turn, &path).await;
            });
        });
    }
}

/// 展开某文件的 checkpoint 行级 diff（复用既有 checkpoint-diff 接口）。
async fn review_checkpoint_diff(box_el: &El, tab: &SpTab, turn: &str, path: &str) {
    let Some(conv) = state::conv() else { return };
    let conv_id = vstr(&conv, "id");
    if conv_id.is_empty() {
        return;
    }
    dom::html(box_el, "<div class=\"spempty\">…</div>");
    let d = match api::get(&format!(
        "/sessions/{conv_id}/checkpoint-diff?full=1&turn={}&path={}",
        encode_uri(turn), encode_uri(path)
    )).await {
        Ok(d) => d,
        Err(e) => {
            dom::html(box_el, &format!("<div class=\"spempty\">{}</div>", util::esc(&e)));
            return;
        }
    };
    if sp_active() != tab.id {
        return;
    }
    let added = vnum(&d, "added", 0.0) as i64;
    let removed = vnum(&d, "removed", 0.0) as i64;
    let mut lines = String::new();
    for l in varr(&d, "lines") {
        let sign = vstr(&l, "sign");
        let cls = match sign.as_str() { "+" => "p", "-" => "m", _ => "" };
        let no = if !vnull(l.get("new_no")) { vstr(&l, "new_no") }
        else if !vnull(l.get("old_no")) { vstr(&l, "old_no") } else { String::new() };
        lines.push_str(&format!(
            "<div class=\"dl {cls} nowrap\"><span class=\"sg\">{}</span><span class=\"no\">{}</span><span>{}</span></div>",
            util::esc(&sign), util::esc(&no), util::esc(&vstr(&l, "text"))
        ));
    }
    dom::html(box_el, &format!(
        "<div class=\"spdiff\"><div class=\"hh\">{} · +{added} -{removed}</div>{}</div>",
        util::esc(path), lines
    ));
}

// ------------------------------------------------------------ 小工具 / 本地兜底

fn encode_uri(s: &str) -> String {
    js_sys::encode_uri_component(s).as_string().unwrap_or_default()
}

fn looks_like_image(name: &str) -> bool {
    let n = name.to_lowercase();
    let ext = n.rsplit('.').next().unwrap_or("");
    ["png", "jpeg", "jpg", "gif", "webp", "bmp", "avif", "ico", "svg"].contains(&ext)
}

fn tools_ui_pf_ext(name: &str) -> String {
    crate::tools_ui::pf_ext(name)
}

fn tools_ui_pf_root() -> String {
    crate::tools_ui::pf_root()
}

fn r2_root() -> String {
    vstr(&state::conv_field("workspace"), "")
}

fn r2_abs_path(rel: &str, root: &str) -> String {
    if rel.is_empty() {
        return r2_root();
    }
    if rel.starts_with('/') || rel.starts_with('\\') || rel.contains("://") {
        return rel.to_string();
    }
    let r = if root.is_empty() { r2_root() } else { root.to_string() };
    let r = r.trim_matches(|c: char| c == '/' || c == '\\');
    if r.is_empty() { rel.to_string() } else { format!("{r}/{rel}") }
}

fn r2_highlight(text: &str) -> String {
    util::esc(text)
}

fn el_connected(el: &El) -> bool {
    let v: &JsValue = el.as_ref();
    js_sys::Reflect::get(v, &JsValue::from_str("isConnected"))
        .ok().and_then(|v| v.as_bool()).unwrap_or(false)
}

fn del_dataset(el: &El, k: &str) {
    if let Some(ds) = js_sys::Reflect::get(el.as_ref(), &JsValue::from_str("dataset")).ok() {
        let obj: &js_sys::Object = ds.unchecked_ref();
        let _ = js_sys::Reflect::delete_property(obj, &JsValue::from_str(k));
    }
}

// ------------------------------------------------------------ 入口 / 顶层接线

pub fn sp_tabs_empty() -> bool {
    sp_tabs().is_empty()
}

/// 模块 init：旧 JS 顶层语句（观察者 / 定时器 / window.open 拦截）。
pub fn init() {
    if spb_native() {
        dom::add_cls(&dom::body(), "spnative");
        let apply = Closure::wrap(Box::new(|| spb_apply_rect()) as Box<dyn Fn()>);
        let _ = dom::win().add_event_listener_with_callback("resize", apply.as_ref().unchecked_ref());
        apply.forget();
        let apply2 = Closure::wrap(Box::new(|| spb_apply_rect()) as Box<dyn Fn()>);
        let _ = dom::doc().add_event_listener_with_callback("visibilitychange", apply2.as_ref().unchecked_ref());
        apply2.forget();

        let target = dom::by_id("spbody").unwrap_or_else(dom::body);
        let obs = Closure::wrap(Box::new(|| spb_apply_rect()) as Box<dyn Fn()>);
        if let Ok(ro) = web_sys::ResizeObserver::new(obs.as_ref().unchecked_ref()) {
            let _ = ro.observe(&target);
            std::mem::forget(ro);
        }
        obs.forget();

        // 弹层/菜单开合即时让位（class/hidden/style 变化 + body 直接子节点）。
        let kick = Rc::new(RefCell::new(0i32));
        let mk_kick = move || {
            let kick = kick.clone();
            Closure::wrap(Box::new(move |_r: js_sys::Array, _o: web_sys::MutationObserver| {
                if *kick.borrow() != 0 {
                    return;
                }
                *kick.borrow_mut() = 1;
                let kick = kick.clone();
                dom::raf(move || {
                    *kick.borrow_mut() = 0;
                    let cur = active_tab();
                    if let Some(c) = cur {
                        if c.kind == "browser" {
                            spb_apply_rect();
                        }
                    }
                });
            }) as Box<dyn Fn(js_sys::Array, web_sys::MutationObserver)>)
        };
        let opts1 = js_sys::Object::new();
        let _ = js_sys::Reflect::set(&opts1, &JsValue::from_str("attributes"), &JsValue::TRUE);
        let filter1 = js_sys::Array::new();
        filter1.push(&JsValue::from_str("class"));
        let _ = js_sys::Reflect::set(&opts1, &JsValue::from_str("attributeFilter"), &filter1);
        let _ = js_sys::Reflect::set(&opts1, &JsValue::from_str("childList"), &JsValue::TRUE);
        let cb1 = mk_kick();
        if let Ok(obs) = web_sys::MutationObserver::new(cb1.as_ref().unchecked_ref()) {
            let _ = js_sys::Reflect::get(&obs, &JsValue::from_str("observe"))
                .ok().and_then(|v| v.dyn_into::<js_sys::Function>().ok())
                .map(|f| { let _ = f.call2(&obs, &dom::body(), &opts1); });
            std::mem::forget(obs);
        }
        cb1.forget();

        let opts2 = js_sys::Object::new();
        let _ = js_sys::Reflect::set(&opts2, &JsValue::from_str("attributes"), &JsValue::TRUE);
        let filter2 = js_sys::Array::new();
        filter2.push(&JsValue::from_str("class"));
        filter2.push(&JsValue::from_str("hidden"));
        filter2.push(&JsValue::from_str("style"));
        let _ = js_sys::Reflect::set(&opts2, &JsValue::from_str("attributeFilter"), &filter2);
        let _ = js_sys::Reflect::set(&opts2, &JsValue::from_str("subtree"), &JsValue::TRUE);
        let cb2 = mk_kick();
        if let Ok(obs) = web_sys::MutationObserver::new(cb2.as_ref().unchecked_ref()) {
            let _ = js_sys::Reflect::get(&obs, &JsValue::from_str("observe"))
                .ok().and_then(|v| v.dyn_into::<js_sys::Function>().ok())
                .map(|f| { let _ = f.call2(&obs, &dom::body(), &opts2); });
            std::mem::forget(obs);
        }
        cb2.forget();

        dom::set_interval(1000, || {
            let hidden = js_sys::Reflect::get(&dom::doc(), &JsValue::from_str("hidden"))
                .ok().and_then(|v| v.as_bool()).unwrap_or(false);
            if hidden || dom::body_has_cls("sp0") {
                return;
            }
            let cur = active_tab();
            if let Some(c) = cur {
                if c.kind == "browser" {
                    spb_apply_rect();
                }
            }
        });
    }

    // v0.5.25：WebView2 里 window.open 会被静默吞掉——统一截到 open_external。
    let win = dom::win();
    if js_sys::Reflect::get(&win, &JsValue::from_str("window.open")).ok().is_some() {
        let closure = Closure::wrap(Box::new(move |u: JsValue| {
            let s = u.as_string().unwrap_or_default();
            if is_http_url(&s) {
                open_external(&s);
                JsValue::NULL
            } else {
                JsValue::UNDEFINED
            }
        }) as Box<dyn Fn(JsValue) -> JsValue>);
        let _ = js_sys::Reflect::set(&win, &JsValue::from_str("open"), closure.as_ref());
        closure.forget();
    }
}
