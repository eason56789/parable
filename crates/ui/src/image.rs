//! Image lightbox viewer — port of legacy-js.txt lines 9668–10443.
//!
//! 聊天正文 / 侧栏文件面板 / 工具输出里的图片都进这同一个灯箱：
//! 滚轮缩放（指数、以光标为锚点）、拖拽平移、双击复位、←/→ 切换、Esc 关闭、
//! 右键菜单（添加到聊天 / 复制图片 / 在资源管理器中打开 / 下载图片）、
//! 工具条（缩小 / 百分比 / 放大 / 适应窗口 / 保存 / 复制 / 更多）。

use crate::api;
use crate::dom::{self, El};
use crate::i18n;
use crate::icons;
use crate::state;
use crate::ui_kit;
use crate::util;
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;
use web_sys::{Blob, File, HtmlImageElement, MouseEvent, PointerEvent, Response, Url, WheelEvent};

const IV_MIN: f64 = 0.5;
const IV_MAX: f64 = 3.0;
const IMG_CACHE_MAX: usize = 160;

// ------------------------------------------------------------------ 顶层状态

#[derive(Clone, Default)]
struct IvState {
    open: bool,
    list: Vec<Value>,
    i: usize,
    scale: f64,
    fit_scale: f64,
    ox: f64,
    oy: f64,
    dragging: bool,
}

#[derive(Clone, Copy)]
struct Drag {
    x: f64,
    y: f64,
    ox: f64,
    oy: f64,
    id: i32,
}

crate::gcell!(iv: IvState = IvState::default());
crate::gcell!(iv_drag: Option<Drag> = None);
crate::gcell!(iv_prev_focus: Option<El> = None);
crate::gcell!(iv_menu_on: bool = false);

thread_local! {
    static IMG_CACHE: RefCell<Vec<(String, String)>> = RefCell::new(Vec::new());
    static OBJ_URLS: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    static DOC_HANDLERS: RefCell<Vec<Closure<dyn Fn(web_sys::Event)>>> = RefCell::new(Vec::new());
}

/// 文档级事件监听（Document 不是 Element，走原生 addEventListener）。
fn doc_listen<F: Fn(web_sys::Event) + 'static>(ev: &str, f: F) {
    let cb: Closure<dyn Fn(web_sys::Event)> = Closure::new(f);
    let _ = dom::doc().add_event_listener_with_callback(ev, cb.as_ref().unchecked_ref());
    DOC_HANDLERS.with(|h| h.borrow_mut().push(cb));
}

// ------------------------------------------------------------------ 小工具

fn js_err(e: JsValue) -> String {
    js_sys::Reflect::get(&e, &JsValue::from_str("message"))
        .ok()
        .and_then(|v| v.as_string())
        .or_else(|| e.as_string())
        .unwrap_or_else(|| "Failed to fetch".to_string())
}

fn prop_f64(el: &El, k: &str) -> f64 {
    js_sys::Reflect::get(el, &JsValue::from_str(k))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0)
}
fn client_width(el: &El) -> f64 {
    prop_f64(el, "clientWidth")
}
fn client_height(el: &El) -> f64 {
    prop_f64(el, "clientHeight")
}
fn offset_width(el: &El) -> f64 {
    prop_f64(el, "offsetWidth")
}
fn offset_height(el: &El) -> f64 {
    prop_f64(el, "offsetHeight")
}

fn lower(s: &str) -> String {
    s.chars().flat_map(|c| c.to_lowercase()).collect()
}

fn has_proto(s: &str) -> bool {
    let l = lower(s);
    l.starts_with("data:") || l.starts_with("blob:") || l.starts_with("http:")
        || l.starts_with("https:") || l.starts_with("file:")
}
fn is_http(s: &str) -> bool {
    let l = lower(s);
    l.starts_with("http:") || l.starts_with("https:")
}

fn decode_uri(s: &str) -> String {
    match js_sys::decode_uri_component(s) {
        Ok(j) => j.as_string().unwrap_or_default(),
        Err(_) => s.to_string(),
    }
}
fn encode_uri(s: &str) -> String {
    js_sys::encode_uri_component(s).as_string().unwrap_or_default()
}

// ------------------------------------------------------------------ 图片路径 / 加载

/// 从图片 src 推出对应的工作区相对路径（拿不到返回空串）。
pub fn img_workspace_path(spec: &str) -> String {
    let s = spec.trim().to_string();
    if s.is_empty() || has_proto(&s) {
        return String::new();
    }
    let l = lower(&s);
    if l.starts_with("/api/fs/raw?") {
        let q = s.split('?').nth(1).unwrap_or("");
        for kv in q.split('&') {
            let mut it = kv.splitn(2, '=');
            let k = it.next().unwrap_or("");
            let v = it.next().unwrap_or("");
            if k == "path" {
                return decode_uri(v);
            }
        }
        return String::new();
    }
    if l.starts_with("/api/") {
        return String::new();
    }
    let t = s.strip_prefix("./").unwrap_or(&s);
    t.trim_start_matches('/').to_string()
}

/// 把各种来源的图片描述归一化成可用于 `<img src>` 的 URL。
pub fn img_src(spec: &str) -> String {
    let s = spec.trim().to_string();
    if s.is_empty() {
        return String::new();
    }
    if has_proto(&s) {
        if is_http(&s) {
            return format!("/api/img-proxy?url={}", encode_uri(&s));
        }
        return s;
    }
    if s.starts_with("/api/") {
        return s;
    }
    let cleaned = s.strip_prefix("./").unwrap_or(&s).trim_start_matches('/');
    format!("/api/fs/raw?path={}", encode_uri(cleaned))
}

/// 判断一个字符串像不像图片路径 / URL（给 markdown 的 ![]() 兜底用）。
pub fn looks_like_image(spec: &str) -> bool {
    let s = spec.trim();
    let p = s.split('?').next().unwrap_or(s).split('#').next().unwrap_or(s);
    let Some(dot) = p.rfind('.') else { return false };
    let ext: String = p[dot + 1..].chars().flat_map(|c| c.to_lowercase()).collect();
    matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "avif" | "ico" | "svg")
}

fn cache_get(s: &str) -> Option<String> {
    IMG_CACHE.with(|c| {
        let mut c = c.borrow_mut();
        let pos = c.iter().position(|(k, _)| k == s)?;
        let (k, v) = c.remove(pos);
        c.push((k, v.clone()));
        Some(v)
    })
}

fn cache_put(s: String, u: String) {
    IMG_CACHE.with(|c| {
        let mut c = c.borrow_mut();
        c.retain(|(k, _)| *k != s);
        c.push((s, u));
        while c.len() > IMG_CACHE_MAX {
            let (_, old) = c.remove(0);
            let _ = Url::revoke_object_url(&old);
            OBJ_URLS.with(|o| o.borrow_mut().remove(&old));
        }
    })
}

/// 取图片字节并转成 blob URL（带头 fetch，`<img>` 带不了 token 头）。
pub async fn img_load(spec: &str) -> Result<String, String> {
    let s = spec.to_string();
    if s.is_empty() {
        return Err("empty image".to_string());
    }
    if s.starts_with("data:") || s.starts_with("blob:") {
        return Ok(s.clone());
    }
    if let Some(u) = cache_get(&s) {
        return Ok(u);
    }
    let url = img_src(&s);
    let blob = fetch_blob(&url, true).await?;
    let u = Url::create_object_url_with_blob(&blob).map_err(js_err)?;
    OBJ_URLS.with(|o| o.borrow_mut().insert(u.clone()));
    cache_put(s.clone(), u.clone());
    Ok(u)
}

async fn fetch_blob(url: &str, with_token: bool) -> Result<Blob, String> {
    let init = web_sys::RequestInit::new();
    let headers = web_sys::Headers::new().map_err(|_| "headers".to_string())?;
    if with_token {
        let _ = headers.set("X-Parable-Token", &api::token());
    }
    init.set_headers(&headers);
    let win = dom::win();
    let res: Response = match JsFuture::from(win.fetch_with_str_and_init(url, &init)).await {
        Ok(r) => r.dyn_into().map_err(|_| "response".to_string())?,
        Err(e) => return Err(js_err(e)),
    };
    if !res.ok() {
        let mut msg = format!("{} {}", res.status(), res.status_text());
        if let Ok(t) = JsFuture::from(res.text().map_err(js_err)?).await {
            if let Ok(j) = serde_json::from_str::<Value>(&t.as_string().unwrap_or_default()) {
                if let Some(e) = j.get("error").and_then(|v| v.as_str()) {
                    msg = e.to_string();
                }
            }
        }
        return Err(msg);
    }
    let blob = JsFuture::from(res.blob().map_err(|_| "blob".to_string())?)
        .await
        .map_err(js_err)?
        .dyn_into::<Blob>()
        .map_err(|_| "blob".to_string())?;
    Ok(blob)
}

// ------------------------------------------------------------------ 灯箱状态读写

fn current() -> Option<Value> {
    let st = iv();
    st.list.get(st.i).cloned()
}

// ------------------------------------------------------------------ 打开 / 关闭

/// 打开灯箱。`list` 同组图片（至少一张），`idx` 起始下标。
pub fn open_image(list: Vec<Value>, idx: usize) {
    let items: Vec<Value> = list
        .into_iter()
        .filter(|x| !x.is_null() && !util::vstr(x, "src").is_empty())
        .collect();
    if items.is_empty() {
        return;
    }
    let n = items.len();
    let i = idx.min(n - 1);
    with_iv(|v| {
        v.list = items;
        v.i = i;
        v.open = true;
    });
    let Some(el) = dom::by_id("iv") else { return };
    dom::add_cls(&el, "open");
    dom::cls(&el, "multi", n > 1);
    dom::style(&dom::body(), "overflow", "hidden");
    iv_render();
    set_focus_guard(true);
}

pub fn close_image() {
    if !iv().open {
        return;
    }
    with_iv(|v| v.open = false);
    if let Some(el) = dom::by_id("iv") {
        dom::rm_cls(&el, "open");
        dom::rm_cls(&el, "loading");
        dom::rm_cls(&el, "broken");
        dom::rm_cls(&el, "dragging");
    }
    dom::style(&dom::body(), "overflow", "");
    with_iv(|v| {
        v.list = Vec::new();
        v.i = 0;
        v.scale = 1.0;
        v.ox = 0.0;
        v.oy = 0.0;
    });
    close_iv_menu();
    set_focus_guard(false);
}

/// 焦点归还：灯箱开着时把焦点困在内部，关闭后还给原来的元素。
fn set_focus_guard(on: bool) {
    if on {
        set_iv_prev_focus(dom::active_element());
        if let Some(b) = dom::by_id("iv-close") {
            dom::focus(&b);
        }
    } else {
        if let Some(pf) = iv_prev_focus() {
            if pf.is_connected() {
                dom::focus(&pf);
            }
        }
        set_iv_prev_focus(None);
    }
}

// ------------------------------------------------------------------ 渲染 / 缩放 / 平移

/// 重新加载当前这一张。
fn iv_render() {
    let Some(cur) = current() else { return };
    let Some(el) = dom::by_id("iv") else { return };
    let Some(img) = dom::by_id("iv-img") else { return };
    dom::rm_cls(&el, "broken");
    dom::add_cls(&el, "loading");
    with_iv(|v| {
        v.scale = 1.0;
        v.ox = 0.0;
        v.oy = 0.0;
    });
    let alt = if util::vstr(&cur, "name").is_empty() {
        i18n::t("iv_img")
    } else {
        util::vstr(&cur, "name")
    };
    dom::attr(&img, "alt", &alt);
    dom::style(&img, "transform", "");
    dom::rm_attr(&img, "src");

    let el2 = el.clone();
    dom::on_event(&img, "load", move |_ev| {
        dom::rm_cls(&el2, "loading");
        iv_fit();
    });
    let el3 = el.clone();
    dom::on_event(&img, "error", move |_ev| {
        dom::rm_cls(&el3, "loading");
        dom::add_cls(&el3, "broken");
        if let Some(e) = dom::by_id("iv-err") {
            dom::text(&e, &i18n::t("iv_open_fail"));
        }
    });

    let want = util::vstr(&cur, "src");
    let cur2 = cur.clone();
    api::spawn(async move {
        match img_load(&want).await {
            Ok(u) => {
                let st = iv();
                if !st.open || st.list.get(st.i) != Some(&cur2) {
                    return;
                }
                if let Some(img) = dom::by_id("iv-img") {
                    dom::attr(&img, "src", &u);
                }
            }
            Err(_) => {
                let st = iv();
                if !st.open || st.list.get(st.i) != Some(&cur2) {
                    return;
                }
                if let Some(img) = dom::by_id("iv-img") {
                    if let Ok(ev) = web_sys::Event::new("error") {
                        let _ = img.dispatch_event(&ev);
                    }
                }
            }
        }
    });
    iv_sync_bar();
}

/// 计算「适应窗口」的基准尺寸并落到 img 上。
fn iv_fit() {
    let Some(img) = dom::by_id("iv-img") else { return };
    let Some(stage) = dom::by_id("iv-stage") else { return };
    let nw = prop_f64(&img, "naturalWidth");
    if nw == 0.0 {
        return;
    }
    let nh = prop_f64(&img, "naturalHeight");
    let sw = client_width(&stage) * 0.92;
    let sh = client_height(&stage) * 0.88;
    let fit = 1.0_f64.min(sw / nw).min(sh / nh);
    dom::style(&img, "width", &format!("{}px", (nw * fit).round() as i32));
    dom::style(&img, "height", &format!("{}px", (nh * fit).round() as i32));
    with_iv(|v| {
        v.fit_scale = fit;
        v.scale = 1.0;
    });
    iv_apply();
}

/// 把平移量夹在「图片还能盖住视口」的范围内。
fn iv_clamp_pan() {
    let Some(img) = dom::by_id("iv-img") else { return };
    let Some(stage) = dom::by_id("iv-stage") else { return };
    let st = iv();
    let w = prop_f64(&img, "clientWidth") * st.scale;
    let h = prop_f64(&img, "clientHeight") * st.scale;
    let mx = ((w - client_width(&stage)) / 2.0).max(0.0);
    let my = ((h - client_height(&stage)) / 2.0).max(0.0);
    let ox = st.ox.max(-mx).min(mx);
    let oy = st.oy.max(-my).min(my);
    let big = prop_f64(&img, "clientWidth") * st.scale > client_width(&stage) + 2.0
        || prop_f64(&img, "clientHeight") * st.scale > client_height(&stage) + 2.0;
    with_iv(|v| {
        v.ox = ox;
        v.oy = oy;
    });
    if let Some(root) = dom::by_id("iv") {
        dom::cls(&root, "panned", big);
    }
}

/// 把 scale/偏移写到 transform，并同步工具条可用状态。
fn iv_apply() {
    let Some(img) = dom::by_id("iv-img") else { return };
    iv_clamp_pan();
    let st = iv();
    let tf = format!(
        "translate({}px,{}px) scale({})",
        format!("{:.1}", st.ox),
        format!("{:.1}", st.oy),
        format!("{:.3}", st.scale)
    );
    dom::style(&img, "transform", &tf);
    let over = st.scale > 1.001;
    if let Some(stage) = dom::by_id("iv-stage") {
        dom::cls(&stage, "can-grab", over);
    }
    iv_sync_bar();
}

fn iv_sync_bar() {
    let st = iv();
    if let Some(p) = dom::by_id("iv-pct") {
        dom::text(&p, &format!("{}%", (st.scale * 100.0).round() as i32));
    }
    if let Some(zo) = dom::by_id("iv-zo") {
        dom::set_disabled(&zo, st.scale <= IV_MIN + 1e-6);
    }
    if let Some(zi) = dom::by_id("iv-zi") {
        dom::set_disabled(&zi, st.scale >= IV_MAX - 1e-6);
    }
    if let Some(cnt) = dom::by_id("iv-count") {
        let t = if st.list.len() > 1 {
            i18n::tf(
                "iv_of",
                &[
                    ("i", &(st.i + 1).to_string()),
                    ("n", &st.list.len().to_string()),
                ],
            )
        } else {
            String::new()
        };
        dom::text(&cnt, &t);
    }
    if let Some(pv) = dom::by_id("iv-prev") {
        dom::set_hidden(&pv, st.i <= 0);
    }
    if let Some(nx) = dom::by_id("iv-next") {
        dom::set_hidden(&nx, st.i >= st.list.len() - 1);
    }
}

/// 以视口内某个点为锚点缩放——缩放时光标下的那一块不跑。
fn iv_zoom_to(next: f64, cx: Option<f64>, cy: Option<f64>) {
    let Some(stage) = dom::by_id("iv-stage") else { return };
    let clamped = IV_MIN.max(IV_MAX.min(next));
    let st = iv();
    if (clamped - st.scale).abs() < 1e-4 {
        return;
    }
    let (cx, cy) = match (cx, cy) {
        (Some(x), Some(y)) => (x, y),
        _ => (client_width(&stage) / 2.0, client_height(&stage) / 2.0),
    };
    let k = clamped / st.scale;
    let dx = cx - client_width(&stage) / 2.0;
    let dy = cy - client_height(&stage) / 2.0;
    let ox = dx - (dx - st.ox) * k;
    let oy = dy - (dy - st.oy) * k;
    with_iv(|v| {
        v.ox = ox;
        v.oy = oy;
        v.scale = clamped;
        if clamped <= 1.0 {
            v.ox = 0.0;
            v.oy = 0.0;
        }
    });
    iv_apply();
}

fn iv_step(d: f64) {
    let st = iv();
    iv_zoom_to(st.scale + d, None, None);
}

fn iv_reset() {
    with_iv(|v| {
        v.scale = 1.0;
        v.ox = 0.0;
        v.oy = 0.0;
    });
    iv_apply();
}

fn iv_go(d: i32) {
    let st = iv();
    let n = st.i as i32 + d;
    if n < 0 || n >= st.list.len() as i32 {
        return;
    }
    with_iv(|v| v.i = n as usize);
    iv_render();
}

// ------------------------------------------------------------------ 字节 / 复制 / 保存

/// 当前这张图的字节（用于复制 / 保存 / 添加）。
async fn iv_bytes() -> Result<Blob, String> {
    let cur = current().ok_or_else(|| "no image".to_string())?;
    let url = img_src(&util::vstr(&cur, "src"));
    let local = url.starts_with("blob:") || url.starts_with("data:");
    fetch_blob(&url, !local).await
}

/// 非 PNG 先在 canvas 上转一遍（剪贴板只吃 PNG）。
async fn blob_to_png(blob: &Blob) -> Result<Blob, String> {
    let img = HtmlImageElement::new().map_err(|_| "image".to_string())?;
    let u = Url::create_object_url_with_blob(blob).map_err(js_err)?;
    let resolve_h = Rc::new(Cell::new(None::<JsValue>));
    let reject_h = Rc::new(Cell::new(None::<JsValue>));
    let img_c = img.clone();
    let u2 = u.clone();
    let promise = js_sys::Promise::new(&mut |res, rej| {
        resolve_h.set(Some(JsValue::from(res)));
        reject_h.set(Some(JsValue::from(rej)));
    });
    let onload = {
        let resolve_h = resolve_h.clone();
        let u2 = u2.clone();
        Closure::once_into_js(move || {
            let canvas: web_sys::HtmlCanvasElement =
                dom::create("canvas").dyn_into().map_err(|_| "canvas".to_string()).unwrap();
            let w = img_c.natural_width();
            let h = img_c.natural_height();
            canvas.set_width(w);
            canvas.set_height(h);
            let ctx: web_sys::CanvasRenderingContext2d = canvas
                .get_context("2d")
                .ok()
                .flatten()
                .and_then(|c| c.dyn_into().ok())
                .ok_or("ctx")
                .unwrap();
            let _ = ctx.draw_image_with_html_image_element(&img_c, 0.0, 0.0);
            let resolve_h2 = resolve_h.clone();
            let cb = Closure::once_into_js(move |b: JsValue| {
                if let Some(f) = resolve_h2.take() {
                    if let Ok(f) = f.dyn_into::<js_sys::Function>() {
                        let arr = js_sys::Array::new();
                        arr.push(&b);
                        let _ = js_sys::Reflect::apply(&f, &f, &arr);
                    }
                }
                let _ = Url::revoke_object_url(&u2);
            });
            let _ = canvas.to_blob_with_type(cb.unchecked_ref(), "image/png");
        })
    };
    let onerror = {
        let reject_h = reject_h.clone();
        let u2 = u2.clone();
        Closure::once_into_js(move || {
            if let Some(f) = reject_h.take() {
                if let Ok(f) = f.dyn_into::<js_sys::Function>() {
                    let arr = js_sys::Array::new();
                    arr.push(&JsValue::from_str("decode failed"));
                    let _ = js_sys::Reflect::apply(&f, &f, &arr);
                }
            }
            let _ = Url::revoke_object_url(&u2);
        })
    };
    img.set_onload(Some(onload.unchecked_ref()));
    img.set_onerror(Some(onerror.unchecked_ref()));
    img.set_src(&u);
    let out = JsFuture::from(promise).await.map_err(js_err)?;
    out.dyn_into::<Blob>().map_err(|_| "png encode failed".to_string())
}

/// 复制图片到剪贴板（PNG 走 ClipboardItem；非 PNG 先过 canvas）。
async fn iv_copy() {
    let blob = match iv_bytes().await {
        Ok(b) => b,
        Err(_) => {
            ui_kit::toast(&i18n::t("iv_copy_fail"));
            return;
        }
    };
    let win = dom::win();
    let ci_fn = js_sys::Reflect::get(&win, &JsValue::from_str("ClipboardItem"))
        .ok()
        .and_then(|v| v.dyn_into::<js_sys::Function>().ok());
    let cb = win.navigator().clipboard();
    let write_fn = js_sys::Reflect::get(&cb, &JsValue::from_str("write"))
        .ok()
        .and_then(|v| v.dyn_into::<js_sys::Function>().ok());
    let (Some(ci_fn), Some(write_fn)) = (ci_fn, write_fn) else {
        ui_kit::toast(&i18n::t("iv_copy_fail"));
        return;
    };
    let png = if blob.type_() == "image/png" {
        blob
    } else {
        match blob_to_png(&blob).await {
            Ok(b) => b,
            Err(_) => {
                ui_kit::toast(&i18n::t("iv_copy_fail"));
                return;
            }
        }
    };
    let item_obj = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&item_obj, &JsValue::from_str("image/png"), &png);
    let ctor_arr = js_sys::Array::new();
    ctor_arr.push(&item_obj);
    let item = js_sys::Reflect::construct(&ci_fn, &ctor_arr).unwrap_or(JsValue::UNDEFINED);
    let arr = js_sys::Array::new();
    arr.push(&item);
    let applied = js_sys::Reflect::apply(&write_fn, &cb, &arr).unwrap_or(JsValue::UNDEFINED);
    let promise = js_sys::Promise::from(applied);
    match JsFuture::from(promise).await {
        Ok(_) => ui_kit::toast(&i18n::t("iv_copy_ok")),
        Err(_) => ui_kit::toast(&i18n::t("iv_copy_fail")),
    }
}

/// 把图片字节真正落成磁盘文件，返回保存位置（拿得到的话）。
async fn save_image_bytes(name: &str, blob: Blob) -> Result<Option<Value>, String> {
    let clean_raw = name
        .chars()
        .map(|c| if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '_' } else { c })
        .collect::<String>();
    let clean = if clean_raw.is_empty() { "image.png".to_string() } else { clean_raw };

    let mut saved: Option<Value> = None;
    let url = format!("/api/fs/save-image?name={}", encode_uri(&clean));
    let init = web_sys::RequestInit::new();
    init.set_method("POST");
    let headers = web_sys::Headers::new().map_err(|_| "headers".to_string())?;
    let _ = headers.set("X-Parable-Token", &api::token());
    let _ = headers.set("Content-Type", "application/octet-stream");
    init.set_headers(&headers);
    init.set_body(&blob);
    let win = dom::win();
    let res: Response = match JsFuture::from(win.fetch_with_str_and_init(&url, &init)).await {
        Ok(r) => r.dyn_into().map_err(|_| "response".to_string())?,
        Err(_) => return Ok(None),
    };
    if res.ok() {
        if let Ok(t) = JsFuture::from(res.text().map_err(js_err)?).await {
            let s = t.as_string().unwrap_or_default();
            saved = Some(util::parse_json(&s));
        }
    }

    let file_name = saved
        .as_ref()
        .map(|v| util::vstr(v, "name"))
        .unwrap_or(clean.clone());
    let u = Url::create_object_url_with_blob(&blob).map_err(js_err)?;
    let a = dom::create("a");
    dom::attr(&a, "href", &u);
    dom::attr(&a, "download", &file_name);
    dom::append(&dom::body(), &a);
    let _ = js_sys::Reflect::get(&a, &JsValue::from_str("click"))
        .and_then(|f| f.dyn_into::<js_sys::Function>().map(|f| f.call0(&a)));
    dom::remove(&a);
    let u2 = u.clone();
    dom::set_timeout(8000, move || {
        let _ = Url::revoke_object_url(&u2);
    });
    Ok(saved)
}

/// 保存图片到本地。
async fn iv_save() {
    let Some(cur) = current() else { return };
    match iv_bytes().await {
        Ok(blob) => {
            let mut name = util::vstr(&cur, "name").trim().to_string();
            let s = util::vstr(&cur, "src");
            if name.is_empty() && !s.starts_with("blob:") && !s.starts_with("data:") {
                let last = s
                    .split('?')
                    .next()
                    .unwrap_or(&s)
                    .split('#')
                    .next()
                    .unwrap_or("")
                    .rsplit('/')
                    .next()
                    .unwrap_or("");
                name = decode_uri(last);
            }
            if name.is_empty() {
                name = "image".to_string();
            }
            let has_ext = name
                .rsplit('.')
                .next()
                .map(|e| e.len() >= 2 && e.len() <= 5 && e.chars().all(|c| c.is_ascii_alphanumeric()))
                .unwrap_or(false);
            if !has_ext {
                let ext = blob
                    .type_()
                    .split('/')
                    .nth(1)
                    .unwrap_or("png")
                    .replace("jpeg", "jpg");
                let ext = if ext.is_empty() { "png" } else { &ext };
                name = format!("{}.{}", name, ext);
            }
            match save_image_bytes(&name, blob).await {
                Ok(Some(saved)) => {
                    let p = util::vstr(&saved, "path");
                    if !p.is_empty() {
                        let mut list = iv().list;
                        if let Some(item) = list.get_mut(iv().i) {
                            item["path"] = serde_json::json!(p);
                            let nm = util::vstr(item, "name");
                            let nm_ext = nm
                                .rsplit('.')
                                .next()
                                .map(|e| !e.is_empty())
                                .unwrap_or(false);
                            if nm.is_empty() || !nm_ext {
                                item["name"] = serde_json::json!(util::vstr(&saved, "name"));
                            }
                        }
                        with_iv(|v| v.list = list);
                    }
                    ui_kit::toast(&i18n::t("iv_save_ok"));
                }
                Ok(None) => ui_kit::toast(&i18n::t("iv_save_ok")),
                Err(_) => ui_kit::toast(&i18n::t("iv_save_fail")),
            }
        }
        Err(_) => ui_kit::toast(&i18n::t("iv_save_fail")),
    }
}

// ------------------------------------------------------------------ 添加到聊天 / 定位

/// 「添加到聊天」：把图片作为附件塞进输入区（直接用工作区路径）。
fn iv_add_to_chat() {
    let Some(cur) = current() else { return };
    let Some(inp) = dom::by_id("ta") else {
        ui_kit::toast(&i18n::t("iv_no_composer"));
        return;
    };
    if state::atts().len() >= 6 {
        ui_kit::toast(&i18n::t("r2_add_full"));
        return;
    }
    let abs = util::vstr(&cur, "path");
    if abs.is_empty() {
        let cur2 = cur.clone();
        api::spawn(async move {
            match iv_bytes().await {
                Ok(blob) => {
                    let name = if util::vstr(&cur2, "name").is_empty() {
                        "image.png".to_string()
                    } else {
                        util::vstr(&cur2, "name")
                    };
                    let parts = js_sys::Array::new();
                    parts.push(&blob);
                    let file = File::new_with_blob_sequence(&parts, &name)
                        .map(|f| JsValue::from(f))
                        .unwrap_or(JsValue::UNDEFINED);
                    crate::voice::add_files(file);
                }
                Err(_) => ui_kit::toast(&i18n::t("iv_add_fail")),
            }
        });
        return;
    }
    let atts = state::atts();
    if atts.iter().any(|a| util::vstr(a, "path") == abs) {
        ui_kit::toast(&i18n::t("r2_added"));
        return;
    }
    let mut atts = atts;
    let att_name = if util::vstr(&cur, "name").is_empty() {
        "image".to_string()
    } else {
        util::vstr(&cur, "name")
    };
    atts.push(serde_json::json!({
        "path": abs,
        "name": att_name,
        "size": util::vnum(&cur, "size", 0.0),
        "type": "",
        "kind": "image",
        "loading": false,
        "url": img_src(&util::vstr(&cur, "src"))
    }));
    state::set_atts(atts);
    crate::voice::render_atts();
    crate::chat_run::sync();
    ui_kit::toast(&i18n::t("iv_added"));
    close_image();
    dom::focus(&inp);
}

/// 「在资源管理器中打开」：reveal 走的是绝对路径。
fn iv_reveal() {
    let Some(cur) = current() else {
        ui_kit::toast(&i18n::t("iv_reveal_fail"));
        return;
    };
    let p = util::vstr(&cur, "path");
    if p.is_empty() {
        ui_kit::toast(&i18n::t("iv_reveal_fail"));
        return;
    }
    let p2 = p.clone();
    api::spawn(async move {
        match api::post("/files/reveal", serde_json::json!({ "path": p2 })).await {
            Ok(_) => {
                let zh = crate::settings::s().lang == "zh";
                ui_kit::toast(if zh { "已打开文件所在位置" } else { "Opened file location" });
            }
            Err(_) => ui_kit::toast(&i18n::t("iv_reveal_fail")),
        }
    });
}

// ------------------------------------------------------------------ 右键菜单

fn iv_menu(x: f64, y: f64) {
    let Some(cm) = dom::by_id("cm") else { return };
    let cur = current();
    let it = |k: &str, label: &str, icon: &str| {
        format!(
            "<div class=\"cmi\" role=\"menuitem\" data-iv=\"{}\">{}<span>{}</span></div>",
            k,
            icon,
            util::esc(label)
        )
    };
    let mut h = String::new();
    h.push_str(&it("add", &i18n::t("iv_add_chat"), &icons::ic("plus")));
    h.push_str(&it("copy", &i18n::t("iv_copy"), &icons::ic("copy")));
    if let Some(c) = &cur {
        if !util::vstr(c, "path").is_empty() {
            h.push_str(&it("reveal", &i18n::t("iv_reveal"), &icons::ic("folder")));
        }
    }
    h.push_str("<div class=\"csep\"></div>");
    h.push_str(&it("save", &i18n::t("iv_download"), &icons::ic("dl")));
    dom::html(&cm, &h);
    dom::add_cls(&cm, "ivmenu");
    dom::add_cls(&cm, "open");
    let w = offset_width(&cm);
    let hgt = offset_height(&cm);
    let iw = js_sys::Reflect::get(&dom::win(), &JsValue::from_str("inner_width"))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(800.0);
    let ih = js_sys::Reflect::get(&dom::win(), &JsValue::from_str("inner_height"))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(600.0);
    let left = (x.max(8.0)).min(iw - w - 8.0).max(8.0);
    let top = (y.max(8.0)).min(ih - hgt - 8.0).max(8.0);
    dom::style(&cm, "left", &format!("{}px", left as i32));
    dom::style(&cm, "top", &format!("{}px", top as i32));

    for b in dom::qsa_in(&cm, "[data-iv]") {
        let b2 = b.clone();
        dom::on_click(&b, move |_ev| {
            let k = dom::data(&b2, "iv");
            close_iv_menu();
            match k.as_str() {
                "add" => iv_add_to_chat(),
                "copy" => api::spawn(async move { iv_copy().await }),
                "reveal" => iv_reveal(),
                "save" => api::spawn(async move { iv_save().await }),
                _ => {}
            }
        });
    }
    set_iv_menu_on(true);
}

fn close_iv_menu() {
    if !iv_menu_on() {
        return;
    }
    if let Some(cm) = dom::by_id("cm") {
        dom::rm_cls(&cm, "open");
        dom::rm_cls(&cm, "ivmenu");
        dom::html(&cm, "");
    }
    set_iv_menu_on(false);
}

// ------------------------------------------------------------------ 交互接线（init）

fn set_icon(id: &str, name: &str) {
    if let Some(e) = dom::by_id(id) {
        dom::html(&e, &icons::ic(name));
    }
}
fn set_title(id: &str, key: &str) {
    if let Some(e) = dom::by_id(id) {
        dom::attr(&e, "title", &i18n::t(key));
    }
}

pub fn init() {
    let Some(el) = dom::by_id("iv") else { return };
    let Some(stage) = dom::by_id("iv-stage") else { return };

    set_icon("iv-close", "x");
    set_icon("iv-zo", "zo");
    set_icon("iv-zi", "zi");
    set_icon("iv-fit", "fitmax");
    set_icon("iv-save", "dl");
    set_icon("iv-copy", "copy");
    set_icon("iv-more", "more");
    set_icon("iv-prev", "back");
    set_icon("iv-next", "chevr");

    set_title("iv-close", "iv_close");
    set_title("iv-zo", "iv_zoom_out");
    set_title("iv-zi", "iv_zoom_in");
    set_title("iv-pct", "iv_zoom_reset");
    set_title("iv-fit", "iv_fit");
    set_title("iv-save", "iv_save");
    set_title("iv-copy", "iv_copy");
    set_title("iv-more", "iv_more");
    set_title("iv-prev", "iv_prev");
    set_title("iv-next", "iv_next");
    if let Some(h) = dom::by_id("iv-hint") {
        dom::text(&h, &i18n::t("iv_hint"));
    }

    if let Some(b) = dom::by_id("iv-close") {
        dom::on_click0(&b, close_image);
    }
    if let Some(b) = dom::by_id("iv-zo") {
        dom::on_click(&b, move |_ev| iv_step(-0.5));
    }
    if let Some(b) = dom::by_id("iv-zi") {
        dom::on_click(&b, move |_ev| iv_step(0.5));
    }
    if let Some(b) = dom::by_id("iv-pct") {
        dom::on_click0(&b, iv_reset);
    }
    if let Some(b) = dom::by_id("iv-fit") {
        dom::on_click0(&b, iv_fit);
    }
    if let Some(b) = dom::by_id("iv-save") {
        dom::on_click(&b, |_ev| api::spawn(async move { iv_save().await }));
    }
    if let Some(b) = dom::by_id("iv-copy") {
        dom::on_click(&b, |_ev| api::spawn(async move { iv_copy().await }));
    }
    if let Some(b) = dom::by_id("iv-more") {
        let b2 = b.clone();
        dom::on_click(&b, move |ev| {
            dom::stop(&ev);
            let r = b2.get_bounding_client_rect();
            iv_menu(r.left() - 190.0, r.bottom() + 6.0);
        });
    }
    if let Some(b) = dom::by_id("iv-prev") {
        dom::on_click(&b, |_ev| iv_go(-1));
    }
    if let Some(b) = dom::by_id("iv-next") {
        dom::on_click(&b, |_ev| iv_go(1));
    }

    // 点背景关闭：只有点在舞台上、且不是拖动结束时才算。
    let stage_c = stage.clone();
    dom::listen_click(&stage, move |ev| {
        if dom::target_el(&ev).as_ref() == Some(&stage_c) && !iv().dragging {
            close_image();
        }
    });

    // 滚轮缩放：passive:false 才能 preventDefault，避免连带滚动背景。
    let stage_w = stage.clone();
    dom::on_event(&stage, "wheel", move |ev| {
        if !iv().open {
            return;
        }
        let Some(w) = ev.dyn_ref::<WheelEvent>() else { return };
        dom::prevent(&ev);
        let rect = stage_w.get_bounding_client_rect();
        let dy = match w.delta_mode() {
            1 => w.delta_y() as f64 * 16.0,
            2 => w.delta_y() as f64 * rect.height(),
            _ => w.delta_y() as f64,
        };
        let clamped = dy.max(-300.0).min(300.0);
        let mut next = iv().scale * (-clamped * 0.002).exp();
        if dy.abs() > 300.0 {
            next = if dy < 0.0 { IV_MAX } else { IV_MIN };
        }
        iv_zoom_to(
            next,
            Some(w.client_x() as f64 - rect.left()),
            Some(w.client_y() as f64 - rect.top()),
        );
    });

    // 拖动平移 + 双击复位
    let stage_p = stage.clone();
    dom::on_event(&stage, "pointerdown", move |ev| {
        let Some(p) = ev.dyn_ref::<PointerEvent>() else { return };
        if p.button() != 0 || iv().scale <= 1.001 {
            return;
        }
        dom::prevent(&ev);
        with_iv(|v| v.dragging = false);
        let st = iv();
        set_iv_drag(Some(Drag {
            x: p.client_x() as f64,
            y: p.client_y() as f64,
            ox: st.ox,
            oy: st.oy,
            id: p.pointer_id(),
        }));
        let _ = stage_p.set_pointer_capture(p.pointer_id());
    });
    let el_m = el.clone();
    dom::on_event(&stage, "pointermove", move |ev| {
        let Some(p) = ev.dyn_ref::<PointerEvent>() else { return };
        let Some(d) = iv_drag() else { return };
        if p.pointer_id() != d.id {
            return;
        }
        let dx = p.client_x() as f64 - d.x;
        let dy = p.client_y() as f64 - d.y;
        if !iv().dragging && (dx * dx + dy * dy).sqrt() > 3.0 {
            with_iv(|v| v.dragging = true);
            dom::add_cls(&el_m, "dragging");
        }
        if !iv().dragging {
            return;
        }
        with_iv(|v| {
            v.ox = d.ox + dx;
            v.oy = d.oy + dy;
        });
        iv_apply();
    });
    let el_u = el.clone();
    let stage_u = stage.clone();
    let end_drag = move |ev: web_sys::Event| {
        let Some(d) = iv_drag() else { return };
        if let Some(p) = ev.dyn_ref::<PointerEvent>() {
            if p.pointer_id() != d.id {
                return;
            }
        }
        let moved = iv().dragging;
        let _ = stage_u.release_pointer_capture(d.id);
        set_iv_drag(None);
        dom::rm_cls(&el_u, "dragging");
        dom::set_timeout(0, || with_iv(|v| v.dragging = false));
        if !moved {
            with_iv(|v| v.dragging = false);
        }
    };
    dom::on_event(&stage, "pointerup", end_drag.clone());
    dom::on_event(&stage, "pointercancel", end_drag);

    if let Some(img) = dom::by_id("iv-img") {
        dom::on_event(&img, "dblclick", move |ev| {
            dom::prevent(&ev);
            iv_reset();
        });
    }

    // 右键菜单：与 ZCode 一致的四项
    dom::on_event(&el, "contextmenu", move |ev| {
        if !iv().open {
            return;
        }
        let Some(tg) = dom::target_el(&ev) else { return };
        if dom::closest(&tg, "input,textarea,[contenteditable]").is_some() {
            return;
        }
        dom::prevent(&ev);
        if let Some(me) = ev.dyn_ref::<MouseEvent>() {
            iv_menu(me.client_x() as f64, me.client_y() as f64);
        }
    });

    // 键盘：Esc 关闭、←/→ 切换、+/- 缩放、0 复位
    doc_listen("keydown", move |ev| {
        if !iv().open {
            return;
        }
        let Some(k) = ev.dyn_ref::<web_sys::KeyboardEvent>() else { return };
        if let Some(tg) = dom::target_el(&ev) {
            if dom::closest(&tg, "input,textarea,[contenteditable]").is_some() {
                return;
            }
        }
        match k.key().as_str() {
            "Escape" => {
                dom::prevent(&ev);
                close_image();
            }
            "ArrowLeft" => {
                dom::prevent(&ev);
                iv_go(-1);
            }
            "ArrowRight" => {
                dom::prevent(&ev);
                iv_go(1);
            }
            "+" | "=" => {
                dom::prevent(&ev);
                iv_step(0.5);
            }
            "-" => {
                dom::prevent(&ev);
                iv_step(-0.5);
            }
            "0" => {
                dom::prevent(&ev);
                iv_reset();
            }
            _ => {}
        }
    });

    // 点别处关掉灯箱菜单（用 click，不吃掉菜单项自身的点击）。
    doc_listen("click", move |ev| {
        if !iv_menu_on() {
            return;
        }
        let Some(tg) = dom::target_el(&ev) else { return };
        if dom::closest(&tg, "#cm").is_some() || dom::closest(&tg, "#iv-more").is_some() {
            return;
        }
        close_iv_menu();
    });
    doc_listen("contextmenu", move |ev| {
        if !iv_menu_on() {
            return;
        }
        let Some(tg) = dom::target_el(&ev) else { return };
        if dom::closest(&tg, "#cm").is_some()
            || dom::closest(&tg, "#iv").is_some()
            || dom::closest(&tg, ".spimgwrap").is_some()
        {
            return;
        }
        close_iv_menu();
    });
}
