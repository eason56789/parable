//! Port of legacy-js.txt 25705–26154: desktop shell wiring.
//!
//! 窗口控制键（min/max/close）、毛玻璃背板（截图协程 + 长轮询位移）、
//! 关闭窗口确认弹窗、触屏拖动窗口、挂机内存裁剪（`armIdleTrim`）。
//! 浏览器环境（无 `__PARABLE_DESKTOP`）整体跳过桌面壳接线，仅挂 idle-trim 监听。

use crate::api;
use crate::dom;
use crate::i18n;
use crate::settings;
use crate::state;
use js_sys::{Array, Function, Object, Promise, Reflect};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{AddEventListenerOptions, Element, HtmlImageElement, KeyboardEvent, PointerEvent, Touch, TouchEvent, TouchList};

// ------------------------------------------------------------------ state

crate::gcell!(g_shotting: bool = false);
crate::gcell!(g_hid: bool = false);
crate::gcell!(g_native: bool = false);
crate::gcell!(g_kick_res: Vec<Function> = Vec::new());
crate::gcell!(g_cap: Option<Rect> = None);
crate::gcell!(g_win: Option<Rect> = None);
crate::gcell!(g_last_shot: f64 = 0.0);
crate::gcell!(g_pos: Option<Pos> = None);
crate::gcell!(g_cleared: bool = true);
crate::gcell!(g_native_ready_promise: Option<Promise> = None);
crate::gcell!(g_native_ready_resolve: Option<Function> = None);
crate::gcell!(close_dlg_key: Option<Function> = None);
crate::gcell!(touch_drag: Option<TouchDrag> = None);
crate::gcell!(touch_raf: i32 = 0);
crate::gcell!(idle_trim_timer: i32 = 0);

#[derive(Clone, Copy, Default)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

#[derive(Clone, Copy, Default)]
struct Pos {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    t: f64,
    vx: f64,
    vy: f64,
}

#[derive(Clone, Copy)]
struct TouchDrag {
    id: i32,
    x: f64,
    y: f64,
    cur_x: f64,
    cur_y: f64,
    moved: bool,
    started: bool,
    scale: f64,
}

// ------------------------------------------------------------------ helpers

fn global() -> JsValue {
    js_sys::global().into()
}

fn js_get(v: &JsValue, key: &str) -> JsValue {
    Reflect::get(v, &JsValue::from_str(key)).unwrap_or(JsValue::UNDEFINED)
}

fn js_f64(v: &JsValue) -> f64 {
    v.as_f64().unwrap_or(0.0)
}

/// `window.__TAURI_INTERNALS__.invoke(cmd, args)` — returns the raw Promise if present.
fn tauri_invoke(cmd: &str, args: Option<&JsValue>) -> Option<Promise> {
    let internals = Reflect::get(&global(), &JsValue::from_str("__TAURI_INTERNALS__")).ok()?;
    if internals.is_undefined() || internals.is_null() {
        return None;
    }
    let invoke = Reflect::get(&internals, &JsValue::from_str("invoke")).ok()?;
    if invoke.is_undefined() || invoke.is_null() {
        return None;
    }
    let arr = Array::new();
    arr.push(&JsValue::from_str(cmd));
    arr.push(&args.cloned().unwrap_or(JsValue::UNDEFINED));
    let res = Reflect::apply(invoke.unchecked_ref::<Function>(), &internals, &arr).ok()?;
    if res.is_object() {
        Some(Promise::from(res))
    } else {
        None
    }
}

/// Fire-and-forget invoke with `.catch(() => {})` (legacy tolerant form).
fn invoke_catch(cmd: &str, args: Option<&JsValue>) {
    let Some(p) = tauri_invoke(cmd, args) else { return };
    let Some(catch) = Reflect::get(&p, &JsValue::from_str("catch")).ok() else { return };
    if catch.is_undefined() || catch.is_null() {
        return;
    }
    let noop = Closure::wrap(Box::new(|| {}) as Box<dyn Fn()>);
    let arr = Array::new();
    arr.push(noop.as_ref().unchecked_ref());
    let _ = Reflect::apply(catch.unchecked_ref::<Function>(), &p, &arr);
    noop.forget();
}

fn listen_doc(ev: &str, capture: bool, passive: bool, f: impl Fn() + 'static) {
    listen_doc_ev(ev, capture, passive, move |_e: web_sys::Event| f());
}

fn listen_doc_ev<F: Fn(web_sys::Event) + 'static>(ev: &str, capture: bool, passive: bool, f: F) {
    let cb = Closure::<dyn Fn(web_sys::Event)>::new(f);
    let opts = AddEventListenerOptions::new();
    opts.set_capture(capture);
    opts.set_passive(passive);
    let _ = dom::doc().add_event_listener_with_callback_and_add_event_listener_options(
        ev,
        cb.as_ref().unchecked_ref(),
        &opts,
    );
    cb.forget();
}

fn listen_win(ev: &str, capture: bool, passive: bool, f: impl Fn() + 'static) {
    let cb = Closure::<dyn Fn(web_sys::Event)>::new(move |_e: web_sys::Event| f());
    let opts = AddEventListenerOptions::new();
    opts.set_capture(capture);
    opts.set_passive(passive);
    let _ = dom::win().add_event_listener_with_callback_and_add_event_listener_options(
        ev,
        cb.as_ref().unchecked_ref(),
        &opts,
    );
    cb.forget();
}

// ------------------------------------------------------------------ glass panel

/// 物理像素 / CSS 像素比（高 DPI 下两者不等）。
fn g_k() -> f64 {
    js_get(&dom::win(), "devicePixelRatio").as_f64().unwrap_or(1.0)
}

fn g_kick() {
    let ws = g_kick_res();
    set_g_kick_res(Vec::new());
    for r in ws {
        let _ = r.call0(&JsValue::UNDEFINED);
    }
}

async fn g_idle() {
    let p = Promise::new(&mut |resolve, _rej| {
        with_g_kick_res(|v| v.push(resolve));
    });
    let _ = JsFuture::from(p).await;
}

fn g_shift(dx: f64, dy: f64) {
    let Some(img) = dom::by_id("bg-img") else { return };
    let v = format!("translate3d({}px,{}px,0)", -dx, -dy);
    let gv = js_get(&img, "__gv").as_string().unwrap_or_default();
    if v != gv {
        let _ = Reflect::set(&img, &JsValue::from_str("__gv"), &JsValue::from_str(&v));
        dom::style(&img, "transform", &v);
    }
}

fn g_layout() {
    let Some(img) = dom::by_id("bg-img") else { return };
    let Some(cap) = g_cap() else { return };
    let Some(win) = g_win() else { return };
    dom::style(&img, "inset", "auto");
    dom::style(&img, "left", &format!("{}px", cap.x - win.x));
    dom::style(&img, "top", &format!("{}px", cap.y - win.y));
    dom::style(&img, "width", &format!("{}px", cap.w));
    dom::style(&img, "height", &format!("{}px", cap.h));
    dom::style(&img, "background-size", "100% 100%");
    dom::style(&img, "background-position", "0 0");
    dom::style(&img, "opacity", "1");
    let s = settings::s();
    let filter = if s.blur_off {
        format!("brightness({}%)", s.bg_bright.clamp(20.0, 200.0) as i32)
    } else {
        "blur(22px) saturate(1.15)".to_string()
    };
    dom::style(&img, "filter", &filter);
}

fn g_clear() {
    if g_cleared() && g_cap().is_none() {
        return;
    }
    set_g_cleared(true);
    set_g_cap(None);
    set_g_win(None);
    let Some(img) = dom::by_id("bg-img") else { return };
    dom::style(&img, "background-image", "");
    dom::style(&img, "opacity", "");
    dom::style(&img, "filter", "");
    dom::style(&img, "transform", "none");
    let _ = Reflect::set(&img, &JsValue::from_str("__gv"), &JsValue::from_str(""));
    dom::style(&img, "inset", "");
    dom::style(&img, "left", "");
    dom::style(&img, "top", "");
    dom::style(&img, "width", "");
    dom::style(&img, "height", "");
    dom::style(&img, "background-size", "");
    dom::style(&img, "background-position", "");
    // 交回 applyBg：有自定义底图就把图重新铺上，没有就铺纯色。
    settings::apply_bg();
}

async fn decode_pre(pre: &HtmlImageElement) {
    let decode = js_get(pre, "decode");
    if !decode.is_undefined() && !decode.is_null() {
        let arr = Array::new();
        if let Ok(p) = Reflect::apply(decode.unchecked_ref::<Function>(), pre, &arr) {
            if p.is_object() {
                let _ = JsFuture::from(Promise::from(p)).await;
            }
        }
    } else {
        // 老 WebView2 没有 decode()：退回 onload/onerror 承诺。
        let p = Promise::new(&mut |resolve, reject| {
            let onload = Closure::once_into_js(move || {
                let _ = resolve.call0(&JsValue::UNDEFINED);
            });
            let onerror = Closure::once_into_js(move || {
                let _ = reject.call0(&JsValue::UNDEFINED);
            });
            let _ = Reflect::set(pre, &JsValue::from_str("onload"), &onload);
            let _ = Reflect::set(pre, &JsValue::from_str("onerror"), &onerror);
        });
        let _ = JsFuture::from(p).await;
    }
}

async fn g_shot() {
    if g_shotting() || g_native() || g_hid() || dom::doc().hidden() || !dom::body_has_cls("glass") {
        return;
    }
    set_g_shotting(true);
    let work = async {
        let Some(p) = tauri_invoke("glass_shot", None) else { return };
        let Ok(r) = JsFuture::from(p).await else { return };
        if r.is_null() || r.is_undefined() {
            return;
        }
        let Some(layer) = dom::by_id("bg") else { return };
        let Some(img) = dom::by_id("bg-img") else { return };
        dom::style(&layer, "background", "transparent");
        let root = Array::from(&r);
        let url = root.get(2).as_string().unwrap_or_default();
        let gsrc = js_get(&img, "__gsrc").as_string().unwrap_or_default();
        if url != gsrc {
            let Ok(pre) = HtmlImageElement::new() else { return };
            let _ = Reflect::set(&pre, &JsValue::from_str("src"), &JsValue::from_str(&url));
            decode_pre(&pre).await;
            let _ = Reflect::set(&img, &JsValue::from_str("__gsrc"), &JsValue::from_str(&url));
        }
        let k = g_k();
        let a0 = Array::from(&root.get(0));
        let a1 = Array::from(&root.get(1));
        set_g_cap(Some(Rect {
            x: js_f64(&a0.get(0)) / k,
            y: js_f64(&a0.get(1)) / k,
            w: js_f64(&a0.get(2)) / k,
            h: js_f64(&a0.get(3)) / k,
        }));
        set_g_win(Some(Rect {
            x: js_f64(&a1.get(0)) / k,
            y: js_f64(&a1.get(1)) / k,
            w: js_f64(&a1.get(2)) / k,
            h: js_f64(&a1.get(3)) / k,
        }));
        set_g_last_shot(dom::now_ms());
        g_layout();
        // 抓图这十几毫秒里窗口可能又动了一点，按最新采样直接摆到位。
        let (dx, dy) = match g_pos() {
            Some(pos) => match g_win() {
                Some(win) => (pos.x - win.x, pos.y - win.y),
                None => (0.0, 0.0),
            },
            None => (0.0, 0.0),
        };
        g_shift(dx, dy);
    };
    work.await;
    set_g_shotting(false);
}

fn g_shot_spawn() {
    api::spawn(async { g_shot().await });
}

fn g_draw() {
    if g_native() {
        return; // 原生背板自己会跟窗走
    }
    if !dom::body_has_cls("glass") {
        g_clear();
        return;
    }
    set_g_cleared(false);
    let Some(pos) = g_pos() else { return };
    let Some(cap) = g_cap() else {
        g_shot_spawn();
        return;
    };
    let Some(win) = g_win() else {
        g_shot_spawn();
        return;
    };
    if (pos.w - win.w).abs() > 0.5 || (pos.h - win.h).abs() > 0.5 {
        g_shot_spawn();
        return;
    }
    let dx = pos.x - win.x;
    let dy = pos.y - win.y;
    g_shift(dx, dy);
    let pad_x = (cap.w - win.w) / 2.0;
    let pad_y = (cap.h - win.h) / 2.0;
    let far = dx.abs() > pad_x * 0.9 || dy.abs() > pad_y * 0.9;
    let moving = pos.vx.abs() + pos.vy.abs() > 30.0;
    let stale = dom::now_ms() - g_last_shot() > if moving { 420.0 } else { 2600.0 };
    if far || stale {
        g_shot_spawn();
    }
}

async fn g_native_ready() {
    let mut native = false;
    if let Some(p) = tauri_invoke("glass_native", None) {
        if let Ok(v) = JsFuture::from(p).await {
            native = !v.is_null() && !v.is_undefined() && v != JsValue::FALSE;
        }
    }
    set_g_native(native);
    let _ = Reflect::set(&global(), &JsValue::from_str("__parableGlassNative"), &JsValue::from_bool(native));
    if native {
        settings::apply_bg();
    }
}

async fn g_watch() {
    if let Some(p) = g_native_ready_promise() {
        let _ = JsFuture::from(p).await;
    }
    let mut quick = true; // 启动/恢复后第一次立刻取位置，不等长轮询超时
    loop {
        // 原生 Acrylic 在实时合成：截图协程完全待命，零轮询、零抓图。
        if g_native() {
            if g_cap().is_some() || !g_cleared() {
                g_clear();
            }
            g_idle().await;
            quick = true;
            continue;
        }
        // 毛玻璃关掉、窗口隐藏/最小化：停在事件等待上。
        if !dom::body_has_cls("glass") {
            g_clear();
            g_idle().await;
            quick = true;
            continue;
        }
        if g_hid() || dom::doc().hidden() {
            g_idle().await;
            quick = true;
            continue;
        }
        let args = Object::new();
        let _ = Reflect::set(
            &args,
            &JsValue::from_str("timeout"),
            &JsValue::from_f64(if quick { 0.0 } else { 900.0 }),
        );
        match tauri_invoke("glass_pos_wait", Some(&args)) {
            Some(p) => match JsFuture::from(p).await {
                Ok(v) => {
                    quick = false;
                    if g_hid() || dom::doc().hidden() {
                        quick = true;
                        continue;
                    }
                    if !v.is_null() && !v.is_undefined() {
                        let k = g_k();
                        let a = Array::from(&v);
                        let t = dom::now_ms();
                        let mut cur = Pos {
                            x: js_f64(&a.get(0)) / k,
                            y: js_f64(&a.get(1)) / k,
                            w: js_f64(&a.get(2)) / k,
                            h: js_f64(&a.get(3)) / k,
                            t,
                            vx: 0.0,
                            vy: 0.0,
                        };
                        if let Some(prev) = g_pos() {
                            let dt = t - prev.t;
                            if dt > 0.2 && dt < 60.0 {
                                let cl = |v: f64| v.max(-2500.0).min(2500.0);
                                cur.vx = cl(((cur.x - prev.x) * 1000.0) / dt);
                                cur.vy = cl(((cur.y - prev.y) * 1000.0) / dt);
                            }
                        }
                        set_g_pos(Some(cur));
                        g_draw();
                    }
                }
                Err(_) => {
                    quick = true;
                    crate::util::sleep(400).await;
                }
            },
            None => {
                quick = true;
                crate::util::sleep(400).await;
            }
        }
    }
}

// ------------------------------------------------------------------ close dialog

fn hide_close_ask() {
    let Some(dlg) = dom::by_id("closem") else { return };
    if !dom::has_cls(&dlg, "open") {
        return;
    }
    dom::rm_cls(&dlg, "open");
    if let Some(k) = close_dlg_key() {
        let _ = dom::doc().remove_event_listener_with_callback("keydown", &k);
        set_close_dlg_key(None);
    }
}

fn do_close_action(act: &str) {
    hide_close_ask();
    let cmd = if act == "quit" { "app_quit" } else { "app_hide" };
    invoke_catch(cmd, None);
}

fn open_close_ask() {
    let Some(dlg) = dom::by_id("closem") else { return };
    if dom::has_cls(&dlg, "open") {
        return;
    }
    let set_txt = |id: &str, key: &str| {
        if let Some(el) = dom::by_id(id) {
            dom::text(&el, &i18n::t(key));
        }
    };
    set_txt("clsm-t", "clsm_title");
    set_txt("clsm-d", "clsm_desc");
    set_txt("clsm-bg-t", "clsm_bg");
    set_txt("clsm-bg-d", "clsm_bg_d");
    set_txt("clsm-quit-t", "clsm_quit");
    set_txt("clsm-quit-d", "clsm_quit_d");
    set_txt("clsm-remember-t", "clsm_remember");
    set_txt("clsm-cancel", "clsm_cancel");
    if let Some(cb) = dom::by_id("clsm-remember") {
        dom::set_checked(&cb, false);
    }
    dom::add_cls(&dlg, "open");

    let dlg_k = dlg.clone();
    let key = Closure::wrap(Box::new(move |e: KeyboardEvent| {
        match e.key().as_str() {
            "Escape" => {
                e.prevent_default();
                e.stop_immediate_propagation();
                hide_close_ask();
            }
            "Tab" => {
                let fs: Vec<Element> = dom::qsa_in(&dlg_k, "button,input")
                    .into_iter()
                    .filter(|n| !dom::disabled(n))
                    .collect();
                if fs.is_empty() {
                    return;
                }
                e.prevent_default();
                let ae = dom::active_element();
                let i = ae
                    .and_then(|a| fs.iter().position(|n| dom::contains(n, &a)))
                    .unwrap_or(0);
                let len = fs.len();
                let step = if e.shift_key() { -1 } else { 1 };
                let idx = (((i as i32 + step).rem_euclid(len as i32)) as usize) % len;
                dom::focus(&fs[idx]);
            }
            _ => {}
        }
    }) as Box<dyn Fn(KeyboardEvent)>);
    let f: Function = key.as_ref().unchecked_ref::<Function>().clone();
    let opts = AddEventListenerOptions::new();
    opts.set_capture(true);
    let _ = dom::doc().add_event_listener_with_callback_and_add_event_listener_options(
        "keydown",
        &f,
        &opts,
    );
    set_close_dlg_key(Some(f));
    key.forget();

    let bg = dom::by_id("clsm-bg");
    dom::set_timeout(30, move || {
        if let Some(b) = bg {
            dom::focus(&b);
        }
    });
}

fn request_close() {
    let act = settings::s().close_action;
    if act == "background" || act == "quit" {
        do_close_action(&act);
        return;
    }
    open_close_ask();
}

fn bind_close_dialog() {
    let Some(dlg) = dom::by_id("closem") else { return };
    for b in dom::qsa(".clsm-opt") {
        let b2 = b.clone();
        let b3 = b2.clone();
        dom::on_click(&b2, move |_| {
            let act = if dom::data(&b3, "ca") == "quit" { "quit" } else { "background" };
            if let Some(cb) = dom::by_id("clsm-remember") {
                if dom::checked(&cb) {
                    settings::set_s(|s| s.close_action = act.to_string());
                    settings::save_local();
                }
            }
            do_close_action(act);
        });
    }
    if let Some(c) = dom::by_id("clsm-cancel") {
        dom::on_click0(&c, hide_close_ask);
    }
    let dlg2 = dlg.clone();
    let dlg3 = dlg2.clone();
    dom::on_event(&dlg2, "click", move |ev| {
        if dom::target_el(&ev).map(|t| t == dlg3).unwrap_or(false) {
            hide_close_ask();
        }
    });
    if let Some(x) = dom::by_id("wc-x") {
        dom::on_click0(&x, request_close);
    }
    let req = Closure::wrap(Box::new(|| request_close()) as Box<dyn Fn()>);
    let _ = Reflect::set(&global(), &JsValue::from_str("__parableCloseRequest"), req.as_ref());
    req.forget();
}

fn bind_max_button() {
    let Some(btn) = dom::by_id("wc-max") else { return };
    let upd = move || {
        let win = dom::win();
        let iw = win.inner_width().ok().and_then(|v| v.as_f64()).unwrap_or(0.0);
        let ih = win.inner_height().ok().and_then(|v| v.as_f64()).unwrap_or(0.0);
        let (aw, ah) = win
            .screen()
            .ok()
            .map(|s| {
                (
                    s.avail_width().ok().unwrap_or(0) as f64,
                    s.avail_height().ok().unwrap_or(0) as f64,
                )
            })
            .unwrap_or((iw, ih));
        // 宽松阈值：最大化后视口仍会被系统边框内缩几像素。
        let maxed = iw > aw - 40.0 || ih > ah - 40.0;
        let _ = btn.set_text_content(Some(if maxed { "\u{E923}" } else { "\u{E922}" }));
        let zh = settings::s().lang == "zh";
        let title = if maxed {
            if zh { "还原" } else { "Restore" }
        } else {
            if zh { "最大化" } else { "Maximize" }
        };
        dom::attr(&btn, "title", title);
    };
    upd();
    listen_win("resize", false, false, upd);
}

// ------------------------------------------------------------------ touch drag

const DRAG_SEL: &str = "[data-tauri-drag-region]";
const NO_DRAG: &str = "button,a,input,textarea,select,[role=\"button\"],[contenteditable=\"true\"]";

fn in_drag_region(el: Option<Element>) -> Option<Element> {
    let el = el?;
    let region = dom::closest(&el, DRAG_SEL)?;
    if dom::closest(&el, NO_DRAG).is_some() {
        return None;
    }
    Some(region)
}

fn start_touch_drag(id: i32, sx: f64, sy: f64) {
    set_touch_drag(Some(TouchDrag {
        id,
        x: sx,
        y: sy,
        cur_x: sx,
        cur_y: sy,
        moved: false,
        started: false,
        scale: g_k(),
    }));
}

fn touch_drag_pump() {
    set_touch_raf(0);
    let Some(d) = touch_drag() else { return };
    if !d.started {
        return;
    }
    let args = Object::new();
    let _ = Reflect::set(&args, &JsValue::from_str("sx"), &JsValue::from_f64(d.cur_x));
    let _ = Reflect::set(&args, &JsValue::from_str("sy"), &JsValue::from_f64(d.cur_y));
    let _ = Reflect::set(&args, &JsValue::from_str("scale"), &JsValue::from_f64(d.scale));
    invoke_catch("touch_drag_move", Some(&args));
    if touch_drag().is_some() {
        let cb = Closure::once_into_js(touch_drag_pump);
        if let Ok(id) = dom::win().request_animation_frame(cb.unchecked_ref()) {
            set_touch_raf(id);
        }
    }
}

fn move_touch_drag(nx: f64, ny: f64) {
    let Some(mut d) = touch_drag() else { return };
    d.cur_x = nx;
    d.cur_y = ny;
    let dx = nx - d.x;
    let dy = ny - d.y;
    if !d.moved && (dx * dx + dy * dy).sqrt() < 5.0 {
        set_touch_drag(Some(d));
        return;
    }
    if !d.started {
        d.moved = true;
        d.started = true;
        let args = Object::new();
        let _ = Reflect::set(&args, &JsValue::from_str("sx"), &JsValue::from_f64(d.x));
        let _ = Reflect::set(&args, &JsValue::from_str("sy"), &JsValue::from_f64(d.y));
        invoke_catch("touch_drag_begin", Some(&args));
    }
    set_touch_drag(Some(d));
    if touch_raf() == 0 {
        let cb = Closure::once_into_js(touch_drag_pump);
        if let Ok(id) = dom::win().request_animation_frame(cb.unchecked_ref()) {
            set_touch_raf(id);
        }
    }
}

fn end_touch_drag(e: Option<&PointerEvent>) {
    let Some(d) = touch_drag() else { return };
    if let Some(e) = e {
        if e.pointer_id() != d.id {
            return;
        }
    }
    set_touch_drag(None);
    if touch_raf() != 0 {
        let _ = dom::win().cancel_animation_frame(touch_raf());
        set_touch_raf(0);
    }
}

fn touch_find(e: &TouchEvent) -> Option<Touch> {
    let Some(d) = touch_drag() else { return None };
    let list: TouchList = e.changed_touches();
    for i in 0..list.length() {
        if let Some(t) = list.item(i) {
            if t.identifier() == d.id {
                return Some(t);
            }
        }
    }
    None
}

fn bind_touch_drag() {
    listen_doc_ev("pointerdown", false, false, |ev: web_sys::Event| {
        let Some(p) = ev.dyn_ref::<PointerEvent>() else { return };
        if p.pointer_type() == "mouse" {
            return; // 鼠标交给原生 drag-region
        }
        if !p.is_primary() {
            return;
        }
        let Some(target) = dom::target_el(&ev) else { return };
        if in_drag_region(Some(target.clone())).is_none() {
            return;
        }
        ev.prevent_default();
        let cap = js_get(&target, "setPointerCapture");
        if !cap.is_undefined() && !cap.is_null() {
            let arr = Array::new();
            arr.push(&JsValue::from_f64(p.pointer_id() as f64));
            let _ = Reflect::apply(cap.unchecked_ref::<Function>(), &target, &arr);
        }
        start_touch_drag(p.pointer_id(), p.screen_x() as f64, p.screen_y() as f64);
    });

    listen_doc_ev("pointermove", false, true, |ev: web_sys::Event| {
        let Some(p) = ev.dyn_ref::<PointerEvent>() else { return };
        let Some(d) = touch_drag() else { return };
        if p.pointer_id() != d.id {
            return;
        }
        move_touch_drag(p.screen_x() as f64, p.screen_y() as f64);
    });

    let end = |ev: web_sys::Event| {
        let Some(p) = ev.dyn_ref::<PointerEvent>() else { return };
        end_touch_drag(Some(p));
    };
    listen_doc_ev("pointerup", false, true, end);
    listen_doc_ev("pointercancel", false, true, |ev: web_sys::Event| {
        let Some(p) = ev.dyn_ref::<PointerEvent>() else { return };
        end_touch_drag(Some(p));
    });

    // 极老 WebView2 没有 PointerEvent 时退回 touch 事件。
    let has_pe = !js_get(&global(), "PointerEvent").is_undefined();
    if !has_pe {
        listen_doc_ev("touchstart", false, false, |ev: web_sys::Event| {
            let Some(te) = ev.dyn_ref::<TouchEvent>() else { return };
            let Some(t) = te.changed_touches().item(0) else { return };
            let Some(target) = dom::target_el(&ev) else { return };
            if in_drag_region(Some(target)).is_none() {
                return;
            }
            ev.prevent_default();
            start_touch_drag(t.identifier(), t.screen_x() as f64, t.screen_y() as f64);
        });
        listen_doc_ev("touchmove", false, false, |ev: web_sys::Event| {
            let Some(te) = ev.dyn_ref::<TouchEvent>() else { return };
            let Some(t) = touch_find(te) else { return };
            ev.prevent_default();
            move_touch_drag(t.screen_x() as f64, t.screen_y() as f64);
        });
        let end_t = |ev: web_sys::Event| {
            let Some(te) = ev.dyn_ref::<TouchEvent>() else { return };
            if touch_find(te).is_none() {
                return;
            }
            set_touch_drag(None);
            if touch_raf() != 0 {
                let _ = dom::win().cancel_animation_frame(touch_raf());
                set_touch_raf(0);
            }
        };
        listen_doc_ev("touchend", false, true, end_t);
        listen_doc_ev("touchcancel", false, true, end_t);
    }
}

// ------------------------------------------------------------------ idle trim

/// 30s 无交互且当前不在生成中 → 让原生把进程树 working set 换出。
/// 浏览器环境无 `app_idle_trim`，安全跳过。
pub fn arm_idle_trim() {
    dom::clear_timeout(idle_trim_timer());
    let t = dom::set_timeout(30_000, || {
        if state::busy() || dom::doc().hidden() {
            return;
        }
        invoke_catch("app_idle_trim", None);
    });
    set_idle_trim_timer(t);
}

fn bind_idle_trim() {
    for ev in ["pointerdown", "keydown", "wheel", "touchstart", "input"] {
        listen_doc(ev, true, true, arm_idle_trim);
    }
    arm_idle_trim();
}

// ------------------------------------------------------------------ init

fn init_desktop() {
    dom::body_cls("desktop", true);
    dom::body_cls("glass", true);
    settings::apply_bg();

    // 原生 Acrylic 探测（一次性）；gWatch 等待它完成。
    let ready = Promise::new(&mut |resolve, _rej| {
        set_g_native_ready_resolve(Some(resolve));
    });
    set_g_native_ready_promise(Some(ready));
    api::spawn(async move {
        g_native_ready().await;
        if let Some(r) = g_native_ready_resolve() {
            let _ = r.call0(&JsValue::UNDEFINED);
        }
    });

    // 背板踢一脚：设置里切换毛玻璃时由 settings 侧调用。
    let kick = Closure::wrap(Box::new(|| g_kick()) as Box<dyn Fn()>);
    let _ = Reflect::set(&global(), &JsValue::from_str("__parableGlassKick"), kick.as_ref());
    kick.forget();

    let set_hidden = Closure::wrap(Box::new(|h: JsValue| {
        let nh = !h.is_null() && !h.is_undefined() && h != JsValue::FALSE;
        if nh == g_hid() {
            return;
        }
        set_g_hid(nh);
        if !nh {
            g_draw();
        }
        g_kick();
    }) as Box<dyn Fn(JsValue)>);
    let _ = Reflect::set(&global(), &JsValue::from_str("__parableSetHidden"), set_hidden.as_ref());
    set_hidden.forget();

    listen_doc("visibilitychange", false, false, || {
        if !dom::doc().hidden() {
            g_draw();
        }
        g_kick();
    });

    api::spawn(async { g_watch().await });
    listen_win("resize", false, false, g_shot_spawn);

    if let Some(b) = dom::by_id("wc-min") {
        dom::on_click0(&b, || invoke_catch("plugin:window|minimize", None));
    }
    if let Some(b) = dom::by_id("wc-max") {
        dom::on_click0(&b, || invoke_catch("plugin:window|internal_toggle_maximize", None));
    }

    bind_close_dialog();
    bind_max_button();
    bind_touch_drag();
}

pub fn init() {
    if dom::window_truthy("__PARABLE_DESKTOP") {
        init_desktop();
    }
    bind_idle_trim();
}
