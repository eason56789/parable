//! i18n tables (`L` zh/en, `PG` page blurbs) + helpers, ported from the legacy JS.
//! Data lives in `i18n.json` / `pg.json` (generated once from the legacy index.html
//! by `scripts/gen_ui_static.mjs`).

use serde_json::Value;
use std::cell::RefCell;

thread_local! {
    static L: RefCell<Option<Value>> = const { RefCell::new(None) };
    static PG: RefCell<Option<Value>> = const { RefCell::new(None) };
}

/// Run `f` against a shared borrow of the i18n table without deep-cloning it.
/// The table is parsed lazily on first use; a parse failure leaves `Value::Null`,
/// matching the original fallback behaviour.
fn with_l<R>(f: impl FnOnce(&Value) -> R) -> R {
    L.with(|c| {
        let mut g = c.borrow_mut();
        if g.is_none() {
            *g = Some(serde_json::from_str(include_str!("i18n.json")).unwrap_or(Value::Null));
        }
        let null = Value::Null;
        f(g.as_ref().unwrap_or(&null))
    })
}

/// Same as [`with_l`], for the page-blurb table.
fn with_pg<R>(f: impl FnOnce(&Value) -> R) -> R {
    PG.with(|c| {
        let mut g = c.borrow_mut();
        if g.is_none() {
            *g = Some(serde_json::from_str(include_str!("pg.json")).unwrap_or(Value::Null));
        }
        let null = Value::Null;
        f(g.as_ref().unwrap_or(&null))
    })
}

/// `t(key)` — current language, falling back to zh, then to the key itself.
pub fn t(key: &str) -> String {
    t_in(&crate::settings::lang(), key)
}

pub fn t_in(lang: &str, key: &str) -> String {
    with_l(|tbl| {
        for l in [lang, "zh"] {
            if let Some(Value::String(s)) = tbl.get(l).and_then(|m| m.get(key)) {
                return s.clone();
            }
        }
        key.to_string()
    })
}

/// `t(key)` for array-valued keys (`g` greetings, `chips`, `cp`, `md`).
pub fn t_arr(key: &str) -> Vec<String> {
    let lang = crate::settings::lang();
    with_l(|tbl| {
        for l in [lang.as_str(), "zh"] {
            if let Some(Value::Array(a)) = tbl.get(l).and_then(|m| m.get(key)) {
                return a.iter().map(crate::util::to_str).collect();
            }
        }
        Vec::new()
    })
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
    let lang = crate::settings::lang();
    with_pg(|tbl| {
        for l in [lang.as_str(), "zh"] {
            if let Some(Value::Array(a)) = tbl.get(l).and_then(|m| m.get(name)) {
                let title = a.first().map(crate::util::to_str).unwrap_or_default();
                let desc = a.get(1).map(crate::util::to_str).unwrap_or_default();
                return (title, desc);
            }
        }
        (name.to_string(), String::new())
    })
}