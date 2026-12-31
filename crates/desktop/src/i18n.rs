//! Bilingual (zh / en) string table.
//!
//! The table itself is shared verbatim with the web UI (`crates/ui/src/i18n.json`) so the
//! desktop shell speaks exactly the same vocabulary; keys are looked up as `t("key")` with
//! graceful fallback to the key itself when a string is missing.

use serde_json::Value;
use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};

static TABLES: OnceLock<HashMap<String, HashMap<String, Value>>> = OnceLock::new();
static LANG: OnceLock<RwLock<String>> = OnceLock::new();

const RAW: &str = include_str!("../../ui/src/i18n.json");

fn tables() -> &'static HashMap<String, HashMap<String, Value>> {
    TABLES.get_or_init(|| {
        let mut out: HashMap<String, HashMap<String, Value>> = HashMap::new();
        if let Ok(v) = serde_json::from_str::<Value>(RAW) {
            if let Some(obj) = v.as_object() {
                for (lang, tab) in obj {
                    let mut m = HashMap::new();
                    if let Some(o) = tab.as_object() {
                        for (k, val) in o {
                            m.insert(k.clone(), val.clone());
                        }
                    }
                    out.insert(lang.clone(), m);
                }
            }
        }
        out
    })
}

/// Resolve an app language setting ("auto" | "zh" | "en" | "ja"…) into a table key.
pub fn resolve_lang(setting: &str) -> String {
    let s = setting.trim().to_lowercase();
    if s == "en" || s == "zh" || s == "ja" || s == "ko" || s == "fr" || s == "de" || s == "es" || s == "ru" {
        return s;
    }
    if s.starts_with("en") {
        return "en".into();
    }
    // "auto" → follow the OS locale; default zh (the product's primary audience).
    if let Some(loc) = sys_locale() {
        let l = loc.to_lowercase();
        if l.starts_with("zh") {
            return "zh".into();
        }
        if l.starts_with("en") {
            return "en".into();
        }
    }
    "zh".into()
}

fn sys_locale() -> Option<String> {
    for k in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(v) = std::env::var(k) {
            if !v.trim().is_empty() && v != "C" && v != "POSIX" {
                return Some(v);
            }
        }
    }
    None
}

pub fn set_lang(l: &str) {
    let rw = LANG.get_or_init(|| RwLock::new("zh".into()));
    if let Ok(mut w) = rw.write() {
        *w = l.to_string();
    }
}

pub fn lang() -> String {
    LANG.get_or_init(|| RwLock::new("zh".into()))
        .read()
        .map(|g| g.clone())
        .unwrap_or_else(|_| "zh".into())
}

pub fn is_zh() -> bool {
    lang() != "en"
}

fn lookup(key: &str) -> Option<Value> {
    let t = tables();
    let l = lang();
    if let Some(tab) = t.get(&l) {
        if let Some(v) = tab.get(key) {
            return Some(v.clone());
        }
    }
    if let Some(tab) = t.get("zh") {
        if let Some(v) = tab.get(key) {
            return Some(v.clone());
        }
    }
    if let Some(tab) = t.get("en") {
        if let Some(v) = tab.get(key) {
            return Some(v.clone());
        }
    }
    None
}

/// Translate `key`. Unknown keys degrade to the key itself.
pub fn t(key: &str) -> String {
    match lookup(key) {
        Some(Value::String(s)) => s,
        Some(Value::Array(a)) => a
            .iter()
            .map(|x| x.as_str().unwrap_or("").to_string())
            .collect::<Vec<_>>()
            .join(" "),
        Some(other) => other.to_string(),
        None => key.to_string(),
    }
}

/// Translate with `{name}` placeholder substitution: `tf("k", &[("n", "3")])`.
pub fn tf(key: &str, args: &[(&str, &str)]) -> String {
    let mut s = t(key);
    for (k, v) in args {
        s = s.replace(&format!("{{{}}}", k), v);
        // Some tables use bare `%s` / `%d` style placeholders.
    }
    s
}

/// Translate `key`, or fall back to the given `zh` / `en` literals when the shared table
/// has no entry for it (used for desktop-only labels such as the stats popover).
pub fn t_or(key: &str, zh: &str, en: &str) -> String {
    match lookup(key) {
        Some(Value::String(s)) => s,
        _ => {
            if is_zh() {
                zh.to_string()
            } else {
                en.to_string()
            }
        }
    }
}

pub fn t_arr(key: &str) -> Vec<String> {
    match lookup(key) {
        Some(Value::Array(a)) => a
            .iter()
            .map(|x| match x {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .collect(),
        Some(Value::String(s)) => vec![s],
        _ => Vec::new(),
    }
}