//! Low-level DOM + browser helpers for the Rust/WASM frontend.
//!
//! Everything here is a thin, forgiving wrapper over `web-sys` so feature modules
//! can be ported from the legacy JS almost line-by-line:
//!   `$('#id')`            -> `by_id("id")`
//!   `el.innerHTML = s`    -> `html(&el, &s)`
//!   `el.onclick = fn`     -> `on_click(&el, move |ev| { ... })`
//!   `el.classList.toggle` -> `cls(&el, "open", on)`
//!
//! Closures are kept alive by attaching them to the element itself (expando
//! `__ph`) so they are garbage collected together with the element.

use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{Document, Element, Event, HtmlElement, Window};
pub type El = Element;

pub fn win() -> Window {
    web_sys::window().expect("no window")
}
pub fn doc() -> Document {
    win().document().expect("no document")
}

pub fn by_id(id: &str) -> Option<Element> {
    doc().get_element_by_id(id)
}
pub fn by_id_or(id: &str) -> Element {
    by_id(id).unwrap_or_else(|| panic!("missing element #{id}"))
}
pub fn qs(sel: &str) -> Option<Element> {
    doc().query_selector(sel).ok().flatten()
}
pub fn qsa(sel: &str) -> Vec<Element> {
    let list = doc().query_selector_all(sel).ok();
    node_list_to_vec(list)
}
pub fn qs_in(root: &Element, sel: &str) -> Option<Element> {
    root.query_selector(sel).ok().flatten()
}
pub fn qsa_in(root: &Element, sel: &str) -> Vec<Element> {
    let list = root.query_selector_all(sel).ok();
    node_list_to_vec(list)
}
fn node_list_to_vec(list: Option<web_sys::NodeList>) -> Vec<Element> {
    let mut out = Vec::new();
    if let Some(l) = list {
        for i in 0..l.length() {
            if let Some(n) = l.item(i) {
                if let Ok(e) = n.dyn_into::<Element>() {
                    out.push(e);
                }
            }
        }
    }
    out
}

/// `el.innerHTML = s`
pub fn html(el: &Element, s: &str) {
    el.set_inner_html(s);
}
/// `el.innerHTML`
pub fn get_html(el: &Element) -> String {
    el.inner_html()
}
/// `el.textContent = s`
pub fn text(el: &Element, s: &str) {
    el.set_text_content(Some(s));
}
/// `el.textContent || ''`
pub fn get_text(el: &Element) -> String {
    el.text_content().unwrap_or_default()
}
/// `.value` of input / textarea / select (any element carrying a `value` prop).
pub fn val(el: &Element) -> String {
    match js_sys::Reflect::get(el, &JsValue::from_str("value")) {
        Ok(v) => v.as_string().unwrap_or_default(),
        Err(_) => String::new(),
    }
}
pub fn set_val(el: &Element, v: &str) {
    let _ = js_sys::Reflect::set(el, &JsValue::from_str("value"), &JsValue::from_str(v));
}
pub fn checked(el: &Element) -> bool {
    js_sys::Reflect::get(el, &JsValue::from_str("checked"))
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}
pub fn set_checked(el: &Element, on: bool) {
    let _ = js_sys::Reflect::set(el, &JsValue::from_str("checked"), &JsValue::from_bool(on));
}
pub fn disabled(el: &Element) -> bool {
    js_sys::Reflect::get(el, &JsValue::from_str("disabled"))
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}
pub fn set_disabled(el: &Element, on: bool) {
    let _ = js_sys::Reflect::set(el, &JsValue::from_str("disabled"), &JsValue::from_bool(on));
}

pub fn attr(el: &Element, k: &str, v: &str) {
    let _ = el.set_attribute(k, v);
}
pub fn get_attr(el: &Element, k: &str) -> Option<String> {
    el.get_attribute(k)
}
pub fn rm_attr(el: &Element, k: &str) {
    let _ = el.remove_attribute(k);
}
/// `el.dataset[key]` (key is the camelCase dataset name; kebab-case works too).
pub fn data(el: &Element, key: &str) -> String {
    if let Some(v) = el.get_attribute(&format!("data-{key}")) {
        return v;
    }
    // camelCase -> data-kebab-case fallback (`data-id` vs dataset.id; `callId` -> call-id)
    let kebab: String = key
        .chars()
        .flat_map(|c| {
            if c.is_ascii_uppercase() {
                vec!['-', c.to_ascii_lowercase()]
            } else {
                vec![c]
            }
        })
        .collect();
    el.get_attribute(&format!("data-{kebab}")).unwrap_or_default()
}
pub fn set_data(el: &Element, key: &str, v: &str) {
    let _ = el.set_attribute(&format!("data-{key}"), v);
}

/// `el.classList.toggle(c, on)`
pub fn cls(el: &Element, c: &str, on: bool) {
    let _ = el.class_list().toggle_with_force(c, on);
}
pub fn add_cls(el: &Element, c: &str) {
    let _ = el.class_list().add_1(c);
}
pub fn rm_cls(el: &Element, c: &str) {
    let _ = el.class_list().remove_1(c);
}
pub fn has_cls(el: &Element, c: &str) -> bool {
    el.class_list().contains(c)
}

/// `el.hidden = h`
pub fn set_hidden(el: &Element, h: bool) {
    if h {
        let _ = el.set_attribute("hidden", "");
    } else {
        let _ = el.remove_attribute("hidden");
    }
}
pub fn show(el: &Element) {
    set_hidden(el, false);
}
pub fn hide(el: &Element) {
    set_hidden(el, true);
}
pub fn is_hidden(el: &Element) -> bool {
    el.has_attribute("hidden")
}

/// `el.style.setProperty(prop, val)` — `prop` is a CSS property name (`--accent`, `background-image`, ...).
pub fn style(el: &Element, prop: &str, val: &str) {
    if let Some(html_el) = el.dyn_ref::<HtmlElement>() {
        let _ = html_el.style().set_property(prop, val);
    } else {
        // SVG / non-HTMLElement elements also expose `.style`
        if let Ok(style) = js_sys::Reflect::get(el, &JsValue::from_str("style")) {
            if let Ok(style) = style.dyn_into::<web_sys::CssStyleDeclaration>() {
                let _ = style.set_property(prop, val);
            }
        }
    }
}
pub fn style_rm(el: &Element, prop: &str) {
    if let Some(html_el) = el.dyn_ref::<HtmlElement>() {
        let _ = html_el.style().remove_property(prop);
    } else if let Ok(style) = js_sys::Reflect::get(el, &JsValue::from_str("style")) {
        if let Ok(style) = style.dyn_into::<web_sys::CssStyleDeclaration>() {
            let _ = style.remove_property(prop);
        }
    }
}

pub fn body() -> Element {
    doc().body().expect("no body").into()
}
pub fn root_el() -> Element {
    doc().document_element().expect("no html element")
}
pub fn body_cls(c: &str, on: bool) {
    cls(&body(), c, on);
}
pub fn body_has_cls(c: &str) -> bool {
    has_cls(&body(), c)
}

/// Keep a JS closure alive for as long as `el` is alive.
fn keep_handler<T: wasm_bindgen::closure::WasmClosure + ?Sized>(el: &Element, cb: Closure<T>) {
    let key = JsValue::from_str("__ph");
    let arr: js_sys::Array = match js_sys::Reflect::get(el, &key) {
        Ok(v) if !v.is_undefined() && !v.is_null() => js_sys::Array::from(&v),
        _ => {
            let a = js_sys::Array::new();
            let _ = js_sys::Reflect::set(el, &key, &a);
            a
        }
    };
    arr.push(&cb.into_js_value());
}

/// `el.onclick = fn` (replaces any previous handler; closure lives with the element).
pub fn on_click<F: Fn(Event) + 'static>(el: &Element, f: F) {
    let cb = Closure::<dyn Fn(Event)>::new(f);
    let _ = js_sys::Reflect::set(el, &JsValue::from_str("onclick"), cb.as_ref());
    keep_handler(el, cb);
}
/// `el.onclick = () => f()` — sugar for handlers that ignore the event.
pub fn on_click0<F: Fn() + 'static>(el: &Element, f: F) {
    on_click(el, move |_ev| f());
}
/// `el.onclick = null`
pub fn clear_click(el: &Element) {
    let _ = js_sys::Reflect::set(el, &JsValue::from_str("onclick"), &JsValue::NULL);
}

/// `el.addEventListener(ev, fn)` (kept alive with the element).
pub fn on_event<F: Fn(Event) + 'static>(el: &Element, ev: &str, f: F) {
    let cb = Closure::<dyn Fn(Event)>::new(f);
    let _ = el.add_event_listener_with_callback(ev, cb.as_ref().unchecked_ref());
    keep_handler(el, cb);
}
/// `el.addEventListener('click', fn)` (does NOT replace `.onclick`).
pub fn listen_click<F: Fn(Event) + 'static>(el: &Element, f: F) {
    on_event(el, "click", f);
}
/// `el.addEventListener('input', () => f(el.value))`
pub fn on_input<F: Fn(String) + 'static>(el: &Element, f: F) {
    let el2 = el.clone();
    on_event(el, "input", move |_| f(val(&el2)));
}
/// `el.addEventListener('change', () => f(el.value))`
pub fn on_change<F: Fn(String) + 'static>(el: &Element, f: F) {
    let el2 = el.clone();
    on_event(el, "change", move |_| f(val(&el2)));
}
/// `el.addEventListener('keydown', fn)`
pub fn on_keydown<F: Fn(web_sys::KeyboardEvent) + 'static>(el: &Element, f: F) {
    let cb = Closure::<dyn Fn(web_sys::KeyboardEvent)>::new(f);
    let _ = el.add_event_listener_with_callback("keydown", cb.as_ref().unchecked_ref());
    keep_handler(el, cb);
}

/// Event delegation: `root.addEventListener(event, ev => { const m = ev.target.closest(sel); if (m) f(m, ev) })`.
pub fn delegate<F: Fn(Element, Event) + 'static>(root: &Element, selector: &'static str, event: &str, f: F) {
    let cb = Closure::<dyn Fn(Event)>::new(move |ev: Event| {
        if let Some(t) = target_el(&ev) {
            if let Some(m) = closest(&t, selector) {
                f(m, ev);
            }
        }
    });
    let _ = root.add_event_listener_with_callback(event, cb.as_ref().unchecked_ref());
    keep_handler(root, cb);
}

pub fn target_el(ev: &Event) -> Option<Element> {
    ev.target().and_then(|t| t.dyn_into::<Element>().ok())
}
pub fn current_target_el(ev: &Event) -> Option<Element> {
    ev.current_target().and_then(|t| t.dyn_into::<Element>().ok())
}
pub fn closest(el: &Element, sel: &str) -> Option<Element> {
    el.closest(sel).ok().flatten()
}
pub fn contains(parent: &Element, child: &Element) -> bool {
    parent.contains(Some(child))
}
pub fn key_of(ev: &Event) -> String {
    ev.dyn_ref::<web_sys::KeyboardEvent>()
        .map(|k| k.key())
        .unwrap_or_default()
}
pub fn kbd(ev: &Event) -> Option<&web_sys::KeyboardEvent> {
    ev.dyn_ref::<web_sys::KeyboardEvent>()
}
pub fn prevent(ev: &Event) {
    ev.prevent_default();
}
pub fn stop(ev: &Event) {
    ev.stop_propagation();
}
pub fn focus(el: &Element) {
    if let Some(h) = el.dyn_ref::<HtmlElement>() {
        let _ = h.focus();
    } else {
        if let Ok(f) = js_sys::Reflect::get(el, &JsValue::from_str("focus")) {
            if let Ok(f) = f.dyn_into::<js_sys::Function>() {
                let _ = f.call0(el);
            }
        }
    }
}
pub fn blur(el: &Element) {
    if let Some(h) = el.dyn_ref::<HtmlElement>() {
        let _ = h.blur();
    }
}
pub fn select_all(el: &Element) {
    if let Some(i) = el.dyn_ref::<web_sys::HtmlInputElement>() {
        let _ = i.select();
    } else if let Some(t) = el.dyn_ref::<web_sys::HtmlTextAreaElement>() {
        let _ = t.select();
    }
}

pub fn create(tag: &str) -> Element {
    doc().create_element(tag).expect("create_element")
}
pub fn append(parent: &Element, child: &Element) {
    let _ = parent.append_child(child);
}
pub fn remove(el: &Element) {
    if let Some(p) = el.parent_node() {
        let _ = p.remove_child(el);
    }
}
pub fn parent(el: &Element) -> Option<Element> {
    el.parent_element()
}
pub fn first_child(el: &Element) -> Option<Element> {
    el.first_element_child()
}
pub fn children(el: &Element) -> Vec<Element> {
    let mut out = Vec::new();
    let mut cur = el.first_element_child();
    while let Some(c) = cur {
        cur = c.next_element_sibling();
        out.push(c);
    }
    out
}
pub fn next_sibling(el: &Element) -> Option<Element> {
    el.next_element_sibling()
}
pub fn prev_sibling(el: &Element) -> Option<Element> {
    el.previous_element_sibling()
}
pub fn active_element() -> Option<Element> {
    doc().active_element()
}
pub fn set_title(el: &Element, s: &str) {
    attr(el, "title", s);
}
pub fn scroll_top(el: &Element) -> f64 {
    let v = js_sys::Reflect::get(el, &JsValue::from_str("scrollTop")).unwrap_or(JsValue::from_f64(0.0));
    v.as_f64().unwrap_or(0.0)
}
pub fn set_scroll_top(el: &Element, v: f64) {
    let _ = js_sys::Reflect::set(el, &JsValue::from_str("scrollTop"), &JsValue::from_f64(v));
}
pub fn scroll_height(el: &Element) -> f64 {
    js_sys::Reflect::get(el, &JsValue::from_str("scrollHeight"))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0)
}
pub fn client_height(el: &Element) -> f64 {
    js_sys::Reflect::get(el, &JsValue::from_str("clientHeight"))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0)
}
/// `el.scrollIntoView({block})`
pub fn scroll_into_view(el: &Element, block: &str) {
    let opts = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&opts, &JsValue::from_str("block"), &JsValue::from_str(block));
    let f = js_sys::Reflect::get(el, &JsValue::from_str("scrollIntoView")).ok();
    if let Some(f) = f {
        if let Ok(f) = f.dyn_into::<js_sys::Function>() {
            let _ = f.call1(el, &opts);
        }
    }
}

// ------------------------------------------------------------------ JS globals

/// `window.X` read as string ('' if absent).
pub fn window_str(key: &str) -> String {
    js_sys::Reflect::get(&win(), &JsValue::from_str(key))
        .ok()
        .and_then(|v| v.as_string())
        .unwrap_or_default()
}
/// `!!window.X`
pub fn window_truthy(key: &str) -> bool {
    js_sys::Reflect::get(&win(), &JsValue::from_str(key))
        .map(|v| !v.is_undefined() && !v.is_null() && v != JsValue::FALSE)
        .unwrap_or(false)
}

// ------------------------------------------------------------------ storage

pub fn ls_get(key: &str) -> Option<String> {
    win().local_storage().ok().flatten().and_then(|s| s.get_item(key).ok().flatten())
}
pub fn ls_set(key: &str, val: &str) {
    if let Ok(Some(s)) = win().local_storage() {
        let _ = s.set_item(key, val);
    }
}
pub fn ls_rm(key: &str) {
    if let Ok(Some(s)) = win().local_storage() {
        let _ = s.remove_item(key);
    }
}
pub fn ss_get(key: &str) -> Option<String> {
    win().session_storage().ok().flatten().and_then(|s| s.get_item(key).ok().flatten())
}
pub fn ss_set(key: &str, val: &str) {
    if let Ok(Some(s)) = win().session_storage() {
        let _ = s.set_item(key, val);
    }
}

// ------------------------------------------------------------------ timers

pub fn now_ms() -> f64 {
    js_sys::Date::now()
}
/// Remove a `document` listener regardless of the capture flag it was registered with.
/// `removeEventListener` only matches the same `capture` value used on add, so capture-phase
/// document listeners (modal Esc handlers) otherwise stay attached after their Closure is dropped.
pub fn doc_off(ev: &str, f: &JsValue) {
    let fun: &js_sys::Function = f.unchecked_ref();
    let _ = doc().remove_event_listener_with_callback(ev, fun);
    let _ = doc().remove_event_listener_with_callback_and_bool(ev, fun, true);
}
pub fn set_timeout<F: FnOnce() + 'static>(ms: i32, f: F) -> i32 {
    let cb = Closure::once_into_js(f);
    win()
        .set_timeout_with_callback_and_timeout_and_arguments_0(cb.unchecked_ref(), ms)
        .unwrap_or(0)
}
pub fn clear_timeout(id: i32) {
    if id != 0 {
        let _ = win().clear_timeout_with_handle(id);
    }
}
pub fn set_interval<F: Fn() + 'static>(ms: i32, f: F) -> i32 {
    let cb = Closure::<dyn Fn()>::new(f);
    let id = win()
        .set_interval_with_callback_and_timeout_and_arguments_0(cb.as_ref().unchecked_ref(), ms)
        .unwrap_or(0);
    cb.forget();
    id
}
pub fn clear_interval(id: i32) {
    if id != 0 {
        let _ = win().clear_interval_with_handle(id);
    }
}
/// `requestAnimationFrame(f)`
pub fn raf<F: FnOnce() + 'static>(f: F) {
    let cb = Closure::once_into_js(f);
    let _ = win().request_animation_frame(cb.unchecked_ref());
}
/// `setTimeout(f, ms)` that can be cancelled; simple sugar.
pub fn later<F: FnOnce() + 'static>(ms: i32, f: F) -> i32 {
    set_timeout(ms, f)
}

/// `navigator.clipboard.writeText(text)` (returns a promise of success).
pub fn copy_to_clipboard(text: &str) -> js_sys::Promise {
    let nav = win().navigator();
    let cb = nav.clipboard();
    let _ = cb;
    cb.write_text(text)
}