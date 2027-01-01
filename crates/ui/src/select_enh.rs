//! Custom select enhancer — port of legacy-js.txt lines 23875–24144 (the IIFE
//! `__selxReady` / `enhanceAll`).
//!
//! Every native `<select>` is wrapped in a `<span class="selx">` and hidden
//! off-screen; a self-drawn trigger button + body-level floating listbox take
//! over rendering. Programmatic `value` / `selectedIndex` writes sync the
//! trigger label; a MutationObserver picks up selects inserted later, and a
//! per-pop observer closes the panel idempotently when the global `.pop` close
//! logic strips the `open` class.

use crate::dom::{self, El};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{
    AddEventListenerOptions, HtmlOptionElement, HtmlSelectElement, MutationObserver,
    MutationObserverInit,
};

// MutationRecord lives behind its own web-sys feature; access its fields reflectively.
fn rec_type(v: &JsValue) -> String {
    js_sys::Reflect::get(v, &JsValue::from_str("type"))
        .ok()
        .and_then(|x| x.as_string())
        .unwrap_or_default()
}
fn rec_attr_name(v: &JsValue) -> Option<String> {
    js_sys::Reflect::get(v, &JsValue::from_str("attributeName"))
        .ok()
        .and_then(|x| x.as_string())
}
fn rec_nodes(v: &JsValue, prop: &str) -> Option<web_sys::NodeList> {
    js_sys::Reflect::get(v, &JsValue::from_str(prop))
        .ok()
        .and_then(|x| x.dyn_into::<web_sys::NodeList>().ok())
}

const CHEV: &str = r#"<svg class="selx-ic" viewBox="0 0 16 16" fill="none" aria-hidden="true"><path d="M4 6l4 4 4-4" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/></svg>"#;
const CHECK: &str = r#"<svg class="selx-ov" viewBox="0 0 16 16" fill="none" aria-hidden="true"><path d="M3.5 8.5l3 3 6-7" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/></svg>"#;

/// Per-enhance state carried on the DOM wrapper (legacy `w._sel / w._trg / w._pop`).
#[derive(Clone)]
struct Selx {
    w: El,
    sel: El,
    trg: El,
    pop: El,
}

crate::gcell!(wraps: Vec<Selx> = Vec::new());

// ------------------------------------------------------------------ helpers

fn options_js(sel: &El) -> JsValue {
    js_sys::Reflect::get(sel, &JsValue::from_str("options")).unwrap_or(JsValue::UNDEFINED)
}

fn option_list(sel: &El) -> Vec<HtmlOptionElement> {
    let opts = options_js(sel);
    let len = js_sys::Reflect::get(&opts, &JsValue::from_str("length"))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0) as u32;
    let mut out = Vec::new();
    for i in 0..len {
        let v = js_sys::Reflect::get(&opts, &JsValue::from_f64(i as f64)).unwrap_or(JsValue::UNDEFINED);
        if let Ok(o) = v.dyn_into::<HtmlOptionElement>() {
            out.push(o);
        }
    }
    out
}

fn label_of(sel: &El) -> String {
    let Some(s) = sel.dyn_ref::<HtmlSelectElement>() else { return String::new() };
    let idx = s.selected_index().max(0);
    let opts = options_js(sel);
    let v = js_sys::Reflect::get(&opts, &JsValue::from_f64(idx as f64)).unwrap_or(JsValue::UNDEFINED);
    match v.dyn_into::<HtmlOptionElement>() {
        Ok(o) => o.text_content().unwrap_or_default().trim().to_string(),
        Err(_) => String::new(),
    }
}

fn node_list_el(list: &web_sys::NodeList) -> Vec<El> {
    let mut out = Vec::new();
    for i in 0..list.length() {
        if let Some(n) = list.item(i) {
            if let Ok(e) = n.dyn_into::<El>() {
                out.push(e);
            }
        }
    }
    out
}

fn in_feed(n: &El) -> bool {
    dom::closest(n, "#feed").is_some()
}

// ------------------------------------------------------------ panel state

fn close_panel(w: &Selx, focus_back: bool) {
    // Idempotent: the per-pop MutationObserver can fire after `open` is already
    // gone; re-stripping the class here must not self-trigger a loop.
    if dom::has_cls(&w.pop, "open") {
        dom::rm_cls(&w.pop, "open");
    }
    if dom::has_cls(&w.w, "open") {
        dom::rm_cls(&w.w, "open");
    }
    if dom::get_attr(&w.trg, "aria-expanded").as_deref() == Some("true") {
        dom::attr(&w.trg, "aria-expanded", "false");
    }
    if dom::get_attr(&w.sel, "aria-expanded").as_deref() == Some("true") {
        dom::attr(&w.sel, "aria-expanded", "false");
    }
    if focus_back {
        dom::focus(&w.trg);
    }
}

fn close_all(except: Option<&El>) {
    for w in wraps() {
        if let Some(ex) = except {
            if JsValue::from(&w.pop) == JsValue::from(ex) {
                continue;
            }
        }
        if dom::has_cls(&w.pop, "open") {
            close_panel(&w, false);
        }
    }
}

fn rebuild_options(w: &Selx) {
    dom::html(&w.pop, "");
    for (i, o) in option_list(&w.sel).iter().enumerate() {
        let selected = o.selected();
        let disabled = o.disabled();
        let mut cls = String::from("mi selx-opt");
        if selected {
            cls.push_str(" selx-on");
        }
        if disabled {
            cls.push_str(" selx-dis");
        }
        let d = dom::create("div");
        dom::attr(&d, "class", &cls);
        dom::attr(&d, "role", "option");
        dom::attr(&d, "aria-selected", if selected { "true" } else { "false" });
        dom::set_data(&d, "i", &i.to_string());
        let txt = dom::create("span");
        dom::add_cls(&txt, "selx-ot");
        dom::text(&txt, &o.text_content().unwrap_or_default());
        dom::append(&d, &txt);
        let _ = d.insert_adjacent_html("beforeend", CHECK);
        dom::append(&w.pop, &d);
    }
}

fn sync_label(w: &Selx) {
    if let Some(t) = dom::qs_in(&w.trg, ".selx-txt") {
        dom::text(&t, &label_of(&w.sel));
    }
}

fn position_panel(w: &Selx) {
    let r = w.trg.get_bounding_client_rect();
    let vw = dom::win().inner_width().ok().and_then(|v| v.as_f64()).unwrap_or(0.0);
    let vh = dom::win().inner_height().ok().and_then(|v| v.as_f64()).unwrap_or(0.0);
    dom::style(&w.pop, "left", "0px");
    dom::style(&w.pop, "top", "0px");
    // Trigger may span the whole row: min-width must not stretch with it,
    // otherwise it overrides max-width and the listbox covers the page.
    let cap_w = f64::min(280.0, vw - 16.0);
    let min_w = f64::min(f64::max(r.width(), 140.0), cap_w);
    dom::style(&w.pop, "min-width", &format!("{min_w}px"));
    dom::style(&w.pop, "max-width", &format!("{cap_w}px"));
    let avail_below = vh - r.bottom() - 8.0;
    let avail_above = r.top() - 8.0;
    let ph = f64::min(dom::scroll_height(&w.pop), 260.0);
    let open_up = ph > avail_below && avail_above > avail_below;
    let mh = f64::min(260.0, f64::max(80.0, if open_up { avail_above } else { avail_below }));
    dom::style(&w.pop, "max-height", &format!("{mh}px"));
    let ph2 = f64::min(dom::scroll_height(&w.pop), 260.0);
    let mut top = if open_up { r.top() - ph2 - 6.0 } else { r.bottom() + 6.0 };
    top = f64::max(8.0, f64::min(top, vh - ph2 - 8.0));
    let ow = js_sys::Reflect::get(&w.pop, &JsValue::from_str("offsetWidth"))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let left = f64::max(8.0, f64::min(r.left(), vw - ow - 8.0));
    dom::style(&w.pop, "top", &format!("{top}px"));
    dom::style(&w.pop, "left", &format!("{left}px"));
}

fn open_panel(w: &Selx) {
    close_all(Some(&w.pop));
    rebuild_options(w);
    dom::add_cls(&w.w, "open");
    dom::add_cls(&w.pop, "open");
    dom::attr(&w.trg, "aria-expanded", "true");
    dom::attr(&w.sel, "aria-expanded", "true");
    position_panel(w);
    if let Some(on) = dom::qs_in(&w.pop, ".selx-on") {
        dom::scroll_into_view(&on, "nearest");
    }
}

fn toggle(w: &Selx) {
    if dom::has_cls(&w.pop, "open") {
        close_panel(w, true);
    } else {
        open_panel(w);
    }
}

fn commit(w: &Selx, i: i32, focus_back: bool) {
    let opts = option_list(&w.sel);
    if i < 0 || i as usize >= opts.len() {
        return;
    }
    let old = dom::val(&w.sel);
    let _ = js_sys::Reflect::set(
        &w.sel,
        &JsValue::from_str("selectedIndex"),
        &JsValue::from_f64(i as f64),
    );
    rebuild_options(w);
    sync_label(w);
    if dom::val(&w.sel) != old {
        let ev = web_sys::Event::new("change").unwrap();
        ev.init_event_with_bubbles("change", true);
        let _ = w.sel.dispatch_event(&ev);
    }
    close_panel(w, false);
    if focus_back {
        dom::focus(&w.trg);
    }
}

fn on_trg_key(ev: &web_sys::KeyboardEvent, w: &Selx) {
    let pop_open = dom::has_cls(&w.pop, "open");
    let k = ev.key();
    if !pop_open {
        if k == "ArrowDown" || k == "ArrowUp" || k == "Enter" || k == " " {
            ev.prevent_default();
            open_panel(w);
        }
        return;
    }
    if k == "Escape" {
        ev.prevent_default();
        close_panel(w, true);
        return;
    }
    if k == "Enter" {
        ev.prevent_default();
        if let Some(on) = dom::qs_in(&w.pop, ".selx-on") {
            let i: i32 = dom::data(&on, "i").parse().unwrap_or(-1);
            commit(w, i, true);
        }
        return;
    }
    if k == "ArrowDown" || k == "ArrowUp" {
        ev.prevent_default();
        let opts = dom::qsa_in(&w.pop, ".selx-opt");
        if opts.is_empty() {
            return;
        }
        let n = opts.len() as i32;
        let mut idx = opts
            .iter()
            .position(|o| dom::has_cls(o, "selx-on"))
            .map(|p| p as i32)
            .unwrap_or(-1);
        idx = if k == "ArrowDown" {
            (idx + 1) % n
        } else {
            (idx - 1 + n) % n
        };
        for o in &opts {
            dom::rm_cls(o, "selx-on");
            dom::attr(o, "aria-selected", "false");
        }
        let cur = &opts[idx as usize];
        dom::add_cls(cur, "selx-on");
        dom::attr(cur, "aria-selected", "true");
        dom::scroll_into_view(cur, "nearest");
    }
}

// ------------------------------------------------------ property wrapping

/// Re-define `sel.<key>` on the element so programmatic writes also refresh the
/// trigger label (legacy `Object.defineProperty` on `value` / `selectedIndex`).
fn wrap_prop(w: &Selx, key: &str) {
    let proto = js_sys::Reflect::get_prototype_of(&w.sel).unwrap_or_else(|_| js_sys::Object::new());
    let desc = js_sys::Object::get_own_property_descriptor(&proto, &JsValue::from_str(key));
    if desc.is_undefined() {
        return;
    }
    let get = js_sys::Reflect::get(&desc, &JsValue::from_str("get"))
        .ok()
        .and_then(|v| v.dyn_into::<js_sys::Function>().ok());
    let set = js_sys::Reflect::get(&desc, &JsValue::from_str("set"))
        .ok()
        .and_then(|v| v.dyn_into::<js_sys::Function>().ok());
    let (Some(get_f), Some(set_f)) = (get, set) else { return };

    let sel_g = w.sel.clone();
    let g_cb = Closure::<dyn Fn() -> JsValue>::new(move || {
        get_f.call0(&sel_g).unwrap_or(JsValue::UNDEFINED)
    });

    let sel_s = w.sel.clone();
    let wx_s = w.clone();
    let s_cb = Closure::<dyn Fn(JsValue)>::new(move |v| {
        let _ = set_f.call1(&sel_s, &v);
        sync_label(&wx_s);
    });

    let d = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&d, &JsValue::from_str("configurable"), &JsValue::TRUE);
    let _ = js_sys::Reflect::set(&d, &JsValue::from_str("enumerable"), &JsValue::TRUE);
    let _ = js_sys::Reflect::set(&d, &JsValue::from_str("get"), g_cb.as_ref());
    let _ = js_sys::Reflect::set(&d, &JsValue::from_str("set"), s_cb.as_ref());
    let _ = js_sys::Reflect::define_property(&w.sel, &JsValue::from_str(key), &d);
    g_cb.forget();
    s_cb.forget();
}

// ------------------------------------------------------------------ enhance

fn enhance(sel: &El) {
    if sel.node_type() != 1 || sel.tag_name() != "SELECT" {
        return;
    }
    if dom::get_attr(sel, "data-selx").is_some() {
        return;
    }

    let w = dom::create("span");
    dom::attr(&w, "class", if dom::has_cls(sel, "mp-in") { "selx mp-in" } else { "selx" });

    let trg = dom::create("button");
    let _ = js_sys::Reflect::set(&trg, &JsValue::from_str("type"), &JsValue::from_str("button"));
    dom::add_cls(&trg, "selx-trg");
    dom::attr(&trg, "role", "combobox");
    dom::attr(&trg, "aria-haspopup", "listbox");
    dom::attr(&trg, "aria-expanded", "false");
    let txt = dom::create("span");
    dom::add_cls(&txt, "selx-txt");
    dom::append(&trg, &txt);
    let _ = trg.insert_adjacent_html("beforeend", CHEV);

    let pop = dom::create("div");
    dom::attr(&pop, "class", "pop selx-pop");
    dom::attr(&pop, "role", "listbox");
    let _ = js_sys::Reflect::set(&pop, &JsValue::from_str("tabIndex"), &JsValue::from_f64(-1.0));

    if let Some(parent) = dom::parent(sel) {
        let _ = parent.insert_before(&w, Some(sel));
    }
    dom::append(&w, sel);
    dom::append(&w, &trg);
    dom::append(&dom::body(), &pop);

    let wx = Selx {
        w: w.clone(),
        sel: sel.clone(),
        trg: trg.clone(),
        pop: pop.clone(),
    };
    dom::set_data(sel, "selx", "1");
    let _ = js_sys::Reflect::set(sel, &JsValue::from_str("tabIndex"), &JsValue::from_f64(-1.0));

    wrap_prop(&wx, "value");
    wrap_prop(&wx, "selectedIndex");

    sync_label(&wx);
    rebuild_options(&wx);

    let wx_c = wx.clone();
    dom::listen_click(&trg, move |ev| {
        dom::stop(&ev);
        toggle(&wx_c);
    });
    let wx_c = wx.clone();
    dom::on_keydown(&trg, move |ev| on_trg_key(&ev, &wx_c));
    dom::on_event(&pop, "mousedown", move |ev| dom::stop(&ev));
    let wx_c = wx.clone();
    dom::listen_click(&pop, move |ev| {
        let Some(t) = dom::target_el(&ev) else { return };
        let Some(d) = dom::closest(&t, ".selx-opt") else { return };
        if dom::has_cls(&d, "selx-dis") {
            return;
        }
        dom::stop(&ev);
        let i: i32 = dom::data(&d, "i").parse().unwrap_or(-1);
        commit(&wx_c, i, true);
    });

    // Per-pop class observer: the global "close every .pop" logic may only strip
    // the `open` class; reset the trigger state here. Idempotent by design.
    let pop_o = pop.clone();
    let wx_o = wx.clone();
    let cb = Closure::<dyn Fn(js_sys::Array, MutationObserver)>::new(move |muts: js_sys::Array, _obs: MutationObserver| {
        for i in 0..muts.length() {
            let Ok(v) = js_sys::Reflect::get(&muts, &JsValue::from_f64(i as f64)) else { continue };
            if rec_type(&v) == "attributes"
                && rec_attr_name(&v).as_deref() == Some("class")
                && !dom::has_cls(&pop_o, "open")
            {
                close_panel(&wx_o, false);
            }
        }
    });
    if let Ok(obs) = MutationObserver::new(cb.as_ref().unchecked_ref::<js_sys::Function>()) {
        let init = MutationObserverInit::new();
        init.set_attributes(true);
        let af = js_sys::Array::new();
        af.push(&JsValue::from_str("class"));
        init.set_attribute_filter(&af);
        let _ = obs.observe_with_options(&pop, &init);
        cb.forget();
        std::mem::forget(obs);
    }

    with_wraps(|v| v.push(wx));
}

/// Enhance every `<select>` under `root` (legacy `enhanceAll(root)`).
pub fn enhance_all(root: &El) {
    if let Ok(list) = root.query_selector_all("select") {
        for e in node_list_el(&list) {
            enhance(&e);
        }
    }
    if root.tag_name() == "SELECT" {
        enhance(root);
    }
}

// -------------------------------------------------------------- a11y polish

/// Button aria-label / svg aria-hidden / toggle aria-pressed fallback (D-09).
fn polish_a11y(root: &El) {
    let Ok(buttons) = root.query_selector_all("button") else { return };
    for b in node_list_el(&buttons) {
        if b.get_attribute("aria-label").is_none() {
            let txt = dom::get_text(&b).trim().to_string();
            if txt.is_empty() {
                let lab = b.get_attribute("title").unwrap_or_default();
                if !lab.is_empty() {
                    dom::attr(&b, "aria-label", &lab);
                }
            }
        }
        if let Ok(svgs) = b.query_selector_all("svg") {
            for s in node_list_el(&svgs) {
                if s.get_attribute("aria-hidden").is_none() {
                    dom::attr(&s, "aria-hidden", "true");
                }
            }
        }
        if dom::has_cls(&b, "tg") {
            dom::attr(
                &b,
                "aria-pressed",
                if dom::has_cls(&b, "on") { "true" } else { "false" },
            );
        }
    }
}

// ------------------------------------------------------ body mutation observer

fn detach_pop(ww: &El) {
    let mut hit = false;
    let all = wraps();
    for w in &all {
        if JsValue::from(&w.w) == JsValue::from(ww) {
            dom::remove(&w.pop);
            hit = true;
        }
    }
    if hit {
        with_wraps(|v| v.retain(|w| JsValue::from(&w.w) != JsValue::from(ww)));
    }
}

fn observe_body() {
    let cb = Closure::<dyn Fn(js_sys::Array, MutationObserver)>::new(move |muts: js_sys::Array, _obs: MutationObserver| {
        for i in 0..muts.length() {
            let Ok(v) = js_sys::Reflect::get(&muts, &JsValue::from_f64(i as f64)) else { continue };

            if let Some(added) = rec_nodes(&v, "addedNodes") {
                for n in node_list_el(&added) {
                    if in_feed(&n) {
                        continue;
                    }
                    if n.tag_name() == "SELECT" {
                        enhance(&n);
                    }
                    if let Ok(list) = n.query_selector_all("select") {
                        for s in node_list_el(&list) {
                            enhance(&s);
                        }
                    }
                    polish_a11y(&n);
                }
            }
            if let Some(removed) = rec_nodes(&v, "removedNodes") {
                for n in node_list_el(&removed) {
                    if in_feed(&n) {
                        continue;
                    }
                    if let Ok(wraps_q) = n.query_selector_all(".selx") {
                        for ww in node_list_el(&wraps_q) {
                            detach_pop(&ww);
                        }
                    }
                    if n.matches(".selx").unwrap_or(false) {
                        detach_pop(&n);
                    }
                }
            }
        }
    });
    let Ok(obs) = MutationObserver::new(cb.as_ref().unchecked_ref::<js_sys::Function>()) else { return };
    let init = MutationObserverInit::new();
    init.set_child_list(true);
    init.set_subtree(true);
    let _ = obs.observe_with_options(&dom::body(), &init);
    cb.forget();
    std::mem::forget(obs);
}

// -------------------------------------------------------------------- init

/// Top-level IIFE port: guard flag, a11y polish, body observer, document /
/// window listeners, then enhance every existing `<select>`.
pub fn init() {
    if dom::window_truthy("__selxReady") {
        return;
    }
    let _ = js_sys::Reflect::set(
        &dom::win(),
        &JsValue::from_str("__selxReady"),
        &JsValue::TRUE,
    );

    polish_a11y(&dom::body());
    observe_body();

    // Document click: clicking outside any `.selx` closes all panels.
    {
        let cb = Closure::<dyn Fn(web_sys::Event)>::new(|ev| {
            let inside = dom::target_el(&ev)
                .map(|e| dom::closest(&e, ".selx").is_some())
                .unwrap_or(false);
            if !inside {
                close_all(None);
            }
        });
        let _ = dom::doc().add_event_listener_with_callback("click", cb.as_ref().unchecked_ref());
        cb.forget();
    }

    // Document Escape: close the open listbox and stop propagation.
    {
        let cb = Closure::<dyn Fn(web_sys::KeyboardEvent)>::new(|ev: web_sys::KeyboardEvent| {
            if ev.key() != "Escape" {
                return;
            }
            let Some(open) = dom::qs(".selx-pop.open") else { return };
            let all = wraps();
            let Some(w) = all.iter().find(|w| JsValue::from(&w.pop) == JsValue::from(&open)) else { return };
            close_panel(w, true);
            ev.stop_propagation();
            ev.stop_immediate_propagation();
        });
        // 捕获阶段注册：确保先于 document 冒泡阶段的全局 Esc（如 events.rs 关闭设置页）执行。
        let _ = dom::doc().add_event_listener_with_callback_and_bool(
            "keydown",
            cb.as_ref().unchecked_ref(),
            true,
        );
        cb.forget();
    }

    // Scroll (capture) and resize close all open panels.
    {
        let cb = Closure::<dyn Fn(web_sys::Event)>::new(|_| close_all(None));
        let opts = AddEventListenerOptions::new();
        opts.set_capture(true);
        let _ = dom::win().add_event_listener_with_callback_and_add_event_listener_options(
            "scroll",
            cb.as_ref().unchecked_ref(),
            &opts,
        );
        cb.forget();
    }
    {
        let cb = Closure::<dyn Fn(web_sys::Event)>::new(|_| close_all(None));
        let _ = dom::win().add_event_listener_with_callback("resize", cb.as_ref().unchecked_ref());
        cb.forget();
    }

    // enhanceAll(document)
    if let Ok(list) = dom::doc().query_selector_all("select") {
        for e in node_list_el(&list) {
            enhance(&e);
        }
    }
}
