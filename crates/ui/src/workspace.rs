//! Port of legacy-js.txt lines 24261–25551 — R2 right panel (workspace tree /
//! environment / mcp), WS workspace gate, PB project bar, phone pairing page.
//!
//! Cross-module symbols still being ported are called by their legacy
//! snake_case names; integration aligns signatures.

use crate::api;
use crate::dom;
use crate::i18n;
use crate::icons;
use crate::settings;
use crate::state;
use crate::ui_kit;
use crate::util::{esc, to_str, vbool, vnum, vstr, varr};
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;
use web_sys::{Element, Event, KeyboardEvent, MouseEvent};

// --------------------------------------------------------------------- state

const WS_NONE_KEY: &str = "parable.ws.none";
const PB_MIN_GAP: f64 = 3000.0;
const R2_CAP_LINES: usize = 3000;

fn ls_open(k: &str) -> bool {
    dom::ls_get(k).as_deref() == Some("1")
}

// legacy `R2` object (24246–24258)
crate::gcell!(r2_ws_open: bool = ls_open("parable.panel.ws"));
crate::gcell!(r2_env_open: bool = ls_open("parable.panel.env"));
crate::gcell!(r2_ws_w: f64 = 0.0);
crate::gcell!(r2_root_path: String = String::new());
crate::gcell!(r2_tree_cache: Vec<(String, Vec<Value>)> = Vec::new());
crate::gcell!(r2_expanded: Vec<String> = Vec::new());
crate::gcell!(r2_git: Vec<(String, String)> = Vec::new());
crate::gcell!(r2_tabs: Vec<Tab> = Vec::new());
crate::gcell!(r2_active: Option<String> = None);
crate::gcell!(r2_env: Option<Value> = None);
crate::gcell!(r2_pop_last: Option<Element> = None);
crate::gcell!(r2_env_t: i32 = 0);
crate::gcell!(r2_ctx_row: Option<Element> = None);
crate::gcell!(r2_ctx_key: bool = false);

// legacy `WS` object (24310–24317)
crate::gcell!(ws_workspace: String = String::new());
crate::gcell!(ws_workspaces: Vec<Value> = Vec::new());
crate::gcell!(ws_ready: bool = false);
crate::gcell!(ws_explicit_none: bool = dom::ls_get(WS_NONE_KEY).as_deref() == Some("1"));
crate::gcell!(ws_system_picker: Option<bool> = None);

// legacy `PB` cache / open state (24353–24357)
crate::gcell!(pb_cache_st: Option<Value> = None);
crate::gcell!(pb_cache_err: bool = false);
crate::gcell!(pb_pending: bool = false);
crate::gcell!(pb_last_at: f64 = 0.0);
crate::gcell!(pb_timer: i32 = 0);
crate::gcell!(pb_is_open: bool = false);
crate::gcell!(pb_anchor: Option<Element> = None);

#[derive(Clone, Default)]
struct Tab {
    path: String,
    name: String,
    text: String,
    binary: bool,
    size: f64,
    total_lines: f64,
    error: String,
    loaded: bool,
    loading: bool,
}

// ---- tree cache / expanded / git map helpers ----

fn tc_get(path: &str) -> Option<Vec<Value>> {
    r2_tree_cache()
        .into_iter()
        .find(|(p, _)| p == path)
        .map(|(_, e)| e)
}
fn tc_set(path: &str, entries: Vec<Value>) {
    with_r2_tree_cache(|c| {
        c.retain(|(p, _)| p != path);
        c.push((path.to_string(), entries));
    });
}
fn tc_clear() { set_r2_tree_cache(Vec::new()); }
fn tc_has(path: &str) -> bool { r2_tree_cache().iter().any(|(p, _)| p == path) }
fn tc_len() -> usize { r2_tree_cache().len() }

fn exp_has(p: &str) -> bool { r2_expanded().iter().any(|x| x == p) }
fn exp_add(p: &str) {
    with_r2_expanded(|c| {
        if !c.contains(&p.to_string()) {
            c.push(p.to_string());
        }
    });
}
fn exp_del(p: &str) { with_r2_expanded(|c| c.retain(|x| x != p)); }
fn exp_clear() { set_r2_expanded(Vec::new()); }

fn git_get(p: &str) -> Option<String> {
    r2_git().into_iter().find(|(k, _)| k == p).map(|(_, v)| v)
}
fn git_set(p: &str, s: &str) {
    with_r2_git(|c| {
        c.retain(|(k, _)| k != p);
        c.push((p.to_string(), s.to_string()));
    });
}
fn git_clear() { set_r2_git(Vec::new()); }

// ---- small DOM / scalar helpers ----

fn inner_width() -> f64 {
    js_sys::Reflect::get(&dom::win(), &JsValue::from_str("inner_width"))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(1280.0)
}
fn inner_height() -> f64 {
    js_sys::Reflect::get(&dom::win(), &JsValue::from_str("inner_height"))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(800.0)
}
fn offset_width(el: &Element) -> f64 {
    js_sys::Reflect::get(el, &JsValue::from_str("offsetWidth"))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0)
}
fn offset_height(el: &Element) -> f64 {
    js_sys::Reflect::get(el, &JsValue::from_str("offsetHeight"))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0)
}
fn set_tab_index(el: &Element, v: i32) {
    let _ = js_sys::Reflect::set(el, &JsValue::from_str("tabIndex"), &JsValue::from_f64(v as f64));
}
fn set_placeholder(el: &Element, v: &str) {
    let _ = js_sys::Reflect::set(el, &JsValue::from_str("placeholder"), &JsValue::from_str(v));
}

/// compact number for the status bar (950 → "950", 12_400 → "12.4K").
fn kfmt(v: f64) -> String {
    let v = if v.is_nan() { 0.0 } else { v };
    if v < 1000.0 {
        format!("{}", v as i64)
    } else if v < 10000.0 {
        format!("{:.1}K", v / 1000.0)
    } else {
        format!("{:.0}K", v / 1000.0)
    }
}
/// `Number.prototype.toLocaleString()` — comma-grouped integer text.
fn fmt_int(v: f64) -> String {
    let s = format!("{}", v as i64);
    let neg = s.starts_with('-');
    let digits = if neg { &s[1..] } else { s.as_str() };
    let mut out = String::new();
    let chars: Vec<char> = digits.chars().collect();
    let n = chars.len();
    for (i, c) in chars.iter().enumerate() {
        out.push(*c);
        let from_end = n - i - 1;
        if from_end > 0 && from_end % 3 == 0 {
            out.push(',');
        }
    }
    if neg { format!("-{out}") } else { out }
}

// =====================================================================
// R2 panel chrome (24261–24297)
// =====================================================================

fn r2_short_path(full: &str) -> String {
    if full.is_empty() {
        return "—".to_string();
    }
    let cleaned = full.trim_end_matches(|c: char| c == '\\' || c == '/');
    let parts: Vec<&str> = cleaned
        .split(|c: char| c == '\\' || c == '/')
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() <= 2 {
        return parts.join("/");
    }
    parts[parts.len() - 2..].join("/")
}

fn r2_apply_ws_w() {
    let raw = r2_ws_w();
    let eff = if raw <= 0.0 { 280.0 } else { raw };
    let w = eff.clamp(280.0, 380.0);
    dom::style(&dom::root_el(), "--r2w", &format!("{w}px"));
}

fn r2_apply_body() {
    let ws_open = r2_ws_open();
    let env_open = r2_env_open();
    dom::body_cls("r2-ws-open", ws_open);
    dom::body_cls("r2-env-open", env_open);
    dom::body_cls("r2-any", ws_open || env_open);
    if let Some(bw) = dom::by_id("r2-ws-btn") {
        dom::attr(&bw, "aria-expanded", &ws_open.to_string());
        dom::cls(&bw, "on", ws_open);
    }
    if let Some(be) = dom::by_id("r2-env-btn") {
        dom::attr(&be, "aria-expanded", &env_open.to_string());
        dom::cls(&be, "on", env_open);
    }
    if let Some(dg) = dom::by_id("r2-ws-drag") {
        set_tab_index(&dg, if ws_open { 0 } else { -1 });
        dom::attr(&dg, "aria-hidden", &(!ws_open).to_string());
    }
}

/// legacy `r2Toggle(which)`.
pub fn r2_toggle(which: &str) {
    if which == "ws" {
        set_r2_ws_open(!r2_ws_open());
    } else {
        set_r2_env_open(!r2_env_open());
    }
    let now_open = if which == "ws" { r2_ws_open() } else { r2_env_open() };
    dom::ls_set(&format!("parable.panel.{which}"), if now_open { "1" } else { "0" });
    r2_apply_body();
    if now_open {
        if which == "ws" {
            r2_ws_ensure();
        } else {
            api::spawn(async { r2_load_env().await });
        }
    } else if which == "env" {
        let t = r2_env_t();
        if t != 0 {
            dom::clear_timeout(t);
        }
    }
}

/// legacy `r2CloseAll()`.
pub fn r2_close_all() {
    set_r2_ws_open(false);
    set_r2_env_open(false);
    dom::ls_rm("parable.panel.ws");
    dom::ls_rm("parable.panel.env");
    r2_apply_body();
}

// =====================================================================
// WS workspace gate (24321–24815)
// =====================================================================

/// legacy `wsNone(on)`.
pub fn ws_none(on: bool) {
    set_ws_explicit_none(on);
    if on {
        dom::ls_set(WS_NONE_KEY, "1");
    } else {
        dom::ls_rm(WS_NONE_KEY);
    }
}

pub fn explicit_none() -> bool { ws_explicit_none() }
pub fn workspace() -> String { ws_workspace() }
pub fn set_workspace(p: String) {
    set_ws_workspace(p.clone());
    set_ws_ready(true);
    if !p.is_empty() && ws_explicit_none() {
        ws_none(false);
    }
    if !p.is_empty() {
        set_r2_root_path(p.to_string());
        if let Some(el) = dom::by_id("r2-ws-root") {
            dom::text(&el, &r2_short_path(&p));
            dom::attr(&el, "title", &format!("{p}\n点击复制完整路径"));
        }
    }
}
pub fn set_ready(v: bool) { set_ws_ready(v); }

/// legacy `wsApplyCurrent(path)`.
fn ws_apply_current(path: &str) {
    set_ws_workspace(path.to_string());
    set_ws_ready(true);
    if !path.is_empty() && ws_explicit_none() {
        ws_none(false);
    }
    if !path.is_empty() {
        set_r2_root_path(path.to_string());
        if let Some(el) = dom::by_id("r2-ws-root") {
            dom::text(&el, &r2_short_path(path));
            dom::attr(&el, "title", &format!("{path}\n点击复制完整路径"));
        }
        tc_clear();
        exp_clear();
        api::spawn(async { r2_ws_load("").await });
        api::spawn(async { r2_git_load().await });
        api::spawn(async { r2_load_env().await });
    }
    ws_paint();
    pb_refresh_inner(true);
}

// ---- PB project bar (24360–24566) ----

fn pb_main_empty() -> bool {
    if !dom::body_has_cls("chat") {
        return true;
    }
    match dom::by_id("feed") {
        Some(f) => dom::qsa_in(&f, ".u, .a").is_empty(),
        None => true,
    }
}
fn pb_visible() -> bool { pb_main_empty() }

fn pb_name(path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    let cleaned = path.trim_end_matches(|c: char| c == '\\' || c == '/');
    let parts: Vec<&str> = cleaned
        .split(|c: char| c == '\\' || c == '/')
        .filter(|s| !s.is_empty())
        .collect();
    parts.last().map(|s| s.to_string()).unwrap_or_else(|| path.to_string())
}

fn pb_open_git() {
    // legacy: reuse existing SP git tab if present, else open one.
    // sp_core is still being ported; natural mapping below.
    let _ = crate::sp_core::sp_open("git", None);
}

fn pb_render_bar(bar: &Element, chip: &Element, git: &Element, show: Option<bool>) {
    let vis = match show {
        Some(s) => s,
        None => pb_visible(),
    };
    if !vis {
        dom::set_hidden(bar, true);
        return;
    }
    let ws = ws_workspace();
    let name = if ws.is_empty() { i18n::t("wsNoneBtn") } else { pb_name(&ws) };
    if let Some(nm) = dom::qs_in(chip, ".pb-name") {
        dom::text(&nm, &name);
    }
    let title = if ws.is_empty() { i18n::t("wsNoneBtnH") } else { ws.clone() };
    dom::attr(chip, "title", &title);
    dom::cls(chip, "none", ws.is_empty());

    let mut show_git = false;
    if let Some(st) = pb_cache_st() {
        if vbool(&st, "is_repo", false) {
            let dirty = varr(&st, "files").len();
            let detached = vbool(&st, "detached", false);
            let br = if detached {
                "HEAD".to_string()
            } else {
                let b = vstr(&st, "branch");
                if b.is_empty() { "HEAD".to_string() } else { b }
            };
            let dirty_html = if dirty > 0 {
                format!("<span class=\"pb-dirty\">{dirty}</span>")
            } else {
                String::new()
            };
            dom::html(git, &format!(
                "<span data-ic=\"git\"></span><b>{}</b>{dirty_html}",
                esc(&br)
            ));
            for e in dom::qsa_in(git, "[data-ic]") {
                let ic = dom::data(&e, "ic");
                dom::html(&e, &icons::ic(&ic));
            }
            dom::attr(git, "title", &i18n::t("pb_open_git"));
            show_git = true;
        }
    }
    dom::set_hidden(git, !show_git);
    dom::set_hidden(bar, false);
}

/// legacy `pbRender()`.
pub fn pb_render() {
    let Some(bar) = dom::by_id("projbar") else { return };
    let Some(chip) = dom::by_id("pb-chip") else { return };
    let Some(git) = dom::by_id("pb-git") else { return };
    if let Some(q) = dom::by_id("pb-q") {
        set_placeholder(&q, &i18n::t("pb_search"));
    }
    if let Some(nw) = dom::by_id("pb-new") {
        if let Some(s) = dom::qs_in(&nw, "span:last-child") {
            dom::text(&s, &i18n::t("pb_new"));
        }
    }
    if let Some(mg) = dom::by_id("pb-manage") {
        if let Some(s) = dom::qs_in(&mg, "span:last-child") {
            dom::text(&s, &i18n::t("pb_manage"));
        }
    }
    if !pb_visible() {
        dom::set_hidden(&bar, true);
        pb_close();
    } else {
        pb_render_bar(&bar, &chip, &git, Some(true));
    }
    if let Some(s_bar) = dom::qs("#spbody .spsc .projbar") {
        let s_empty = match dom::parent(&s_bar).and_then(|p| dom::qs_in(&p, "#spc-msgs")) {
            Some(mbox) => dom::children(&mbox).is_empty(),
            None => true,
        };
        let c = dom::qs_in(&s_bar, "#spc-chip");
        let g = dom::qs_in(&s_bar, "#spc-git");
        if let (Some(c), Some(g)) = (c, g) {
            pb_render_bar(&s_bar, &c, &g, Some(s_empty));
        }
    }
    if pb_is_open() {
        pb_list_render();
    }
}

fn pb_list_render() {
    let Some(list) = dom::by_id("pb-list") else { return };
    let q = dom::by_id("pb-q")
        .map(|x| dom::val(&x).trim().to_lowercase())
        .unwrap_or_default();
    let cur = ws_workspace().to_lowercase();
    let mut rows: Vec<String> = Vec::new();
    for wv in ws_workspaces() {
        let w = to_str(&wv);
        let nm = pb_name(&w);
        if !q.is_empty() && !(nm.to_lowercase().contains(&q) || w.to_lowercase().contains(&q)) {
            continue;
        }
        let is_cur = w.to_lowercase() == cur;
        let check = if is_cur {
            "<span class=\"pb-check\" data-ic=\"check\"></span>"
        } else {
            ""
        };
        rows.push(format!(
            "<button type=\"button\" class=\"pb-row{}\" data-ws=\"{}\"><span class=\"pb-ic\" data-ic=\"folder\"></span><span class=\"pb-row-main\"><span class=\"pb-row-name\">{}</span><span class=\"pb-row-path\">{}</span></span>{check}</button>",
            if is_cur { " on" } else { "" },
            esc(&w),
            esc(&nm),
            esc(&w)
        ));
    }
    let none_match = q.is_empty() || i18n::t("wsNoneBtn").to_lowercase().contains(&q);
    if none_match {
        let is_none = ws_workspace().is_empty();
        let check = if is_none {
            "<span class=\"pb-check\" data-ic=\"check\"></span>"
        } else {
            ""
        };
        rows.push(format!(
            "<button type=\"button\" class=\"pb-row{}\" data-ws=\"\"><span class=\"pb-ic\" data-ic=\"folder\"></span><span class=\"pb-row-main\"><span class=\"pb-row-name\">{}</span></span>{check}</button>",
            if is_none { " on" } else { "" },
            esc(&i18n::t("wsNoneBtn"))
        ));
    }
    let html = if rows.is_empty() {
        format!("<div class=\"pb-empty\">{}</div>", esc(&i18n::t("pb_empty")))
    } else {
        rows.join("")
    };
    dom::html(&list, &html);

    for b in dom::qsa_in(&list, "[data-ws]") {
        let el = b.clone();
        dom::on_click(&b, move |ev| {
            dom::stop(&ev);
            let p = dom::data(&el, "ws");
            let p2 = p.clone();
            api::spawn(async move {
                if p2.is_empty() {
                    let _ = ws_select("").await;
                    ws_none(true);
                } else {
                    let _ = ws_select(&p2).await;
                }
                pb_close();
            });
        });
    }
    for e in dom::qsa_in(&list, "[data-ic]") {
        let ic = dom::data(&e, "ic");
        dom::html(&e, &icons::ic(&ic));
    }
}

fn pb_place() {
    let Some(pop) = dom::by_id("pb-pop") else { return };
    let Some(chip) = pb_anchor().or_else(|| dom::by_id("pb-chip")) else { return };
    let r = chip.get_bounding_client_rect();
    let iw = inner_width();
    let w = 300.0_f64.min(iw - 16.0);
    dom::style(&pop, "width", &format!("{w}px"));
    let h = offset_height(&pop).max(240.0);
    let left = 8.0_f64.max(r.left()).min((iw - w - 8.0).max(8.0));
    let mut top = r.top() - 8.0 - h;
    if top < 8.0 {
        top = r.bottom() + 8.0;
    }
    dom::style(&pop, "left", &format!("{left}px"));
    dom::style(&pop, "top", &format!("{top}px"));
}

/// legacy `pbOpen(anchor)`.
pub fn pb_open(anchor: Option<Element>) {
    let Some(pop) = dom::by_id("pb-pop") else { return };
    set_pb_anchor(anchor.or_else(|| dom::by_id("pb-chip")));
    let reparent = match dom::parent(&pop) {
        Some(p) => p != dom::body(),
        None => true,
    };
    if reparent {
        dom::append(&dom::body(), &pop);
    }
    for p in dom::qsa(".pop.open") {
        dom::rm_cls(&p, "open");
    }
    pb_list_render();
    dom::add_cls(&pop, "open");
    if let Some(mc) = dom::by_id("pb-chip") {
        dom::attr(&mc, "aria-expanded", "true");
    }
    set_pb_is_open(true);
    pb_place();
    dom::set_timeout(30, || {
        if let Some(q) = dom::by_id("pb-q") {
            dom::set_val(&q, "");
            dom::focus(&q);
        }
    });
}

/// legacy `pbClose()`.
pub fn pb_close() {
    if !pb_is_open() {
        return;
    }
    if let Some(pop) = dom::by_id("pb-pop") {
        dom::rm_cls(&pop, "open");
    }
    if let Some(chip) = dom::by_id("pb-chip") {
        dom::attr(&chip, "aria-expanded", "false");
    }
    set_pb_is_open(false);
}

async fn pb_fetch() {
    if !pb_visible() {
        set_pb_cache_st(None);
        set_pb_cache_err(false);
        pb_render();
        return;
    }
    if pb_pending() {
        return;
    }
    set_pb_pending(true);
    match api::get_timeout("/git/status", 10000).await {
        Ok(res) => {
            set_pb_cache_st(res.get("status").cloned());
            set_pb_cache_err(false);
        }
        Err(_) => {
            set_pb_cache_err(true);
        }
    }
    set_pb_pending(false);
    set_pb_last_at(dom::now_ms());
    pb_render();
}

/// legacy `pbRefresh(force)`.
pub fn pb_refresh() {
    pb_refresh_inner(false);
}
fn pb_refresh_inner(force: bool) {
    if !pb_visible() {
        pb_render();
        return;
    }
    let t = pb_timer();
    if t != 0 {
        dom::clear_timeout(t);
        set_pb_timer(0);
    }
    if pb_pending() {
        return;
    }
    if !force && dom::now_ms() - pb_last_at() < PB_MIN_GAP {
        let delay = (PB_MIN_GAP - (dom::now_ms() - pb_last_at())) as i32;
        let id = dom::set_timeout(delay, || pb_refresh_inner(true));
        set_pb_timer(id);
        return;
    }
    api::spawn(async { pb_fetch().await });
}

/// legacy `wsRefresh()`.
pub async fn ws_refresh() {
    match api::get("/workspaces").await {
        Ok(r) => {
            set_ws_workspaces(varr(&r, "workspaces"));
            ws_apply_current(&vstr(&r, "current"));
        }
        Err(_) => {
            set_ws_ready(true);
        }
    }
    ws_paint();
}

fn ws_has_workspace() -> bool { !ws_workspace().is_empty() || ws_explicit_none() }

/// legacy `wsGate()`.
pub async fn ws_gate() -> bool {
    ws_refresh().await;
    if ws_has_workspace() {
        return true;
    }
    let choice = ws_gate_dialog().await;
    if choice == "none" {
        let _ = ws_select("").await;
        ws_none(true);
        return true;
    }
    if choice != "pick" {
        return false;
    }
    let Some(picked) = ws_pick_system().await else {
        return false;
    };
    let _ = ws_add(&picked).await;
    ws_has_workspace()
}

/// legacy `wsGateDialog()` — resolves to "pick" / "none" / "cancel".
async fn ws_gate_dialog() -> String {
    let Some(wrap) = dom::by_id("wsg") else { return "cancel".to_string() };
    let Some(box_el) = dom::qs_in(&wrap, ".cfmb") else { return "cancel".to_string() };
    if let Some(m) = dom::qs_in(&box_el, "#wsg-msg") {
        dom::text(&m, &i18n::t("wsGate"));
    }
    let pick_btn = dom::qs_in(&box_el, "[data-wsg=\"pick\"]");
    let none_btn = dom::qs_in(&box_el, "[data-wsg=\"none\"]");
    let cancel_btn = dom::qs_in(&box_el, "[data-wsg=\"cancel\"]");
    if let Some(b) = &pick_btn {
        dom::text(b, &i18n::t("wsAddPick"));
    }
    if let Some(b) = &none_btn {
        dom::text(b, &i18n::t("wsNoneBtn"));
    }
    if let Some(b) = &cancel_btn {
        dom::text(b, &i18n::t("wsCancel2"));
    }

    let resolve_h = Rc::new(Cell::new(None::<JsValue>));
    let done = Rc::new(Cell::new(false));
    let prev_focus = dom::active_element();
    let promise = js_sys::Promise::new(&mut |res, _| {
        resolve_h.set(Some(JsValue::from(res)));
    });

    let key_cb: Rc<RefCell<Option<Closure<dyn Fn(KeyboardEvent)>>>> = Rc::new(RefCell::new(None));
    let finish: Rc<RefCell<Option<Rc<dyn Fn(String)>>>> = Rc::new(RefCell::new(None));

    let wrap_c = wrap.clone();
    let finish_inner: Rc<dyn Fn(String)> = Rc::new({
        let resolve_h = resolve_h.clone();
        let done = done.clone();
        let wrap_c = wrap_c.clone();
        let prev = prev_focus.clone();
        let key_cb = key_cb.clone();
        move |v: String| {
            if done.replace(true) {
                return;
            }
            dom::rm_cls(&wrap_c, "open");
            dom::body_cls("modal-open", false);
            if let Some(k) = key_cb.borrow().as_ref() {
                let _ = dom::doc().remove_event_listener_with_callback(
                    "keydown",
                    k.as_ref().unchecked_ref(),
                );
            }
            if let Some(p) = &prev {
                dom::focus(p);
            }
            if let Some(f) = resolve_h.take() {
                if let Ok(f) = f.dyn_into::<js_sys::Function>() {
                    let arr = js_sys::Array::new();
                    arr.push(&JsValue::from_str(&v));
                    let _ = js_sys::Reflect::apply(&f, &JsValue::UNDEFINED, &arr);
                }
            }
        }
    });
    *finish.borrow_mut() = Some(finish_inner.clone());

    let on_key = {
        let finish = finish.clone();
        Closure::wrap(Box::new(move |e: KeyboardEvent| {
            if e.key() == "Escape" {
                e.prevent_default();
                e.stop_propagation();
                if let Some(f) = finish.borrow().as_ref() {
                    f("cancel".to_string());
                }
            }
        }) as Box<dyn Fn(KeyboardEvent)>)
    };
    let _ = dom::doc().add_event_listener_with_callback_and_bool(
        "keydown",
        on_key.as_ref().unchecked_ref(),
        true,
    );
    *key_cb.borrow_mut() = Some(on_key);

    if let Some(b) = &pick_btn {
        let finish = finish.clone();
        let b = b.clone();
        dom::on_click(&b, move |_| {
            if let Some(f) = finish.borrow().as_ref() {
                f("pick".to_string());
            }
        });
    }
    if let Some(b) = &none_btn {
        let finish = finish.clone();
        let b = b.clone();
        dom::on_click(&b, move |_| {
            if let Some(f) = finish.borrow().as_ref() {
                f("none".to_string());
            }
        });
    }
    if let Some(b) = &cancel_btn {
        let finish = finish.clone();
        let b = b.clone();
        dom::on_click(&b, move |_| {
            if let Some(f) = finish.borrow().as_ref() {
                f("cancel".to_string());
            }
        });
    }
    let wrap_c2 = wrap.clone();
    let finish_w = finish.clone();
    dom::on_click(&wrap, move |ev| {
        if dom::target_el(&ev).as_ref() == Some(&wrap_c2) {
            if let Some(f) = finish_w.borrow().as_ref() {
                f("cancel".to_string());
            }
        }
    });

    dom::body_cls("modal-open", true);
    dom::add_cls(&wrap, "open");
    if let Some(p) = &pick_btn {
        let p = p.clone();
        dom::set_timeout(40, move || dom::focus(&p));
    }

    let out = JsFuture::from(promise).await;
    out.ok().and_then(|v| v.as_string()).unwrap_or_else(|| "cancel".to_string())
}

/// legacy `wsSystemPickerAvailable()`.
pub async fn ws_system_picker_available() -> bool {
    if let Some(v) = ws_system_picker() {
        return v;
    }
    let v = match api::get("/fs/pick-folder/available").await {
        Ok(r) => vbool(&r, "available", false),
        Err(_) => false,
    };
    set_ws_system_picker(Some(v));
    v
}

/// legacy `wsPickSystem()`.
pub async fn ws_pick_system() -> Option<String> {
    if ws_system_picker_available().await {
        match api::post("/fs/pick-folder", json!({})).await {
            Ok(r) => {
                let p = vstr(&r, "path");
                if p.is_empty() { None } else { Some(p) }
            }
            Err(_) => {
                ui_kit::toast(&i18n::t("wsPickFail"));
                None
            }
        }
    } else {
        ws_pick_builtin().await
    }
}

/// legacy `wsPickBuiltin()`.
pub async fn ws_pick_builtin() -> Option<String> {
    let Some(wrap) = dom::by_id("wsm") else { return None };
    let Some(list) = dom::qs_in(&wrap, ".wsm-list") else { return None };
    let Some(cur) = dom::qs_in(&wrap, ".wsm-cur") else { return None };
    let Some(up) = dom::qs_in(&wrap, ".wsm-up") else { return None };
    let Some(roots_box) = dom::qs_in(&wrap, ".wsm-roots") else { return None };
    let Some(chosen) = dom::qs_in(&wrap, ".wsm-sel") else { return None };

    let resolve_h = Rc::new(Cell::new(None::<JsValue>));
    let done = Rc::new(Cell::new(false));
    let promise = js_sys::Promise::new(&mut |res, _| {
        resolve_h.set(Some(JsValue::from(res)));
    });
    let key_cb: Rc<RefCell<Option<Closure<dyn Fn(KeyboardEvent)>>>> = Rc::new(RefCell::new(None));
    let finish: Rc<RefCell<Option<Rc<dyn Fn(Option<String>)>>>> = Rc::new(RefCell::new(None));
    let current: Rc<RefCell<String>> = Rc::new(RefCell::new(String::new()));

    let wrap_c = wrap.clone();
    let finish_inner: Rc<dyn Fn(Option<String>)> = Rc::new({
        let resolve_h = resolve_h.clone();
        let done = done.clone();
        let wrap_c = wrap_c.clone();
        let key_cb = key_cb.clone();
        move |v: Option<String>| {
            if done.replace(true) {
                return;
            }
            dom::rm_cls(&wrap_c, "open");
            dom::body_cls("modal-open", false);
            if let Some(k) = key_cb.borrow().as_ref() {
                let _ = dom::doc().remove_event_listener_with_callback(
                    "keydown",
                    k.as_ref().unchecked_ref(),
                );
            }
            if let Some(f) = resolve_h.take() {
                if let Ok(f) = f.dyn_into::<js_sys::Function>() {
                    let arr = js_sys::Array::new();
                    match &v {
                        Some(s) => { arr.push(&JsValue::from_str(s)); }
                        None => { arr.push(&JsValue::NULL); }
                    }
                    let _ = js_sys::Reflect::apply(&f, &JsValue::UNDEFINED, &arr);
                }
            }
        }
    });
    *finish.borrow_mut() = Some(finish_inner.clone());

    let on_key = {
        let finish = finish.clone();
        Closure::wrap(Box::new(move |e: KeyboardEvent| {
            if e.key() == "Escape" {
                e.prevent_default();
                e.stop_propagation();
                if let Some(f) = finish.borrow().as_ref() {
                    f(None);
                }
            }
        }) as Box<dyn Fn(KeyboardEvent)>)
    };
    let _ = dom::doc().add_event_listener_with_callback_and_bool(
        "keydown",
        on_key.as_ref().unchecked_ref(),
        true,
    );
    *key_cb.borrow_mut() = Some(on_key);

    let load: Rc<RefCell<Option<Rc<dyn Fn(String)>>>> = Rc::new(RefCell::new(None));
    let load_c = load.clone();
    let list_c = list.clone();
    let cur_c = cur.clone();
    let chosen_c = chosen.clone();
    let up_c = up.clone();
    let finish_c = finish.clone();
    let current_c = current.clone();
    let load_inner: Rc<dyn Fn(String)> = Rc::new(move |path: String| {
        dom::html(&list_c, &format!(
            "<div class=\"wsm-empty\">{}</div>",
            esc(&i18n::t("wsLoading2"))
        ));
        let list_c = list_c.clone();
        let cur_c = cur_c.clone();
        let chosen_c = chosen_c.clone();
        let up = up_c.clone();
        let current_c = current_c.clone();
        let load_c = load_c.clone();
        api::spawn(async move {
            let q = if path.is_empty() {
                String::new()
            } else {
                format!("?path={}", js_sys::encode_uri_component(&path))
            };
            let r = match api::get(&format!("/fs/browse{q}")).await {
                Ok(r) => r,
                Err(_) => {
                    dom::html(&list_c, &format!(
                        "<div class=\"wsm-empty\">{}</div>",
                        esc(&i18n::t("wsErr2"))
                    ));
                    return;
                }
            };
            let now = vstr(&r, "current");
            let now = if now.is_empty() { path.clone() } else { now };
            *current_c.borrow_mut() = now.clone();
            let dirs: Vec<Value> = varr(&r, "entries")
                .into_iter()
                .filter(|e| vbool(e, "is_dir", false))
                .collect();
            dom::text(&cur_c, &now);
            dom::text(&chosen_c, &now);
            dom::set_disabled(&up, now.is_empty());
            let self_row = if !now.is_empty() {
                format!(
                    "<button type=\"button\" class=\"wsm-row\" data-ws-self=\"1\"><span class=\"nm\">{} · {}</span></button>",
                    esc(&i18n::t("wsCur")),
                    esc(&now)
                )
            } else {
                String::new()
            };
            let rows_html = if dirs.is_empty() {
                format!("<div class=\"wsm-empty\">{}</div>", esc(&i18n::t("wsNoDirs2")))
            } else {
                dirs.iter()
                    .enumerate()
                    .map(|(i, e)| format!(
                        "<button type=\"button\" class=\"wsm-row\" data-ws-dir=\"{i}\"><span class=\"nm\">{}</span></button>",
                        esc(&vstr(e, "name"))
                    ))
                    .collect::<Vec<_>>()
                    .join("")
            };
            dom::html(&list_c, &format!("{self_row}{rows_html}"));
            let dirs_c = dirs.clone();
            for b in dom::qsa_in(&list_c, "[data-ws-dir]") {
                let el = b.clone();
                let dirs_c = dirs_c.clone();
                let load = load_c.clone();
                dom::on_click(&b, move |_| {
                    let idx = dom::data(&el, "ws-dir").parse::<usize>().unwrap_or(0);
                    if let Some(e) = dirs_c.get(idx) {
                        if let Some(l) = load.borrow().as_ref() {
                            l(vstr(e, "path"));
                        }
                    }
                });
            }
        });
    });
    *load.borrow_mut() = Some(load_inner.clone());

    if let Some(b) = dom::qs_in(&wrap, ".wsm-hd b") {
        dom::text(&b, &i18n::t("wsTitle2"));
    }
    if let Some(b) = dom::qs_in(&wrap, ".wsm-lbl") {
        dom::text(&b, &i18n::t("wsRootsLbl"));
    }
    dom::text(&up, &format!("↑ {}", i18n::t("wsUpBtn")));
    if let Some(b) = dom::qs_in(&wrap, ".wsm-cancel") {
        dom::text(&b, &i18n::t("wsCancel2"));
    }
    if let Some(b) = dom::qs_in(&wrap, ".wsm-choose") {
        dom::text(&b, &i18n::t("wsChoose"));
    }

    let load2 = load.clone();
    let current_up = current.clone();
    dom::on_click0(&up, move || {
        let p = current_up.borrow().trim_end_matches('/').to_string();
        if let Some(i) = p.rfind('/') {
            if i > 0 {
                if let Some(l) = load2.borrow().as_ref() {
                    l(p[..i].to_string());
                }
            }
        }
    });
    if let Some(ch) = dom::qs_in(&wrap, ".wsm-choose") {
        let finish = finish_c.clone();
        dom::on_click(&ch, move |_| {
            let cur = current.borrow().clone();
            if let Some(f) = finish.borrow().as_ref() {
                f(if cur.is_empty() { None } else { Some(cur) });
            }
        });
    }
    if let Some(cancel) = dom::qs_in(&wrap, ".wsm-cancel") {
        let finish = finish_c.clone();
        dom::on_click(&cancel, move |_| {
            if let Some(f) = finish.borrow().as_ref() {
                f(None);
            }
        });
    }
    if let Some(x) = dom::qs_in(&wrap, ".wsm-x") {
        let finish = finish_c.clone();
        dom::on_click(&x, move |_| {
            if let Some(f) = finish.borrow().as_ref() {
                f(None);
            }
        });
    }
    let wrap_c2 = wrap.clone();
    let finish_w = finish_c.clone();
    dom::on_click(&wrap, move |ev| {
        if dom::target_el(&ev).as_ref() == Some(&wrap_c2) {
            if let Some(f) = finish_w.borrow().as_ref() {
                f(None);
            }
        }
    });

    let roots_box_c = roots_box.clone();
    let load_for_roots = load.clone();
    api::spawn(async move {
        let r = match api::get("/fs/browse/roots").await {
            Ok(r) => r,
            Err(_) => return,
        };
        let roots = r.get("roots").cloned().unwrap_or(Value::Null);
        let list = varr(&roots, "roots");
        let home = vstr(&roots, "home");
        let mut items: Vec<(String, String)> = Vec::new();
        if !home.is_empty() {
            let name = if settings::s().lang == "zh" { "主目录" } else { "Home" };
            items.push((home, name.to_string()));
        }
        for x in list {
            let p = vstr(&x, "path");
            if !p.is_empty() {
                let n = vstr(&x, "name");
                items.push((p, n));
            }
        }
        let html = items
            .iter()
            .enumerate()
            .map(|(i, it)| {
                format!(
                    "<button type=\"button\" data-ws-root=\"{i}\">{}</button>",
                    esc(&it.1)
                )
            })
            .collect::<Vec<_>>()
            .join("");
        dom::html(&roots_box_c, &html);
        for b in dom::qsa_in(&roots_box_c, "[data-ws-root]") {
            let el = b.clone();
            let items_c = items.clone();
            let load = load_for_roots.clone();
            dom::on_click(&b, move |_| {
                let idx = dom::data(&el, "ws-root").parse::<usize>().unwrap_or(0);
                if let Some(it) = items_c.get(idx) {
                    if let Some(l) = load.borrow().as_ref() {
                        l(it.0.clone());
                    }
                }
            });
        }
    });

    dom::body_cls("modal-open", true);
    dom::add_cls(&wrap, "open");
    let opener = load.borrow().as_ref().cloned();
    if let Some(l) = opener {
        l(String::new());
    }

    let out = JsFuture::from(promise).await;
    out.ok().and_then(|v| v.as_string())
}

/// legacy `wsAdd(path)`.
pub async fn ws_add(path: &str) -> bool {
    match api::post("/workspaces/add", json!({ "path": path })).await {
        Ok(r) => {
            if let Some(ws) = r.get("workspaces") {
                set_ws_workspaces(varr(ws, ""));
            }
            let cur = vstr(&r, "current");
            ws_apply_current(if cur.is_empty() { path } else { &cur });
            ui_kit::toast(&i18n::t("wsAdded"));
            true
        }
        Err(e) => {
            ui_kit::toast(&e);
            false
        }
    }
}

/// legacy `wsSelect(path)`.
pub async fn ws_select(path: &str) -> bool {
    match api::post("/workspaces/select", json!({ "path": path })).await {
        Ok(r) => {
            if let Some(ws) = r.get("workspaces") {
                set_ws_workspaces(varr(ws, ""));
            }
            ws_apply_current(&vstr(&r, "current"));
            ui_kit::toast(&i18n::t("wsSwitched"));
            true
        }
        Err(e) => {
            ui_kit::toast(&e);
            false
        }
    }
}

async fn ws_remove_do(path: &str) -> bool {
    match api::post("/workspaces/remove", json!({ "path": path })).await {
        Ok(r) => {
            if let Some(ws) = r.get("workspaces") {
                set_ws_workspaces(varr(ws, ""));
            }
            let cur = vstr(&r, "current");
            ws_apply_current(&cur);
            if cur.is_empty() {
                ui_kit::toast(&i18n::t("wsRemovedCur"));
            } else {
                ui_kit::toast(&i18n::t("wsRemoved"));
            }
            true
        }
        Err(e) => {
            ui_kit::toast(&e);
            false
        }
    }
}

/// legacy `wsRemove(path)` — confirm dialog first.
pub async fn ws_remove(path: &str) -> bool {
    let resolve_h = Rc::new(Cell::new(None::<JsValue>));
    let promise = js_sys::Promise::new(&mut |res, _| {
        resolve_h.set(Some(JsValue::from(res)));
    });
    let path2 = path.to_string();
    ui_kit::confirm_box(&i18n::t("wsRemoveConfirm"), move |ok: bool| {
        let path3 = path2.clone();
        let resolve_h = resolve_h.clone();
        let finish = move |v: bool| {
            if let Some(f) = resolve_h.take() {
                if let Ok(f) = f.dyn_into::<js_sys::Function>() {
                    let arr = js_sys::Array::new();
                    arr.push(&JsValue::from_bool(v));
                    let _ = js_sys::Reflect::apply(&f, &JsValue::UNDEFINED, &arr);
                }
            }
        };
        if ok {
            api::spawn(async move {
                let r = ws_remove_do(&path3).await;
                finish(r);
            });
        } else {
            finish(false);
        }
    });
    let out = JsFuture::from(promise).await;
    out.ok().and_then(|v| v.as_bool()).unwrap_or(false)
}

/// legacy `wsPaint()`.
pub fn ws_paint() {
    let Some(host) = dom::by_id("ws-list") else { return };
    let cur = ws_workspace();
    let mut items: Vec<String> = Vec::new();
    for wv in ws_workspaces() {
        let w = to_str(&wv);
        let is_cur = w.to_lowercase() == cur.to_lowercase();
        let nm = w
            .split(|c: char| c == '\\' || c == '/')
            .filter(|s| !s.is_empty())
            .last()
            .unwrap_or(&w)
            .to_string();
        let tag = if is_cur {
            format!("<span class=\"wstag\">{}</span>", esc(&i18n::t("wsCur2")))
        } else {
            format!(
                "<button class=\"btn ghost\" data-ws-cur=\"{}\">{}</button>",
                esc(&w),
                esc(&i18n::t("wsSetCur"))
            )
        };
        items.push(format!(
            "<div class=\"wsrow{}\"><div class=\"wsmeta\"><div class=\"wsname\" title=\"{}\">{}</div><div class=\"wspath\" title=\"{}\">{}</div></div>{tag}<button class=\"btn ghost\" data-ws-del=\"{}\">{}</button></div>",
            if is_cur { " on" } else { "" },
            esc(&w),
            esc(&nm),
            esc(&w),
            esc(&w),
            esc(&w),
            esc(&i18n::t("wsRemove"))
        ));
    }
    let html = if items.is_empty() {
        format!("<div class=\"wsempty\">{}</div>", esc(&i18n::t("wsEmptyList")))
    } else {
        items.join("")
    };
    dom::html(&host, &html);

    if let Some(none) = dom::by_id("ws-none") {
        let is_none = cur.is_empty();
        dom::cls(&none, "on", is_none);
        if let Some(d) = dom::qs_in(&none, ".wsdesc") {
            let label = if is_none {
                i18n::t("wsNoneOn")
            } else {
                i18n::t("wsNoneBtnH")
            };
            dom::text(&d, &label);
        }
    }
}

// =====================================================================
// Settings pages: phone pairing + workspace list (24848–24957)
// =====================================================================

/// legacy `renderPhonePage(host)`.
pub async fn render_phone_page(host: &Element) {
    dom::html(
        host,
        &format!(
            "<div class=\"sphd\"><h2>{}</h2><p>{}</p></div><div class=\"setbody\"><div class=\"sr stk\"><div>{}<small>{}</small></div><div class=\"ct\"><div class=\"phcard\" id=\"ph-card\"><div class=\"phloading\">{}</div></div></div></div></div>",
            esc(&i18n::t("phoneT")),
            esc(&i18n::t("phoneH")),
            esc(&i18n::t("phonePairT")),
            esc(&i18n::t("phoneWarn")),
            esc(&i18n::t("phoneLoading"))
        ),
    );
    let Some(card) = dom::qs_in(host, "#ph-card") else { return };
    let card_c = card.clone();

    let load: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
    let load_inner: Rc<dyn Fn()> = Rc::new(move || {
        dom::html(
            &card_c,
            &format!("<div class=\"phloading\">{}</div>", esc(&i18n::t("phoneLoading"))),
        );
        let card_c = card_c.clone();
        api::spawn(async move {
            match api::get("/pairing").await {
                Ok(data) => paint_phone(&card_c, &data),
                Err(e) => {
                    dom::html(
                        &card_c,
                        &format!("<div class=\"phloading\">{}: {}</div>", esc(&i18n::t("phoneErr")), esc(&e)),
                    );
                }
            }
        });
    });
    *load.borrow_mut() = Some(load_inner.clone());
    let opener = load.borrow().as_ref().cloned();
    if let Some(l) = opener {
        l();
    }
}

fn paint_phone(card: &Element, data: &Value) {
    let state = if vbool(data, "remoteEnabled", false) {
        format!("<span class=\"ph-on\">{}</span>", esc(&i18n::t("phoneRemoteOn")))
    } else {
        format!("<span class=\"ph-off\">{}</span>", esc(&i18n::t("phoneRemoteOff")))
    };
    let svg = vstr(data, "svg");
    let host = vstr(data, "host");
    let port = vnum(data, "port", 0.0);
    let name = vstr(data, "name");
    let link = vstr(data, "link");
    dom::html(
        card,
        &format!(
            "<div class=\"phqr\">{svg}</div><div class=\"phinfo\"><div>{state}</div><div class=\"phscan\">{}</div><div class=\"phrow\"><b>{}</b><code>{}</code></div><div class=\"phrow\"><b>{}</b><code>{}</code></div><div class=\"phrow\"><b>{}</b><code>{}</code></div><div class=\"phlink\"><code id=\"ph-link\">{}</code><button class=\"btn ghost\" id=\"ph-copy\">{}</button></div><button class=\"btn ghost\" id=\"ph-refresh\">{}</button></div>",
            esc(&i18n::t("phoneScan")),
            esc(&i18n::t("phoneHost")),
            esc(&host),
            esc(&i18n::t("phonePort")),
            esc(&port.to_string()),
            esc(&i18n::t("phoneName")),
            esc(&name),
            esc(&link),
            esc(&i18n::t("phoneCopy")),
            esc(&i18n::t("phoneRefresh"))
        ),
    );
    if let Some(copy) = dom::qs_in(card, "#ph-copy") {
        let link_c = link.clone();
        let copy_c = copy.clone();
        dom::on_click(&copy, move |_| {
            let link_c = link_c.clone();
            let copy_c = copy_c.clone();
            api::spawn(async move {
                let ok = JsFuture::from(dom::copy_to_clipboard(&link_c)).await.is_ok();
                if ok {
                    dom::text(&copy_c, &i18n::t("phoneCopied"));
                }
            });
        });
    }
    if let Some(refresh) = dom::qs_in(card, "#ph-refresh") {
        let card_c = card.clone();
        dom::on_click(&refresh, move |_| {
            let card_c = card_c.clone();
            api::spawn(async move {
                match api::get("/pairing").await {
                    Ok(data) => paint_phone(&card_c, &data),
                    Err(e) => dom::html(
                        &card_c,
                        &format!("<div class=\"phloading\">{}: {}</div>", esc(&i18n::t("phoneErr")), esc(&e)),
                    ),
                }
            });
        });
    }
}

/// legacy `renderWorkspacePage(host)`.
pub fn render_workspace_page(host: &Element) {
    let ws = ws_workspace();
    let none_desc = if ws.is_empty() {
        i18n::t("wsNoneOn")
    } else {
        i18n::t("wsNoneBtnH")
    };
    dom::html(
        host,
        &format!(
            "<div class=\"sphd\"><h2>{}</h2><p>{}</p></div><div class=\"setbody\"><div class=\"sr\"><div>{}<small>{}</small></div><div class=\"ct\"><button class=\"btn\" id=\"ws-pick\">{}</button></div></div><div class=\"sr stk\"><div>{}</div><div class=\"ct\"><div id=\"ws-list\"></div><div class=\"wsnone{}\" id=\"ws-none\"><div class=\"wsmeta\"><div class=\"wsname\">{}</div><div class=\"wsdesc\">{}</div></div></div></div></div></div>",
            esc(&i18n::t("s_ws")),
            esc(&i18n::t("wsListH")),
            esc(&i18n::t("wsAdd")),
            esc(&i18n::t("wsAddPickH")),
            esc(&i18n::t("wsAddPick")),
            esc(&i18n::t("wsListT")),
            if ws.is_empty() { " on" } else { "" },
            esc(&i18n::t("wsNoneBtn")),
            esc(&none_desc)
        ),
    );

    if let Some(pick) = dom::qs_in(host, "#ws-pick") {
        dom::on_click(&pick, move |_| {
            api::spawn(async move {
                if let Some(p) = ws_pick_system().await {
                    let _ = ws_add(&p).await;
                }
                ws_paint();
            });
        });
    }
    if let Some(none) = dom::qs_in(host, "#ws-none") {
        dom::on_click(&none, move |_| {
            api::spawn(async move {
                let _ = ws_select("").await;
                ws_none(true);
                ws_paint();
            });
        });
    }
    let host_c = host.clone();
    dom::on_click(host, move |ev| {
        let Some(t) = dom::target_el(&ev) else { return };
        if let Some(cur) = dom::closest(&t, "[data-ws-cur]") {
            let p = dom::data(&cur, "ws-cur");
            api::spawn(async move {
                let _ = ws_select(&p).await;
                ws_paint();
            });
            return;
        }
        if let Some(del) = dom::closest(&t, "[data-ws-del]") {
            let p = dom::data(&del, "ws-del");
            let _ = host_c.clone();
            api::spawn(async move {
                let _ = ws_remove(&p).await;
                ws_paint();
            });
        }
    });

    ws_paint();
    api::spawn(async {
        ws_refresh().await;
        ws_paint();
    });
}

// =====================================================================
// R2 workspace file tree (24960–25198)
// =====================================================================

async fn r2_status_root() {
    match api::get("/status").await {
        Ok(r) => {
            let ws = vstr(&r, "workspace");
            set_ws_workspace(ws.clone());
            set_ws_ready(true);
            if !ws.is_empty() {
                set_r2_root_path(ws.clone());
                if let Some(el) = dom::by_id("r2-ws-root") {
                    dom::text(&el, &r2_short_path(&ws));
                    dom::attr(&el, "title", &format!("{ws}\n点击复制完整路径"));
                }
                if ws_explicit_none() {
                    ws_none(false);
                }
                if r2_env().is_none() {
                    r2_paint_env(None);
                }
            }
            ws_paint();
        }
        Err(_) => {}
    }
}

fn r2_git_color(state: &str) -> &'static str {
    match state {
        "added" | "untracked" => "var(--diff-add)",
        "deleted" => "var(--danger-text)",
        _ => "var(--accent)",
    }
}

fn r2_type_icon(name: &str) -> String {
    let ext = name.rsplit('.').next().unwrap_or("").to_lowercase();
    let code = ["js", "ts", "tsx", "jsx", "py", "rs", "go", "c", "h", "cpp", "hpp", "java", "rb", "php", "sh", "bash", "zsh", "sql", "swift", "kt", "lua", "r", "m"];
    let doc = ["md", "txt", "rst", "adoc"];
    let cfg = ["json", "toml", "yaml", "yml", "ini", "cfg", "env", "xml", "html", "css", "scss", "svg"];
    let img = ["png", "jpg", "jpeg", "gif", "webp", "ico", "bmp"];
    let key = if code.contains(&ext.as_str()) {
        "edit"
    } else if doc.contains(&ext.as_str()) {
        "chat"
    } else if cfg.contains(&ext.as_str()) {
        "db"
    } else if img.contains(&ext.as_str()) {
        "globe"
    } else {
        "file"
    };
    icons::ic(key)
}

fn r2_tree_rows(_dir: &str, entries: &[Value], depth: usize) -> String {
    let mut sorted: Vec<&Value> = entries.iter().collect();
    sorted.sort_by(|a, b| {
        let da = vbool(a, "is_dir", false);
        let db = vbool(b, "is_dir", false);
        match da.cmp(&db).reverse() {
            std::cmp::Ordering::Equal => vstr(a, "name").cmp(&vstr(b, "name")),
            other => other,
        }
    });
    let mut html = String::new();
    for e in sorted {
        let pad = 6.0 + depth as f64 * 14.0;
        let name = vstr(e, "name");
        let path = vstr(e, "path");
        if vbool(e, "is_dir", false) {
            let open = exp_has(&path);
            html.push_str(&format!(
                "<div class=\"r2-tree-row dir{}\" role=\"treeitem\" tabindex=\"0\" aria-expanded=\"{open}\" aria-haspopup=\"menu\" data-dir=\"{}\" data-name=\"{}\" style=\"padding-left:{pad}px\"><span class=\"r2-tw\">{}</span><span class=\"ic\">{}</span><span class=\"nm\">{}</span></div>",
                if open { "" } else { " closed" },
                esc(&path),
                esc(&name),
                icons::ic("chev"),
                icons::ic("folder"),
                esc(&name)
            ));
            if open {
                let kids = tc_get(&path);
                let inner = match kids {
                    Some(k) => r2_tree_rows(&path, &k, depth + 1),
                    None => format!("<div class=\"r2-empty\">{}</div>", esc(&i18n::t("r2_loading"))),
                };
                html.push_str(&format!("<div class=\"r2-children\">{inner}</div>"));
            }
        } else {
            let size = vnum(e, "size", 0.0);
            let dot = match git_get(&path) {
                Some(g) => format!(
                    "<span class=\"dot\" style=\"background:{}\"></span>",
                    r2_git_color(&g)
                ),
                None => String::new(),
            };
            html.push_str(&format!(
                "<div class=\"r2-tree-row file\" role=\"treeitem\" tabindex=\"0\" aria-haspopup=\"menu\" data-file=\"{}\" data-name=\"{}\" data-size=\"{size}\" style=\"padding-left:{pad}px\"><span class=\"r2-tw\"></span><span class=\"ic\">{}</span><span class=\"nm\">{}</span>{dot}<span class=\"sz\">{}</span></div>",
                esc(&path),
                esc(&name),
                r2_type_icon(&name),
                esc(&name),
                crate::chat_msg::fmt_bytes(size)
            ));
        }
    }
    if html.is_empty() {
        format!("<div class=\"r2-empty\">{}</div>", esc(&i18n::t("sp_no_files")))
    } else {
        html
    }
}

fn r2_bind_tree(root: &Element) {
    for r in dom::qsa_in(root, "[data-dir]") {
        let el = r.clone();
        let el2 = r.clone();
        dom::on_click(&r, move |_| {
            r2_toggle_dir(dom::data(&el, "dir"));
        });
        dom::on_keydown(&r, move |e: KeyboardEvent| {
            if e.key() == "Enter" || e.key() == " " {
                e.prevent_default();
                r2_toggle_dir(dom::data(&el2, "dir"));
                return;
            }
            if e.key() == "ContextMenu" || (e.shift_key() && e.key() == "F10") {
                let r = el2.get_bounding_client_rect();
                r2_ctx_show(&el2, r.left() + 14.0, r.bottom() - 2.0, true);
            }
        });
        let el3 = r.clone();
        dom::on_event(&r, "contextmenu", move |e: Event| {
            dom::prevent(&e);
            if let Some(me) = e.dyn_ref::<MouseEvent>() {
                r2_ctx_show(&el3, me.client_x() as f64, me.client_y() as f64, false);
            }
        });
    }
    for r in dom::qsa_in(root, "[data-file]") {
        let el = r.clone();
        let el2 = r.clone();
        dom::on_click(&r, move |_| {
            crate::chat_msg::open_in_files_pane(&dom::data(&el, "file"), None);
        });
        dom::on_keydown(&r, move |e: KeyboardEvent| {
            if e.key() == "Enter" || e.key() == " " {
                e.prevent_default();
                crate::chat_msg::open_in_files_pane(&dom::data(&el2, "file"), None);
            }
        });
        let el3 = r.clone();
        dom::on_event(&r, "contextmenu", move |e: Event| {
            dom::prevent(&e);
            if let Some(me) = e.dyn_ref::<MouseEvent>() {
                r2_ctx_show(&el3, me.client_x() as f64, me.client_y() as f64, false);
            }
        });
    }
}

/// legacy `r2AbsPath(p, rootOverride)`.
pub fn r2_abs_path_with(p: &str, root_override: &str) -> String {
    if p.is_empty() {
        return p.to_string();
    }
    if is_abs(p) {
        return p.to_string();
    }
    let root = if root_override.is_empty() {
        r2_root_path()
    } else {
        root_override.to_string()
    };
    let root = root.trim_end_matches(|c: char| c == '\\' || c == '/');
    if root.is_empty() {
        return p.to_string();
    }
    let sep = if root.contains('\\') { "\\" } else { "/" };
    format!("{root}{sep}{}", p.trim_start_matches(|c: char| c == '\\' || c == '/'))
}

pub fn r2_abs_path(p: &str) -> String { r2_abs_path_with(p, "") }

pub fn r2_root() -> String { r2_root_path() }

fn is_abs(p: &str) -> bool {
    let chars: Vec<char> = p.chars().collect();
    if chars.len() >= 3 && chars[0].is_ascii_alphabetic() && chars[1] == ':'
        && (chars[2] == '\\' || chars[2] == '/')
    {
        return true;
    }
    if p.starts_with("\\\\") {
        return true;
    }
    p.starts_with('/')
}

// ---- context menu ----

const R2_CTX_ICON_CHAT: &str = "<svg viewBox=\"0 0 16 16\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.35\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"M2.7 3.3h10.6v6.9H7.5L4.3 12.9v-2.7H2.7z\"/></svg>";
const R2_CTX_ICON_FOLDER: &str = "<svg viewBox=\"0 0 16 16\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.35\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"M2.2 4.3h3.9l1.25 1.5h6.45v6.9H2.2z\"/></svg>";

fn r2_ctx_el() -> Element {
    if let Some(m) = dom::by_id("r2-ctx-menu") {
        return m;
    }
    let m = dom::create("div");
    dom::attr(&m, "id", "r2-ctx-menu");
    dom::attr(&m, "role", "menu");
    dom::set_hidden(&m, true);
    dom::append(&dom::body(), &m);

    let cb = Closure::wrap(Box::new(move |e: Event| {
        if let Some(el) = dom::by_id("r2-ctx-menu") {
            if dom::has_cls(&el, "on") {
                let inside = dom::target_el(&e)
                    .map(|t| dom::contains(&el, &t))
                    .unwrap_or(false);
                if !inside {
                    r2_ctx_hide(false);
                }
            }
        }
    }) as Box<dyn Fn(Event)>);
    let _ = dom::doc().add_event_listener_with_callback("mousedown", cb.as_ref().unchecked_ref());
    cb.forget();

    let cb2 = Closure::wrap(Box::new(move |e: KeyboardEvent| {
        let Some(el) = dom::by_id("r2-ctx-menu") else { return };
        if !dom::has_cls(&el, "on") {
            return;
        }
        if e.key() == "Escape" {
            e.prevent_default();
            r2_ctx_hide(true);
            return;
        }
        if e.key() == "ArrowDown" || e.key() == "ArrowUp" {
            e.prevent_default();
            let items = dom::qsa_in(&el, ".r2-mi:not([disabled])");
            let i = items.iter().position(|x| Some(x) == dom::active_element().as_ref());
            let n = items.len();
            if n == 0 {
                return;
            }
            let idx = match e.key().as_str() {
                "ArrowDown" => (i.unwrap_or(0) + 1) % n,
                _ => {
                    if i.unwrap_or(0) <= 0 {
                        n - 1
                    } else {
                        i.unwrap_or(0) - 1
                    }
                }
            };
            if let Some(it) = items.get(idx) {
                dom::focus(it);
            }
        }
    }) as Box<dyn Fn(KeyboardEvent)>);
    let _ = dom::doc().add_event_listener_with_callback("keydown", cb2.as_ref().unchecked_ref());
    cb2.forget();

    let cb3 = Closure::wrap(Box::new(move || r2_ctx_hide(false)) as Box<dyn Fn()>);
    let _ = dom::win().add_event_listener_with_callback("blur", cb3.as_ref().unchecked_ref());
    cb3.forget();
    let cb4 = Closure::wrap(Box::new(move || r2_ctx_hide(false)) as Box<dyn Fn()>);
    let _ = dom::win().add_event_listener_with_callback("resize", cb4.as_ref().unchecked_ref());
    cb4.forget();

    m
}

fn r2_ctx_hide(refocus: bool) {
    let Some(m) = dom::by_id("r2-ctx-menu") else { return };
    if !dom::has_cls(&m, "on") {
        return;
    }
    dom::rm_cls(&m, "on");
    dom::set_hidden(&m, true);
    let row = r2_ctx_row();
    if let Some(row) = row {
        dom::rm_cls(&row, "ctx");
        set_r2_ctx_row(None);
        if refocus {
            dom::focus(&row);
        }
    }
}

fn r2_ctx_show(row: &Element, x: f64, y: f64, from_key: bool) {
    let is_dir = dom::get_attr(row, "data-dir").is_some();
    let path = if is_dir {
        dom::data(row, "dir")
    } else {
        dom::data(row, "file")
    };
    if path.is_empty() {
        return;
    }
    set_r2_ctx_key(from_key);
    r2_ctx_hide(false);
    dom::add_cls(row, "ctx");
    set_r2_ctx_row(Some(row.clone()));
    let name = dom::get_attr(row, "data-name")
        .unwrap_or_else(|| path.rsplit('/').next().unwrap_or(&path).to_string());
    let size = dom::data(row, "size").parse::<f64>().unwrap_or(0.0);
    let m = r2_ctx_el();

    dom::html(&m, "");
    let mut first: Option<Element> = None;

    let make_item = |label: &str, icon: &str, hint: &str, f: Box<dyn Fn()>| -> Element {
        let b = dom::create("button");
        dom::cls(&b, "r2-mi", true);
        dom::attr(&b, "type", "button");
        dom::attr(&b, "role", "menuitem");
        let small = if hint.is_empty() {
            String::new()
        } else {
            format!("<small>{}</small>", esc(hint))
        };
        dom::html(&b, &format!("{icon}<span></span>{small}"));
        if let Some(sp) = dom::qs_in(&b, "span") {
            dom::text(&sp, label);
        }
        let b_c = b.clone();
        dom::on_click(&b, move |_| {
            let k = r2_ctx_key();
            r2_ctx_hide(k);
            f();
        });
        dom::append(&m, &b_c);
        b
    };

    if !is_dir {
        let info = (path.clone(), name.clone(), size);
        let label = i18n::t("r2_add_chat");
        let hint = if size > 0.0 {
            crate::chat_msg::fmt_bytes(size)
        } else {
            String::new()
        };
        first = Some(make_item(
            &label,
            R2_CTX_ICON_CHAT,
            &hint,
            Box::new(move || r2_attach(&info.0, &info.1, info.2)),
        ));
    }
    let reveal_label = i18n::t("r2_reveal");
    let f2 = make_item(
        &reveal_label,
        R2_CTX_ICON_FOLDER,
        "",
        Box::new(move || {
            crate::tools_ui::pf_open_native(&r2_abs_path(&path));
        }),
    );
    if first.is_none() {
        first = Some(f2);
    }

    dom::set_hidden(&m, false);
    dom::style(&m, "left", "0px");
    dom::style(&m, "top", "0px");
    dom::add_cls(&m, "on");
    let w = offset_width(&m);
    let h = offset_height(&m);
    let pad: f64 = 8.0;
    let vw = inner_width();
    let vh = inner_height();
    let left = pad.max(x).max((vw - w - pad).max(pad)).min((vw - w - pad).max(pad));
    let top = if y + h + pad > vh {
        pad.max(y - h)
    } else {
        y
    };
    dom::style(&m, "left", &format!("{left}px"));
    dom::style(&m, "top", &format!("{top}px"));
    if let Some(f) = &first {
        if r2_ctx_key() {
            dom::focus(f);
        }
    }
}

fn r2_attach(path: &str, name: &str, size: f64) {
    let abs = r2_abs_path(path);
    let atts = state::atts();
    if atts.iter().any(|a| vstr(a, "path") == abs) {
        ui_kit::toast(&i18n::t("r2_added"));
        return;
    }
    if atts.len() >= 6 {
        ui_kit::toast(&i18n::t("r2_add_full"));
        return;
    }
    let mut atts = atts;
    atts.push(json!({
        "path": abs,
        "name": name,
        "size": size,
        "type": "",
        "kind": "file",
        "loading": false,
        "url": null
    }));
    state::set_atts(atts);
    crate::voice::render_atts();
    crate::chat_run::sync();
    ui_kit::toast(&i18n::t("r2_added"));
    if let Some(inp) = dom::by_id("ta") {
        dom::focus(&inp);
    }
}

/// legacy `r2ToggleDir(p)`.
pub async fn r2_toggle_dir(p: String) {
    if exp_has(&p) {
        exp_del(&p);
    } else {
        exp_add(&p);
        if !tc_has(&p) {
            match api::get(&format!("/fs/tree?path={}", js_sys::encode_uri_component(&p))).await {
                Ok(res) => tc_set(&p, varr(&res, "entries")),
                Err(_) => {}
            }
        }
    }
    r2_ws_load("").await;
}

/// legacy `r2WsLoad(dir)`.
pub async fn r2_ws_load(dir: &str) {
    let Some(tree) = dom::by_id("r2-ws-tree") else { return };
    let entries = match tc_get(dir) {
        Some(e) => e,
        None => {
            dom::html(&tree, &format!("<div class=\"r2-empty\">{}</div>", esc(&i18n::t("r2_loading"))));
            match api::get(&format!("/fs/tree?path={}", js_sys::encode_uri_component(dir))).await {
                Ok(res) => {
                    let e = varr(&res, "entries");
                    tc_set(dir, e.clone());
                    e
                }
                Err(e) => {
                    dom::html(&tree, &format!("<div class=\"r2-empty\">{}</div>", esc(&e)));
                    return;
                }
            }
        }
    };
    dom::html(&tree, &r2_tree_rows(dir, &entries, 0));
    r2_bind_tree(&tree);
}

/// legacy `$('#r2-ws-ref').onclick`（legacy-js 25683）：清空目录树缓存与展开态后重拉
/// 目录树与 git 状态（`R2.treeCache.clear(); R2.expanded.clear(); r2WsLoad(''); r2GitLoad();`）。
pub fn r2_ws_refresh_all() {
    tc_clear();
    exp_clear();
    api::spawn(async { r2_ws_load("").await });
    api::spawn(async { r2_git_load().await });
}

/// legacy `r2WsEnsure()`.
pub fn r2_ws_ensure() {
    if tc_len() == 0 {
        api::spawn(async { r2_ws_load("").await });
    }
}

/// legacy `r2GitLoad()`.
pub async fn r2_git_load() {
    match api::get("/git/status").await {
        Ok(res) => {
            let st = res.get("status").cloned().unwrap_or(Value::Null);
            git_clear();
            for f in varr(&st, "files") {
                git_set(&vstr(&f, "path"), &vstr(&f, "state"));
            }
            r2_ws_load("").await;
        }
        Err(_) => {}
    }
}

// ---- preview tabs ----

async fn r2_fetch_tab(tab: &mut Tab) {
    if tab.loaded {
        return;
    }
    tab.loading = true;
    r2_paint_preview();
    match api::get(&format!("/fs/file?path={}", js_sys::encode_uri_component(&tab.path))).await {
        Ok(res) => {
            let f = res.get("file").cloned().unwrap_or(Value::Null);
            tab.text = vstr(&f, "text");
            tab.binary = vbool(&f, "binary", false);
            tab.size = vnum(&f, "size", 0.0);
            tab.total_lines = vnum(&f, "total_lines", 0.0);
        }
        Err(e) => tab.error = e,
    }
    tab.loaded = true;
    tab.loading = false;
}

/// legacy `r2OpenFile(path)`.
pub async fn r2_open_file(path: &str) {
    if path.is_empty() {
        return;
    }
    if !r2_ws_open() {
        set_r2_ws_open(true);
        dom::ls_set("parable.panel.ws", "1");
        r2_apply_body();
    }
    let mut tab = match r2_tabs().into_iter().find(|x| x.path == path) {
        Some(t) => t,
        None => {
            let name = path.rsplit('/').next().unwrap_or(path).to_string();
            let t = Tab { path: path.to_string(), name, ..Default::default() };
            with_r2_tabs(|c| c.push(t.clone()));
            t
        }
    };
    set_r2_active(Some(path.to_string()));
    r2_fetch_tab(&mut tab).await;
    with_r2_tabs(|c| {
        if let Some(t) = c.iter_mut().find(|x| x.path == path) {
            *t = tab.clone();
        }
    });
    r2_paint_tabs();
    r2_paint_preview();
}

fn r2_paint_tabs() {
    let Some(bar) = dom::by_id("r2-ws-tabs") else { return };
    let tabs = r2_tabs();
    let active = r2_active();
    let html = tabs
        .iter()
        .map(|x| {
            let on = Some(&x.path) == active.as_ref();
            format!(
                "<button class=\"r2-ws-tab{}\" role=\"tab\" aria-selected=\"{on}\" data-tab=\"{}\"><span>{}</span><span class=\"x\" data-tabx=\"{}\">{}</span></button>",
                if on { " on" } else { "" },
                esc(&x.path),
                esc(&x.name),
                esc(&x.path),
                icons::ic("x")
            )
        })
        .collect::<Vec<_>>()
        .join("");
    dom::html(&bar, &html);
    for b in dom::qsa_in(&bar, "[data-tab]") {
        let el = b.clone();
        dom::on_click(&b, move |ev| {
            let close = dom::target_el(&ev).and_then(|t| dom::closest(&t, "[data-tabx]"));
            if let Some(x) = close {
                let p = dom::data(&x, "tabx");
                with_r2_tabs(|c| c.retain(|y| y.path != p));
                if r2_active().as_deref() == Some(p.as_str()) {
                    let first = r2_tabs().first().map(|t| t.path.clone());
                    set_r2_active(first);
                }
            } else {
                set_r2_active(Some(dom::data(&el, "tab")));
            }
            r2_paint_tabs();
            r2_paint_preview();
        });
    }
}

fn r2_paint_preview() {
    let Some(view) = dom::by_id("r2-ws-view") else { return };
    let meta = dom::by_id("r2-ws-meta");
    let code = dom::by_id("r2-ws-code");
    let active = r2_active();
    let tab = r2_tabs().into_iter().find(|x| Some(&x.path) == active.as_ref());
    dom::body_cls("r2-ws-file", tab.is_some());
    if let Some(ex) = dom::by_id("r2-ws-expand") {
        dom::set_disabled(&ex, tab.is_none());
        dom::attr(&ex, "aria-hidden", &tab.is_none().to_string());
        set_tab_index(&ex, if tab.is_some() { 0 } else { -1 });
    }
    let Some(tab) = tab else {
        dom::set_hidden(&view, true);
        return;
    };
    dom::set_hidden(&view, false);
    if let Some(m) = &meta {
        dom::text(m, &tab.path);
    }
    if let Some(c) = &code {
        if !tab.error.is_empty() {
            dom::html(c, &format!("<div class=\"r2-empty\">{}</div>", esc(&tab.error)));
            r2_pop_sync(&tab);
            return;
        }
        if tab.binary {
            dom::html(c, "<div class=\"r2-empty\">—</div>");
            r2_pop_sync(&tab);
            return;
        }
        let meta_text = if tab.total_lines > 0.0 {
            format!("{} · {} 行", tab.path, tab.total_lines as i64)
        } else {
            tab.path.clone()
        };
        if let Some(m) = &meta {
            dom::text(m, &meta_text);
        }
        dom::html(c, &r2_highlight(&tab.text));
        r2_pop_sync(&tab);
    }
}

fn r2_pop_sync(tab: &Tab) {
    let Some(pop) = dom::by_id("r2-pop") else { return };
    if dom::is_hidden(&pop) {
        return;
    }
    let Some(title) = dom::by_id("r2-pop-title") else { return };
    let Some(code) = dom::by_id("r2-pop-code") else { return };
    let meta_text = if tab.total_lines > 0.0 {
        format!("{} · {} 行", tab.path, tab.total_lines as i64)
    } else {
        tab.path.clone()
    };
    dom::text(&title, &meta_text);
    let body = if !tab.error.is_empty() {
        format!("<div class=\"r2-empty\">{}</div>", esc(&tab.error))
    } else if tab.binary {
        "<div class=\"r2-empty\">—</div>".to_string()
    } else {
        r2_highlight(&tab.text)
    };
    dom::html(&code, &body);
}

/// legacy `r2PopOpen()`.
pub fn r2_pop_open() {
    let active = r2_active();
    let Some(tab) = r2_tabs().into_iter().find(|x| Some(&x.path) == active.as_ref()) else { return };
    let Some(pop) = dom::by_id("r2-pop") else { return };
    set_r2_pop_last(dom::active_element());
    dom::set_hidden(&pop, false);
    r2_pop_sync(&tab);
    if let Some(x) = dom::by_id("r2-pop-x") {
        dom::focus(&x);
    }
}

fn r2_pop_closable(el: Option<&Element>) -> bool {
    match el {
        Some(el) => {
            el.is_connected()
                && !dom::disabled(el)
                && js_sys::Reflect::get(el, &JsValue::from_str("tabIndex"))
                    .ok()
                    .and_then(|v| v.as_f64())
                    .unwrap_or(-1.0)
                    >= 0.0
        }
        None => false,
    }
}

/// legacy `r2PopClose()`.
pub fn r2_pop_close() {
    let Some(pop) = dom::by_id("r2-pop") else { return };
    if dom::is_hidden(&pop) {
        return;
    }
    dom::set_hidden(&pop, true);
    let opener = if r2_pop_closable(r2_pop_last().as_ref()) {
        r2_pop_last()
    } else {
        dom::by_id("r2-ws-expand")
    };
    if let Some(o) = opener {
        dom::focus(&o);
    }
    set_r2_pop_last(None);
}

/// legacy `r2PopTrap(e)`.
pub fn r2_pop_trap(e: &KeyboardEvent) {
    let Some(pop) = dom::by_id("r2-pop") else { return };
    if dom::is_hidden(&pop) {
        return;
    }
    let sel = "button,[href],input,select,textarea,[tabindex]:not([tabindex=\"-1\"])";
    let f: Vec<Element> = dom::qsa_in(&pop, sel)
        .into_iter()
        .filter(|el| !dom::disabled(el))
        .collect();
    if f.is_empty() {
        return;
    }
    let first = &f[0];
    let last = &f[f.len() - 1];
    if e.key() == "Tab" {
        let ae = dom::active_element();
        if e.shift_key() && ae.as_ref() == Some(first) {
            e.prevent_default();
            dom::focus(last);
        } else if !e.shift_key() && ae.as_ref() == Some(last) {
            e.prevent_default();
            dom::focus(first);
        }
    } else if e.key() == "Escape" {
        r2_pop_close();
    }
}

// ---- minimal syntax highlight ----

const R2_KW: &[&str] = &[
    "const", "let", "var", "function", "return", "if", "else", "for", "while", "do", "import",
    "export", "from", "class", "struct", "impl", "enum", "match", "switch", "case", "break",
    "continue", "try", "catch", "finally", "throw", "new", "delete", "typeof", "instanceof",
    "async", "await", "yield", "this", "self", "null", "None", "true", "False", "True", "false",
    "undefined", "nil", "Some", "Ok", "Err", "pub", "private", "static", "def", "end", "in",
    "is", "not", "and", "or", "of", "fn", "mut",
];

fn r2_tok_line(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::new();
    let mut i = 0usize;
    let n = chars.len();
    while i < n {
        let c = chars[i];
        let rest: &str = &line[i..];
        // comments
        if rest.starts_with("//") || rest.starts_with('#') {
            let end = rest.find('\n').unwrap_or(rest.len());
            out.push_str(&format!("<span class=\"tk-com\">{}</span>", esc(&rest[..end])));
            i += end;
            continue;
        }
        if rest.starts_with("/*") {
            let end = rest.find("*/").map(|j| j + 2).unwrap_or(rest.len());
            out.push_str(&format!("<span class=\"tk-com\">{}</span>", esc(&rest[..end])));
            i += end;
            continue;
        }
        if rest.starts_with("<!--") {
            let end = rest.find("-->").map(|j| j + 3).unwrap_or(rest.len());
            out.push_str(&format!("<span class=\"tk-com\">{}</span>", esc(&rest[..end])));
            i += end;
            continue;
        }
        // strings
        if c == '\'' || c == '"' || c == '`' {
            let quote = c;
            let mut j = i + 1;
            while j < n {
                if chars[j] == '\\' {
                    j += 2;
                    continue;
                }
                if chars[j] == quote {
                    j += 1;
                    break;
                }
                j += 1;
            }
            out.push_str(&format!("<span class=\"tk-str\">{}</span>", esc(&line[i..j])));
            i = j;
            continue;
        }
        // numbers
        if c.is_ascii_digit() {
            let mut j = i;
            while j < n && chars[j].is_ascii_digit() {
                j += 1;
            }
            if j < n && chars[j] == '.' {
                let k = j + 1;
                if k < n && chars[k].is_ascii_digit() {
                    j = k + 1;
                    while j < n && chars[j].is_ascii_digit() {
                        j += 1;
                    }
                }
            }
            out.push_str(&format!("<span class=\"tk-num\">{}</span>", esc(&line[i..j])));
            i = j;
            continue;
        }
        // identifiers / keywords
        if c.is_ascii_alphabetic() || c == '_' {
            let mut j = i;
            while j < n && (chars[j].is_ascii_alphanumeric() || chars[j] == '_') {
                j += 1;
            }
            let tok = &line[i..j];
            if R2_KW.contains(&tok) {
                out.push_str(&format!("<span class=\"tk-kw\">{}</span>", esc(tok)));
            } else {
                out.push_str(&esc(tok));
            }
            i = j;
            continue;
        }
        out.push_str(&esc(&c.to_string()));
        i += 1;
    }
    out
}

fn r2_highlight(text: &str) -> String {
    let all: Vec<&str> = text.split('\n').collect();
    let lines: Vec<&str> = if all.len() > R2_CAP_LINES {
        all[..R2_CAP_LINES].to_vec()
    } else {
        all.clone()
    };
    let body = lines
        .iter()
        .enumerate()
        .map(|(i, ln)| {
            format!(
                "<div class=\"r2-code-line\"><span class=\"r2-ln\">{}</span>{}</div>",
                i + 1,
                r2_tok_line(ln)
            )
        })
        .collect::<Vec<_>>()
        .join("");
    let cap = if all.len() > R2_CAP_LINES {
        format!(
            "<div class=\"caprow\"><span>{}</span></div>",
            esc(&i18n::tf("body_cut_more", &[("n", &all.len().to_string())]))
        )
    } else {
        String::new()
    };
    format!("{body}{cap}")
}

// =====================================================================
// Environment / MCP panel (25342–25447)
// =====================================================================

/// legacy `r2LoadEnv()`.
pub async fn r2_load_env() {
    let env = match api::get("/environment").await {
        Ok(env) => env,
        Err(_) => Value::Null,
    };
    // SPA fallback HTML is wrapped as {raw}; treat as no data.
    let env = if env.is_object() && env.get("raw").is_some() {
        Value::Null
    } else {
        env
    };
    let env = if env.is_null() { None } else { Some(env) };
    set_r2_env(env.clone());
    r2_paint_env(env.clone());
    let need_fallback = match &env {
        Some(e) => e.get("mcp").and_then(|m| m.get("servers")).is_none(),
        None => true,
    };
    if need_fallback {
        r2_load_mcp_fallback().await;
    }
    let t = r2_env_t();
    if t != 0 {
        dom::clear_timeout(t);
    }
    if r2_env_open() {
        let id = dom::set_timeout(10000, || {
            if r2_env_open() {
                api::spawn(async { r2_load_env().await });
            }
        });
        set_r2_env_t(id);
    }
}

fn r2_paint_env(env: Option<Value>) {
    let host = dom::by_id("r2-env-host");
    let os = dom::by_id("r2-env-os");
    let ws = dom::by_id("r2-env-ws");
    let pct_el = dom::by_id("r2-ctx-pct");
    let meta_el = dom::by_id("r2-ctx-meta");
    let arc = dom::by_id("r2-ctx-arc");
    let model_el = dom::by_id("r2-env-model");

    if let Some(h) = &host {
        let h_text = env.as_ref().map(|e| vstr(e, "hostname")).unwrap_or_default();
        let label = if h_text.is_empty() { i18n::t("r2_env_local") } else { h_text };
        dom::text(h, &label);
    }
    if let Some(o) = &os {
        let os_v = env.as_ref().map(|e| vstr(e, "os")).unwrap_or_default();
        let arch_v = env.as_ref().map(|e| vstr(e, "arch")).unwrap_or_default();
        let parts: Vec<&str> = [os_v.as_str(), arch_v.as_str()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect();
        let label = if parts.is_empty() { "—".to_string() } else { parts.join(" · ") };
        dom::text(o, &label);
    }
    if let Some(w) = &ws {
        let env_ws = env.as_ref().map(|e| vstr(e, "workspace")).unwrap_or_default();
        let fallback = if env_ws.is_empty() { r2_root_path() } else { env_ws };
        let label = if fallback.is_empty() { "—".to_string() } else { fallback };
        dom::text(w, &label);
    }

    let c = 2.0 * std::f64::consts::PI * 24.0;
    let active = !state::conv_field("id").as_str().unwrap_or("").is_empty();
    let ctx = if active {
        env.as_ref().and_then(|e| e.get("context").cloned())
    } else {
        None
    };
    let warn = settings::s().ctx_warn_pct / 100.0;
    match ctx.as_ref().and_then(|x| x.get("limit").cloned()) {
        Some(limit) if limit.as_f64().unwrap_or(0.0) > 0.0 => {
            let limit_v = limit.as_f64().unwrap_or(0.0);
            let used = ctx.as_ref().and_then(|x| x.get("used")).and_then(|v| v.as_f64()).unwrap_or(0.0);
            let pct_raw = ctx
                .as_ref()
                .and_then(|x| x.get("pct"))
                .and_then(|v| v.as_f64())
                .unwrap_or(used / limit_v);
            let pct = pct_raw.clamp(0.0, 1.0);
            if let Some(a) = &arc {
                dom::style(a, "stroke-dashoffset", &format!("{}", c * (1.0 - pct)));
                let color = if used > 0.0 && pct >= warn { "var(--danger-text)" } else { "var(--accent)" };
                dom::style(a, "stroke", color);
            }
            if let Some(p) = &pct_el {
                dom::text(p, &format!("{}%", (pct * 100.0).round() as i64));
            }
            if let Some(m) = &meta_el {
                let label = if used > 0.0 {
                    format!("{} / {}", kfmt(used), kfmt(limit_v))
                } else {
                    i18n::t("r2_env_idle")
                };
                dom::text(m, &label);
            }
        }
        _ => {
            if let Some(a) = &arc {
                dom::style(a, "stroke-dashoffset", &format!("{c}"));
                dom::style(a, "stroke", "var(--line)");
            }
            if let Some(p) = &pct_el {
                dom::text(p, "—");
            }
            if let Some(m) = &meta_el {
                let label = if env.is_some() { i18n::t("r2_env_idle") } else { i18n::t("r2_env_off") };
                dom::text(m, &label);
            }
        }
    }
    if let Some(me) = &model_el {
        let md = env.as_ref().and_then(|e| e.get("model").cloned());
        let label = md.as_ref().map(|m| vstr(m, "label")).unwrap_or_default();
        let model = md.as_ref().map(|m| vstr(m, "model")).unwrap_or_default();
        let provider = md.as_ref().map(|m| vstr(m, "provider")).unwrap_or_default();
        let name = if !label.is_empty() || !model.is_empty() {
            let tail = if !label.is_empty() { label } else { model };
            if !provider.is_empty() { format!("{provider} / {tail}") } else { tail }
        } else {
            i18n::t("r2_env_nomodel")
        };
        dom::text(me, &name);
    }
    if let Some(mcp) = env.as_ref().and_then(|e| e.get("mcp").cloned()) {
        if mcp.get("servers").is_some() {
            r2_paint_mcp(&mcp);
        }
    }
}

async fn r2_load_mcp_fallback() {
    let Some(list) = dom::by_id("r2-mcp-list") else { return };
    let d = match api::get("/mcp").await {
        Ok(d) => d,
        Err(_) => {
            dom::set_hidden(&list, false);
            dom::html(&list, "<div class=\"r2-empty\">—</div>");
            return;
        }
    };
    let servers = varr(&d, "servers");
    let mut st_map: std::collections::HashMap<String, Value> = std::collections::HashMap::new();
    for x in varr(&d, "status") {
        st_map.insert(vstr(&x, "id"), x);
    }
    let built: Vec<Value> = servers
        .iter()
        .map(|sv| {
            let st = st_map.get(&vstr(sv, "id")).cloned().unwrap_or(Value::Null);
            let connected = vbool(&st, "connected", false);
            let enabled = vbool(sv, "enabled", false);
            let error = vstr(&st, "error");
            let failed = enabled
                && !connected
                && error != "(连接中…)"
                && error != "配置已更新"
                && error != "已禁用";
            let status = if connected {
                "connected"
            } else if failed {
                "failed"
            } else if enabled {
                "connecting"
            } else {
                "disabled"
            };
            let transport = vstr(sv, "transport");
            json!({
                "id": vstr(sv, "id"),
                "name": vstr(sv, "name"),
                "transport": if transport.is_empty() { "stdio" } else { &transport },
                "status": status,
                "error": if error.is_empty() { Value::Null } else { Value::from(error) }
            })
        })
        .collect();
    let connected = built.iter().filter(|x| vstr(x, "status") == "connected").count();
    let failed = built.iter().filter(|x| vstr(x, "status") == "failed").count();
    let mcp = json!({
        "connected": connected,
        "failed": failed,
        "total": servers.len(),
        "servers": built
    });
    r2_paint_mcp(&mcp);
}

fn r2_paint_mcp(mcp: &Value) {
    let Some(list) = dom::by_id("r2-mcp-list") else { return };
    let sum = dom::by_id("r2-mcp-sum");
    let servers = varr(mcp, "servers");
    let total = vnum(mcp, "total", 0.0) as usize;
    if let Some(s) = &sum {
        let text = if total > 0 {
            format!("{}/{}", vnum(mcp, "connected", 0.0) as usize, total)
        } else {
            i18n::t("r2_mcp0")
        };
        dom::text(s, &text);
    }
    dom::set_hidden(&list, !servers.is_empty());
    if servers.is_empty() {
        dom::html(&list, "");
        return;
    }
    let html = servers
        .iter()
        .map(|sv| {
            let st = vstr(sv, "status");
            let st = if st.is_empty() { "disabled" } else { st.as_str() };
            let dot_color = match st {
                "connected" => "var(--diff-add)",
                "failed" => "var(--danger-text)",
                _ => "var(--fg2)",
            };
            let can_re = st == "failed" || st == "connected";
            let reconnect = if can_re {
                format!("<button class=\"spbtn\" data-mcp-r>{}</button>", esc(&i18n::t("mcp_reconnect")))
            } else {
                String::new()
            };
            let nm = vstr(sv, "name");
            let nm = if nm.is_empty() { vstr(sv, "id") } else { nm };
            format!(
                "<div class=\"r2-mcp-row\" data-id=\"{}\"><span class=\"mcpdot\" style=\"background:{}\"></span><span class=\"nm\">{}</span><span class=\"st\">{}</span>{reconnect}</div>",
                esc(&vstr(sv, "id")),
                dot_color,
                esc(&nm),
                esc(st)
            )
        })
        .collect::<Vec<_>>()
        .join("");
    dom::html(&list, &html);
    for b in dom::qsa_in(&list, "[data-mcp-r]") {
        let el = b.clone();
        dom::on_click(&b, move |_| {
            let id = dom::closest(&el, ".r2-mcp-row")
                .map(|r| dom::data(&r, "id"))
                .unwrap_or_default();
            api::spawn(async move {
                match api::post("/mcp/connect", json!({ "id": id })).await {
                    Ok(_) => r2_load_env().await,
                    Err(e) => ui_kit::toast(&e),
                }
            });
        });
    }
}

// =====================================================================
// Telemetry backfill for the status bar (25452–25508)
// =====================================================================

/// legacy `r2SyncStatusBar(sid)`.
pub async fn r2_sync_status_bar(sid: &str) {
    if sid.is_empty() {
        return;
    }
    let d = match api::get(&format!("/telemetry?session={}", js_sys::encode_uri_component(sid))).await {
        Ok(d) => d,
        Err(_) => return,
    };
    if d.is_object() && d.get("raw").is_some() {
        return;
    }
    if state::conv_id() != sid {
        return;
    }
    let tn = d.get("turn").cloned().unwrap_or(Value::Null);
    let tp = d.get("tps").cloned().unwrap_or(Value::Null);
    let tk = d.get("tokens").cloned().unwrap_or(Value::Null);
    let ca = d.get("cache").cloned().unwrap_or(Value::Null);
    let cx = d.get("context").cloned().unwrap_or(Value::Null);

    let set = |id: &str, v: &str| {
        if let Some(el) = dom::by_id(id) {
            dom::text(&el, v);
        }
    };
    let rounds = vnum(&tn, "rounds", 0.0);
    let steps = vnum(&tn, "steps", 0.0);
    let tps_tx = match tp.get("value").and_then(|v| v.as_f64()) {
        Some(v) => format!("{:.1} tok/s", v),
        None => "—".to_string(),
    };
    set(
        "sb-stats-tx",
        &format!("{} {} {} {} · {tps_tx}", rounds as i64, i18n::t("u_turns"), steps as i64, i18n::t("u_steps")),
    );
    set(
        "p-stats-top",
        &format!("{} {} {} {}", rounds as i64, i18n::t("u_turns"), steps as i64, i18n::t("u_steps")),
    );
    set("p-tps", &tps_tx);
    set("p-model-ms", &crate::events::fmt_ms(vnum(&tn, "modelMs", 0.0)));
    set("p-tool-ms", &crate::events::fmt_ms(vnum(&tn, "toolMs", 0.0)));
    set("p-ttft", &crate::events::fmt_ms(vnum(&tn, "ttftMs", 0.0)));

    let total = vnum(&tk, "total", 0.0);
    let c_read = vnum(&ca, "read", 0.0);
    let c_write = vnum(&ca, "write", 0.0);
    let c_unc = vnum(&tk, "prompt", 0.0);
    let hit = match crate::events::fmt_cache_hit_pct(c_read, c_unc + c_read + c_write, 0) {
        Some(h) => format!("{h}%"),
        None => "—".to_string(),
    };
    set("sb-token-tx", &format!("{} tok · {} {hit}", kfmt(total), i18n::t("cache_hit")));
    set("p-token-top", &format!("{} tok", fmt_int(total)));
    set("p-cache-hit", &hit);
    set("p-cache-read", &format!("{} tok", fmt_int(c_read)));
    if let Some(pcw2) = dom::by_id("p-cache-write") {
        dom::text(&pcw2, &format!("{} tok", fmt_int(c_write)));
    }
    set("p-uncached", &format!("{} tok", fmt_int(c_unc)));
    set("p-output", &format!("{} tok", fmt_int(vnum(&tk, "completion", 0.0))));

    let used = vnum(&cx, "used", 0.0);
    let limit = vnum(&cx, "limit", 0.0);
    if limit > 0.0 {
        let pct = (used / limit * 100.0).round() as i64;
        set("sb-ctx-tx", &format!("{pct}%"));
        set("p-ctx-pct", &format!("{pct}%"));
        set("p-ctx-val", &format!("~{} / {}", kfmt(used), kfmt(limit)));
        if let Some(el) = dom::by_id("sb-ctx-tx") {
            let warn = settings::s().ctx_warn_pct;
            let color = if pct as f64 >= warn + 10.0 {
                "var(--danger-text)"
            } else if pct as f64 >= warn {
                "#e0a03c"
            } else {
                ""
            };
            dom::style(&el, "color", color);
        }
    }
    let denom = used.max(1.0);
    let bar = |id: &str, v: f64| {
        if let Some(el) = dom::by_id(id) {
            dom::style(&el, "width", &format!("{}%", v / denom * 100.0));
        }
    };
    bar("p-bar-sys", vnum(&cx, "system", 0.0));
    bar("p-bar-tools", vnum(&cx, "tools", 0.0));
    bar("p-bar-msgs", vnum(&cx, "messages", 0.0));
    set("p-sys", &format!("~{}", kfmt(vnum(&cx, "system", 0.0))));
    set("p-tools", &format!("~{}", kfmt(vnum(&cx, "tools", 0.0))));
    set("p-msgs", &format!("~{}", kfmt(vnum(&cx, "messages", 0.0))));
}

// =====================================================================
// Init / drag (25511–25542)
// =====================================================================

/// legacy `r2Init()`.
pub fn r2_init() {
    r2_apply_body();
    r2_apply_ws_w();
    api::spawn(async { r2_status_root().await });
    api::spawn(async { r2_ws_load("").await });
    api::spawn(async { r2_git_load().await });
    if r2_env_open() {
        api::spawn(async { r2_load_env().await });
    }
}

/// legacy `r2SetWsW(w)`.
pub fn r2_set_ws_w(w: f64) {
    let v = w.round().clamp(280.0, 380.0);
    set_r2_ws_w(v);
    r2_apply_ws_w();
    dom::ls_set("parable.panel.ws.w", &format!("{v}"));
}

/// legacy `r2WsDragStart(e)`.
pub fn r2_ws_drag_start(e: Event) {
    dom::prevent(&e);
    dom::body_cls("r2-ws-drag", true);
    let side_w = dom::by_id("side").map(|s| offset_width(&s)).unwrap_or(0.0);
    let move_h: Rc<RefCell<Option<Closure<dyn Fn(Event)>>>> = Rc::new(RefCell::new(None));
    let up_h: Rc<RefCell<Option<Closure<dyn Fn(Event)>>>> = Rc::new(RefCell::new(None));

    let up_h2 = up_h.clone();
    let move_h2 = move_h.clone();
    let up = Closure::wrap(Box::new(move |_ev: Event| {
        dom::body_cls("r2-ws-drag", false);
        if let Some(m) = move_h2.borrow().as_ref() {
            let _ = dom::win().remove_event_listener_with_callback("mousemove", m.as_ref().unchecked_ref());
        }
        if let Some(u) = up_h2.borrow().as_ref() {
            let _ = dom::win().remove_event_listener_with_callback("mouseup", u.as_ref().unchecked_ref());
        }
    }) as Box<dyn Fn(Event)>);
    let up_c = up;
    let move_c = Closure::wrap(Box::new(move |ev: Event| {
        if let Some(me) = ev.dyn_ref::<MouseEvent>() {
            r2_set_ws_w(me.client_x() as f64 - side_w);
        }
    }) as Box<dyn Fn(Event)>);
    let _ = dom::win().add_event_listener_with_callback("mousemove", move_c.as_ref().unchecked_ref());
    let _ = dom::win().add_event_listener_with_callback("mouseup", up_c.as_ref().unchecked_ref());
    *move_h.borrow_mut() = Some(move_c);
    *up_h.borrow_mut() = Some(up_c);
}

// =====================================================================
// Module bootstrap (legacy pbBind IIFE, 24542–24566)
// =====================================================================

pub fn init() {
    let Some(chip) = dom::by_id("pb-chip") else { return };
    let Some(git) = dom::by_id("pb-git") else { return };
    let Some(pop) = dom::by_id("pb-pop") else { return };

    let chip2 = chip.clone();
    dom::on_click(&chip, move |ev| {
        dom::stop(&ev);
        if pb_is_open() {
            pb_close();
        } else {
            pb_open(Some(chip2.clone()));
        }
    });
    dom::on_click(&git, move |ev| {
        dom::stop(&ev);
        pb_open_git();
    });
    dom::on_click(&pop, move |ev| {
        dom::stop(&ev);
    });

    if let Some(q) = dom::by_id("pb-q") {
        dom::on_input(&q, |_| pb_list_render());
    }
    if let Some(nw) = dom::by_id("pb-new") {
        dom::on_click(&nw, move |_| {
            api::spawn(async move {
                if let Some(p) = ws_pick_system().await {
                    let _ = ws_add(&p).await;
                }
                pb_close();
            });
        });
    }
    if let Some(mg) = dom::by_id("pb-manage") {
        dom::on_click(&mg, move |_| {
            pb_close();
            crate::models_page::open_set("ws");
        });
    }

    let doc_cb = Closure::wrap(Box::new(|ev: KeyboardEvent| {
        if ev.key() == "Escape" && pb_is_open() {
            pb_close();
        }
    }) as Box<dyn Fn(KeyboardEvent)>);
    let _ = dom::doc().add_event_listener_with_callback("keydown", doc_cb.as_ref().unchecked_ref());
    doc_cb.forget();

    let win_cb = Closure::wrap(Box::new(|| {
        if pb_is_open() {
            pb_place();
        }
    }) as Box<dyn Fn()>);
    let _ = dom::win().add_event_listener_with_callback("resize", win_cb.as_ref().unchecked_ref());
    win_cb.forget();
}

// ---- re-exported wrappers used by events.rs / tools_ui.rs / md.rs ----

pub fn pf_can_preview(name: &str) -> bool { crate::tools_ui::pf_can_preview(name) }
pub fn pf_root() -> String { crate::tools_ui::pf_root() }
pub fn pf_open_native(abs: &str) { crate::tools_ui::pf_open_native(abs) }
pub fn open_in_files_pane(rel: &str, root: &str) {
    crate::chat_msg::open_in_files_pane(rel, Some(root));
}
