//! Port of legacy-js.txt 21744–22549: side-pane browser panel
//! (nav / meta / screenshot / zoom / click / input / actions / presets / cookie import).

use crate::api;
use crate::dom::{self, El};
use crate::i18n;
use crate::icons;
use crate::ui_kit;
use crate::util;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{KeyboardEvent, MouseEvent, WheelEvent};

// ---------------------------------------------------------------------------
// Module-level state (legacy top-level `let` / `const`)
// ---------------------------------------------------------------------------

crate::gcell!(spb_native: bool = false);

/// Per-tab browser state (legacy `tab.st` bag).
#[derive(Default)]
pub struct SpbState {
    pub url: String,
    /// meta title (legacy `st.title`)
    pub title: String,
    pub can_back: bool,
    pub can_forward: bool,
    pub ready: bool,
    pub viewport: Option<Value>,
    pub vp_user_at: f64,
    pub vp_sel: String,
    pub text_loaded: bool,
    pub text_busy: bool,
    pub zoom: String,
    pub resp_open: bool,
    pub shot_sig: Option<String>,
    pub shot_b64: Option<String>,
    pub shot_mime: String,
    pub shot_at: f64,
    pub natural: Option<(f64, f64)>,
    pub meta_gen: u32,
    pub shot_gen: u32,
    pub meta_t: i32,
    pub shot_t: i32,
    pub meta_err: u32,
    pub shot_err: u32,
    pub busy: bool,
    pub wv: String,
    /// wheel accumulator: x, y, px, py
    pub wheel: (f64, f64, f64, f64),
    pub wheel_t: i32,
    pub type_q: Rc<RefCell<VecDeque<Value>>>,
    pub type_running: Rc<RefCell<bool>>,
    pub menu_doc: Option<Closure<dyn Fn(web_sys::Event)>>,
}

impl SpbState {
    pub fn new() -> Rc<RefCell<Self>> {
        Rc::new(RefCell::new(SpbState {
            type_q: Rc::new(RefCell::new(VecDeque::new())),
            type_running: Rc::new(RefCell::new(false)),
            ..Default::default()
        }))
    }
}

/// Side-panel tab handle (legacy `{ id, kind, title, st }`).
pub struct SpbTab {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub st: Rc<RefCell<SpbState>>,
}

impl SpbTab {
    pub fn new(id: String, kind: String) -> Rc<SpbTab> {
        Rc::new(SpbTab {
            id,
            kind,
            title: String::new(),
            st: SpbState::new(),
        })
    }
}

/// Legacy `SPB_PRESETS` (desktop / tablet / phone).
fn preset_size(k: &str) -> Option<(f64, f64)> {
    match k {
        "desktop" => Some((1280.0, 800.0)),
        "tablet" => Some((834.0, 1112.0)),
        "phone" => Some((390.0, 844.0)),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Small DOM / JS-value helpers
// ---------------------------------------------------------------------------

fn prop(el: &El, k: &str) -> JsValue {
    js_sys::Reflect::get(el, &JsValue::from_str(k)).unwrap_or(JsValue::UNDEFINED)
}

fn prop_f64(el: &El, k: &str) -> f64 {
    prop(el, k).as_f64().unwrap_or(0.0)
}

fn prop_str(el: &El, k: &str) -> String {
    prop(el, k).as_string().unwrap_or_default()
}

/// Legacy `spbEl(q)`: query inside `#spbody`.
fn spb_el(q: &str) -> Option<El> {
    dom::by_id("spbody").and_then(|b| dom::qs_in(&b, q))
}

fn details_open(el: &El) -> bool {
    prop(el, "open").as_bool().unwrap_or(false)
}

fn set_details_open(el: &El, open: bool) {
    let _ = js_sys::Reflect::set(el, &JsValue::from_str("open"), &JsValue::from_bool(open));
}

fn focus_ime(el: &El) {
    let f = js_sys::Reflect::get(el, &JsValue::from_str("focus"))
        .ok()
        .and_then(|f| f.dyn_into::<js_sys::Function>().ok());
    if let Some(f) = f {
        let _ = f.call0(el);
    }
}

fn body_hidden() -> bool {
    dom::doc().hidden() || dom::body_has_cls("sp0")
}

fn set_img_src(img: &El, src: &str) {
    let _ = img.set_attribute("src", src);
}

// ---------------------------------------------------------------------------
// spbHost
// ---------------------------------------------------------------------------

/// Legacy `spbHost(u)`: URL host, falling back to the raw string.
pub fn spb_host(u: &str) -> String {
    match web_sys::Url::new(u) {
        Ok(url) => {
            let h = url.host();
            if h.is_empty() { u.to_string() } else { h }
        }
        Err(_) => u.to_string(),
    }
}

// ---------------------------------------------------------------------------
// spbPaneSize / spbPaneMatch / spbPresetBySize
// ---------------------------------------------------------------------------

/// Legacy `spbPaneSize()`: viewport size for the "fill" preset.
pub fn spb_pane_size() -> (f64, f64) {
    let Some(body) = dom::by_id("spbody") else { return (0.0, 0.0) };
    let Some(nav) = spb_el("#spb-nav") else { return (0.0, 0.0) };
    // Reserve 10px for the vertical scrollbar, otherwise the viewport is 10px wider.
    let w = (prop_f64(&body, "clientWidth") - 10.0).round();
    let h = (prop_f64(&body, "clientHeight") - prop_f64(&nav, "offsetHeight")).round();
    (w.max(320.0), h.max(240.0))
}

/// Legacy `spbPaneMatch(w, h)`.
pub fn spb_pane_match(w: f64, h: f64) -> bool {
    let (pw, ph) = spb_pane_size();
    pw > 0.0 && (pw - w).abs() <= 2.0 && (ph - h).abs() <= 2.0
}

/// Legacy `spbPresetBySize(w, h)`: preset name for a backend viewport size.
pub fn spb_preset_by_size(w: f64, h: f64) -> String {
    if spb_pane_match(w, h) {
        return "pane".to_string();
    }
    for (k, (pw, ph)) in [
        ("desktop", (1280.0, 800.0)),
        ("tablet", (834.0, 1112.0)),
        ("phone", (390.0, 844.0)),
    ] {
        if pw == w && ph == h {
            return k.to_string();
        }
    }
    String::new()
}

// ---------------------------------------------------------------------------
// spbTitle / spbHint
// ---------------------------------------------------------------------------

/// Legacy `spbTitle(tab, meta)`: follow the page title on the tab label only.
fn spb_title(tab: &SpbTab, meta: &Value) {
    let raw = util::vstr(meta, "title").trim().to_string();
    let host = if util::vstr(meta, "url").is_empty() {
        String::new()
    } else {
        spb_host(&util::vstr(meta, "url"))
    };
    let mut label = if !raw.is_empty() {
        raw
    } else if !host.is_empty() {
        host
    } else {
        i18n::t("sp_browser")
    };
    if label.chars().count() > 28 {
        label = label.chars().take(27).collect::<String>() + "…";
    }
    let selector = format!(".sptab[data-sp=\"{}\"] .t", tab.id);
    if let Some(root) = dom::by_id("sptl") {
        if let Some(el) = dom::qs_in(&root, &selector) {
            if dom::get_text(&el) != label {
                dom::text(&el, &label);
            }
        }
    }
}

/// Legacy `spbHint(tab, msg, isErr)`.
pub fn spb_hint(tab: &SpbTab, msg: Option<&str>, is_err: bool) {
    let Some(h) = spb_el("#spb-hint") else { return };
    let _ = tab;
    if is_err {
        dom::set_hidden(&h, false);
        dom::add_cls(&h, "err");
        if let Some(m) = msg {
            dom::text(&h, m);
        }
        return;
    }
    if let Some(m) = msg {
        dom::set_hidden(&h, false);
        dom::rm_cls(&h, "err");
        dom::text(&h, m);
        return;
    }
    // Normal state: take no bottom row; status only shows while loading / on error.
    dom::set_hidden(&h, true);
    dom::text(&h, "");
    dom::rm_cls(&h, "err");
}

// ---------------------------------------------------------------------------
// spbPaintMeta
// ---------------------------------------------------------------------------

/// Legacy `spbPaintMeta(tab, m)`: paste `/browser/meta` result onto the toolbar.
pub fn spb_paint_meta(tab: &Rc<SpbTab>, m: &Value) {
    if m.is_null() {
        return;
    }
    let prev;
    let url;
    let can_back;
    let can_forward;
    let ready;
    let vp: Option<Value>;
    {
        let mut st = tab.st.borrow_mut();
        prev = st.url.clone();
        url = util::vstr(m, "url");
        st.url = url.clone();
        st.title = util::vstr(m, "title");
        st.can_back = util::vbool(m, "canBack", false);
        st.can_forward = util::vbool(m, "canForward", false);
        st.ready = util::vbool(m, "ready", false);
        let mv = util::vget(m, "viewport");
        if !mv.is_null() && util::vnum(&mv, "width", 0.0) > 0.0 {
            st.viewport = Some(mv.clone());
        }
        vp = st.viewport.clone();
        // Backend emulation override is process-level: restore preset buttons from
        // the backend report, but do not overwrite within 1.2s of a user click.
        let locked_v = util::vget(m, "viewportLocked");
        if locked_v.is_boolean() && dom::now_ms() - st.vp_user_at > 1200.0 {
            let locked = util::vbool(m, "viewportLocked", false);
            if !(locked && st.vp_sel == "pane") {
                let hit = if locked {
                    let v = util::vget(m, "viewport");
                    spb_preset_by_size(util::vnum(&v, "width", 0.0), util::vnum(&v, "height", 0.0))
                } else {
                    "default".to_string()
                };
                st.vp_sel = if hit.is_empty() { "custom".to_string() } else { hit };
            }
        }
        can_back = st.can_back;
        can_forward = st.can_forward;
        ready = st.ready;
    }

    let loading = !url.is_empty() && !ready;
    if let Some(spin) = spb_el("#spb-load") {
        dom::set_hidden(&spin, !loading);
    }
    if let Some(b) = spb_el("#spb-back") {
        dom::set_disabled(&b, !can_back);
    }
    if let Some(f) = spb_el("#spb-fwd") {
        dom::set_disabled(&f, !can_forward);
    }
    if let Some(rl) = spb_el("#spb-rl") {
        dom::html(
            &rl,
            &if loading { icons::ic("x") } else { icons::ic("refresh") },
        );
        dom::attr(
            &rl,
            "title",
            &if loading {
                i18n::t("spb_stop")
            } else {
                i18n::t("spb_rl")
            },
        );
    }
    if let Some(inp) = spb_el("#spb-url") {
        let focused = dom::active_element().map(|a| a == inp).unwrap_or(false);
        if !focused && dom::val(&inp) != url {
            dom::set_val(&inp, &url);
        }
    }
    if let Some(sec) = spb_el("#spb-sec") {
        let https = url.starts_with("https:");
        let icon = if url.is_empty() {
            "globe"
        } else if https {
            "lock"
        } else {
            "globe"
        };
        dom::html(&sec, &icons::ic(icon));
        dom::cls(&sec, "warn", !url.is_empty() && !https);
        dom::attr(
            &sec,
            "title",
            &if url.is_empty() {
                String::new()
            } else if https {
                i18n::t("spb_secure")
            } else {
                i18n::t("spb_insecure")
            },
        );
    }
    // Page change: collapse the page text so the previous body doesn't hang below.
    if let Some(txt) = spb_el("#spb-text") {
        if prev != url {
            set_details_open(&txt, false);
            dom::set_hidden(&txt, true);
            if let Some(pre) = dom::qs_in(&txt, "pre") {
                dom::text(&pre, "");
            }
            tab.st.borrow_mut().text_loaded = false;
        }
    }
    let vp = vp.unwrap_or(Value::Null);
    let vw = util::vnum(&vp, "width", 0.0);
    if let Some(dim) = spb_el("#spb-dim") {
        let dim_txt = if vw > 0.0 {
            format!("{}×{}", vw as i64, util::vnum(&vp, "height", 0.0) as i64)
        } else {
            String::new()
        };
        dom::text(&dim, &dim_txt);
    }
    let preset = {
        let s = tab.st.borrow().vp_sel.clone();
        if s.is_empty() { "default".to_string() } else { s }
    };
    for b in dom::qsa(".spbchip") {
        dom::cls(&b, "on", dom::data(&b, "vp") == preset);
    }

    spb_title(tab, m);
    spb_hint(tab, None, false);
    if spb_native() {
        crate::sp_core::spb_apply_rect();
    }
}

// ---------------------------------------------------------------------------
// spbZoomApply
// ---------------------------------------------------------------------------

/// Legacy `spbZoomApply(tab)`: fit-width / fixed percentage; screenshot keeps raw pixels.
pub fn spb_zoom_apply(tab: &Rc<SpbTab>) {
    let Some(img) = spb_el("#spb-img") else { return };
    if dom::is_hidden(&img) {
        return;
    }
    let st = tab.st.borrow();
    let z = if st.zoom.is_empty() { "fit".to_string() } else { st.zoom.clone() };
    let vp = st.viewport.clone();
    let vp_w = vp.as_ref().map(|v| util::vnum(v, "width", 0.0));
    let vp_h = vp.as_ref().map(|v| util::vnum(v, "height", 0.0));

    if z == "fit" {
        dom::style(&img, "cursor", "crosshair");
        // "Fill" screenshot already matches the panel: fit 100% directly, no maxH margin.
        if st.vp_sel == "pane" {
            dom::style(&img, "width", "100%");
            dom::style(&img, "height", "auto");
            dom::style(&img, "maxWidth", "100%");
            return;
        }
        let nw0 = prop_f64(&img, "naturalWidth");
        let nh0 = prop_f64(&img, "naturalHeight");
        let nw = if nw0 > 0.0 {
            nw0
        } else {
            vp_w.filter(|x| *x > 0.0).unwrap_or(1280.0)
        };
        let nh = if nh0 > 0.0 {
            nh0
        } else {
            vp_h.filter(|x| *x > 0.0).unwrap_or(800.0)
        };
        let box_el = dom::by_id("spbody");
        let max_w = (box_el
            .as_ref()
            .map(|b| prop_f64(b, "clientWidth"))
            .unwrap_or(460.0)
            - 22.0)
            .max(240.0);
        let max_h = (box_el
            .as_ref()
            .map(|b| prop_f64(b, "clientHeight"))
            .unwrap_or(700.0)
            - 170.0)
            .max(320.0);
        // Portrait (phone/tablet): prefer a fully visible whole page; landscape: fill width.
        if nh >= nw {
            let h = nh.min(max_h).min((max_w * nh / nw).round());
            dom::style(&img, "width", &format!("{}px", (h * nw / nh).round()));
            dom::style(&img, "height", &format!("{}px", h));
            dom::style(&img, "maxWidth", "100%");
            return;
        }
        dom::style(&img, "height", "auto");
        dom::style(&img, "maxWidth", "none");
        dom::style(&img, "width", "100%");
        return;
    }
    let nat = {
        let n = prop_f64(&img, "naturalWidth");
        if n > 0.0 {
            n
        } else {
            vp_w.filter(|x| *x > 0.0).unwrap_or(1280.0)
        }
    };
    dom::style(&img, "height", "auto");
    dom::style(&img, "maxWidth", "none");
    let pct: f64 = z.parse().unwrap_or(100.0);
    dom::style(&img, "width", &format!("{}px", (nat * pct / 100.0).round()));
}

// ---------------------------------------------------------------------------
// spbShot
// ---------------------------------------------------------------------------

// Keep-alive for onload closures attached to screenshot imgs.
crate::gcell!(shot_onloads: Rc<RefCell<Vec<Closure<dyn Fn()>>>> = Rc::new(RefCell::new(Vec::new())));

/// Legacy `spbShot(tab, b64, mime)`: signature dedupe + preserve scroll position.
pub fn spb_shot(tab: &Rc<SpbTab>, b64: Option<&str>, mime: Option<&str>) {
    let Some(img) = spb_el("#spb-img") else { return };
    let empty = spb_el("#spb-empty");
    let box_el = dom::by_id("spbody");
    let Some(b64) = b64 else {
        if !tab.st.borrow().url.is_empty() && prop_str(&img, "src").is_empty() {
            spb_hint(tab, Some(&i18n::t("spb_shot_fail")), true);
        }
        return;
    };
    let sig = format!(
        "{}:{}",
        b64.len(),
        &b64[b64.len().saturating_sub(48)..]
    );
    {
        let mut st = tab.st.borrow_mut();
        if st.shot_sig.as_deref() == Some(sig.as_str()) {
            return;
        }
        st.shot_sig = Some(sig);
        st.shot_b64 = Some(b64.to_string());
        let m = mime.map(|s| s.to_string());
        st.shot_mime = m.unwrap_or_else(|| st.shot_mime.clone());
        if st.shot_mime.is_empty() {
            st.shot_mime = "image/png".to_string();
        }
    }
    let keep = box_el
        .as_ref()
        .map(|b| prop_f64(b, "scrollTop"))
        .unwrap_or(0.0);
    let tab2 = tab.clone();
    let box2 = box_el.clone();
    let img2 = img.clone();
    let cb = Closure::<dyn Fn()>::new(move || {
        let nw = prop_f64(&img2, "naturalWidth");
        let nh = prop_f64(&img2, "naturalHeight");
        tab2.st.borrow_mut().natural = Some((nw, nh));
        spb_zoom_apply(&tab2);
        if let Some(b) = &box2 {
            dom::set_scroll_top(b, keep);
        }
    });
    let _ = js_sys::Reflect::set(&img, &JsValue::from_str("onload"), cb.as_ref());
    with_shot_onloads(|v| v.borrow_mut().push(cb));

    let mime = tab.st.borrow().shot_mime.clone();
    set_img_src(&img, &format!("data:{};base64,{}", mime, b64));
    dom::set_hidden(&img, false);
    if let Some(e) = empty {
        dom::set_hidden(&e, true);
    }
}

// ---------------------------------------------------------------------------
// spbPoint
// ---------------------------------------------------------------------------

/// Legacy `spbPoint(img, e)`: screenshot coords → page CSS pixel coords.
pub fn spb_point(img: &El, ev: &MouseEvent) -> Option<(f64, f64)> {
    let r = img.get_bounding_client_rect();
    let nw = prop_f64(img, "naturalWidth");
    let nh = prop_f64(img, "naturalHeight");
    if r.width() == 0.0 || r.height() == 0.0 || nw == 0.0 {
        return None;
    }
    let x = ((ev.client_x() as f64 - r.left()) / r.width() * nw).clamp(0.0, nw - 1.0);
    let y = ((ev.client_y() as f64 - r.top()) / r.height() * nh).clamp(0.0, nh - 1.0);
    Some((x, y))
}

// ---------------------------------------------------------------------------
// spbType (serialized input queue)
// ---------------------------------------------------------------------------

/// Legacy `spbType(tab, body)`: send keyboard input serially, avoid out-of-order requests.
pub fn spb_type(tab: &Rc<SpbTab>, body: Value) {
    let q = tab.st.borrow().type_q.clone();
    let running = tab.st.borrow().type_running.clone();
    q.borrow_mut().push_back(body);
    if *running.borrow() {
        return;
    }
    let t = tab.clone();
    api::spawn(async move {
        drain_type(&t, &q, &running).await;
    });
}

async fn drain_type(
    tab: &Rc<SpbTab>,
    q: &Rc<RefCell<VecDeque<Value>>>,
    running: &Rc<RefCell<bool>>,
) {
    *running.borrow_mut() = true;
    loop {
        let Some(body) = q.borrow_mut().pop_front() else { break };
        if let Err(e) = api::req("POST", "/browser/input", Some(body), 12000).await {
            spb_hint(tab, Some(&e), true);
        }
    }
    *running.borrow_mut() = false;
}

// ---------------------------------------------------------------------------
// spbKick
// ---------------------------------------------------------------------------

/// Legacy `spbKick(tab, metaMs, shotMs)`: bump generations and reschedule both polls.
pub fn spb_kick(tab: &Rc<SpbTab>, meta_ms: Option<i32>, shot_ms: Option<i32>) {
    let mut st = tab.st.borrow_mut();
    st.meta_gen += 1;
    st.shot_gen += 1;
    if st.meta_t != 0 {
        dom::clear_timeout(st.meta_t);
    }
    if st.shot_t != 0 {
        dom::clear_timeout(st.shot_t);
    }
    let t_m = tab.clone();
    st.meta_t = dom::set_timeout(meta_ms.unwrap_or(250), move || {
        let t = t_m.clone();
        api::spawn(async move { sp_browser_meta(t).await });
    });
    let t_s = tab.clone();
    st.shot_t = dom::set_timeout(shot_ms.unwrap_or(700), move || {
        let t = t_s.clone();
        api::spawn(async move { sp_browser_shot(t).await });
    });
}

// ---------------------------------------------------------------------------
// spBrowserMeta / spBrowserShot
// ---------------------------------------------------------------------------

fn is_active(tab: &SpbTab) -> bool {
    crate::sp_core::sp_active_id()
        .map(|a| a == tab.id)
        .unwrap_or(true)
}

/// Legacy `spBrowserMeta(tab)`.
pub async fn sp_browser_meta(tab: Rc<SpbTab>) {
    if !is_active(&tab) {
        return;
    }
    let gen = {
        let mut st = tab.st.borrow_mut();
        st.meta_gen += 1;
        st.meta_gen
    };
    {
        let st = tab.st.borrow();
        if st.meta_t != 0 {
            dom::clear_timeout(st.meta_t);
        }
    }
    // Sidebar hidden / window invisible: keep a low-frequency liveness probe only.
    if body_hidden() {
        let t = tab.clone();
        tab.st.borrow_mut().meta_t = dom::set_timeout(12000, move || {
            api::spawn(async move { sp_browser_meta(t).await });
        });
        return;
    }
    if spb_native() {
        let label = crate::sp_core::spb_ensure_native(tab.clone()).await;
        if label.is_none() {
            let mut st = tab.st.borrow_mut();
            st.meta_err += 1;
            let t = tab.clone();
            st.meta_t = dom::set_timeout(1200, move || {
                api::spawn(async move { sp_browser_meta(t).await });
            });
            return;
        }
        crate::sp_core::spb_set_harness_tab(label.as_deref().unwrap_or(""));
        {
            let st = tab.st.borrow();
            if gen != st.meta_gen || !is_active(&tab) {
                return;
            }
        }
    }
    let mut m: Option<Value> = None;
    match api::req("GET", "/browser/meta", None, 9000).await {
        Ok(v) => m = Some(v),
        Err(e) => spb_hint(&tab, Some(&e), true),
    }
    {
        let st = tab.st.borrow();
        if gen != st.meta_gen || !is_active(&tab) {
            return;
        }
    }
    match m {
        Some(v) => {
            tab.st.borrow_mut().meta_err = 0;
            spb_paint_meta(&tab, &v);
        }
        None => {
            tab.st.borrow_mut().meta_err += 1;
        }
    }
    let err = tab.st.borrow().meta_err;
    let wait = if err > 0 {
        (6000.0_f64).min(1400.0 * err as f64) as i32
    } else {
        1200
    };
    let t = tab.clone();
    tab.st.borrow_mut().meta_t = dom::set_timeout(wait, move || {
        api::spawn(async move { sp_browser_meta(t).await });
    });
}

/// Legacy `spBrowserShot(tab)`.
pub async fn sp_browser_shot(tab: Rc<SpbTab>) {
    if !is_active(&tab) {
        return;
    }
    if spb_native() {
        let st = tab.st.borrow();
        if st.shot_t != 0 {
            dom::clear_timeout(st.shot_t);
        }
        drop(st);
        if !body_hidden() && !tab.st.borrow().url.is_empty() {
            let label = crate::sp_core::spb_ensure_native(tab.clone()).await;
            if let Some(l) = label {
                crate::sp_core::spb_set_harness_tab(&l);
            }
            if is_active(&tab) {
                let t = tab.clone();
                api::spawn(async move {
                    if let Ok(res) = api::req("GET", "/browser/state", None, 8000).await {
                        if let Some(shot) = res.get("screenshot").and_then(|v| v.as_str()) {
                            let mut st = t.st.borrow_mut();
                            st.shot_b64 = Some(shot.to_string());
                            st.shot_mime = res
                                .get("screenshotMime")
                                .and_then(|v| v.as_str())
                                .unwrap_or("image/jpeg")
                                .to_string();
                            st.shot_at = dom::now_ms();
                        }
                    }
                });
            }
        }
        let wait = if dom::doc().hidden() { 12000 } else { 6000 };
        let t = tab.clone();
        tab.st.borrow_mut().shot_t = dom::set_timeout(wait, move || {
            api::spawn(async move { sp_browser_shot(t).await });
        });
        crate::sp_core::spb_apply_rect();
        return;
    }

    let gen = {
        let mut st = tab.st.borrow_mut();
        st.shot_gen += 1;
        st.shot_gen
    };
    {
        let st = tab.st.borrow();
        if st.shot_t != 0 {
            dom::clear_timeout(st.shot_t);
        }
    }
    // Invisible: don't burn CPU grabbing + decoding frames.
    if body_hidden() {
        let t = tab.clone();
        tab.st.borrow_mut().shot_t = dom::set_timeout(2000, move || {
            api::spawn(async move { sp_browser_shot(t).await });
        });
        return;
    }
    {
        let st = tab.st.borrow();
        if st.busy {
            let t = tab.clone();
            tab.st.borrow_mut().shot_t = dom::set_timeout(1400, move || {
                api::spawn(async move { sp_browser_shot(t).await });
            });
            return;
        }
    }
    tab.st.borrow_mut().busy = true;
    if let Some(b) = dom::by_id("spb-body") {
        dom::add_cls(&b, "spbbusy");
    }
    let mut res: Option<Value> = None;
    match api::req("GET", "/browser/state", None, 12000).await {
        Ok(v) => res = Some(v),
        Err(e) => spb_hint(&tab, Some(&e), true),
    }
    {
        let mut st = tab.st.borrow_mut();
        st.busy = false;
    }
    if let Some(b) = dom::by_id("spb-body") {
        dom::rm_cls(&b, "spbbusy");
    }
    {
        let st = tab.st.borrow();
        if gen != st.shot_gen || !is_active(&tab) {
            return;
        }
    }
    let ready = res
        .as_ref()
        .map(|r| util::vbool(r, "ready", false))
        .unwrap_or(false);
    match res {
        Some(v) => {
            tab.st.borrow_mut().shot_err = 0;
            spb_paint_meta(&tab, &v);
            spb_shot(
                &tab,
                v.get("screenshot").and_then(|x| x.as_str()),
                v.get("screenshotMime").and_then(|x| x.as_str()),
            );
        }
        None => {
            tab.st.borrow_mut().shot_err += 1;
        }
    }
    let err = tab.st.borrow().shot_err;
    let wait = if ready {
        2600
    } else if err > 0 {
        (8000.0_f64).min(1500.0 * err as f64) as i32
    } else {
        1400
    };
    let t = tab.clone();
    tab.st.borrow_mut().shot_t = dom::set_timeout(wait, move || {
        api::spawn(async move { sp_browser_shot(t).await });
    });
}

// ---------------------------------------------------------------------------
// spbAct
// ---------------------------------------------------------------------------

/// Legacy `spbAct(tab, path, body)`: POST then let both polls wake up promptly.
pub async fn spb_act(tab: &Rc<SpbTab>, path: &str, body: Option<Value>) -> bool {
    if spb_native() {
        match crate::sp_core::spb_ensure_native(tab.clone()).await {
            Some(label) => crate::sp_core::spb_set_harness_tab(&label),
            None => {
                spb_hint(tab, Some("browser webview not ready"), true);
                return false;
            }
        }
    }
    let body = body.unwrap_or_else(|| json!({}));
    match api::req("POST", path, Some(body), 12000).await {
        Ok(_) => {
            spb_kick(tab, Some(250), Some(600));
            true
        }
        Err(e) => {
            spb_hint(tab, Some(&e), true);
            false
        }
    }
}

// ---------------------------------------------------------------------------
// spRenderBrowser
// ---------------------------------------------------------------------------

fn looks_like_url(u: &str) -> bool {
    let l = u.to_ascii_lowercase();
    l.starts_with("http://") || l.starts_with("https://") || l.starts_with("about:") || l.starts_with("chrome:")
}

async fn navigate_go(tab: &Rc<SpbTab>, url_el: &El) {
    let mut u = dom::val(url_el).trim().to_string();
    if u.is_empty() {
        return;
    }
    if !looks_like_url(&u) {
        u = format!("https://{u}");
    }
    {
        let mut st = tab.st.borrow_mut();
        st.url = u.clone();
        st.ready = false;
        st.title = String::new();
    }
    dom::blur(url_el);
    spb_act(tab, "/browser/navigate", Some(json!({ "url": u }))).await;
}

async fn chip_apply(tab: &Rc<SpbTab>, k: &str) {
    let body: Value;
    let mut w = 0.0;
    let mut h = 0.0;
    if k == "pane" {
        // Sidebar width has a transition; wait until it settles before measuring.
        util::sleep(320).await;
        let (pw, ph) = spb_pane_size();
        w = pw;
        h = ph;
        body = json!({ "width": w, "height": h });
    } else if k == "default" {
        body = json!({});
    } else {
        let (pw, ph) = preset_size(k).unwrap_or((0.0, 0.0));
        w = pw;
        h = ph;
        body = json!({ "width": w, "height": h });
    }
    if k == "pane" && (w < 320.0 || h < 240.0) {
        spb_hint(tab, Some(&i18n::t("spb_pane_small")), true);
        return;
    }
    {
        let mut st = tab.st.borrow_mut();
        st.vp_sel = k.to_string();
        st.vp_user_at = dom::now_ms();
        st.viewport = Some(if k == "default" {
            json!({ "width": 0, "height": 0 })
        } else {
            json!({ "width": w, "height": h })
        });
    }
    for x in dom::qsa(".spbchip") {
        dom::cls(&x, "on", dom::data(&x, "vp") == k);
    }
    if let Some(dim) = spb_el("#spb-dim") {
        let dim_txt = if w > 0.0 {
            format!("{w}×{h}")
        } else {
            String::new()
        };
        dom::text(&dim, &dim_txt);
    }
    spb_act(tab, "/browser/viewport", Some(body)).await;
}

async fn menu_action(tab: &Rc<SpbTab>, kind: &str) {
    match kind {
        "pane" => {
            if let Some(chip) = spb_el("#spb-respbar .spbchip[data-vp=pane]") {
                if let Some(h) = chip.dyn_ref::<web_sys::HtmlElement>() {
                    let _ = h.click();
                }
            }
        }
        "resp" => {
            let mut st = tab.st.borrow_mut();
            st.resp_open = st.resp_open != true;
            if let Some(bar) = spb_el("#spb-respbar") {
                dom::set_hidden(&bar, !st.resp_open);
            }
        }
        "ext" => {
            let u = tab.st.borrow().url.clone();
            if !u.is_empty() {
                crate::sp_core::open_external(&u);
            }
        }
        "copy" => {
            let u = tab.st.borrow().url.clone();
            if !u.is_empty() {
                let _ = crate::chat_run::copy_text(&u, false).await;
                ui_kit::toast(&i18n::t("spb_copied"));
            }
        }
        "hard" => {
            spb_act(tab, "/browser/reload?hard=1", None).await;
        }
        "restart" => {
            {
                let mut st = tab.st.borrow_mut();
                st.shot_sig = None;
                st.shot_b64 = None;
                st.ready = false;
            }
            spb_hint(tab, Some(&i18n::t("spb_restarting")), false);
            spb_act(tab, "/browser/restart", Some(json!({}))).await;
            let u = tab.st.borrow().url.clone();
            if !u.is_empty() {
                let _ = api::req("POST", "/browser/navigate", Some(json!({ "url": u })), 12000).await;
            }
            spb_kick(tab, Some(300), Some(900));
        }
        "ck" => sp_cookie_import(),
        "text" => {
            if let Some(txt) = spb_el("#spb-text") {
                let open = dom::is_hidden(&txt) || !details_open(&txt);
                dom::set_hidden(&txt, false);
                set_details_open(&txt, open);
                if open {
                    let t = tab.clone();
                    api::spawn(async move { spb_load_text(t).await });
                }
            }
        }
        _ => {}
    }
}

/// Legacy `spRenderBrowser(host, tab)`.
pub fn sp_render_browser(host: &El, tab: Rc<SpbTab>) {
    {
        let mut st = tab.st.borrow_mut();
        // Native webview label is assigned by sp_core::spb_tab_wv at tab creation.
        if st.zoom.is_empty() {
            let z = dom::ls_get("parable.spb.zoom").unwrap_or_default();
            st.zoom = if z.is_empty() { "fit".to_string() } else { z };
        }
    }
    let preset = {
        let s = tab.st.borrow().vp_sel.clone();
        if s.is_empty() { "default".to_string() } else { s }
    };
    let chips: String = [
        ("default", i18n::t("spb_default")),
        ("pane", i18n::t("spb_pane")),
        ("desktop", i18n::t("spb_desktop")),
        ("tablet", i18n::t("spb_tablet")),
        ("phone", i18n::t("spb_phone")),
    ]
    .iter()
    .map(|(k, label)| {
        format!(
            "<button class=\"spbchip{}\" data-vp=\"{}\">{}</button>",
            if preset == *k { " on" } else { "" },
            k,
            util::esc(label)
        )
    })
    .collect::<Vec<_>>()
    .join("");

    let zoom_opts: String = ["fit", "50", "75", "100", "125", "150"]
        .iter()
        .map(|z| {
            let sel = tab.st.borrow().zoom == *z;
            let label = if *z == "fit" {
                i18n::t("spb_fit")
            } else {
                format!("{z}%")
            };
            format!(
                "<option value=\"{}\"{}>{}</option>",
                z,
                if sel { " selected" } else { "" },
                util::esc(&label)
            )
        })
        .collect::<Vec<_>>()
        .join("");

    let native = spb_native();
    let new_btn = if native {
        format!(
            "<button class=\"spnav\" id=\"spb-new\" title=\"{}\">+</button>",
            util::esc(&i18n::t("spb_newtab"))
        )
    } else {
        String::new()
    };
    let resp_mi = if native {
        String::new()
    } else {
        format!(
            "<button class=\"spbmi\" data-spbmi=\"resp\">{}{}</button>",
            icons::ic("monitor"),
            util::esc(&i18n::t("spb_resp"))
        )
    };
    let restart_mi = if native {
        String::new()
    } else {
        format!(
            "<button class=\"spbmi\" data-spbmi=\"restart\">{}{}</button>",
            icons::ic("retry"),
            util::esc(&i18n::t("spb_restart"))
        )
    };
    let respbar_hidden = !tab.st.borrow().resp_open;

    let html = format!(
        "<div class=\"spbnav2\" id=\"spb-nav\">\
<button class=\"spnav\" id=\"spb-back\" title=\"{}\">{}</button>\
<button class=\"spnav\" id=\"spb-fwd\" title=\"{}\">{}</button>\
<button class=\"spnav\" id=\"spb-rl\" title=\"{}\">{}</button>\
{}\
<div class=\"spbaddr\">\
<span class=\"spbsec\" id=\"spb-sec\">{}</span>\
<input id=\"spb-url\" placeholder=\"{}\" spellcheck=\"false\" autocomplete=\"off\">\
<span class=\"spbload\" id=\"spb-load\" hidden></span>\
<button class=\"spbico\" id=\"spb-copy\" title=\"{}\">{}</button>\
</div>\
<button class=\"spnav\" id=\"spb-ext\" title=\"{}\">{}</button>\
<button class=\"spnav\" id=\"spb-more\" title=\"{}\">{}</button>\
<div class=\"spbmenu\" id=\"spb-menu\" hidden>\
<button class=\"spbmi\" data-spbmi=\"pane\">{}{}</button>\
{}\
<button class=\"spbmi\" data-spbmi=\"ext\">{}{}</button>\
<button class=\"spbmi\" data-spbmi=\"copy\">{}{}</button>\
<button class=\"spbmi\" data-spbmi=\"hard\">{}{}</button>\
{}\
<button class=\"spbmi\" data-spbmi=\"ck\">{}{}</button>\
<button class=\"spbmi\" data-spbmi=\"text\">{}{}</button>\
</div>\
</div>\
<div class=\"spbresp\" id=\"spb-respbar\"{}>\
{}\
<span class=\"spbdim\" id=\"spb-dim\"></span>\
<label class=\"spbzoom\">{}\
<select id=\"spb-zoom\">{}</select>\
</label>\
</div>\
<div class=\"spbview\" id=\"spb-body\">\
<div class=\"spbcanvas\" id=\"spb-canvas\">\
<div class=\"spbempty\" id=\"spb-empty\">\
<span class=\"globe\">{}</span>\
<h4>{}</h4>\
<p>{}</p>\
</div>\
<div class=\"spbhost\" id=\"spb-host\" hidden></div>\
<img class=\"spbimg\" id=\"spb-img\" alt=\"\" tabindex=\"0\" hidden>\
</div>\
<details class=\"spbtxt\" id=\"spb-text\" hidden>\
<summary>{}</summary><pre></pre>\
</details>\
<textarea class=\"spbime\" id=\"spb-ime\" aria-hidden=\"true\" tabindex=\"-1\"></textarea>\
</div>\
<div class=\"spbhint\" id=\"spb-hint\" hidden></div>",
        util::esc(&i18n::t("spb_back")), icons::ic("back"),
        util::esc(&i18n::t("spb_fwd")), icons::ic("fwd"),
        util::esc(&i18n::t("spb_rl")), icons::ic("refresh"),
        new_btn,
        icons::ic("globe"),
        util::esc(&i18n::t("spb_ph")),
        util::esc(&i18n::t("spb_copy")), icons::ic("link"),
        util::esc(&i18n::t("spb_ext")), icons::ic("ext"),
        util::esc(&i18n::t("spb_menu")), icons::ic("more"),
        icons::ic("monitor"), util::esc(&i18n::t("spb_fill")),
        resp_mi,
        icons::ic("ext"), util::esc(&i18n::t("spb_ext")),
        icons::ic("copy"), util::esc(&i18n::t("spb_copy")),
        icons::ic("refresh"), util::esc(&i18n::t("spb_hard")),
        restart_mi,
        icons::ic("lock"), util::esc(&i18n::t("spb_ck")),
        icons::ic("file"), util::esc(&i18n::t("spb_text")),
        if respbar_hidden { " hidden" } else { "" },
        chips,
        util::esc(&i18n::t("spb_zoom")),
        zoom_opts,
        icons::ic("globe"),
        util::esc(&i18n::t("spb_empty_title")),
        util::esc(&i18n::t("spb_empty_hint")),
        util::esc(&i18n::t("spb_text")),
    );
    dom::html(host, &html);

    let url_el = spb_el("#spb-url");
    let img = spb_el("#spb-img");
    let ime = spb_el("#spb-ime");

    if native {
        if let Some(h) = spb_el("#spb-host") {
            dom::set_hidden(&h, false);
        }
        if let Some(i) = &img {
            dom::set_hidden(i, true);
        }
        if let Some(emp) = spb_el("#spb-empty") {
            dom::set_hidden(&emp, !tab.st.borrow().url.is_empty());
        }
        let t = tab.clone();
        api::spawn(async move {
            let _ = crate::sp_core::spb_ensure_native(t).await;
        });
        let t2 = tab.clone();
        dom::raf(move || {
            crate::sp_core::spb_apply_rect();
            let _ = &t2;
        });
    }
    if let Some(u) = &url_el {
        dom::set_val(u, &tab.st.borrow().url);
    }
    if tab.st.borrow().zoom != "fit" {
        let t = tab.clone();
        dom::set_timeout(0, move || spb_zoom_apply(&t));
    }

    // --- address bar ---
    if let Some(u) = &url_el {
        let u2 = u.clone();
        let t = tab.clone();
        dom::on_keydown(u, move |ev: KeyboardEvent| {
            let k = ev.key();
            if k == "Enter" {
                ev.prevent_default();
                let t2 = t.clone();
                let u3 = u2.clone();
                api::spawn(async move { navigate_go(&t2, &u3).await });
            } else if k == "Escape" {
                dom::set_val(&u2, &t.st.borrow().url);
                dom::blur(&u2);
            }
        });
    }

    if let Some(b) = spb_el("#spb-back") {
        let t = tab.clone();
        dom::on_click0(&b, move || {
            let t2 = t.clone();
            api::spawn(async move { let _ = spb_act(&t2, "/browser/back", None).await; });
        });
    }
    if let Some(f) = spb_el("#spb-fwd") {
        let t = tab.clone();
        dom::on_click0(&f, move || {
            let t2 = t.clone();
            api::spawn(async move { let _ = spb_act(&t2, "/browser/forward", None).await; });
        });
    }
    if let Some(n) = spb_el("#spb-new") {
        dom::on_click0(&n, move || {
            let _ = crate::sp_core::sp_open("browser", None);
            dom::set_timeout(60, || {
                if let Some(i) = spb_el("#spb-url") {
                    dom::focus(&i);
                }
            });
        });
    }
    if let Some(rl) = spb_el("#spb-rl") {
        let t = tab.clone();
        dom::on_click0(&rl, move || {
            let st = t.st.borrow();
            let stopping = !st.url.is_empty() && !st.ready;
            let path = if stopping { "/browser/stop" } else { "/browser/reload" };
            drop(st);
            let t2 = t.clone();
            api::spawn(async move { let _ = spb_act(&t2, path, None).await; });
        });
    }
    if let Some(c) = spb_el("#spb-copy") {
        let t = tab.clone();
        dom::on_click0(&c, move || {
            let u = t.st.borrow().url.clone();
            if u.is_empty() {
                return;
            }
            api::spawn(async move {
                let _ = crate::chat_run::copy_text(&u, false).await;
                ui_kit::toast(&i18n::t("spb_copied"));
            });
        });
    }
    if let Some(e) = spb_el("#spb-ext") {
        let t = tab.clone();
        dom::on_click0(&e, move || {
            let u = t.st.borrow().url.clone();
            if !u.is_empty() {
                crate::sp_core::open_external(&u);
            }
        });
    }

    // --- responsive preset + zoom chips ---
    if let Some(bar) = spb_el("#spb-respbar") {
        for b in dom::qsa_in(&bar, ".spbchip") {
            let t = tab.clone();
            dom::on_click0(&b.clone(), move || {
                let k = dom::data(&b, "vp");
                let t2 = t.clone();
                api::spawn(async move { chip_apply(&t2, &k).await });
            });
        }
    }
    if let Some(z) = spb_el("#spb-zoom") {
        let t = tab.clone();
        dom::on_change(&z, move |v: String| {
            {
                let mut st = t.st.borrow_mut();
                st.zoom = v.clone();
            }
            dom::ls_set("parable.spb.zoom", &v);
            spb_zoom_apply(&t);
        });
    }

    // --- more menu ---
    let menu = spb_el("#spb-menu");
    let close_menu = {
        let t = tab.clone();
        let menu2 = menu.clone();
        move || {
            if let Some(m) = &menu2 {
                dom::set_hidden(m, true);
            }
            let mut st = t.st.borrow_mut();
            if let Some(cb) = st.menu_doc.take() {
                let _ = dom::doc().remove_event_listener_with_callback(
                    "pointerdown",
                    cb.as_ref().unchecked_ref(),
                );
            }
            crate::sp_core::spb_apply_rect();
        }
    };

    if let Some(more) = spb_el("#spb-more") {
        let t = tab.clone();
        let menu2 = menu.clone();
        let close = close_menu.clone();
        dom::on_click(&more, move |ev: web_sys::Event| {
            dom::stop(&ev);
            let open = menu2.as_ref().map(|m| dom::is_hidden(m)).unwrap_or(true);
            if let Some(m) = &menu2 {
                dom::set_hidden(m, !open);
            }
            if open {
                // Menu floats over the page area: native view must give way; freeze a frame first.
                let t2 = t.clone();
                api::spawn(async move {
                    let _ = crate::sp_core::spb_freeze().await;
                    let _ = t2;
                });
                let menu3 = menu2.clone();
                let close_doc = close.clone();
                let cb = Closure::<dyn Fn(web_sys::Event)>::new(move |ev: web_sys::Event| {
                    if let Some(menu) = &menu3 {
                        let inside = dom::target_el(&ev)
                            .map(|e| dom::contains(menu, &e))
                            .unwrap_or(false);
                        if !inside {
                            close_doc();
                        }
                    }
                });
                let _ = dom::doc().add_event_listener_with_callback(
                    "pointerdown",
                    cb.as_ref().unchecked_ref(),
                );
                t.st.borrow_mut().menu_doc = Some(cb);
            } else {
                close();
            }
        });
    }
    if let Some(menu) = &menu {
        for b in dom::qsa_in(menu, ".spbmi") {
            let t = tab.clone();
            let close_it = close_menu.clone();
            dom::on_click0(&b.clone(), move || {
                let kind = dom::data(&b, "spbmi");
                close_it();
                let t2 = t.clone();
                api::spawn(async move { menu_action(&t2, &kind).await });
            });
        }
    }

    // --- screenshot interaction: click / wheel ---
    if let Some(img) = &img {
        let ime2 = ime.clone();
        dom::on_event(img, "pointerdown", move |_| {
            if let Some(i) = &ime2 {
                focus_ime(i);
            }
        });
        let img2 = img.clone();
        let t = tab.clone();
        let ime_click = ime.clone();
        dom::on_click(&img, move |ev: web_sys::Event| {
            if let Some(i) = &ime_click {
                focus_ime(i);
            }
            let Some(mev) = ev.dyn_ref::<MouseEvent>() else { return };
            let Some((x, y)) = spb_point(&img2, mev) else { return };
            let rip = dom::create("span");
            dom::add_cls(&rip, "spbrip");
            let cr = dom::parent(&img2)
                .and_then(|p| p.parent_element())
                .unwrap_or_else(|| dom::by_id("spbody").unwrap_or_else(|| dom::create("div")))
                .get_bounding_client_rect();
            dom::style(&rip, "left", &format!("{}px", mev.client_x() as f64 - cr.left()));
            dom::style(&rip, "top", &format!("{}px", mev.client_y() as f64 - cr.top()));
            if let Some(p) = dom::parent(&img2) {
                dom::append(&p, &rip);
            }
            dom::set_timeout(520, move || dom::remove(&rip));
            let t2 = t.clone();
            api::spawn(async move {
                match api::req(
                    "POST",
                    "/browser/click",
                    Some(json!({ "x": x, "y": y })),
                    12000,
                )
                .await
                {
                    Ok(_) => spb_kick(&t2, Some(600), Some(900)),
                    Err(e) => spb_hint(&t2, Some(&e), true),
                }
            });
        });
        let img3 = img.clone();
        let t = tab.clone();
        dom::on_event(img, "wheel", move |ev: web_sys::Event| {
            let Some(w) = ev.dyn_ref::<WheelEvent>() else { return };
            w.prevent_default();
            let p = spb_point(&img3, w).unwrap_or((1.0, 1.0));
            let unit = match w.delta_mode() {
                1 => 16.0,
                2 => 800.0,
                _ => 1.0,
            };
            {
                let mut st = t.st.borrow_mut();
                let mut wh = st.wheel;
                wh.0 += w.delta_x() * unit;
                wh.1 += w.delta_y() * unit;
                wh.2 = p.0;
                wh.3 = p.1;
                st.wheel = wh;
                if st.wheel_t != 0 {
                    return;
                }
                let t2 = t.clone();
                st.wheel_t = dom::set_timeout(80, move || {
                    let t3 = t2.clone();
                    api::spawn(async move {
                        let wh = t3.st.borrow().wheel;
                        t3.st.borrow_mut().wheel_t = 0;
                        if wh.0 == 0.0 && wh.1 == 0.0 {
                            return;
                        }
                        let body = json!({ "x": wh.2, "y": wh.3, "dx": wh.0, "dy": wh.1 });
                        match api::req("POST", "/browser/scroll", Some(body), 12000).await {
                            Ok(_) => spb_kick(&t3, Some(700), Some(900)),
                            Err(e) => spb_hint(&t3, Some(&e), true),
                        }
                    });
                });
            }
        });
    }

    // --- keyboard: special keys via `key`, printable chars via hidden IME box ---
    const NAV: &[&str] = &[
        "Enter", "Return", "Tab", "Escape", "Esc", "Backspace", "Delete", "Del", "Space",
        "PageUp", "PageDown", "Home", "End", "ArrowLeft", "ArrowUp", "ArrowRight",
        "ArrowDown",
    ];
    let nav = |k: &str| NAV.contains(&k);

    if let Some(img) = &img {
        let t = tab.clone();
        dom::on_keydown(img, move |ev: KeyboardEvent| {
            if ev.is_composing() || ev.key_code() == 229 {
                return;
            }
            let k = ev.key();
            if nav(&k) && !ev.ctrl_key() && !ev.meta_key() {
                ev.prevent_default();
                let name = if k == " " { "Space" } else { k.as_str() };
                spb_type(&t, json!({ "key": name }));
                spb_kick(&t, Some(600), Some(800));
            } else if k.len() == 1 && !ev.ctrl_key() && !ev.meta_key() && !ev.alt_key() {
                ev.prevent_default();
                spb_type(&t, json!({ "text": k }));
                spb_kick(&t, Some(600), Some(800));
            }
        });
    }
    if let Some(ime) = &ime {
        let t = tab.clone();
        dom::on_keydown(ime, move |ev: KeyboardEvent| {
            if ev.is_composing() || ev.key_code() == 229 {
                return;
            }
            let k = ev.key();
            if nav(&k) && !ev.ctrl_key() && !ev.meta_key() {
                ev.prevent_default();
                let name = if k == " " { "Space" } else { k.as_str() };
                spb_type(&t, json!({ "key": name }));
                spb_kick(&t, Some(600), Some(800));
            }
        });
        let t2 = tab.clone();
        let ime2 = ime.clone();
        dom::on_input(ime, move |v: String| {
            let composing = prop(&ime2, "isComposing").as_bool().unwrap_or(false);
            if composing {
                return;
            }
            if v.is_empty() {
                return;
            }
            let v = if v.len() > 4096 {
                v[v.len() - 4096..].to_string()
            } else {
                v
            };
            spb_type(&t2, json!({ "text": v }));
            dom::set_val(&ime2, "");
            spb_kick(&t2, Some(600), Some(800));
        });
        let t3 = tab.clone();
        let ime3 = ime.clone();
        dom::on_event(ime, "compositionend", move |_| {
            let v = dom::val(&ime3);
            if v.is_empty() {
                return;
            }
            spb_type(&t3, json!({ "text": v }));
            dom::set_val(&ime3, "");
            spb_kick(&t3, Some(600), Some(800));
        });
        let t4 = tab.clone();
        dom::on_event(ime, "paste", move |ev: web_sys::Event| {
            let text = js_sys::Reflect::get(&ev, &JsValue::from_str("clipboardData"))
                .ok()
                .and_then(|d| {
                    let f = js_sys::Reflect::get(&d, &JsValue::from_str("getData")).ok()?
                        .dyn_into::<js_sys::Function>().ok()?;
                    f.call1(&d, &JsValue::from_str("text")).ok()?.as_string()
                })
                .unwrap_or_default();
            if !text.is_empty() {
                dom::prevent(&ev);
                spb_type(&t4, json!({ "text": text }));
                spb_kick(&t4, Some(600), Some(800));
            }
        });
    }

    // --- page text: loaded on demand, polls excluded ---
    if let Some(txt) = spb_el("#spb-text") {
        let t = tab.clone();
        dom::on_event(&txt.clone(), "toggle", move |_| {
            if details_open(&txt) {
                let t2 = t.clone();
                api::spawn(async move { spb_load_text(t2).await });
            } else {
                let txt2 = txt.clone();
                dom::set_timeout(0, move || dom::set_hidden(&txt2, true));
            }
        });
    }

    {
        let st = tab.st.borrow();
        spb_paint_meta(
            &tab,
            &json!({
                "url": st.url,
                "title": st.title,
                "ready": st.ready,
                "canBack": st.can_back,
                "canForward": st.can_forward,
                "viewport": st.viewport.clone(),
            }),
        );
        if !st.url.is_empty() {
            if !native && st.shot_b64.is_some() {
                if let Some(i) = &img {
                    if let Some(b64) = st.shot_b64.clone() {
                        set_img_src(i, &format!("data:image/png;base64,{b64}"));
                        dom::set_hidden(i, false);
                        if let Some(empty) = spb_el("#spb-empty") {
                            dom::set_hidden(&empty, true);
                        }
                    }
                }
            }
            spb_kick(&tab, Some(0), Some(0));
        } else {
            spb_kick(&tab, Some(300), Some(900));
        }
    }
}

// ---------------------------------------------------------------------------
// spbLoadText
// ---------------------------------------------------------------------------

/// Legacy `spbLoadText(tab)`: fetch page text on demand.
pub async fn spb_load_text(tab: Rc<SpbTab>) {
    let Some(txt) = spb_el("#spb-text") else { return };
    let Some(pre) = dom::qs_in(&txt, "pre") else { return };
    {
        let st = tab.st.borrow();
        if st.text_loaded || st.text_busy {
            return;
        }
    }
    tab.st.borrow_mut().text_busy = true;
    dom::text(&pre, &i18n::t("spb_text_load"));
    let t = tab.clone();
    api::spawn(async move {
        if spb_native() {
            if let Some(l) = crate::sp_core::spb_ensure_native(t.clone()).await {
                crate::sp_core::spb_set_harness_tab(&l);
            }
        }
        match api::req("GET", "/browser/text", None, 12000).await {
            Ok(res) => {
                let text = util::vstr(&res, "text");
                dom::text(&pre, if text.is_empty() { "—" } else { &text });
                if is_active(&t) {
                    t.st.borrow_mut().text_loaded = true;
                }
            }
            Err(e) => dom::text(&pre, &e),
        }
        t.st.borrow_mut().text_busy = false;
    });
}

// ---------------------------------------------------------------------------
// Cookie import / paste modal
// ---------------------------------------------------------------------------

type KeyClose = Rc<RefCell<Option<Closure<dyn Fn(KeyboardEvent)>>>>;

fn modal_close(ov: &El, cb: &KeyClose) {
    if let Some(c) = cb.borrow().as_ref() {
        let _ = dom::doc().remove_event_listener_with_callback(
            "keydown",
            c.as_ref().unchecked_ref(),
        );
    }
    dom::remove(ov);
}

/// Legacy `spCookieImport()`.
pub fn sp_cookie_import() {
    let ov = dom::create("div");
    dom::add_cls(&ov, "mdl");
    dom::append(&dom::body(), &ov);
    let on_key: KeyClose = Rc::new(RefCell::new(None));
    let ov_c = ov.clone();
    let on_key_c = on_key.clone();
    let cb = Closure::new(move |ev: KeyboardEvent| {
        if ev.key() == "Escape" {
            ev.stop_propagation();
            if let Some(c) = on_key_c.borrow().as_ref() {
                let _ = dom::doc().remove_event_listener_with_callback(
                    "keydown",
                    c.as_ref().unchecked_ref(),
                );
            }
            dom::remove(&ov_c);
        }
    });
    let _ = dom::doc().add_event_listener_with_callback("keydown", cb.as_ref().unchecked_ref());
    *on_key.borrow_mut() = Some(cb);

    dom::html(
        &ov,
        &format!(
            "<div class=\"mdlc\"><div class=\"mdlh\"><h3>{}</h3><button class=\"ib\" data-x title=\"{}\">{}</button></div>\
<div class=\"mdlb\"><div class=\"mp-field\"><label>{}</label>\
<div id=\"ckimp-list\"><div class=\"pempty\">…</div></div></div>\
<div class=\"mp-field\"><div class=\"ckabe\">{}</div></div></div>\
<div class=\"mderr\" id=\"mderr\"></div>\
<div class=\"mdlf\"><button class=\"btn danger\" data-ckclear>{}</button>\
<button class=\"btn\" data-ckpaste>{}</button>\
<span class=\"fl\"></span>\
<button class=\"btn\" data-x>{}</button>\
<button class=\"btn pri\" data-ckgo disabled>{}</button></div></div>",
            util::esc(&i18n::t("spb_ck_title")),
            util::esc(&i18n::t("close")),
            icons::ic("x"),
            util::esc(&i18n::t("spb_ck_intro")),
            util::esc(&i18n::t("spb_ck_abe")),
            util::esc(&i18n::t("spb_ck_clear")),
            util::esc(&i18n::t("spb_ck_paste")),
            util::esc(&i18n::t("mem_cancel")),
            util::esc(&i18n::t("spb_ck_go")),
        ),
    );

    let err_el = ov.clone();
    let err = move |m: &str| {
        if let Some(el) = dom::qs_in(&err_el, "#mderr") {
            dom::text(&el, m);
        }
    };
    let go_btn = dom::qs_in(&ov, "[data-ckgo]");

    {
        let ov2 = ov.clone();
        let err2 = err.clone();
        api::spawn(async move {
            match api::req("GET", "/browser/cookies/sources", None, 12000).await {
                Ok(r) => {
                    let srcs = util::varr(&r, "sources");
                    if let Some(list) = dom::qs_in(&ov2, "#ckimp-list") {
                        if srcs.is_empty() {
                            dom::html(
                                &list,
                                &format!(
                                    "<div class=\"pempty\">{}</div>",
                                    util::esc(&i18n::t("spb_ck_none"))
                                ),
                            );
                            return;
                        }
                        let html = srcs
                            .iter()
                            .map(|s| {
                                let id = util::vstr(s, "id");
                                let label = util::vstr(s, "label");
                                let locked = util::vbool(s, "locked", false);
                                let count = s.get("count").and_then(|c| c.as_f64());
                                let count_txt = match count {
                                    Some(c) if c != 0.0 => (c as i64).to_string(),
                                    Some(_) => "0".to_string(),
                                    None => "—".to_string(),
                                };
                                format!(
                                    "<label class=\"ckimpr\"><input type=\"checkbox\" data-id=\"{}\"{} checked>{}\
<b title=\"{}\">{}</b>{}\
<em>{}</em></label>",
                                    util::esc(&id),
                                    if locked { " data-locked=\"1\"" } else { "" },
                                    icons::ic("globe"),
                                    util::esc(&id),
                                    util::esc(&label),
                                    if locked {
                                        format!(
                                            "<em class=\"cklock\">{}</em>",
                                            util::esc(&i18n::t("spb_ck_locked"))
                                        )
                                    } else {
                                        String::new()
                                    },
                                    count_txt,
                                )
                            })
                            .collect::<Vec<_>>()
                            .join("");
                        dom::html(&list, &html);
                    }
                    if let Some(g) = dom::qs_in(&ov2, "[data-ckgo]") {
                        dom::set_disabled(&g, false);
                    }
                }
                Err(e) => err2(&e),
            }
        });
    }

    let ov_c2 = ov.clone();
    let on_key_c = on_key.clone();
    dom::on_click(&ov, move |ev: web_sys::Event| {
        let Some(target) = dom::target_el(&ev) else { return };
        let close = dom::closest(&target, "[data-x]");
        let paste = dom::closest(&target, "[data-ckpaste]");
        let clear = dom::closest(&target, "[data-ckclear]");
        let go = dom::closest(&target, "[data-ckgo]");

        if close.is_some() {
            let ovk = ov_c2.clone();
            let onkk = on_key_c.clone();
            modal_close(&ovk, &onkk);
            return;
        }
        if paste.is_some() {
            let ovk = ov_c2.clone();
            let onkk = on_key_c.clone();
            modal_close(&ovk, &onkk);
            sp_cookie_paste();
            return;
        }
        if clear.is_some() {
            let ov3 = ov_c2.clone();
            let err3 = err.clone();
            let on_key_clear = on_key_c.clone();
            ui_kit::confirm_box(&i18n::t("spb_ck_clear_ask"), move |ok| {
                if !ok {
                    return;
                }
                let ov4 = ov3.clone();
                let err4 = err3.clone();
                let on_key_d = on_key_clear.clone();
                api::spawn(async move {
                    match api::post("/browser/cookies/clear", json!({})).await {
                        Ok(_) => {
                            ui_kit::toast(&i18n::t("spb_ck_cleared"));
                            modal_close(&ov4, &on_key_d);
                        }
                        Err(x) => err4(&x),
                    }
                });
            });
            return;
        }
        if go.is_none() {
            return;
        }
        let checked: Vec<El> = dom::qsa_in(&ov_c2, "#ckimp-list input:checked");
        let ids: Vec<String> = checked.iter().map(|x| dom::data(x, "id")).collect();
        if ids.is_empty() {
            err(&i18n::t("spb_ck_none"));
            return;
        }
        let locked = checked.iter().any(|x| dom::data(x, "locked") == "1");
        let ov5 = ov_c2.clone();
        let err5 = err.clone();
        let go_btn2 = go_btn.clone();
        let on_key_e = on_key_c.clone();
        let go_flow: std::rc::Rc<dyn Fn()> = std::rc::Rc::new(move || {
            if let Some(g) = &go_btn2 {
                dom::set_disabled(g, true);
                dom::text(g, &i18n::t("spb_ck_running"));
            }
            let ov6 = ov5.clone();
            let err6 = err5.clone();
            let go_btn3 = go_btn2.clone();
            let ids_c = ids.clone();
            let on_key_f = on_key_e.clone();
            api::spawn(async move {
                match api::post(
                    "/browser/cookies/import",
                    json!({ "sources": ids_c, "close": locked }),
                )
                .await
                {
                    Ok(r) => {
                        let fails = util::varr(&r, "sources")
                            .into_iter()
                            .filter(|x| !util::vstr(x, "error").is_empty())
                            .collect::<Vec<_>>();
                        let mut msg = i18n::tf(
                            "spb_ck_done",
                            &[
                                ("n", &util::vstr(&r, "extracted")),
                                ("m", &util::vstr(&r, "jarTotal")),
                            ],
                        );
                        if !fails.is_empty() {
                            msg += &format!(
                                " — {}",
                                fails
                                    .iter()
                                    .map(|x| format!("{}: {}", util::vstr(x, "id"), util::vstr(x, "error")))
                                    .collect::<Vec<_>>()
                                    .join("; ")
                            );
                        }
                        if util::vbool(&r, "reopened", false) {
                            msg += &format!(" · {}", i18n::t("spb_ck_reopened"));
                        }
                        if !util::vstr(&r, "injectError").is_empty() {
                            msg += &format!(" — {}", util::vstr(&r, "injectError"));
                        }
                        modal_close(&ov6, &on_key_f);
                        ui_kit::toast(&msg);
                    }
                    Err(x) => {
                        err6(&x);
                        if let Some(g) = &go_btn3 {
                            dom::set_disabled(g, false);
                            dom::text(g, &i18n::t("spb_ck_go"));
                        }
                    }
                }
            });
        });
        if locked {
            let gf = go_flow.clone();
            ui_kit::confirm_box(&i18n::t("spb_ck_close_ask"), move |ok| {
                if ok {
                    gf();
                }
            });
        } else {
            go_flow();
        }
    });

    let ov_t = ov.clone();
    dom::set_timeout(40, move || {
        if let Some(f) = dom::qs_in(&ov_t, "#ckimp-list input") {
            dom::focus(&f);
        }
    });
}

/// Legacy `spCookiePaste()`.
pub fn sp_cookie_paste() {
    let ov = dom::create("div");
    dom::add_cls(&ov, "mdl");
    dom::append(&dom::body(), &ov);
    let on_key: KeyClose = Rc::new(RefCell::new(None));
    let ov_c = ov.clone();
    let on_key_c = on_key.clone();
    let cb = Closure::new(move |ev: KeyboardEvent| {
        if ev.key() == "Escape" {
            ev.stop_propagation();
            if let Some(c) = on_key_c.borrow().as_ref() {
                let _ = dom::doc().remove_event_listener_with_callback(
                    "keydown",
                    c.as_ref().unchecked_ref(),
                );
            }
            dom::remove(&ov_c);
        }
    });
    let _ = dom::doc().add_event_listener_with_callback("keydown", cb.as_ref().unchecked_ref());
    *on_key.borrow_mut() = Some(cb);

    dom::html(
        &ov,
        &format!(
            "<div class=\"mdlc\"><div class=\"mdlh\"><h3>{}</h3><button class=\"ib\" data-x title=\"{}\">{}</button></div>\
<div class=\"mdlb\">\
<div class=\"mp-field\"><div class=\"ckabe\">{}</div></div>\
<div class=\"mp-field\"><label>{}</label>\
<input class=\"mp-in\" id=\"ckdom\" placeholder=\"{}\" spellcheck=\"false\" style=\"font-family:var(--mono)\"></div>\
<div class=\"mp-field\"><label>{}</label>\
<textarea class=\"mp-in js\" id=\"cktxt\" spellcheck=\"false\" style=\"min-height:160px\" placeholder=\"{}\"></textarea></div>\
</div><div class=\"mderr\" id=\"mderr\"></div>\
<div class=\"mdlf\"><span class=\"fl\"></span>\
<button class=\"btn\" data-x>{}</button>\
<button class=\"btn pri\" data-go>{}</button></div></div>",
            util::esc(&i18n::t("spb_ck_paste_title")),
            util::esc(&i18n::t("close")),
            icons::ic("x"),
            util::esc(&i18n::t("spb_ck_paste_hint")),
            util::esc(&i18n::t("spb_ck_domain")),
            util::esc(&i18n::t("spb_ck_domain_ph")),
            util::esc(&i18n::t("spb_ck_text")),
            util::esc(&i18n::t("spb_ck_text_ph")),
            util::esc(&i18n::t("mem_cancel")),
            util::esc(&i18n::t("spb_ck_paste_go")),
        ),
    );

    let err_el = ov.clone();
    let err = move |m: &str| {
        if let Some(el) = dom::qs_in(&err_el, "#mderr") {
            dom::text(&el, m);
        }
    };
    let ov_c2 = ov.clone();
    let on_key_c = on_key.clone();
    dom::on_click(&ov, move |ev: web_sys::Event| {
        let Some(target) = dom::target_el(&ev) else { return };
        if dom::closest(&target, "[data-x]").is_some() {
            modal_close(&ov_c2, &on_key_c);
            return;
        }
        if dom::closest(&target, "[data-go]").is_none() {
            return;
        }
        let domain = dom::qs_in(&ov_c2, "#ckdom")
            .map(|e| dom::val(&e).trim().to_string())
            .unwrap_or_default();
        let text = dom::qs_in(&ov_c2, "#cktxt")
            .map(|e| dom::val(&e).trim().to_string())
            .unwrap_or_default();
        if domain.is_empty() {
            err(&i18n::t("spb_ck_domain_ph"));
            return;
        }
        if text.is_empty() {
            err(&i18n::t("spb_ck_text_ph"));
            return;
        }
        let ov3 = ov_c2.clone();
        let err3 = err.clone();
        let on_key_d = on_key_c.clone();
        api::spawn(async move {
            match api::post(
                "/browser/cookies/paste",
                json!({ "domain": domain, "text": text }),
            )
            .await
            {
                Ok(r) => {
                    modal_close(&ov3, &on_key_d);
                    let mut msg = i18n::tf(
                        "spb_ck_paste_done",
                        &[
                            ("n", &util::vstr(&r, "parsed")),
                            ("m", &util::vstr(&r, "jarTotal")),
                        ],
                    );
                    if !util::vstr(&r, "injectError").is_empty() {
                        msg += &format!(" — {}", util::vstr(&r, "injectError"));
                    }
                    ui_kit::toast(&msg);
                }
                Err(x) => err3(&x),
            }
        });
    });

    let ov_t = ov.clone();
    dom::set_timeout(40, move || {
        if let Some(f) = dom::qs_in(&ov_t, "#ckdom") {
            dom::focus(&f);
        }
    });
}

// ---------------------------------------------------------------------------
// init
// ---------------------------------------------------------------------------

pub fn init() {
    let native = dom::window_truthy("__PARABLE_DESKTOP")
        && js_sys::Reflect::get(&dom::win(), &JsValue::from_str("__TAURI_INTERNALS__"))
            .map(|v| !v.is_undefined() && !v.is_null())
            .unwrap_or(false);
    set_spb_native(native);
}
