//! Small shared helpers: escaping, emoji stripping, async sleep, loose JSON accessors.

use serde_json::Value;

/// HTML-escape (same five characters as the legacy `esc()`).
pub fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// Remove emoji code points (`EMOJI_RE` in the legacy JS). Display-only.
pub fn no_emoji(s: &str) -> String {
    s.chars()
        .filter(|c| {
            let u = *c as u32;
            !((0x1F000..=0x1FAFF).contains(&u)
                || (0x1F1E6..=0x1F1FF).contains(&u)
                || u == 0xFE0F
                || u == 0x200D)
        })
        .collect()
}

/// Recursively strip emoji from every string inside a JSON value.
pub fn strip_emoji_deep(v: &Value) -> Value {
    match v {
        Value::String(s) => Value::String(no_emoji(s)),
        Value::Array(a) => Value::Array(a.iter().map(strip_emoji_deep).collect()),
        Value::Object(o) => Value::Object(o.iter().map(|(k, v)| (k.clone(), strip_emoji_deep(v))).collect()),
        other => other.clone(),
    }
}

/// `sleep(ms)` as an awaitable future.
pub async fn sleep(ms: i32) {
    let p = js_sys::Promise::new(&mut |resolve, _| {
        crate::dom::set_timeout(ms.max(0), move || {
            let _ = resolve.call0(&wasm_bindgen::JsValue::UNDEFINED);
        });
    });
    let _ = wasm_bindgen_futures::JsFuture::from(p).await;
}

// ------------------------------------------------------------------ JSON accessors (loose, JS-like)

/// `obj[key]` as a Value reference (Null when missing / not an object).
pub fn vget(v: &Value, key: &str) -> Value {
    v.get(key).cloned().unwrap_or(Value::Null)
}
/// `String(obj[key] ?? '')` — numbers/bools are stringified like JS template interpolation.
pub fn vstr(v: &Value, key: &str) -> String {
    match v.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}
/// Stringify any JSON scalar like JS `String(x)` (objects/arrays -> JSON text).
pub fn to_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}
pub fn vbool(v: &Value, key: &str, default: bool) -> bool {
    match v.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0) != 0.0,
        Some(Value::String(s)) => !s.is_empty(),
        _ => default,
    }
}
pub fn vnum(v: &Value, key: &str, default: f64) -> f64 {
    match v.get(key) {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(default),
        Some(Value::String(s)) => s.parse::<f64>().unwrap_or(default),
        Some(Value::Bool(b)) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        _ => default,
    }
}
pub fn varr(v: &Value, key: &str) -> Vec<Value> {
    match v.get(key) {
        Some(Value::Array(a)) => a.clone(),
        _ => Vec::new(),
    }
}

/// JS truthiness for a JSON value.
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().unwrap_or(0.0) != 0.0,
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

/// Parse JSON text, returning Null on empty/invalid input (mirrors JS `JSON.parse` guarded use).
pub fn parse_json(s: &str) -> Value {
    if s.trim().is_empty() {
        return Value::Null;
    }
    serde_json::from_str(s).unwrap_or(Value::Null)
}

/// `console.error` / `console.warn` / `console.log` helpers for debugging.
pub fn log_err(msg: &str) {
    web_sys::console::error_1(&wasm_bindgen::JsValue::from_str(msg));
}
pub fn log_warn(msg: &str) {
    web_sys::console::warn_1(&wasm_bindgen::JsValue::from_str(msg));
}