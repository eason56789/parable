//! Port of legacy-js.txt lines 10538–11055.
//!
//! Message delete / user edit / user regen / resend / agent edit /
//! regen-from-truncation / the agent message editor modal (`openAgentEditor`).

use crate::api;
use crate::dom::{self, El};
use crate::icons;
use crate::i18n;
use crate::settings;
use crate::state;
use crate::ui_kit;
use crate::util;
use serde_json::Value;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::*;

// ------------------------------------------------------------------ helpers

fn zh() -> bool {
    settings::s().lang == "zh"
}

fn mi_absent(v: &str) -> bool {
    v.is_empty() || v == "null"
}

fn parse_f64(s: &str) -> f64 {
    s.parse().unwrap_or(0.0)
}

/// 旧 JS `Date.now().toString(36)`：epoch 毫秒转 base36 字符串。
fn base36_ms() -> String {
    let mut n = dom::now_ms() as i64;
    if n <= 0 {
        return "0".into();
    }
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = String::new();
    while n > 0 {
        out.insert(0, DIGITS[(n % 36) as usize] as char);
        n /= 36;
    }
    out
}

fn feed() -> Option<El> {
    dom::by_id("feed")
}

/// Legacy `fit()`: composer textarea autosize (capped at 200px).
fn fit_composer() {
    if let Some(ta) = dom::by_id("ta") {
        dom::style(&ta, "height", "24px");
        let h = dom::scroll_height(&ta).min(200.0);
        dom::style(&ta, "height", &format!("{}px", h));
    }
}

/// Legacy `ta.value = ''; fit()`.
fn clear_composer() {
    if let Some(ta) = dom::by_id("ta") {
        dom::set_val(&ta, "");
    }
    fit_composer();
}

/// Legacy `collapseGone(el, restamp)`: animated height/opacity collapse, then
/// detach and restamp the feed.
fn collapse_gone(el: &El) {
    dom::style(el, "overflow", "hidden");
    let h = dom::client_height(el);
    dom::style(el, "height", &format!("{}px", h));
    let _ = dom::client_height(el); // force reflow (legacy `void el.offsetHeight`)
    dom::style(
        el,
        "transition",
        "height .32s cubic-bezier(.4,0,.2,1),opacity .26s,margin .32s,padding .32s",
    );
    dom::style(el, "height", "0px");
    dom::style(el, "opacity", "0");
    dom::style(el, "margin", "0");
    dom::style(el, "padding", "0");
    let el = el.clone();
    dom::set_timeout(330, move || {
        dom::remove(&el);
        crate::session::restamp();
    });
}

fn fresh_text(v: &str) -> El {
    let d = dom::create("div");
    dom::text(&d, &util::no_emoji(v));
    d
}

fn finish_edit(box_el: &El, bar: &El, el: &El, text_div: &El) {
    let _ = box_el.replace_with_with_node_1(text_div);
    dom::remove(bar);
    dom::rm_attr(el, "data-editing");
}

fn insert_before_feed(child: &El, anchor: Option<&El>, ref_node: Option<&El>) {
    let Some(f) = feed() else { return };
    let cf: &web_sys::Node = child.unchecked_ref();
    let ff: &web_sys::Node = f.unchecked_ref();
    let a = anchor.filter(|a| a.parent_element() == feed()).and_then(|_| ref_node);
    let a_node = a.map(|r| r.unchecked_ref::<web_sys::Node>());
    let _ = ff.insert_before(cf, a_node);
}

// ------------------------------------------------------------ deleteMsg

/// `async function deleteMsg(el)` — 10538–10585.
pub async fn delete_msg(el: &El) {
    if state::busy() {
        return;
    }
    let msg = if zh() {
        "确定删除这条消息？"
    } else {
        "Delete this message?"
    };
    let el = el.clone();
    ui_kit::confirm_box(msg, move |ok: bool| {
        if !ok {
            return;
        }
        let el = el.clone();
        api::spawn(async move {
            let sid = state::conv_id();
            let gen = state::gen_now();
            if state::busy() || gen != state::gen_now() {
                return;
            }
            // 有待发送的编辑时先撤回，否则删除会落在真实下标上。
            crate::chat_run::restore_pending_edit();
            clear_composer();
            crate::chat_run::sync();

            let idx = dom::data(&el, "mi");
            let (from, to): (f64, Option<f64>);
            if !sid.is_empty() && !mi_absent(&idx) {
                from = parse_f64(&idx);
                let mi_end = dom::data(&el, "miEnd");
                to = if mi_absent(&mi_end) {
                    Some(from + 1.0)
                } else {
                    Some(parse_f64(&mi_end))
                };
            } else {
                let v = crate::chat_msg::tail_virtual_from(&el);
                if sid.is_empty() || v.is_none() {
                    collapse_gone(&el);
                    return;
                }
                from = v.unwrap();
                to = None;
            }

            let path = format!("/sessions/{}/messages", sid);
            let body = match to {
                Some(t) => serde_json::json!({ "from": from, "to": t }),
                None => serde_json::json!({ "from": from }),
            };
            if let Err(e) = api::delete_body(&path, body).await {
                // 服务端没删成就别动 DOM：界面少一条、库里还在，下标会全错。
                ui_kit::toast(&e);
                crate::session::restamp();
                return;
            }
            if gen != state::gen_now() || state::conv().is_none() || state::conv_id() != sid {
                return;
            }
            match to {
                None => {
                    let mut doomed: Vec<El> = Vec::new();
                    let mut n = Some(el.clone());
                    while let Some(x) = n {
                        let nx = dom::next_sibling(&x);
                        doomed.push(x);
                        n = nx;
                    }
                    for (i, x) in doomed.iter().enumerate() {
                        if i == 0 {
                            collapse_gone(x);
                        } else {
                            dom::remove(x);
                        }
                    }
                }
                Some(_) => collapse_gone(&el),
            }
        });
    });
}

// ------------------------------------------------------------ editUser

fn commit_edit_user(box_el: El, bar: El, el: El, orig: String, idx: String) {
    let v = dom::val(&box_el).trim().to_string();
    if v.is_empty() {
        ui_kit::toast(&i18n::t("toast"));
        return;
    }
    if v == orig {
        finish_edit(&box_el, &bar, &el, &fresh_text(&orig));
        return;
    }
    api::spawn(async move {
        let sid = state::conv_id();
        let path = format!("/sessions/{}/messages/{}", sid, idx);
        match api::patch(&path, serde_json::json!({ "text": v })).await {
            Ok(_) => {
                dom::set_data(&el, "raw", &v);
                finish_edit(&box_el, &bar, &el, &fresh_text(&v));
            }
            Err(e) => ui_kit::toast(&e),
        }
    });
}

/// `function editUser(el)` — 10596–10659.
pub fn edit_user(el: &El) {
    if state::busy() {
        return;
    }
    let idx = dom::data(el, "mi");
    if state::conv_id().is_empty() || mi_absent(&idx) {
        ui_kit::toast(&i18n::t("toast"));
        return;
    }
    if dom::data(el, "editing") == "1" {
        return;
    }
    let Some(b) = dom::qs_in(el, ".ub") else {
        return;
    };
    let orig_raw = dom::data(el, "raw");
    let orig = if mi_absent(&orig_raw) {
        dom::get_text(&b).trim().to_string()
    } else {
        orig_raw
    };
    let kids = dom::children(&b);
    let tx_div = kids
        .iter()
        .find(|k| !dom::has_cls(k, "uatt"))
        .cloned()
        .or_else(|| b.last_element_child().map(|e| e.clone()));
    let Some(tx_div) = tx_div else { return };

    dom::set_data(el, "editing", "1");

    let box_el = dom::create("textarea");
    dom::add_cls(&box_el, "tx");
    dom::set_val(&box_el, &orig);
    dom::style(&box_el, "width", "100%");
    dom::style(&box_el, "font", "14px/1.6 var(--sans)");
    dom::style(&box_el, "resize", "vertical");
    dom::style(&box_el, "background", "var(--input)");
    dom::style(&box_el, "color", "var(--fg)");
    dom::style(&box_el, "border", "1px solid var(--line)");
    dom::style(&box_el, "border-radius", "10px");
    dom::style(&box_el, "padding", "8px 10px");
    dom::style(&box_el, "outline", "none");

    let bar = dom::create("div");
    dom::add_cls(&bar, "macts");
    dom::style(&bar, "opacity", "1");
    dom::style(&bar, "transform", "none");
    dom::style(&bar, "justify-content", "flex-start");
    dom::style(&bar, "margin-top", "4px");
    let save_t = i18n::t("save");
    let close_t = i18n::t("close");
    dom::html(
        &bar,
        &format!(
            "<button class=\"btn\" data-save>{}</button><button class=\"btn ghost\" data-cancel>{}</button>",
            save_t, close_t
        ),
    );

    let box_as = box_el.clone();
    let autosize = move || {
        dom::style(&box_as, "height", "auto");
        let ih = dom::win().inner_height().ok().and_then(|v| v.as_f64()).unwrap_or(800.0);
        let h = 44.0_f64
            .max(dom::scroll_height(&box_as) + 2.0)
            .min((ih * 0.5).round());
        dom::style(&box_as, "height", &format!("{}px", h));
    };

    let _ = tx_div.replace_with_with_node_1(&box_el);
    dom::style(&bar, "width", "100%");
    dom::append(&b, &bar);
    autosize();
    dom::focus(&box_el);
    let box_as2 = box_el.clone();
    dom::on_input(&box_el, move |_| autosize());

    // save 按钮
    let box_s = box_el.clone();
    let bar_s = bar.clone();
    let el_s = el.clone();
    let orig_s = orig.clone();
    let idx_save = idx.clone();
    if let Some(btn) = dom::qs_in(&bar, "[data-save]") {
        dom::on_click(&btn, move |_| {
            commit_edit_user(box_s.clone(), bar_s.clone(), el_s.clone(), orig_s.clone(), idx_save.clone());
        });
    }
    // cancel 按钮
    let box_c = box_el.clone();
    let bar_c = bar.clone();
    let el_c = el.clone();
    let orig_c = orig.clone();
    if let Some(btn) = dom::qs_in(&bar, "[data-cancel]") {
        dom::on_click(&btn, move |_| {
            finish_edit(&box_c, &bar_c, &el_c, &fresh_text(&orig_c));
        });
    }

    // keydown: Ctrl/Cmd+Enter 保存，Escape 取消
    let box_k = box_el.clone();
    let bar_k = bar.clone();
    let el_k = el.clone();
    let orig_k = orig.clone();
    let idx_k = idx.clone();
    dom::on_keydown(&box_el, move |ev: web_sys::KeyboardEvent| {
        let key = ev.key();
        if key == "Enter" && (ev.ctrl_key() || ev.meta_key()) {
            dom::prevent(&ev);
            commit_edit_user(box_k.clone(), bar_k.clone(), el_k.clone(), orig_k.clone(), idx_k.clone());
        }
        if key == "Escape" {
            dom::prevent(&ev);
            finish_edit(&box_k, &bar_k, &el_k, &fresh_text(&orig_k));
        }
    });
}

// ------------------------------------------------------------ regenUser

/// `async function regenUser(el)` — 10667–10679.
pub async fn regen_user(el: &El) {
    if state::busy() {
        return;
    }
    if state::conv_id().is_empty() {
        ui_kit::toast(&i18n::t("toast"));
        return;
    }
    let idx = dom::data(el, "mi");
    if !mi_absent(&idx) {
        regen_from(el, Some(parse_f64(&idx) + 1.0), true).await;
        return;
    }
    if let Some(v) = crate::chat_msg::tail_virtual_from(el) {
        regen_from(el, Some(v), true).await;
        return;
    }
    let raw = dom::data(el, "raw");
    let text = if mi_absent(&raw) {
        dom::qs_in(el, ".ub")
            .map(|b| dom::get_text(&b))
            .unwrap_or_default()
    } else {
        raw
    };
    let text = text.trim().to_string();
    if text.is_empty() {
        ui_kit::toast(&i18n::t("toast"));
        return;
    }
    resend_user(el, text).await;
}

// ------------------------------------------------------------ resendUser

/// `async function resendUser(el, text)` — 10682–10718.
pub async fn resend_user(el: &El, text: String) {
    let sid = state::conv_id();
    let gen = state::gen_now();
    let anchor = dom::prev_sibling(el);
    let mut nodes: Vec<El> = Vec::new();
    let mut n = Some(el.clone());
    while let Some(x) = n {
        let nx = dom::next_sibling(&x);
        nodes.push(x);
        n = nx;
    }
    for x in &nodes {
        dom::remove(x);
    }

    crate::chat_queue::reset_turn();
    state::set_busy(true);
    crate::chat_run::set_expect_bubble(false);
    crate::chat_run::sig_arm();
    crate::chat_run::sig_disarm_stop();
    crate::chat_run::sync();

    let s = settings::s();
    let body = serde_json::json!({
        "session_id": sid,
        "text": text,
        "model": s.model,
        "permission_mode": s.perm,
        "thinking_level": settings_core_clamp(),
        "minimal_mode": s.minimal,
    });
    match api::post("/chat", body).await {
        Ok(_) => {
            if gen != state::gen_now() || state::conv().is_none() || state::conv_id() != sid {
                return;
            }
            crate::events::start_turn_probe();
            crate::session::restamp();
        }
        Err(err) => {
            if gen != state::gen_now() || state::conv().is_none() || state::conv_id() != sid {
                return;
            }
            state::set_busy(false);
            crate::events::stop_turn_probe();
            crate::chat_run::sync();
            let ref_node = anchor.as_ref().and_then(|a| {
                if a.parent_element() == feed() {
                    dom::next_sibling(a)
                } else {
                    None
                }
            });
            for x in &nodes {
                insert_before_feed(x, anchor.as_ref(), ref_node.as_ref());
            }
            ui_kit::toast(&err);
        }
    }
}

fn settings_core_clamp() -> i32 {
    crate::settings_core::clamp_lvl()
}

// ------------------------------------------------------------ editAgent

/// `function editAgent(el)` — 10726–10808.
pub fn edit_agent(el: &El) {
    if state::busy() {
        return;
    }
    let Some(body) = dom::qs_in(el, ".ab") else { return };
    let idx = dom::data(el, "mi");
    let mi_end = dom::data(el, "miEnd");

    let fallback = dom::children(&body)
        .iter()
        .filter(|k| {
            !dom::has_cls(k, "ec") && !dom::has_cls(k, "th") && !dom::has_cls(k, "tgrp")
        })
        .map(|k| dom::get_text(k))
        .collect::<Vec<_>>()
        .join("\n\n")
        .trim()
        .to_string();
    let raw = dom::data(el, "raw");
    let current = if mi_absent(&raw) { fallback } else { raw }
        .trim()
        .to_string();

    let keep: Vec<El> = dom::children(&body)
        .iter()
        .filter(|k| {
            dom::has_cls(k, "ec") || dom::has_cls(k, "th") || dom::has_cls(k, "tgrp")
        })
        .cloned()
        .collect();

    let box_el = dom::create("textarea");
    dom::add_cls(&box_el, "tx");
    dom::set_val(&box_el, &current);
    dom::style(&box_el, "width", "100%");
    dom::style(&box_el, "font", "14px/1.6 var(--sans)");
    dom::style(&box_el, "margin", "6px 0");
    dom::style(&box_el, "resize", "vertical");

    let box_as = box_el.clone();
    let autosize = move || {
        dom::style(&box_as, "height", "auto");
        let min: f64 = 44.0;
        let max = (dom::win().inner_height().ok().and_then(|v| v.as_f64()).unwrap_or(800.0) * 0.6).round();
        let h = min.max(dom::scroll_height(&box_as) + 2.0).min(max);
        dom::style(&box_as, "height", &format!("{}px", h));
        let overflow = if dom::scroll_height(&box_as) + 2.0 > max {
            "auto"
        } else {
            "hidden"
        };
        dom::style(&box_as, "overflow-y", overflow);
    };

    dom::html(&body, "");
    dom::append(&body, &box_el);
    autosize();
    dom::on_input(&box_el, move |_| autosize());

    let bar = dom::create("div");
    dom::add_cls(&bar, "macts");
    dom::style(&bar, "opacity", "1");
    dom::style(&bar, "transform", "none");
    dom::style(&bar, "justify-content", "flex-start");
    let save_t = i18n::t("save");
    let close_t = i18n::t("close");
    dom::html(
        &bar,
        &format!(
            "<button class=\"btn\" data-save>{}</button><button class=\"btn ghost\" data-cancel>{}</button>",
            save_t, close_t
        ),
    );
    dom::append(&body, &bar);
    dom::focus(&box_el);

    let keep_c = keep.clone();
    let body_r = body.clone();
    let rebuild: Rc<dyn Fn(&str)> = Rc::new(move |text: &str| {
        dom::html(&body_r, "");
        for k in &keep_c {
            dom::append(&body_r, k);
        }
        crate::md::render_blocks(&body_r, text);
    });

    let saving: Rc<RefCell<bool>> = Rc::new(RefCell::new(false));
    let bar_s = bar.clone();
    let box_s = box_el.clone();
    let el_s = el.clone();
    let rebuild_s = rebuild.clone();
    let idx_save = idx.clone();
    let mi_end_save = mi_end.clone();
    let save: Rc<dyn Fn()> = Rc::new(move || {
        if *saving.borrow() {
            return;
        }
        let v = dom::val(&box_s);
        let sid = state::conv_id();
        let Some(btn) = dom::qs_in(&bar_s, "[data-save]") else { return };
        if !sid.is_empty() && !mi_absent(&idx_save) {
            *saving.borrow_mut() = true;
            dom::set_disabled(&btn, true);
            let btn2 = btn.clone();
            let idx_s = idx_save.clone();
            let mi_end_s = mi_end_save.clone();
            let saving2 = saving.clone();
            let el_s2 = el_s.clone();
            let rebuild_s2 = rebuild_s.clone();
            api::spawn(async move {
                let mut body = serde_json::json!({ "text": v });
                if !mi_absent(&mi_end_s) {
                    body["to"] = serde_json::json!(parse_f64(&mi_end_s));
                }
                let path = format!("/sessions/{}/messages/{}", sid, idx_s);
                let r = api::patch(&path, body).await;
                *saving2.borrow_mut() = false;
                dom::set_disabled(&btn2, false);
                match r {
                    Ok(_) => {
                        if state::conv_id() != sid {
                            return; // 已切走，别再改旧 DOM
                        }
                        dom::set_data(&el_s2, "raw", &v);
                        rebuild_s2(&v);
                        ui_kit::toast(&i18n::t("saved"));
                    }
                    Err(e) => ui_kit::toast(&e),
                }
            });
        } else {
            dom::set_data(&el_s, "raw", &v);
            rebuild_s(&v);
            ui_kit::toast(&i18n::t("saved"));
        }
    });

    if let Some(btn) = dom::qs_in(&bar, "[data-save]") {
        let save_c = save.clone();
        dom::on_click(&btn, move |_| save_c());
    }
    let rebuild_c = rebuild.clone();
    let current_c = current.clone();
    if let Some(btn) = dom::qs_in(&bar, "[data-cancel]") {
        dom::on_click(&btn, move |_| rebuild_c(&current_c));
    }

    let save_k = save.clone();
    let rebuild_k = rebuild.clone();
    let current_k = current.clone();
    dom::on_keydown(&box_el, move |ev: web_sys::KeyboardEvent| {
        dom::stop(&ev);
        let key = ev.key();
        if key == "Enter" && (ev.ctrl_key() || ev.meta_key()) {
            dom::prevent(&ev);
            save_k();
        }
        if key == "Escape" {
            dom::prevent(&ev);
            rebuild_k(&current_k);
        }
    });
}

// ------------------------------------------------------------ regenFrom

/// `async function regenFrom(el, fromArg, keepEl)` — 10819–10891.
pub async fn regen_from(el: &El, from_arg: Option<f64>, keep_el: bool) {
    if state::busy() || state::conv_id().is_empty() {
        return;
    }
    // 有待发送的编辑时先撤回，否则重跑的 DELETE 与编辑的 DELETE 各截各的。
    crate::chat_run::restore_pending_edit();
    clear_composer();
    crate::chat_run::sync();

    let idx = dom::data(el, "mi");
    let from: f64;
    if let Some(a) = from_arg {
        from = a;
    } else if mi_absent(&idx) {
        let Some(v) = crate::chat_msg::tail_virtual_from(el) else {
            ui_kit::toast(&i18n::t("toast"));
            return;
        };
        from = v;
    } else {
        from = parse_f64(&idx);
    }

    let sid = state::conv_id();
    let gen = state::gen_now();
    let anchor = if keep_el { None } else { dom::prev_sibling(el) };
    let mut nodes: Vec<El> = Vec::new();
    let mut n = if keep_el {
        dom::next_sibling(el)
    } else {
        Some(el.clone())
    };
    while let Some(x) = n {
        let nx = dom::next_sibling(&x);
        nodes.push(x);
        n = nx;
    }
    for x in &nodes {
        dom::remove(x);
    }

    crate::chat_queue::reset_turn();
    state::set_busy(true);
    crate::chat_run::sig_arm();
    crate::chat_run::sig_disarm_stop();
    crate::chat_run::sync();

    let mut deleted = false;
    let s = settings::s();
    let res: Result<(), String> = async {
        api::delete_body(
            &format!("/sessions/{}/messages", sid),
            serde_json::json!({ "from": from }),
        )
        .await?;
        deleted = true;
        if gen != state::gen_now() || state::conv_id() != sid {
            return Ok(());
        }
        let chat_body = serde_json::json!({
            "session_id": sid,
            "text": "",
            "retry": true,
            "model": s.model,
            "permission_mode": s.perm,
            "thinking_level": settings_core_clamp(),
            "minimal_mode": s.minimal,
        });
        api::post("/chat", chat_body).await?;
        if gen != state::gen_now() || state::conv_id() != sid {
            return Ok(());
        }
        crate::events::start_turn_probe();
        crate::session::restamp();
        Ok(())
    }
    .await;

    match res {
        Ok(_) => {}
        Err(err) => {
            if gen != state::gen_now() || state::conv().is_none() || state::conv_id() != sid {
                return;
            }
            state::set_busy(false);
            crate::events::stop_turn_probe();
            crate::chat_run::sync();
            if deleted {
                // 截断成功、只是重跑失败：按服务端状态重放，不能把旧气泡塞回来。
                ui_kit::toast(&err);
                let _ = crate::session::open_session(&sid, None).await;
            } else {
                let ref_node = anchor.as_ref().and_then(|a| {
                    if a.parent_element() == feed() {
                        dom::next_sibling(a)
                    } else {
                        None
                    }
                });
                for x in &nodes {
                    insert_before_feed(x, anchor.as_ref(), ref_node.as_ref());
                }
                ui_kit::toast(&err);
            }
        }
    }
}

// ------------------------------------------------------------ openAgentEditor

thread_local! {
    static ESC_HANDLER: RefCell<Option<Closure<dyn Fn(web_sys::KeyboardEvent)>>> =
        RefCell::new(None);
}

fn close_editor(box_el: &El) {
    dom::rm_cls(box_el, "open");
    ESC_HANDLER.with(|h| {
        if let Some(cb) = h.borrow_mut().take() {
            let _ = dom::doc_off("keydown", cb.as_ref());
        }
    });
}

/// 挂载一张工具调用卡片到工具列表。
fn mount_tool_card(
    t_list: &El,
    sync_head: Rc<dyn Fn()>,
    it: &Value,
    last_step: f64,
) {
    let card = dom::create("div");
    dom::add_cls(&card, "mtool");
    dom::set_data(&card, "tid", &util::vstr(it, "id"));
    let step = util::vnum(it, "step", last_step);
    dom::set_data(&card, "step", &format!("{}", step));
    let name = util::vstr(it, "name");
    let error = util::vbool(it, "error", false);
    let err_chk = if error { " checked" } else { "" };
    let err_label = if zh() { "标记为错误" } else { "Error" };
    let del_title = if zh() { "删除这条工具调用" } else { "Remove this tool call" };
    let args_label = if zh() { "参数（JSON）" } else { "Arguments (JSON)" };
    let res_label = if zh() { "工具返回（模型看到的内容）" } else { "Tool result (what the model saw)" };
    let trash = icons::ic("trash");
    dom::html(
        &card,
        &format!(
            "<div class=\"mrow\"><input class=\"mname\" value=\"{}\" spellcheck=\"false\">\
             <label><input type=\"checkbox\" class=\"merr\"{}>{}</label>\
             <button class=\"ib danger\" data-deltool title=\"{}\">{}</button></div>\
             <div class=\"mlab\">{}</div><textarea class=\"margs\" spellcheck=\"false\"></textarea>\
             <div class=\"mlab\">{}</div><textarea class=\"mres\"></textarea>",
            util::esc(&name), err_chk, err_label, del_title, trash, args_label, res_label
        ),
    );
    let args = it.get("args").cloned().unwrap_or(serde_json::json!({}));
    let args_txt = serde_json::to_string_pretty(&args).unwrap_or_default();
    if let Some(ta) = dom::qs_in(&card, ".margs") {
        dom::set_val(&ta, &args_txt);
    }
    let res = it.get("result").cloned().unwrap_or(Value::Null);
    let res_txt = match res {
        Value::String(s) => s,
        _ => String::new(),
    };
    if let Some(ta) = dom::qs_in(&card, ".mres") {
        dom::set_val(&ta, &res_txt);
    }
    let card_c = card.clone();
    let sync = sync_head.clone();
    if let Some(btn) = dom::qs_in(&card, "[data-deltool]") {
        dom::on_click(&btn, move |_| {
            dom::remove(&card_c);
            sync();
        });
    }
    dom::append(t_list, &card);
    sync_head();
}

/// `async function openAgentEditor(el)` — 10895–11048.
pub async fn open_agent_editor(el: &El) {
    if state::busy() || state::conv_id().is_empty() {
        return;
    }
    let idx = dom::data(el, "mi");
    if mi_absent(&idx) {
        ui_kit::toast(&i18n::t("toast"));
        return;
    }
    let from = parse_f64(&idx);
    let mi_end = dom::data(el, "miEnd");
    let to = if mi_absent(&mi_end) {
        from + 1.0
    } else {
        parse_f64(&mi_end)
    };
    let sid = state::conv_id();
    let gen = state::gen_now();

    let stored: Vec<Value>;
    match api::get(&format!("/sessions/{}/messages", sid)).await {
        Ok(res) => stored = util::varr(&res, "messages"),
        Err(e) => {
            ui_kit::toast(&e);
            return;
        }
    }
    if gen != state::gen_now() || state::conv().is_none() || state::conv_id() != sid {
        return;
    }

    let mut tools: Vec<Value> = Vec::new();
    let mut by_id: HashMap<String, Value> = HashMap::new();
    let mut texts: Vec<String> = Vec::new();
    let mut last_step = from;
    for (mi, m) in stored.iter().enumerate() {
        let role = util::vstr(m, "role");
        if role == "assistant" {
            last_step = from + mi as f64;
        }
        let parts = crate::session::norm_parts(m);
        for p in parts {
            match p.k.as_str() {
                "tool" => {
                    let it = serde_json::json!({
                        "id": p.id,
                        "step": from + mi as f64,
                        "name": p.name,
                        "args": p.args,
                        "result": Value::Null,
                        "error": false,
                    });
                    by_id.insert(p.id, it.clone());
                    tools.push(it);
                }
                "result" => {
                    if let Some(it) = by_id.get_mut(&p.id) {
                        it["result"] = Value::String(p.text);
                        it["error"] = Value::Bool(p.error);
                    }
                }
                "text" if role == "assistant" => texts.push(p.text),
                _ => {}
            }
        }
    }

    let box_el = match dom::by_id("medit") {
        Some(b) => b,
        None => {
            let b = dom::create("div");
            dom::attr(&b, "id", "medit");
            let title = if zh() { "编辑 Agent 消息" } else { "Edit agent message" };
            let x_ic = icons::ic("x");
            let close_t = i18n::t("close");
            let save_t = i18n::t("save");
            dom::html(
                &b,
                &format!(
                    "<div class=\"mbox\"><div class=\"mhd\"><b>{}</b><button class=\"ib\" data-x>{}</button></div>\
                     <div class=\"mbd\"></div>\
                     <div class=\"mft\"><button class=\"btn ghost\" data-x>{}</button><button class=\"btn\" data-save>{}</button></div></div>",
                    title, x_ic, close_t, save_t
                ),
            );
            dom::append(&dom::body(), &b);
            let b2 = b.clone();
            dom::on_event(&b, "click", move |ev: web_sys::Event| {
                let t = dom::target_el(&ev);
                let is_box = t.as_ref() == Some(&b2);
                let hit_x = t.as_ref().and_then(|x| dom::closest(x, "[data-x]")).is_some();
                if is_box || hit_x {
                    close_editor(&b2);
                }
            });
            b
        }
    };

    let body = dom::qs_in(&box_el, ".mbd").expect("medit body");
    dom::html(&body, "");

    // 工具调用区
    let sec_tools = dom::create("div");
    let t_head = dom::create("div");
    dom::add_cls(&t_head, "mst");
    dom::append(&sec_tools, &t_head);
    let t_list = dom::create("div");
    dom::append(&sec_tools, &t_list);

    let t_list_h = t_list.clone();
    let t_head_h = t_head.clone();
    let sync_head: Rc<dyn Fn()> = Rc::new(move || {
        let n = dom::qsa_in(&t_list_h, ".mtool").len();
        let label = if zh() { "工具调用与返回" } else { "Tool calls & results" };
        dom::text(&t_head_h, &format!("{}（{}）", label, n));
    });

    for t in &tools {
        mount_tool_card(&t_list, sync_head.clone(), t, last_step);
    }

    let add_btn = dom::create("button");
    dom::add_cls(&add_btn, "btn");
    dom::add_cls(&add_btn, "ghost");
    dom::add_cls(&add_btn, "madd");
    let add_label = if zh() { "+ 添加工具调用" } else { "+ Add tool call" };
    dom::text(&add_btn, &add_label);
    let seq_ref: Rc<RefCell<i32>> = Rc::new(RefCell::new(0));
    let t_list_a = t_list.clone();
    let sync_a = sync_head.clone();
    let last_step_a = last_step;
    dom::on_click(&add_btn, move |_| {
        *seq_ref.borrow_mut() += 1;
        let seq = *seq_ref.borrow();
        let id = format!("call_manual_{}_{}", base36_ms(), seq);
        let it = serde_json::json!({
            "id": id,
            "step": last_step_a,
            "name": "bash",
            "args": {},
            "result": "",
            "error": false,
        });
        mount_tool_card(&t_list_a, sync_a.clone(), &it, last_step_a);
    });
    dom::append(&sec_tools, &add_btn);

    // 正文区
    let sec_text = dom::create("div");
    let body_label = if zh() { "模型正文" } else { "Assistant text" };
    dom::html(
        &sec_text,
        &format!(
            "<div class=\"mst\">{}</div><textarea class=\"mtx\" spellcheck=\"false\"></textarea>",
            body_label
        ),
    );
    if let Some(mtx) = dom::qs_in(&sec_text, ".mtx") {
        dom::set_val(&mtx, &texts.join("\n\n"));
    }
    dom::append(&body, &sec_tools);
    dom::append(&body, &sec_text);

    // 保存
    let save_btn = dom::qs_in(&box_el, "[data-save]").expect("medit save");
    let body_c = body.clone();
    let box_c = box_el.clone();
    let sid_c = sid.clone();
    let gen_c = gen;
    let from_c = from;
    let to_c = to;
    let save_btn_c = save_btn.clone();
    dom::on_click(&save_btn, move |_| {
        let mut payload: Vec<Value> = Vec::new();
        let cards = dom::qsa_in(&body_c, ".mtool");
        let mut bad = false;
        for card in &cards {
            let Some(args_in) = dom::qs_in(card, ".margs") else { bad = true; break };
            let args_txt = dom::val(&args_in);
            let args: Value = if args_txt.trim().is_empty() {
                serde_json::json!({})
            } else {
                match serde_json::from_str::<Value>(args_txt.trim()) {
                    Ok(v) => v,
                    Err(_) => {
                        dom::focus(&args_in);
                        bad = true;
                        break;
                    }
                }
            };
            let Some(name_in) = dom::qs_in(card, ".mname") else { bad = true; break };
            let Some(res_in) = dom::qs_in(card, ".mres") else { bad = true; break };
            let Some(err_in) = dom::qs_in(card, ".merr") else { bad = true; break };
            let name = dom::val(&name_in);
            let res = dom::val(&res_in);
            let merr = dom::checked(&err_in);
            payload.push(serde_json::json!({
                "id": dom::data(card, "tid"),
                "step": parse_f64(&dom::data(card, "step")),
                "name": name.trim(),
                "args": args,
                "result": res,
                "is_error": merr,
            }));
        }
        if bad {
            ui_kit::toast(if zh() {
                "参数不是合法 JSON"
            } else {
                "Arguments must be valid JSON"
            });
            return;
        }
        if gen_c != state::gen_now() || state::conv().is_none() || state::conv_id() != sid_c {
            ui_kit::toast(if zh() {
                "会话已切换，请重新打开编辑"
            } else {
                "Session changed; reopen the editor"
            });
            return;
        }
        let sb = save_btn_c.clone();
        let bx = box_c.clone();
        let sid2 = sid_c.clone();
        let Some(mtx_in) = dom::qs_in(&body_c, ".mtx") else { return };
        let mtx_txt = dom::val(&mtx_in);
        api::spawn(async move {
            dom::set_disabled(&sb, true);
            let path = format!("/sessions/{}/messages/{}", sid2, from_c);
            let body = serde_json::json!({ "to": to_c, "text": mtx_txt, "tools": payload });
            let r = api::patch(&path, body).await;
            dom::set_disabled(&sb, false);
            match r {
                Ok(_) => {
                    close_editor(&bx);
                    ui_kit::toast(&i18n::t("saved"));
                    let _ = crate::session::open_session(&sid2, None).await;
                }
                Err(e) => ui_kit::toast(&e),
            }
        });
    });

    dom::add_cls(&box_el, "open");
    if let Some(mtx) = dom::qs_in(&box_el, ".mtx") {
        dom::focus(&mtx);
    }

    // Escape 关闭（capture）
    ESC_HANDLER.with(|h| {
        if let Some(cb) = h.borrow_mut().take() {
            let _ = dom::doc_off("keydown", cb.as_ref());
        }
    });
    let box_k = box_el.clone();
    let esc: Closure<dyn Fn(web_sys::KeyboardEvent)> = Closure::new(move |ev: web_sys::KeyboardEvent| {
        if ev.key() == "Escape" {
            dom::prevent(&ev);
            dom::stop(&ev);
            // close_editor 会 take/drop 当前正在执行的 esc 闭包：延后一拍执行，避免
            // "closure invoked recursively or after being dropped"。
            let b = box_k.clone();
            dom::set_timeout(0, move || close_editor(&b));
        }
    });
    let _ = dom::doc().add_event_listener_with_callback("keydown", esc.as_ref().unchecked_ref());
    ESC_HANDLER.with(|h| *h.borrow_mut() = Some(esc));
}

// ------------------------------------------------------------------ init

/// 待发送编辑节点还原（pendingEdit 状态归 chat_run 模块；此处转发以对齐
/// session.rs 的调用点：openSession 失败回滚 / 成功后清空待发编辑）。
pub fn restore_pending_edit() {
    crate::chat_run::restore_pending_edit();
}

/// 清空待发送编辑（legacy `pendingEdit = null`）。
pub fn clear_pending_edit() {
    crate::chat_run::clear_pending_edit();
}

/// 消息操作按钮委托：用户消息 `.macts`（重试/编辑/复制/删除）与
/// 助手消息 `.acts [data-a]`（复制/创建分支/重新生成/编辑/删除）。
fn on_feed_click(ev: web_sys::Event) {
    let Some(t) = dom::target_el(&ev) else { return };

    // ---- 用户消息操作条 ----
    if let Some(btn) = dom::closest(&t, ".u.msg .macts button") {
        let Some(msg) = dom::closest(&btn, ".u.msg") else { return };
        if dom::has_cls(&btn, "off") {
            return;
        }
        if dom::get_attr(&btn, "data-ur").is_some() {
            api::spawn(async move { regen_user(&msg).await });
        } else if dom::get_attr(&btn, "data-ue").is_some() {
            edit_user(&msg);
        } else if dom::get_attr(&btn, "data-uc").is_some() {
            let raw = dom::data(&msg, "raw");
            let text = if mi_absent(&raw) {
                dom::qs_in(&msg, ".ub")
                    .map(|b| dom::get_text(&b))
                    .unwrap_or_default()
            } else {
                raw
            };
            api::spawn(async move {
                crate::chat_run::copy_text(&text, false).await;
            });
        } else if dom::get_attr(&btn, "data-ud").is_some() {
            api::spawn(async move { delete_msg(&msg).await });
        }
        return;
    }

    // ---- 助手消息操作条 ----
    if let Some(btn) = dom::closest(&t, ".a.msg .acts [data-a]") {
        let Some(msg) = dom::closest(&btn, ".a.msg") else { return };
        let a = dom::get_attr(&btn, "data-a").unwrap_or_default();
        match a.as_str() {
            "copy" => {
                let text = agent_plain_text(&msg);
                api::spawn(async move {
                    crate::chat_run::copy_text(&text, false).await;
                });
            }
            "branch" => {
                let sid = state::conv_id();
                let idx = dom::data(&msg, "mi");
                let at = if mi_absent(&idx) { None } else { Some(parse_f64(&idx)) };
                api::spawn(async move {
                    crate::session_ops::branch_chat(&sid, at, None).await;
                });
            }
            "re" => {
                api::spawn(async move { regen_from(&msg, None, false).await });
            }
            "edit" => {
                if dom::qs_in(&msg, ".tgrp").is_some() {
                    api::spawn(async move { open_agent_editor(&msg).await });
                } else {
                    edit_agent(&msg);
                }
            }
            "del" => {
                api::spawn(async move { delete_msg(&msg).await });
            }
            _ => {}
        }
    }
}

/// 助手消息纯文本：优先 data-raw，否则拼接 `.ab` 中非思考/工具节点。
fn agent_plain_text(el: &El) -> String {
    let raw = dom::data(el, "raw");
    if !mi_absent(&raw) {
        return raw;
    }
    dom::qs_in(el, ".ab")
        .map(|body| {
            dom::children(&body)
                .iter()
                .filter(|k| {
                    !dom::has_cls(k, "ec") && !dom::has_cls(k, "th") && !dom::has_cls(k, "tgrp")
                })
                .map(|k| dom::get_text(k))
                .collect::<Vec<_>>()
                .join("\n\n")
                .trim()
                .to_string()
        })
        .unwrap_or_default()
}

pub fn init() {
    if let Some(feed) = dom::by_id("feed") {
        dom::on_event(&feed, "click", on_feed_click);
    }
}
