//! Shared UI kit: `toast`, `confirmBox`, `promptBox`, OS takeover dialog (`tkOpen`) and
//! page navigation (`go`). Legacy JS Promises are ported as callbacks (CPS):
//!   `const ok = await confirmBox(msg); if (ok) ...`
//!   -> `confirm_box(msg, move |ok| { if ok { ... } });`

use crate::api;
use crate::dom;
use crate::i18n::t;
use crate::util::esc;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::JsCast;
use wasm_bindgen::JsValue;

// ------------------------------------------------------------------ toast

thread_local! {
    static TOAST_TIMER: Cell<i32> = const { Cell::new(0) };
}

/// `toast(m)` — bottom toast, auto-hides after 2.2s.
pub fn toast(m: &str) {
    let Some(e) = dom::by_id("toast") else { return };
    let msg = if m.is_empty() { t("toast") } else { m.to_string() };
    dom::text(&e, &msg);
    dom::add_cls(&e, "show");
    let old = TOAST_TIMER.with(|c| c.replace(0));
    dom::clear_timeout(old);
    let id = dom::set_timeout(2200, move || {
        if let Some(e) = dom::by_id("toast") {
            dom::rm_cls(&e, "show");
        }
    });
    TOAST_TIMER.with(|c| c.set(id));
}

// ------------------------------------------------------------------ confirmBox

/// `confirmBox(message, opts)` -> callback(false|true).
/// `danger` defaults to true (300ms arming period on the OK button).
pub fn confirm_box<F: Fn(bool) + 'static>(message: &str, cb: F) {
    confirm_box_opts(message, true, None, None, cb);
}

pub fn confirm_box_opts<F: Fn(bool) + 'static>(
    message: &str,
    danger: bool,
    ok_text: Option<&str>,
    cancel_text: Option<&str>,
    cb: F,
) {
    let z = crate::settings::s().lang == "zh";
    let ok_text = ok_text
        .map(|s| s.to_string())
        .unwrap_or_else(|| if z { "确定".into() } else { "Confirm".into() });
    let cancel_text = cancel_text
        .map(|s| s.to_string())
        .unwrap_or_else(|| if z { "取消".into() } else { "Cancel".into() });
    let Some(wrap) = dom::by_id("cfm") else {
        cb(false);
        return;
    };
    let Some(boxx) = dom::qs_in(&wrap, ".cfmb") else { return };
    if let Some(t) = dom::qs_in(&boxx, ".cfmt") {
        dom::text(&t, message);
    }
    let ok_btn = dom::qs_in(&boxx, "[data-cf=\"1\"]");
    let cancel_btn = dom::qs_in(&boxx, "[data-cf=\"0\"]");
    if let Some(b) = &ok_btn {
        dom::text(b, &ok_text);
    }
    if let Some(b) = &cancel_btn {
        dom::text(b, &cancel_text);
    }
    if let Some(b) = &ok_btn {
        dom::attr(b, "class", &format!("btn {}", if danger { "danger" } else { "" }));
    }
    if let Some(b) = &cancel_btn {
        dom::attr(b, "class", "btn ghost");
    }
    dom::cls(&boxx, "danger", danger);
    dom::attr(&wrap, "role", "dialog");
    dom::attr(&wrap, "aria-modal", "true");

    let cb = Rc::new(RefCell::new(Some(cb)));
    let done = Rc::new(Cell::new(false));
    let armed = Rc::new(Cell::new(!danger));
    let prev_focus = dom::active_element();
    let on_key_holder: Rc<RefCell<Option<Closure<dyn Fn(web_sys::KeyboardEvent)>>>> = Rc::new(RefCell::new(None));
    let arm_timer = Rc::new(Cell::new(0i32));

    let finish: Rc<dyn Fn(bool)> = {
        let wrap = wrap.clone();
        let boxx = boxx.clone();
        let ok_btn = ok_btn.clone();
        let cancel_btn = cancel_btn.clone();
        let prev_focus = prev_focus.clone();
        let cb = cb.clone();
        let done = done.clone();
        let arm_timer = arm_timer.clone();
        let on_key_holder = on_key_holder.clone();
        Rc::new(move |v: bool| {
            if done.replace(true) {
                return;
            }
            dom::clear_timeout(arm_timer.get());
            dom::rm_cls(&wrap, "open");
            dom::rm_cls(&boxx, "danger");
            if let Some(b) = &ok_btn {
                dom::set_disabled(b, false);
                dom::rm_cls(b, "arming");
                dom::clear_click(b);
            }
            if let Some(b) = &cancel_btn {
                dom::clear_click(b);
            }
            dom::clear_click(&wrap);
            dom::body_cls("modal-open", false);
            if let Some(k) = on_key_holder.borrow_mut().take() {
                let _ = dom::doc_off("keydown", k.as_ref());
            }
            if let Some(pf) = &prev_focus {
                dom::focus(pf);
            }
            if let Some(f) = cb.borrow_mut().take() {
                f(v);
            }
        })
    };

    let on_key: Closure<dyn Fn(web_sys::KeyboardEvent)> = {
        let finish = finish.clone();
        let ok_btn = ok_btn.clone();
        let cancel_btn = cancel_btn.clone();
        let armed = armed.clone();
        Closure::new(move |e: web_sys::KeyboardEvent| {
            let key = e.key();
            if key == "Escape" {
                e.prevent_default();
                e.stop_propagation();
                // finish 会 take/drop 当前 key 闭包，延后一拍执行避免 dropped-closure 异常。
                let f = finish.clone();
                dom::set_timeout(0, move || f(false));
            } else if key == "Enter" {
                e.prevent_default();
                e.stop_propagation();
                let ae = dom::active_element();
                if ae.is_some() && ae == ok_btn {
                    let f = finish.clone();
                    let v = armed.get();
                    dom::set_timeout(0, move || f(v));
                } else if ae.is_some() && ae == cancel_btn {
                    let f = finish.clone();
                    dom::set_timeout(0, move || f(false));
                }
            } else if key == "Tab" {
                e.prevent_default();
                let target = if dom::active_element() == ok_btn { &cancel_btn } else { &ok_btn };
                if let Some(t) = target {
                    dom::focus(t);
                }
            }
        })
    };
    let _ = dom::doc().add_event_listener_with_callback_and_bool(
        "keydown",
        on_key.as_ref().unchecked_ref(),
        true,
    );
    *on_key_holder.borrow_mut() = Some(on_key);

    if let Some(b) = &ok_btn {
        let finish2 = finish.clone();
        let armed2 = armed.clone();
        dom::on_click(b, move |_| {
            if armed2.get() {
                finish2(true);
            }
        });
    }
    if let Some(b) = &cancel_btn {
        let finish2 = finish.clone();
        dom::on_click(b, move |_| finish2(false));
    }
    {
        let finish2 = finish.clone();
        let wrap2 = wrap.clone();
        dom::on_click(&wrap, move |ev| {
            if dom::target_el(&ev).as_ref() == Some(&wrap2) {
                finish2(false);
            }
        });
    }
    dom::body_cls("modal-open", true);
    dom::add_cls(&wrap, "open");
    if danger {
        if let Some(b) = &ok_btn {
            dom::set_disabled(b, true);
            dom::add_cls(b, "arming");
        }
        let armed2 = armed.clone();
        let ok2 = ok_btn.clone();
        let id = dom::set_timeout(300, move || {
            armed2.set(true);
            if let Some(b) = &ok2 {
                dom::set_disabled(b, false);
                dom::rm_cls(b, "arming");
            }
        });
        arm_timer.set(id);
    }
    let focus_target = if danger { cancel_btn.clone() } else { ok_btn.clone() };
    dom::set_timeout(60, move || {
        if let Some(t) = &focus_target {
            dom::focus(t);
        }
    });
}

// ------------------------------------------------------------------ promptBox

/// `promptBox(message, opts)` — callback receives `None` on cancel, `Some(value)` on OK.
pub fn prompt_box<F: Fn(Option<String>) + 'static>(
    message: &str,
    value: Option<&str>,
    placeholder: Option<&str>,
    ok_text: Option<&str>,
    cb: F,
) {
    let z = crate::settings::s().lang == "zh";
    let Some(wrap) = dom::by_id("pib") else {
        cb(None);
        return;
    };
    let Some(boxx) = dom::qs_in(&wrap, ".cfmb") else { return };
    let Some(inp) = dom::qs_in(&boxx, ".pibi") else { return };
    if let Some(t) = dom::qs_in(&boxx, ".cfmt") {
        dom::text(&t, message);
    }
    dom::set_val(&inp, value.unwrap_or(""));
    dom::attr(&inp, "placeholder", placeholder.unwrap_or(""));
    let ok_btn = dom::qs_in(&boxx, "[data-pi=\"1\"]");
    let cancel_btn = dom::qs_in(&boxx, "[data-pi=\"0\"]");
    if let Some(b) = &ok_btn {
        dom::text(b, ok_text.unwrap_or(if z { "确定" } else { "OK" }));
    }
    if let Some(b) = &cancel_btn {
        dom::text(b, if z { "取消" } else { "Cancel" });
    }
    dom::attr(&wrap, "role", "dialog");
    dom::attr(&wrap, "aria-modal", "true");

    let cb = Rc::new(RefCell::new(Some(cb)));
    let done = Rc::new(Cell::new(false));
    let prev_focus = dom::active_element();
    let on_key_holder: Rc<RefCell<Option<Closure<dyn Fn(web_sys::KeyboardEvent)>>>> = Rc::new(RefCell::new(None));

    let finish: Rc<dyn Fn(Option<String>)> = {
        let wrap = wrap.clone();
        let inp = inp.clone();
        let cb = cb.clone();
        let done = done.clone();
        let prev_focus = prev_focus.clone();
        let on_key_holder = on_key_holder.clone();
        Rc::new(move |v: Option<String>| {
            if done.replace(true) {
                return;
            }
            dom::rm_cls(&wrap, "open");
            dom::body_cls("modal-open", false);
            if let Some(k) = on_key_holder.borrow_mut().take() {
                let _ = dom::doc_off("keydown", k.as_ref());
            }
            if let Some(pf) = &prev_focus {
                dom::focus(pf);
            }
            let _ = &inp;
            if let Some(f) = cb.borrow_mut().take() {
                f(v);
            }
        })
    };
    let on_key: Closure<dyn Fn(web_sys::KeyboardEvent)> = {
        let finish = finish.clone();
        let inp = inp.clone();
        let ok_btn = ok_btn.clone();
        let cancel_btn = cancel_btn.clone();
        Closure::new(move |e: web_sys::KeyboardEvent| {
            let key = e.key();
            if key == "Escape" {
                e.prevent_default();
                finish(None);
            } else if key == "Enter" {
                e.prevent_default();
                finish(Some(dom::val(&inp)));
            } else if key == "Tab" {
                e.prevent_default();
                let order: Vec<Option<dom::El>> = vec![Some(inp.clone()), ok_btn.clone(), cancel_btn.clone()];
                let ae = dom::active_element();
                let idx = order.iter().position(|x| x.is_some() && *x == ae).unwrap_or(0) as i32;
                let n = order.len() as i32;
                let next = order[((idx + if e.shift_key() { n - 1 } else { 1 }) % n) as usize].clone();
                if let Some(t) = next {
                    dom::focus(&t);
                    if t == inp {
                        dom::select_all(&t);
                    }
                }
            }
        })
    };
    let _ = dom::doc().add_event_listener_with_callback_and_bool(
        "keydown",
        on_key.as_ref().unchecked_ref(),
        true,
    );
    *on_key_holder.borrow_mut() = Some(on_key);

    if let Some(b) = &ok_btn {
        let finish2 = finish.clone();
        let inp2 = inp.clone();
        dom::on_click(b, move |_| finish2(Some(dom::val(&inp2))));
    }
    if let Some(b) = &cancel_btn {
        let finish2 = finish.clone();
        dom::on_click(b, move |_| finish2(None));
    }
    {
        let finish2 = finish.clone();
        let wrap2 = wrap.clone();
        dom::on_click(&wrap, move |ev| {
            if dom::target_el(&ev).as_ref() == Some(&wrap2) {
                finish2(None);
            }
        });
    }
    dom::body_cls("modal-open", true);
    dom::add_cls(&wrap, "open");
    dom::set_timeout(60, move || {
        dom::focus(&inp);
        dom::select_all(&inp);
    });
}

// ------------------------------------------------------------------ OS takeover dialog (#tkm)

thread_local! {
    static TK_CALL_ID: RefCell<Option<String>> = const { RefCell::new(None) };
    static TK_TIMER: Cell<i32> = const { Cell::new(0) };
    static TK_KEY: RefCell<Option<Closure<dyn Fn(web_sys::KeyboardEvent)>>> = const { RefCell::new(None) };
}
const TK_TIMEOUT: i32 = 300;

/// `tkAnswer(decision)` — POST /api/takeover then close the dialog.
pub fn tk_answer(decision: &str) {
    let id = TK_CALL_ID.with(|c| c.borrow_mut().take());
    tk_close();
    if let Some(id) = id {
        let decision = decision.to_string();
        api::spawn(async move {
            let _ = api::post("/takeover", serde_json::json!({ "call_id": id, "decision": decision })).await;
        });
    }
}

pub fn tk_close() {
    let id = TK_TIMER.with(|c| c.replace(0));
    dom::clear_interval(id);
    TK_KEY.with(|k| {
        if let Some(cb) = k.borrow_mut().take() {
            let _ = dom::doc_off("keydown", cb.as_ref());
        }
    });
    TK_CALL_ID.with(|c| *c.borrow_mut() = None);
    if let Some(w) = dom::by_id("tkm") {
        dom::rm_cls(&w, "open");
    }
    dom::body_cls("modal-open", false);
}

/// `tkOpen(callId)` — render the "allow Parable to control your computer" dialog.
pub fn tk_open(call_id: &str) {
    let Some(w) = dom::by_id("tkm") else { return };
    if TK_CALL_ID.with(|c| c.borrow().as_deref() == Some(call_id)) {
        return;
    }
    let old = TK_TIMER.with(|c| c.replace(0));
    dom::clear_interval(old);
    TK_CALL_ID.with(|c| *c.borrow_mut() = Some(call_id.to_string()));

    if let Some(tt) = dom::qs("#tkm .tkm-t") {
        dom::text(&tt, &t("tkm_title"));
    }
    if let Some(el) = dom::by_id("tkm-req-lbl") {
        dom::text(&el, &t("tkm_req"));
    }
    if let Some(el) = dom::by_id("tkm-perms") {
        let h: String = ["tkm_perm_mouse", "tkm_perm_win", "tkm_perm_screen", "tkm_perm_type"]
            .iter()
            .map(|k| format!("<li>{}</li>", esc(&t(k))))
            .collect();
        dom::html(&el, &h);
    }
    if let Some(el) = dom::by_id("tkm-detail") {
        dom::text(&el, &t("tkm_detail"));
        dom::set_hidden(&el, true);
    }
    if let Some(el) = dom::by_id("tkm-more") {
        dom::text(&el, &t("tkm_more"));
        let more = el.clone();
        dom::on_click0(&el, move || {
            if let Some(d) = dom::by_id("tkm-detail") {
                let hidden = !dom::is_hidden(&d);
                dom::set_hidden(&d, hidden);
                dom::text(&more, &t(if hidden { "tkm_more" } else { "tkm_less" }));
            }
        });
    }
    if let Some(ck) = dom::by_id("tkm-remember-ck") {
        dom::set_checked(&ck, false);
    }
    if let Some(el) = dom::by_id("tkm-remember-lbl") {
        dom::text(&el, &t("tkm_remember"));
    }
    if let Some(el) = dom::by_id("tkm-yes") {
        dom::text(&el, &t("tkm_yes"));
    }
    if let Some(el) = dom::by_id("tkm-no") {
        dom::text(&el, &t("tkm_no"));
    }

    // 300s countdown aligned with the backend timeout; on expiry -> deny.
    let left = Rc::new(Cell::new(TK_TIMEOUT));
    let draw = {
        let left = left.clone();
        move || {
            if let Some(tim) = dom::by_id("tkm-timer") {
                dom::text(&tim, &t("tkm_timer").replace("{n}", &left.get().to_string()));
            }
        }
    };
    draw();
    let left2 = left.clone();
    let id = dom::set_interval(1000, move || {
        let v = left2.get() - 1;
        left2.set(v);
        if v <= 0 {
            tk_answer("deny");
            return;
        }
        if let Some(tim) = dom::by_id("tkm-timer") {
            dom::text(&tim, &t("tkm_timer").replace("{n}", &v.to_string()));
        }
    });
    TK_TIMER.with(|c| c.set(id));

    if let Some(yes) = dom::by_id("tkm-yes") {
        dom::on_click0(&yes, move || {
            let remember = dom::by_id("tkm-remember-ck").map(|c| dom::checked(&c)).unwrap_or(false);
            if remember {
                crate::settings::set_s(|s| s.desktop_allow = true);
                crate::settings::flush_settings();
                tk_answer("remember");
            } else {
                tk_answer("allow");
            }
        });
    }
    if let Some(no) = dom::by_id("tkm-no") {
        dom::on_click0(&no, || tk_answer("deny"));
    }
    let on_key: Closure<dyn Fn(web_sys::KeyboardEvent)> = Closure::new(move |e: web_sys::KeyboardEvent| {
        if e.key() == "Escape" {
            e.prevent_default();
            e.stop_propagation();
            tk_answer("deny");
        }
    });
    let _ = dom::doc().add_event_listener_with_callback_and_bool(
        "keydown",
        on_key.as_ref().unchecked_ref(),
        true,
    );
    TK_KEY.with(|k| *k.borrow_mut() = Some(on_key));
    {
        let w2 = w.clone();
        dom::on_click(&w, move |ev| {
            if dom::target_el(&ev).as_ref() == Some(&w2) {
                tk_answer("deny");
            }
        });
    }
    dom::body_cls("modal-open", true);
    dom::add_cls(&w, "open");
    dom::set_timeout(60, move || {
        if let Some(y) = dom::by_id("tkm-yes") {
            dom::focus(&y);
        }
    });
}

// ------------------------------------------------------------------ page router (`go`)

thread_local! {
    static PG_NOW: RefCell<Option<String>> = const { RefCell::new(None) };
    static PG_GEN: Cell<u32> = const { Cell::new(0) };
}

/// `go(name, force)` — open a full-page view (`plugins` / `auto` / `team`) or a PG blurb page,
/// or close the page with `None`.
pub async fn go(name: Option<String>, force: bool) {
    let el = match dom::by_id("pg") {
        Some(e) => e,
        None => return,
    };
    let my = PG_GEN.with(|g| {
        let v = g.get() + 1;
        g.set(v);
        v
    });
    let prev = PG_NOW.with(|c| c.borrow().clone());
    // team page unmount hook is a JS global installed by the mindmap bridge; ignore if absent
    if prev.as_deref() == Some("team") && (name.as_deref() != Some("team") || force) {
        let _ = js_sys::eval("try{window.MM&&MM.app&&MM.app.unmount&&MM.app.unmount()}catch(e){}");
    }
    if crate::state::is_narrow() {
        dom::body_cls("sc", true);
    }
    let Some(name) = name else {
        dom::rm_cls(&el, "sw");
        dom::body_cls("page-open", false);
        if prev.is_some() {
            PG_NOW.with(|c| *c.borrow_mut() = None);
            dom::rm_cls(&el, "on");
            if let Some(first) = dom::first_child(&el) {
                dom::attr(&first, "class", "");
            }
        }
        return;
    };
    if prev.as_deref() == Some(name.as_str()) && !force {
        return;
    }
    if prev.is_some() {
        dom::add_cls(&el, "sw");
        crate::util::sleep(crate::settings::a_ms(300.0) as i32).await;
        if PG_GEN.with(|g| g.get()) != my {
            return;
        }
    }
    PG_NOW.with(|c| *c.borrow_mut() = Some(name.clone()));
    let Some(inner) = dom::first_child(&el) else { return };
    if name == "plugins" || name == "auto" || name == "team" {
        dom::attr(&inner, "class", "page");
        dom::html(&inner, "<div class=\"pload\"></div>");
        dom::add_cls(&el, "on");
        dom::body_cls("page-open", true);
        dom::raf(|| dom::raf(|| {
            if let Some(el) = dom::by_id("pg") {
                dom::rm_cls(&el, "sw");
            }
        }));
        let html = match name.as_str() {
            "plugins" => crate::pages_auto_plugins::render_plugins_page().await,
            "auto" => crate::pages_auto_plugins::render_auto_page().await,
            _ => crate::pages_team::render_team_page().await,
        };
        if PG_GEN.with(|g| g.get()) != my {
            return;
        }
        dom::html(&inner, &html);
        crate::icons::hydrate_icons(&inner);
        match name.as_str() {
            "plugins" => crate::pages_auto_plugins::bind_plugins_page(&inner),
            "auto" => crate::pages_auto_plugins::bind_auto_page(&inner),
            _ => crate::pages_team::bind_team_page(&inner),
        }
        return;
    }
    dom::attr(&inner, "class", "");
    let (title, desc) = crate::i18n::pg(&name);
    dom::html(&inner, &format!("<h2>{}</h2><p>{}</p>", esc(&title), esc(&desc)));
    dom::add_cls(&el, "on");
    dom::body_cls("page-open", true);
    dom::raf(|| dom::raf(|| {
        if let Some(el) = dom::by_id("pg") {
            dom::rm_cls(&el, "sw");
        }
    }));
}

/// Fire-and-forget `go(name, force)`.
pub fn go_spawn(name: Option<&str>, force: bool) {
    let name = name.map(|s| s.to_string());
    api::spawn(async move { go(name, force).await });
}

/// Currently open page name (None = chat).
pub fn page_now() -> Option<String> {
    PG_NOW.with(|c| c.borrow().clone())
}