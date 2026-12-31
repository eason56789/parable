//! Small JSON + formatting helpers shared by the native desktop shell.
#![allow(dead_code)]

use serde_json::Value;

pub fn s(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

pub fn vstr(v: &Value, key: &str) -> String {
    match v.get(key) {
        Some(Value::String(x)) => x.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

pub fn vstr_or(v: &Value, keys: &[&str]) -> String {
    for k in keys {
        let x = vstr(v, k);
        if !x.is_empty() {
            return x;
        }
    }
    String::new()
}

pub fn vnum(v: &Value, key: &str) -> f64 {
    v.get(key)
        .and_then(|x| x.as_f64().or_else(|| x.as_str().and_then(|s| s.parse().ok())))
        .unwrap_or(0.0)
}

pub fn vu64(v: &Value, key: &str) -> u64 {
    vnum(v, key) as u64
}

pub fn vbool(v: &Value, key: &str) -> bool {
    match v.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0) != 0,
        Some(Value::String(s)) => s == "true" || s == "1",
        _ => false,
    }
}

pub fn varr<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    match v.get(key) {
        Some(Value::Array(a)) => a.as_slice(),
        _ => &[],
    }
}

pub fn arr_of<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    varr(v, key)
}

/// Unix millis now.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Auto-detect whether a timestamp is in seconds (10 digits) or millis.
pub fn norm_ts(t: u64) -> u64 {
    if t > 0 && t < 100_000_000_000 {
        t * 1000
    } else {
        t
    }
}

pub fn fmt_big(n: f64) -> String {
    let n = n as u64;
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 10_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else if n >= 1000 {
        format!("{:.1}k", n as f64 / 1000.0)
    } else {
        n.to_string()
    }
}

pub fn fmt_dur_ms(ms: f64) -> String {
    if ms < 1000.0 {
        format!("{}ms", ms.round() as i64)
    } else if ms < 60_000.0 {
        format!("{:.1}s", ms / 1000.0)
    } else {
        let s = (ms / 1000.0).round() as i64;
        format!("{}m{}s", s / 60, s % 60)
    }
}

/// "3 分钟前" / "2h ago" style relative time; falls back to date for old entries.
pub fn fmt_ago(ts_ms: u64, zh: bool) -> String {
    if ts_ms == 0 {
        return String::new();
    }
    let now = now_ms();
    if ts_ms > now + 5_000 {
        return String::new();
    }
    let d = (now - ts_ms) / 1000;
    if d < 60 {
        return if zh { "刚刚".into() } else { "just now".into() };
    }
    if d < 3600 {
        let m = d / 60;
        return if zh { format!("{} 分钟前", m) } else { format!("{}m ago", m) };
    }
    if d < 86_400 {
        let h = d / 3600;
        return if zh { format!("{} 小时前", h) } else { format!("{}h ago", h) };
    }
    if d < 86_400 * 30 {
        let days = d / 86_400;
        return if zh { format!("{} 天前", days) } else { format!("{}d ago", days) };
    }
    fmt_date(ts_ms)
}

pub fn fmt_date(ts_ms: u64) -> String {
    use chrono::TimeZone;
    if let Some(dt) = chrono::Local.timestamp_millis_opt(ts_ms as i64).single() {
        dt.format("%Y-%m-%d").to_string()
    } else {
        String::new()
    }
}

pub fn fmt_clock(ts_ms: u64) -> String {
    use chrono::TimeZone;
    if let Some(dt) = chrono::Local.timestamp_millis_opt(ts_ms as i64).single() {
        dt.format("%H:%M").to_string()
    } else {
        String::new()
    }
}

/// Parse "#rrggbb" / "#rgb" into egui Color32.
pub fn parse_hex(s: &str) -> Option<egui::Color32> {
    let h = s.trim().trim_start_matches('#');
    let full = match h.len() {
        3 => h.chars().flat_map(|c| [c, c]).collect::<String>(),
        6 => h.to_string(),
        _ => return None,
    };
    let r = u8::from_str_radix(&full[0..2], 16).ok()?;
    let g = u8::from_str_radix(&full[2..4], 16).ok()?;
    let b = u8::from_str_radix(&full[4..6], 16).ok()?;
    Some(egui::Color32::from_rgb(r, g, b))
}

/// True if the value looks like the server's masked secret ("sk-…abcd" / "••••").
pub fn looks_masked(v: &str) -> bool {
    v.contains('…') || v.contains('•') || v.contains("****")
}
/// Open an external URL with the system default browser (http / https / mailto only).
/// Runs on a detached thread so it never blocks the UI thread.
pub fn open_external(url: &str) {
    let u = url.trim();
    if u.is_empty()
        || !(u.starts_with("http://") || u.starts_with("https://") || u.starts_with("mailto:"))
    {
        return;
    }
    let owned = u.to_string();
    std::thread::spawn(move || {
        if let Err(e) = open::that_detached(&owned) {
            tracing::warn!("open_external({}) failed: {}", owned, e);
        }
    });
}
