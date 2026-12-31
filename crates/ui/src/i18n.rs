//! i18n tables (`L` zh/en, `PG` page blurbs) + helpers, ported from the legacy JS.
//! Data lives in `i18n.json` / `pg.json` (generated once from the legacy index.html
//! by `scripts/gen_ui_static.mjs`).

use serde_json::Value;
use std::cell::RefCell;

thread_local! {
    static L: RefCell<Option<Value>> = const { RefCell::new(None) };
    static PG: RefCell<Option<Value>> = const { RefCell::new(None) };
}

fn table() -> Value {
    L.with(|c| {
        let mut g = c.borrow_mut();
        if g.is_none() {
            *g = Some(serde_json::from_str(include_str!("i18n.json")).unwrap_or(Value::Null));
        }
        g.clone().unwrap_or(Value::Null)
    })
}

fn pg_table() -> Value {
    PG.with(|c| {
        let mut g = c.borrow_mut();
        if g.is_none() {
            *g = Some(serde_json::from_str(include_str!("pg.json")).unwrap_or(Value::Null));
        }
        g.clone().unwrap_or(Value::Null)
    })
}

/// `t(key)` — current language, falling back to zh, then to the key itself.
pub fn t(key: &str) -> String {
    let lang = crate::settings::s().lang;
    t_in(&lang, key)
}

pub fn t_in(lang: &str, key: &str) -> String {
    let tbl = table();
    for l in [lang, "zh"] {
        if let Some(Value::String(s)) = tbl.get(l).and_then(|m| m.get(key)) {
            return s.clone();
        }
    }
    key.to_string()
}

/// `t(key)` for array-valued keys (`g` greetings, `chips`, `cp`, `md`).
pub fn t_arr(key: &str) -> Vec<String> {
    let lang = crate::settings::s().lang;
    let tbl = table();
    for l in [lang.as_str(), "zh"] {
        if let Some(Value::Array(a)) = tbl.get(l).and_then(|m| m.get(key)) {
            return a.iter().map(crate::util::to_str).collect();
        }
    }
    Vec::new()
}

/// `t(key).replace('{a}', av).replace('{b}', bv)...`
pub fn tf(key: &str, args: &[(&str, &str)]) -> String {
    let mut s = t(key);
    for (k, v) in args {
        s = s.replace(&format!("{{{k}}}"), v);
    }
    s
}

/// `PG[lang][name]` page blurb -> (title, description); falls back to zh.
pub fn pg(name: &str) -> (String, String) {
    let lang = crate::settings::s().lang;
    let tbl = pg_table();
    for l in [lang.as_str(), "zh"] {
        if let Some(Value::Array(a)) = tbl.get(l).and_then(|m| m.get(name)) {
            let title = a.first().map(crate::util::to_str).unwrap_or_default();
            let desc = a.get(1).map(crate::util::to_str).unwrap_or_default();
            return (title, desc);
        }
    }
    (name.to_string(), String::new())
}