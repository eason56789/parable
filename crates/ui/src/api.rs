//! Backend bridge: token, `api()` fetch wrapper, SSE `EventSource` helpers.
//!
//! Async JS `fetch` maps to Rust `async fn`; call them from event handlers with
//! `spawn_local(async move { ... })` (re-exported here as `spawn`).

use crate::dom;
use crate::util::parse_json;
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;
use web_sys::{AbortController, EventSource, RequestInit, Response};

thread_local! {
    static TOKEN: RefCell<String> = RefCell::new(String::new());
    static TOKEN_INIT: Cell<bool> = const { Cell::new(false) };
}

/// Resolve `window.__PARABLE_TOKEN || ?token= || localStorage['parable.token']`,
/// persist it, strip `?token=` from the address bar, and remember it in memory.
pub fn init_token() -> String {
    TOKEN.with(|c| {
        if !TOKEN_INIT.with(|i| i.get()) {
            let mut t = dom::window_str("__PARABLE_TOKEN");
            let win = dom::win();
            let loc = win.location();
            let search = loc.search().unwrap_or_default();
            if t.is_empty() && search.contains("token=") {
                let sp = web_sys::UrlSearchParams::new_with_str(&search).ok();
                if let Some(sp) = sp {
                    if let Some(v) = sp.get("token") {
                        t = v;
                    }
                }
            }
            if t.is_empty() {
                t = dom::ls_get("parable.token").unwrap_or_default();
            }
            if !t.is_empty() {
                dom::ls_set("parable.token", &t);
            }
            if search.contains("token=") {
                let path = loc.pathname().unwrap_or_default();
                let hash = loc.hash().unwrap_or_default();
                if let Ok(hist) = win.history() {
                    let u = format!("{path}{hash}");
                    let _ = hist.replace_state_with_url(&JsValue::NULL, "", Some(&u));
                }
            }
            *c.borrow_mut() = t.clone();
            TOKEN_INIT.with(|i| i.set(true));
            t
        } else {
            c.borrow().clone()
        }
    })
}

pub fn token() -> String {
    TOKEN.with(|c| {
        if c.borrow().is_empty() {
            init_token()
        } else {
            c.borrow().clone()
        }
    })
}

/// `spawn_local` re-export: run a future on the current thread.
pub fn spawn<F: std::future::Future<Output = ()> + 'static>(f: F) {
    wasm_bindgen_futures::spawn_local(f);
}

/// `api(path, {method, body, timeout})` — returns parsed JSON (Null for empty body).
/// Errors are the server's `{error}` message (or `HTTP <status>`), matching the legacy JS.
pub async fn req(method: &str, path: &str, body: Option<Value>, timeout_ms: u32) -> Result<Value, String> {
    let url = format!("/api{path}");
    let init = RequestInit::new();
    init.set_method(method);
    let headers = web_sys::Headers::new().ok();
    if let Some(h) = &headers {
        let _ = h.set("X-Parable-Token", &token());
        if body.is_some() {
            let _ = h.set("Content-Type", "application/json");
        }
    }
    if let Some(h) = headers {
        init.set_headers(&h);
    }
    if let Some(b) = body {
        init.set_body(&JsValue::from_str(&b.to_string()));
    }
    // timeout via AbortController
    let ac = AbortController::new().ok();
    let aborted = Rc::new(Cell::new(false));
    // 只保存「本请求自己」的定时器 id：并发请求各自清理自己的，互不影响
    // （原先 KEEP_TIMERS 用 drain(..) 排空全局列表，会把其它在途请求的超时兜底一并清掉）。
    let timer_id = Rc::new(Cell::new(0i32));
    if let Some(ac) = &ac {
        init.set_signal(Some(&ac.signal()));
        let ab = aborted.clone();
        let ac2 = ac.clone();
        let id = dom::set_timeout(timeout_ms.max(1000) as i32, move || {
            ab.set(true);
            let _ = ac2.abort();
        });
        timer_id.set(id);
    }
    let win = dom::win();
    let res: Result<Response, JsValue> = {
        let p = win.fetch_with_str_and_init(&url, &init);
        match JsFuture::from(p).await {
            Ok(r) => r.dyn_into::<Response>().map_err(|_| JsValue::NULL),
            Err(e) => Err(e),
        }
    };
    // clear only this request's timeout
    let my_timer = timer_id.get();
    if my_timer != 0 {
        dom::clear_timeout(my_timer);
        timer_id.set(0);
    }
    let resp = match res {
        Ok(r) => r,
        Err(e) => {
            if aborted.get() {
                let lang = dom::root_el().get_attribute("lang").unwrap_or_default();
                return Err(if lang == "zh-CN" { "请求超时".to_string() } else { "Request timed out".to_string() });
            }
            return Err(js_err_text(&e));
        }
    };
    let status = resp.status();
    let status_text = resp.status_text();
    let text = match resp.text() {
        Ok(p) => match JsFuture::from(p).await {
            Ok(v) => v.as_string().unwrap_or_default(),
            Err(e) => return Err(js_err_text(&e)),
        },
        Err(_) => String::new(),
    };
    let data = if text.trim().is_empty() {
        Value::Null
    } else {
        serde_json::from_str::<Value>(&text).unwrap_or_else(|_| serde_json::json!({ "raw": text }))
    };
    if !(200..300).contains(&status) {
        let msg = match data.get("error") {
            Some(Value::String(s)) if !s.is_empty() => s.clone(),
            _ => format!("{status} {status_text}"),
        };
        return Err(msg);
    }
    Ok(data)
}

fn js_err_text(e: &JsValue) -> String {
    js_sys::Reflect::get(e, &JsValue::from_str("message"))
        .ok()
        .and_then(|v| v.as_string())
        .or_else(|| e.as_string())
        .unwrap_or_else(|| "Failed to fetch".to_string())
}

pub async fn get(path: &str) -> Result<Value, String> {
    req("GET", path, None, 180_000).await
}
pub async fn get_timeout(path: &str, timeout_ms: u32) -> Result<Value, String> {
    req("GET", path, None, timeout_ms).await
}
pub async fn post(path: &str, body: Value) -> Result<Value, String> {
    req("POST", path, Some(body), 180_000).await
}
pub async fn patch(path: &str, body: Value) -> Result<Value, String> {
    req("PATCH", path, Some(body), 180_000).await
}
pub async fn put(path: &str, body: Value) -> Result<Value, String> {
    req("PUT", path, Some(body), 180_000).await
}
pub async fn delete(path: &str) -> Result<Value, String> {
    req("DELETE", path, None, 180_000).await
}
pub async fn delete_body(path: &str, body: Value) -> Result<Value, String> {
    req("DELETE", path, Some(body), 180_000).await
}

/// Fire-and-forget `PATCH /api/config` with the current settings.
pub fn spawn_patch_config() {
    spawn(async move {
        let _ = patch("/config", crate::settings::settings_patch()).await;
    });
}

/// Open an `EventSource` on `url` (already including `?token=`).
pub fn open_sse(url: &str) -> Option<EventSource> {
    EventSource::new(url).ok()
}

/// `es.onmessage = ev => f(ev.data)`
pub fn es_on_message<F: Fn(String) + 'static>(es: &EventSource, f: F) {
    let cb = Closure::<dyn Fn(web_sys::MessageEvent)>::new(move |ev: web_sys::MessageEvent| {
        let data = ev.data().as_string().unwrap_or_default();
        f(data);
    });
    es.set_onmessage(Some(cb.as_ref().unchecked_ref()));
    cb.forget();
}

/// `es.onerror = () => f()`
pub fn es_on_error<F: Fn() + 'static>(es: &EventSource, f: F) {
    let cb = Closure::<dyn Fn()>::new(f);
    es.set_onerror(Some(cb.as_ref().unchecked_ref()));
    cb.forget();
}

/// `es.onopen = () => f()`
pub fn es_on_open<F: Fn() + 'static>(es: &EventSource, f: F) {
    let cb = Closure::<dyn Fn()>::new(f);
    es.set_onopen(Some(cb.as_ref().unchecked_ref()));
    cb.forget();
}

/// Close an EventSource (sets handlers to None first to break reference cycles).
pub fn close_sse(es: EventSource) {
    es.set_onmessage(None);
    es.set_onerror(None);
    es.set_onopen(None);
    es.close();
}

/// Parse SSE event data text into JSON (Null if invalid).
pub fn parse_event(data: &str) -> Value {
    parse_json(data)
}

/// Join two 'static Value-returning futures concurrently via JS Promise.all.
/// Both futures start together; failures become Value::Null.
pub async fn join2_value<A, B>(a: A, b: B) -> (Value, Value)
where
    A: std::future::Future<Output = Value> + 'static,
    B: std::future::Future<Output = Value> + 'static,
{
    let pa = wasm_bindgen_futures::future_to_promise(async move {
        Ok(wasm_bindgen::JsValue::from_str(&a.await.to_string()))
    });
    let pb = wasm_bindgen_futures::future_to_promise(async move {
        Ok(wasm_bindgen::JsValue::from_str(&b.await.to_string()))
    });
    let arr = js_sys::Array::new();
    arr.push(&pa);
    arr.push(&pb);
    let both = wasm_bindgen_futures::JsFuture::from(js_sys::Promise::all(&arr)).await;
    let decode = |idx: u32| -> Value {
        both.as_ref()
            .ok()
            .and_then(|v| js_sys::Array::from(v).get(idx).as_string())
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .unwrap_or(Value::Null)
    };
    (decode(0), decode(1))
}

/// Join two unit-returning async actions concurrently (best-effort; errors ignored).
pub async fn join_unit<A, B>(a: A, b: B)
where
    A: std::future::Future<Output = ()> + 'static,
    B: std::future::Future<Output = ()> + 'static,
{
    let pa = wasm_bindgen_futures::future_to_promise(async move { a.await; Ok(wasm_bindgen::JsValue::NULL) });
    let pb = wasm_bindgen_futures::future_to_promise(async move { b.await; Ok(wasm_bindgen::JsValue::NULL) });
    let arr = js_sys::Array::new();
    arr.push(&pa);
    arr.push(&pb);
    let _ = wasm_bindgen_futures::JsFuture::from(js_sys::Promise::all(&arr)).await;
}

