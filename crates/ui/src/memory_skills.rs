//! Port of legacy-js.txt lines 16692–17437: 记忆页 / 技能页 / 技能社区页。
//!
//! 对应旧函数：fmtBig / fmtUsd / fmtLongMs / fmtDay / ugModelName / spHead /
//! memMatch / renderMemoryPage / memLoad / memDraw / memSave /
//! renderSkillsPage / skLoad / skDraw / skOpenDir / skEdit / skImport /
//! renderSkillHubPage / hubLoad / hubLoadInstalled / hubDraw / hubCard /
//! hubToggleDetail / hubOpen / hubInstall / hubUninstall / hubUpdate。

use crate::api;
use crate::dom::{self, El};
use crate::i18n;
use crate::icons;
use crate::settings;
use crate::ui_kit;
use crate::util::{self, esc, vbool, vstr, varr};
use serde_json::{json, Value};
use std::any::Any;
use std::cell::{RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::JsCast;
use wasm_bindgen::JsValue;
use web_sys::HtmlTextAreaElement;

const SP_PAD: &str = "padding:38px 44px 60px";
const MTAG: [(&str, &str); 3] = [("pref", "mem_pref"), ("proj", "mem_proj"), ("fact", "mem_fact")];

// ------------------------------------------------------------------ 顶层状态

// 记忆页
crate::gcell!(mem_list: Vec<Value> = Vec::new());
crate::gcell!(mem_tag: String = "all".to_string());
crate::gcell!(mem_q: String = String::new());
/// None | Some("new") | Some(id)（旧 memEdit）
crate::gcell!(mem_edit: Option<String> = None);
crate::gcell!(mem_focus: bool = false);
crate::gcell!(mem_loading: bool = false);

// 技能页
crate::gcell!(sk_list: Vec<Value> = Vec::new());
crate::gcell!(sk_problems: Vec<Value> = Vec::new());
crate::gcell!(sk_roots: Value = json!({}));
crate::gcell!(sk_scope: String = "user".to_string());
crate::gcell!(sk_q: String = String::new());
crate::gcell!(sk_diag_open: bool = false);

// 技能社区页（旧 HUB）
crate::gcell!(hub_source: String = "clawhub".to_string());
crate::gcell!(hub_q: String = String::new());
crate::gcell!(hub_items: Vec<Value> = Vec::new());
crate::gcell!(hub_installed: HashMap<String, bool> = HashMap::new());
crate::gcell!(hub_updatable: HashMap<String, bool> = HashMap::new());
crate::gcell!(hub_detail: HashMap<String, String> = HashMap::new());
crate::gcell!(hub_open: HashMap<String, bool> = HashMap::new());
crate::gcell!(hub_busy: String = String::new());
crate::gcell!(hub_degraded: bool = false);
crate::gcell!(hub_seq: u32 = 0);
crate::gcell!(hub_timer: i32 = 0);

// 旧 ugModelNames 缓存（旧 MPROV 由 settings_core 私有持有，接入后统一）。
crate::gcell!(ug_model_names: HashMap<String, String> = HashMap::new());

// 旧 host.onclick / oninput / onchange / onkeydown 为属性赋值；闭包留存于本模块，重复进入不叠加。
thread_local! {
    static HOST_CBS: RefCell<Vec<Box<dyn Any>>> = RefCell::new(Vec::new());
}

pub fn init() {}

// ================================================================ 格式化辅助

/// `fmtBig(n)` — 大数字格式化（中文 万/亿，英文 K/M/B）。
pub fn fmt_big(n: f64) -> String {
    let n = if n.is_nan() { 0.0 } else { n };
    let z = settings::s().lang == "zh";
    let strip = |s: &str| -> String {
        let s = s.trim_end_matches('0');
        s.trim_end_matches('.').to_string()
    };
    if z {
        if n >= 1e8 {
            let f = if n >= 1e9 { format!("{:.1}", n / 1e8) } else { format!("{:.2}", n / 1e8) };
            return strip(&f) + " 亿";
        }
        if n >= 1e4 {
            let f = if n >= 1e5 { format!("{:.0}", n / 1e4) } else { format!("{:.1}", n / 1e4) };
            return strip(&f) + " 万";
        }
        return format!("{}", n.round() as i64);
    }
    if n >= 1e9 {
        return strip(&format!("{:.1}", n / 1e9)) + "B";
    }
    if n >= 1e6 {
        return strip(&format!("{:.1}", n / 1e6)) + "M";
    }
    if n >= 1e3 {
        return strip(&format!("{:.1}", n / 1e3)) + "K";
    }
    format!("{}", n.round() as i64)
}

fn as_num(v: &Value) -> f64 {
    match v {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::String(s) => s.parse().unwrap_or(0.0),
        Value::Bool(b) => b.then_some(1.0).unwrap_or(0.0),
        _ => 0.0,
    }
}

/// `fmtUsd(v)` — `$0.0123`；0 / 缺价格表时显示 —。
pub fn fmt_usd(v: &Value) -> String {
    let n = as_num(v);
    if n == 0.0 || !(n > 0.0) {
        return "—".to_string();
    }
    format!("${:.4}", n)
}

/// `fmtLongMs(ms)` — 时长格式化。
pub fn fmt_long_ms(ms: f64) -> String {
    let z = settings::s().lang == "zh";
    let s = (ms.round() / 1000.0).round() as i64;
    if s == 0 {
        return if z { "0 秒".to_string() } else { "0s".to_string() };
    }
    if s < 60 {
        return format!("{s}{}", if z { " 秒" } else { "s" });
    }
    let d = s / 86400;
    let h = (s % 86400) / 3600;
    let m = (s % 3600) / 60;
    let mut out: Vec<String> = Vec::new();
    if d > 0 {
        out.push(format!("{d}{}", if z { " 天" } else { "d" }));
    }
    if h > 0 {
        out.push(format!("{h}{}", if z { " 小时" } else { "h" }));
    }
    if m > 0 || out.is_empty() {
        out.push(format!("{m}{}", if z { " 分钟" } else { "m" }));
    }
    out.join(" ")
}

/// `fmtDay(iso)` — `2026-11-13` → `11月13日` / `Nov 13`.
pub fn fmt_day(iso: &str) -> String {
    if iso.is_empty() {
        return String::new();
    }
    let p: Vec<&str> = iso.split('-').collect();
    if p.len() < 3 {
        return iso.to_string();
    }
    if settings::s().lang == "zh" {
        let mo: i64 = p[1].parse().unwrap_or(0);
        let dy: i64 = p[2].parse().unwrap_or(0);
        return format!("{mo}月{dy}日");
    }
    const M: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mo: usize = p[1].parse().unwrap_or(1);
    let dy: i64 = p[2].parse().unwrap_or(0);
    let mi = mo.saturating_sub(1).min(11);
    format!("{} {}", M[mi], dy)
}

/// `ugModelName(id)` — 模型 ID → 展示名；供应商目录尚未加载时退回裸 id。
pub fn ug_model_name(id: &str) -> String {
    if id == "__legacy__" {
        return i18n::t("ug_legacy");
    }
    if let Some(n) = ug_model_names().get(id) {
        return n.clone();
    }
    id.to_string()
}

/// `spHead(title, desc, extra)` — 设置页整页公共版式。
fn sp_head(title: &str, desc: &str, extra: &str) -> String {
    let desc_html = if desc.is_empty() {
        String::new()
    } else {
        format!("<p>{}</p>", esc(desc))
    };
    format!(
        "<div class=\"hd\"><div><h2>{}</h2>{desc_html}</div>{}</div>",
        esc(title),
        extra
    )
}

// ================================================================ 记忆页

fn mem_match(m: &Value) -> bool {
    let q = mem_q().trim().to_lowercase();
    if mem_tag() != "all" && vstr(m, "tag") != mem_tag() {
        return false;
    }
    if q.is_empty() {
        return true;
    }
    let hay = format!("{} {}", vstr(m, "text"), vstr(m, "tag")).to_lowercase();
    hay.contains(&q)
}

fn mem_edit_box(m: Option<&Value>) -> String {
    let cur = m.map(|x| vstr(x, "text")).unwrap_or_default();
    let cur_tag = m.map(|x| vstr(x, "tag")).unwrap_or_else(|| "pref".into());
    let opts: String = MTAG
        .iter()
        .map(|(k, tk)| {
            let sel = if cur_tag == *k { " selected" } else { "" };
            format!("<option value=\"{k}\"{sel}>{}</option>", esc(&i18n::t(tk)))
        })
        .collect();
    format!(
        "<div class=\"memc ed\"><textarea id=\"mted\" placeholder=\"{}\" spellcheck=\"false\">{}</textarea>\
        <div class=\"mer\"><select class=\"mp-in\" id=\"mtag\">{opts}</select><span class=\"fl\"></span>\
        <button class=\"btn\" data-memcancel=\"1\">{}</button>\
        <button class=\"btn pri\" data-memsave=\"1\">{}</button></div></div>",
        esc(&i18n::t("mem_ph")),
        esc(&cur),
        esc(&i18n::t("mem_cancel")),
        esc(&i18n::t("mem_save")),
    )
}

fn mem_draw() {
    if let Some(seg) = dom::by_id("mseg") {
        let list = mem_list();
        let mut counts: HashMap<&str, usize> = HashMap::new();
        counts.insert("all", list.len());
        for (k, _) in MTAG {
            counts.insert(k, list.iter().filter(|m| vstr(m, "tag") == *k).count());
        }
        let mut parts: Vec<String> = vec![format!(
            "<button data-memf=\"all\" class=\"{}\">{}</button>",
            if mem_tag() == "all" { "on" } else { "" },
            format!("{} {}", esc(&i18n::t("mem_all")), counts.get("all").copied().unwrap_or(0))
        )];
        for (k, tk) in MTAG {
            parts.push(format!(
                "<button data-memf=\"{k}\" class=\"{}\">{}</button>",
                if mem_tag() == k { "on" } else { "" },
                format!("{} {}", esc(&i18n::t(tk)), counts.get(k).copied().unwrap_or(0))
            ));
        }
        dom::html(&seg, &parts.join(""));
    }

    let list = mem_list();
    let vis: Vec<&Value> = list.iter().filter(|m| mem_match(m)).collect();
    let edit = mem_edit();
    let mut h = if edit.as_deref() == Some("new") {
        mem_edit_box(None)
    } else {
        String::new()
    };
    for m in &vis {
        let mid = vstr(m, "id");
        if edit.as_deref() == Some(mid.as_str()) {
            h.push_str(&mem_edit_box(Some(m)));
        } else {
            let tag = vstr(m, "tag");
            let tk = MTAG
                .iter()
                .find(|(k, _)| *k == tag)
                .map(|(_, tk)| *tk)
                .unwrap_or("mem_fact");
            h.push_str(&format!(
                "<div class=\"memc\"><span class=\"mtag t-{}\">{}</span><div class=\"mtx\">{}\
                <span class=\"mmeta\">{}</span></div>\
                <button class=\"ib\" data-memedit=\"{}\" title=\"{}\">{}</button>\
                <button class=\"ib danger\" data-memdel=\"{}\" title=\"{}\">{}</button></div>",
                esc(&tag),
                esc(&i18n::t(tk)),
                esc(&vstr(m, "text")),
                esc(&i18n::tf("mem_updated", &[("d", &vstr(m, "ts"))])),
                esc(&mid),
                esc(&i18n::t("edit")),
                icons::ic("edit"),
                esc(&mid),
                esc(&i18n::t("mem_delete")),
                icons::ic("trash"),
            ));
        }
    }
    if h.is_empty() {
        h = format!(
            "<div class=\"memnone\">{}</div>",
            esc(&i18n::t(if list.len() > 0 { "mem_nomatch" } else { "mem_none" }))
        );
    }
    if let Some(l) = dom::by_id("mlist") {
        dom::attr(&l, "class", if settings::s().mem { "" } else { "off" });
        dom::html(&l, &h);
    }
    if let Some(ft) = dom::by_id("mft") {
        let count = i18n::tf("mem_count", &[("n", &list.len().to_string())]);
        let clear = if list.len() > 0 {
            format!("<a data-memclear=\"1\">{}</a>", esc(&i18n::t("mem_clear")))
        } else {
            String::new()
        };
        dom::html(&ft, &format!("<span>{}</span>{clear}", esc(&count)));
    }
    if let Some(ta) = dom::by_id("mted") {
        if mem_focus() {
            set_mem_focus(false);
            dom::focus(&ta);
            if let Some(t) = ta.dyn_ref::<HtmlTextAreaElement>() {
                let len = dom::val(&ta).len() as u32;
                let _ = t.set_selection_range(len, len);
            }
        }
    }
}

pub async fn mem_load() {
    if mem_loading() {
        return;
    }
    set_mem_loading(true);
    match api::get("/memory").await {
        Ok(r) => {
            set_mem_list(varr(&r, "memories"));
            mem_draw();
        }
        Err(e) => {
            if let Some(l) = dom::by_id("mlist") {
                dom::html(&l, &format!("<div class=\"memnone\">{}</div>", esc(&e)));
            }
        }
    }
    set_mem_loading(false);
}

pub async fn mem_save() {
    let Some(ta) = dom::by_id("mted") else { return };
    let sel = dom::by_id("mtag");
    let text = dom::val(&ta).trim().to_string();
    if text.is_empty() {
        dom::focus(&ta);
        return;
    }
    let tag = sel.map(|e| dom::val(&e)).unwrap_or_else(|| "pref".into());
    let is_new = mem_edit().as_deref() == Some("new");
    let path = if is_new {
        "/memory".to_string()
    } else {
        format!("/memory/{}", mem_edit().unwrap_or_default())
    };
    let body = json!({ "text": text, "tag": tag });
    match api::req(if is_new { "POST" } else { "PATCH" }, &path, Some(body), 180_000).await {
        Ok(_) => {
            set_mem_edit(None);
            ui_kit::toast(&i18n::t(if is_new { "mem_added" } else { "mem_saved" }));
            mem_load().await;
        }
        Err(e) => ui_kit::toast(&e),
    }
}

/// `renderMemoryPage(host)`.
pub fn render_memory_page(host: &El) {
    let s = settings::s();
    let head = sp_head(
        &i18n::t("mem_title"),
        &i18n::t("mem_desc"),
        &format!(
            "<button class=\"mp-add\" data-memadd=\"1\">{ic}<span>{label}</span></button>",
            ic = icons::ic("plus"),
            label = esc(&i18n::t("mem_add"))
        ),
    );
    let html = format!(
        "<div class=\"mempg\" style=\"{pad}\">{head}\
        <div class=\"memrow\"><div>{enable}<small>{enable_h}</small></div><div><button class=\"tg{mem_on}\" data-memt=\"mem\"></button></div></div>\
        <div class=\"memrow\"><div>{auto}<small>{auto_h}</small></div><div><button class=\"tg{auto_on}\" data-memt=\"memAuto\"></button></div></div>\
        <div class=\"memtb\"><div class=\"seg\" id=\"mseg\"></div><span class=\"fl\"></span>\
        <input class=\"msearch\" id=\"mq\" placeholder=\"{ph}\" value=\"{q}\" spellcheck=\"false\"></div>\
        <div id=\"mlist\"></div><div class=\"memft\" id=\"mft\"></div></div>",
        pad = SP_PAD,
        enable = esc(&i18n::t("mem_enable")),
        enable_h = esc(&i18n::t("mem_enable_h")),
        mem_on = if s.mem { " on" } else { "" },
        auto = esc(&i18n::t("mem_auto")),
        auto_h = esc(&i18n::t("mem_auto_h")),
        auto_on = if s.mem_auto { " on" } else { "" },
        ph = esc(&i18n::t("mem_search")),
        q = esc(&mem_q()),
    );
    dom::html(host, &html);

    mem_draw();
    api::spawn(async { mem_load().await });

    // 点击委托（旧 host.onclick）。
    let click_cb: Closure<dyn Fn(web_sys::Event)> = Closure::new(move |ev: web_sys::Event| {
        let Some(target) = dom::target_el(&ev) else { return };
        let g = |sel: &str| dom::closest(&target, sel);

        if let Some(b) = g("[data-memt]") {
            let k = dom::data(&b, "memt");
            let next = match k.as_str() {
                "mem" => !settings::s().mem,
                "memAuto" => !settings::s().mem_auto,
                _ => false,
            };
            settings::set_s(|s| match k.as_str() {
                "mem" => s.mem = next,
                "memAuto" => s.mem_auto = next,
                _ => {}
            });
            dom::cls(&b, "on", next);
            let k2 = k.clone();
            api::spawn(async move {
                let _ = api::patch("/config", json!({ k2: next })).await;
            });
            mem_draw();
            return;
        }
        if g("[data-memadd]").is_some() {
            set_mem_edit(Some("new".into()));
            set_mem_tag("all".into());
            set_mem_q(String::new());
            set_mem_focus(true);
            mem_draw();
            return;
        }
        if let Some(b) = g("[data-memf]") {
            set_mem_tag(dom::data(&b, "memf"));
            mem_draw();
            return;
        }
        if let Some(b) = g("[data-memedit]") {
            set_mem_edit(Some(dom::data(&b, "memedit")));
            set_mem_focus(true);
            mem_draw();
            return;
        }
        if g("[data-memcancel]").is_some() {
            set_mem_edit(None);
            mem_draw();
            return;
        }
        if g("[data-memsave]").is_some() {
            api::spawn(async { mem_save().await });
            return;
        }
        if let Some(b) = g("[data-memdel]") {
            let id = dom::data(&b, "memdel");
            let text = mem_list()
                .into_iter()
                .find(|x| vstr(x, "id") == id)
                .map(|x| vstr(&x, "text"))
                .unwrap_or_default();
            let msg = i18n::tf("mem_del_n", &[("t", &text)]);
            ui_kit::confirm_box(&msg, move |ok| {
                if !ok {
                    return;
                }
                let id2 = id.clone();
                api::spawn(async move {
                    match api::delete(&format!("/memory/{id2}")).await {
                        Ok(_) => {
                            ui_kit::toast(&i18n::t("mem_deleted"));
                            mem_load().await;
                        }
                        Err(e) => ui_kit::toast(&e),
                    }
                });
            });
            return;
        }
        if g("[data-memclear]").is_some() {
            let n = mem_list().len();
            let msg = i18n::tf("mem_clear_n", &[("n", &n.to_string())]);
            ui_kit::confirm_box(&msg, move |ok| {
                if !ok {
                    return;
                }
                api::spawn(async move {
                    match api::delete("/memory").await {
                        Ok(_) => {
                            ui_kit::toast(&i18n::t("mem_cleared"));
                            set_mem_edit(None);
                            mem_load().await;
                        }
                        Err(e) => ui_kit::toast(&e),
                    }
                });
            });
        }
    });
    let _ = js_sys::Reflect::set(host, &JsValue::from_str("onclick"), click_cb.as_ref());

    // 输入（旧 host.oninput）。
    let input_cb: Closure<dyn Fn(web_sys::Event)> = Closure::new(move |ev: web_sys::Event| {
        let Some(t) = dom::target_el(&ev) else { return };
        if dom::get_attr(&t, "id").as_deref() == Some("mq") {
            set_mem_q(dom::val(&t));
            mem_draw();
        }
    });
    let _ = js_sys::Reflect::set(host, &JsValue::from_str("oninput"), input_cb.as_ref());

    // 键盘（旧 host.onkeydown）。
    let key_cb: Closure<dyn Fn(web_sys::KeyboardEvent)> = Closure::new(move |ev: web_sys::KeyboardEvent| {
        let Some(t) = dom::target_el(&ev) else { return };
        if t.tag_name().to_uppercase() != "TEXTAREA" {
            return;
        }
        let k = ev.key();
        if k == "Enter" && (ev.ctrl_key() || ev.meta_key()) {
            dom::prevent(&ev);
            api::spawn(async { mem_save().await });
        }
        if k == "Escape" {
            set_mem_edit(None);
            mem_draw();
        }
    });
    let _ = js_sys::Reflect::set(host, &JsValue::from_str("onkeydown"), key_cb.as_ref());

    HOST_CBS.with(|c| {
        let mut v = c.borrow_mut();
        v.clear();
        v.push(Box::new(click_cb));
        v.push(Box::new(input_cb));
        v.push(Box::new(key_cb));
    });
}

// ================================================================ 技能页

pub async fn sk_load() {
    match api::get("/skills").await {
        Ok(r) => {
            set_sk_list(varr(&r, "skills"));
            set_sk_problems(varr(&r, "problems"));
            if r.get("roots").is_some() {
                set_sk_roots(r.get("roots").cloned().unwrap_or(json!({})));
            }
            crate::chat_run::sync_skill_cmds(&sk_list());
            if crate::cmdk::sl_open() {
                crate::cmdk::sl_render();
            }
            sk_draw();
        }
        Err(e) => {
            if let Some(b) = dom::by_id("skb") {
                dom::html(&b, &format!("<div class=\"sknone\">{}</div>", esc(&e)));
            }
        }
    }
}

fn sk_draw() {
    let Some(body) = dom::by_id("skb") else { return };
    let q = sk_q().trim().to_lowercase();
    let scope = sk_scope();
    let list = sk_list();
    let mine: Vec<&Value> = list.iter().filter(|x| vstr(x, "scope") == scope).collect();
    let hit = |x: &Value| {
        q.is_empty() || format!("{} {} {}", vstr(x, "id"), vstr(x, "name"), vstr(x, "description")).to_lowercase().contains(&q)
    };
    let shown: Vec<&Value> = mine.iter().copied().filter(|x| hit(x)).collect();
    if let Some(c) = dom::by_id("skc") {
        dom::text(&c, &mine.len().to_string());
    }

    let mut h = String::new();
    let problems = sk_problems();
    let prob: Vec<&Value> = problems.iter().filter(|p| vstr(p, "scope") == scope).collect();
    if !prob.is_empty() {
        let body_html = prob
            .iter()
            .map(|p| format!("{} — {}", esc(&vstr(p, "path")), esc(&vstr(p, "reason"))))
            .collect::<Vec<_>>()
            .join("<br>");
        h.push_str(&format!(
            "<div class=\"diag{}\"><div class=\"dh\" data-skdiag=\"1\">{}{}{}</div><div class=\"dbody\">{body_html}</div></div>",
            if sk_diag_open() { " open" } else { "" },
            icons::ic("chevr"),
            icons::ic("warn"),
            esc(&i18n::tf("sk_diag", &[("n", &prob.len().to_string())]))
        ));
    }

    h.push_str(&format!(
        "<div class=\"sksh\"><b>{}</b><em>{}</em><span class=\"fl\"></span>\
        <button class=\"ib\" data-skmore=\"1\" title=\"{}\">{}</button>\
        <button class=\"ib\" data-skref=\"1\" title=\"{}\">{}</button>\
        <button class=\"btn pri\" data-skadd=\"1\">+ {}</button>\
        <button class=\"btn\" data-skimp=\"1\">{}</button>\
        <div class=\"skmenu\" id=\"skmenu\"><button data-skopen=\"1\">{}</button></div></div>",
        esc(&i18n::t("sk_installed")),
        shown.len(),
        esc(&i18n::t("sk_more")),
        icons::ic("dots"),
        esc(&i18n::t("sk_reload")),
        icons::ic("refresh"),
        esc(&i18n::t("sk_new")),
        esc(&i18n::t("sk_import")),
        esc(&i18n::t("sk_opendir")),
    ));

    let rows = if shown.is_empty() {
        format!(
            "<div class=\"sknone\">{}</div>",
            esc(&i18n::t(if mine.len() > 0 { "sk_nomatch" } else { "sk_none" }))
        )
    } else {
        shown
            .iter()
            .map(|x| {
                let id = vstr(x, "id");
                let name = vstr(x, "name");
                let name = if name.is_empty() { id.clone() } else { name };
                let enabled = vbool(x, "enabled", false);
                format!(
                    "<div class=\"skr ed\" data-sked=\"{}\"><span class=\"sktile n\">{}</span>\
                    <div class=\"skt\"><b>{}</b><span>{}</span></div>\
                    <button class=\"tg{}\" data-sktg=\"{}\" title=\"{}\"></button>\
                    <button class=\"ib danger\" data-skdel=\"{}\" title=\"{}\">{}</button></div>",
                    esc(&id),
                    icons::ic("wand"),
                    esc(&name),
                    esc(&vstr(x, "description")),
                    if enabled { " on" } else { "" },
                    esc(&id),
                    esc(&i18n::t("sk_enabled")),
                    esc(&id),
                    esc(&i18n::t("mem_delete")),
                    icons::ic("trash"),
                )
            })
            .collect::<Vec<_>>()
            .join("")
    };
    h.push_str(&format!("<div class=\"skl\">{rows}</div>"));
    dom::html(&body, &h);
}

fn sk_open_dir() {
    let roots = sk_roots();
    let p = if sk_scope() == "user" {
        vstr(&roots, "user")
    } else {
        vstr(&roots, "project")
    };
    if !p.is_empty() {
        ui_kit::toast(&p);
    }
}

fn encode(s: &str) -> String {
    js_sys::encode_uri_component(s).as_string().unwrap_or_default()
}

/// `renderSkillsPage(host, embedded)`.
pub fn render_skills_page(host: &El, embedded: bool) {
    let head = if embedded {
        String::new()
    } else {
        sp_head(&i18n::t("sk_title"), &i18n::t("sk_desc"), "")
    };
    let style = if embedded {
        String::new()
    } else {
        format!(" style=\"{}\"", SP_PAD)
    };
    let html = format!(
        "<div class=\"skpg\"{style}>{head}\
        <div class=\"sktb\"><label class=\"scope\">{mon}<select id=\"sksc\">\
        <option value=\"user\">{user}</option><option value=\"project\">{proj}</option></select></label>\
        <i class=\"vd\"></i><span class=\"skn\">{skc}<em id=\"skc\"></em></span>\
        <label class=\"skq2\">{srch}<input id=\"skq\" placeholder=\"{ph}\" value=\"{q}\" spellcheck=\"false\"></label></div>\
        <div id=\"skb\"></div></div>",
        style = style,
        head = head,
        mon = icons::ic("monitor"),
        user = esc(&i18n::t("sk_user")),
        proj = esc(&i18n::t("sk_project")),
        skc = esc(&i18n::t("sk_count")),
        srch = icons::ic("search"),
        ph = esc(&i18n::t("sk_search")),
        q = esc(&sk_q()),
    );
    dom::html(host, &html);

    if let Some(sel) = dom::by_id("sksc") {
        dom::set_val(&sel, &sk_scope());
    }
    sk_draw();
    api::spawn(async { sk_load().await });

    let host2 = host.clone();
    let click_cb: Closure<dyn Fn(web_sys::Event)> = Closure::new(move |ev: web_sys::Event| {
        let Some(target) = dom::target_el(&ev) else { return };
        let g = |sel: &str| dom::closest(&target, sel);
        let menu = dom::by_id("skmenu");
        if let Some(m) = &menu {
            if g("[data-skmore]").is_none() {
                dom::rm_cls(m, "on");
            }
        }
        if let Some(b) = g("[data-skdiag]") {
            set_sk_diag_open(!sk_diag_open());
            dom::cls(&b, "open", sk_diag_open());
            return;
        }
        if let Some(_b) = g("[data-skmore]") {
            if let Some(m) = &menu {
                dom::cls(m, "on", !dom::has_cls(m, "on"));
            }
            return;
        }
        if let Some(_b) = g("[data-skopen]") {
            if let Some(m) = &menu {
                dom::rm_cls(m, "on");
            }
            sk_open_dir();
            return;
        }
        if g("[data-skadd]").is_some() {
            sk_edit(None);
            return;
        }
        if g("[data-skimp]").is_some() {
            sk_import();
            return;
        }
        if let Some(b) = g("[data-skref]") {
            dom::add_cls(&b, "spin");
            let b2 = b.clone();
            api::spawn(async move {
                sk_load().await;
                dom::rm_cls(&b2, "spin");
                let n = sk_list().iter().filter(|x| vstr(x, "scope") == sk_scope()).count();
                ui_kit::toast(&i18n::tf("sk_reloaded", &[("n", &n.to_string())]));
            });
            return;
        }
        if let Some(b) = g("[data-sktg]") {
            let id = dom::data(&b, "sktg");
            let Some(it) = sk_list().into_iter().find(|x| vstr(x, "scope") == sk_scope() && vstr(x, "id") == id) else { return };
            let next = !vbool(&it, "enabled", false);
            let scope = sk_scope();
            api::spawn(async move {
                let path = format!("/skills/{}/{}/enabled", encode(&scope), encode(&id));
                match api::post(&path, json!({ "enabled": next })).await {
                    Ok(_) => {
                        set_sk_list(sk_list().into_iter().map(|mut x| {
                            if vstr(&x, "scope") == scope && vstr(&x, "id") == id {
                                x["enabled"] = json!(next);
                            }
                            x
                        }).collect());
                        crate::chat_run::sync_skill_cmds(&sk_list());
                        if crate::cmdk::sl_open() {
                            crate::cmdk::sl_render();
                        }
                        sk_draw();
                    }
                    Err(e) => ui_kit::toast(&e),
                }
            });
            return;
        }
        if let Some(b) = g("[data-skdel]") {
            let id = dom::data(&b, "skdel");
            let msg = i18n::tf("sk_del_n", &[("n", &id)]);
            ui_kit::confirm_box(&msg, move |ok| {
                if !ok {
                    return;
                }
                let scope = sk_scope();
                let id2 = id.clone();
                api::spawn(async move {
                    let path = format!("/skills/{}/{}", encode(&scope), encode(&id2));
                    match api::delete(&path).await {
                        Ok(_) => {
                            ui_kit::toast(&i18n::t("sk_deleted"));
                            sk_load().await;
                        }
                        Err(e) => ui_kit::toast(&e),
                    }
                });
            });
            return;
        }
        if let Some(b) = g("[data-sked]") {
            sk_edit(Some(dom::data(&b, "sked")));
        }
    });
    let _ = js_sys::Reflect::set(&host2, &JsValue::from_str("onclick"), click_cb.as_ref());

    let input_cb: Closure<dyn Fn(web_sys::Event)> = Closure::new(move |ev: web_sys::Event| {
        let Some(t) = dom::target_el(&ev) else { return };
        if dom::get_attr(&t, "id").as_deref() == Some("skq") {
            set_sk_q(dom::val(&t));
            sk_draw();
        }
    });
    let _ = js_sys::Reflect::set(&host2, &JsValue::from_str("oninput"), input_cb.as_ref());

    let change_cb: Closure<dyn Fn(web_sys::Event)> = Closure::new(move |ev: web_sys::Event| {
        let Some(t) = dom::target_el(&ev) else { return };
        if dom::get_attr(&t, "id").as_deref() == Some("sksc") {
            set_sk_scope(dom::val(&t));
            sk_draw();
        }
    });
    let _ = js_sys::Reflect::set(&host2, &JsValue::from_str("onchange"), change_cb.as_ref());

    HOST_CBS.with(|c| {
        let mut v = c.borrow_mut();
        v.clear();
        v.push(Box::new(click_cb));
        v.push(Box::new(input_cb));
        v.push(Box::new(change_cb));
    });
}

/// 技能名合法性：`/^[a-z0-9][a-z0-9-]*$/`（手动判定，避免 regex 依赖）。
fn valid_skill_name(s: &str) -> bool {
    let mut chs = s.chars();
    match chs.next() {
        Some(c) if c.is_ascii_lowercase() || c.is_ascii_digit() => {}
        _ => return false,
    }
    chs.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// `skEdit(id)` — 新建 / 编辑技能弹窗。
pub fn sk_edit(id: Option<String>) {
    let is_new = id.is_none();
    let src = sk_list()
        .into_iter()
        .find(|x| vstr(x, "scope") == sk_scope() && Some(vstr(x, "id")) == id);
    let d_name = src.as_ref().map(|x| vstr(x, "id")).unwrap_or_default();
    let d_desc = src.as_ref().map(|x| vstr(x, "description")).unwrap_or_default();
    let d_body = src.as_ref().map(|x| vstr(x, "body")).unwrap_or_else(|| {
        format!("# {}\n\n1. \n", i18n::t("sk_title"))
    });
    let src_id = d_name.clone();

    let ov = dom::create("div");
    dom::attr(&ov, "class", "mdl");
    dom::append(&dom::body(), &ov);

    let key_holder: Rc<RefCell<Option<Closure<dyn Fn(web_sys::KeyboardEvent)>>>> =
        Rc::new(RefCell::new(None));
    let close: Rc<dyn Fn()> = {
        let ov = ov.clone();
        let kh = key_holder.clone();
        Rc::new(move || {
            if let Some(k) = kh.borrow_mut().take() {
                let _ = dom::doc().remove_event_listener_with_callback(
                    "keydown",
                    k.as_ref().unchecked_ref(),
                );
            }
            dom::remove(&ov);
        })
    };
    let close_kd = close.clone();
    let kd: Closure<dyn Fn(web_sys::KeyboardEvent)> = Closure::new(move |e: web_sys::KeyboardEvent| {
        if e.key() == "Escape" {
            e.stop_propagation();
            close_kd();
        }
    });
    let _ = dom::doc().add_event_listener_with_callback_and_bool(
        "keydown",
        kd.as_ref().unchecked_ref(),
        true,
    );
    *key_holder.borrow_mut() = Some(kd);

    let html = format!(
        "<div class=\"mdlc\"><div class=\"mdlh\"><h3>{}</h3><button class=\"ib\" data-x title=\"{}\">{}</button></div>\
        <div class=\"mdlb\">\
        <div class=\"mp-field\"><label>{}</label><input class=\"mp-in\" id=\"skn1\" value=\"{}\" placeholder=\"{}\" spellcheck=\"false\" style=\"font-family:var(--mono)\"></div>\
        <div class=\"mp-field\"><label>{}</label><input class=\"mp-in\" id=\"skd1\" value=\"{}\" placeholder=\"{}\"></div>\
        <div class=\"mp-field\"><label>{}</label><textarea class=\"mp-in js\" id=\"skb1\" spellcheck=\"false\" style=\"min-height:200px\">{}</textarea></div>\
        </div><div class=\"mderr\" id=\"mderr\"></div>\
        <div class=\"mdlf\"><span class=\"fl\"></span><button class=\"btn\" data-x>{}</button><button class=\"btn pri\" data-save>{}</button></div></div>",
        esc(&i18n::t(if is_new { "sk_create" } else { "sk_edit" })),
        esc(&i18n::t("close")),
        icons::ic("x"),
        esc(&i18n::t("sk_name")),
        esc(&d_name),
        esc(&i18n::t("sk_name_ph")),
        esc(&i18n::t("sk_desc_f")),
        esc(&d_desc),
        esc(&i18n::t("sk_desc_ph")),
        esc(&i18n::t("sk_body")),
        esc(&d_body),
        esc(&i18n::t("mem_cancel")),
        esc(&i18n::t("mem_save")),
    );
    dom::html(&ov, &html);

    let err_box: Rc<dyn Fn(String)> = {
        let ov = ov.clone();
        Rc::new(move |msg: String| {
            if let Some(e) = dom::qs_in(&ov, "#mderr") {
                dom::text(&e, &msg);
            }
        })
    };

    let ov_in = ov.clone();
    let input_cb: Closure<dyn Fn(web_sys::Event)> = Closure::new(move |_| {
        if let Some(el) = dom::qs_in(&ov_in, "#mderr") {
            dom::text(&el, "");
        }
    });
    let _ = js_sys::Reflect::set(&ov, &JsValue::from_str("oninput"), input_cb.as_ref());

    let close_c = close.clone();
    let err_c = err_box.clone();
    let ov_c = ov.clone();
    let scope = sk_scope();
    dom::on_click(&ov, move |ev: web_sys::Event| {
        let Some(t) = dom::target_el(&ev) else { return };
        if dom::closest(&t, "[data-x]").is_some() {
            close_c();
            return;
        }
        if dom::closest(&t, "[data-save]").is_none() {
            return;
        }
        let name = dom::val(&dom::qs_in(&ov_c, "#skn1").unwrap());
        let description = dom::val(&dom::qs_in(&ov_c, "#skd1").unwrap());
        let body = dom::val(&dom::qs_in(&ov_c, "#skb1").unwrap());
        let name_t = name.trim().to_string();
        let desc_t = description.trim().to_string();
        if !valid_skill_name(&name_t) {
            err_c(i18n::t("sk_er_name"));
            return;
        }
        if desc_t.is_empty() {
            err_c(i18n::t("sk_er_desc"));
            return;
        }
        let dup = sk_list().iter().any(|x| {
            vstr(x, "scope") == scope
                && vstr(x, "id") == name_t
                && src_id.as_str() != name_t.as_str()
        });
        if dup {
            err_c(i18n::t("sk_dup"));
            return;
        }
        let rename_from = if !is_new && src_id != name_t {
            json!(src_id)
        } else {
            Value::Null
        };
        let err_post = err_box.clone();
        let scope2 = scope.clone();
        let close2 = close.clone();
        api::spawn(async move {
            match api::post(
                "/skills",
                json!({
                    "name": name_t,
                    "description": desc_t,
                    "body": body,
                    "scope": scope2,
                    "rename_from": rename_from
                }),
            )
            .await
            {
                Ok(_) => {
                    close2();
                    ui_kit::toast(&i18n::t(if is_new { "sk_created" } else { "sk_saved" }));
                    sk_load().await;
                }
                Err(e) => err_post(e),
            }
        });
    });

    let ov_focus = ov.clone();
    dom::set_timeout(40, move || {
        if let Some(f) = dom::qs_in(&ov_focus, "#skn1") {
            dom::focus(&f);
        }
    });
}

/// `skImport()` — 导入技能：仓库地址 / 本地 zip 包 / 本地文件夹。
pub fn sk_import() {
    let ov = dom::create("div");
    dom::attr(&ov, "class", "mdl");
    dom::append(&dom::body(), &ov);

    let key_holder: Rc<RefCell<Option<Closure<dyn Fn(web_sys::KeyboardEvent)>>>> =
        Rc::new(RefCell::new(None));
    let close: Rc<dyn Fn()> = {
        let ov = ov.clone();
        let kh = key_holder.clone();
        Rc::new(move || {
            if let Some(k) = kh.borrow_mut().take() {
                let _ = dom::doc().remove_event_listener_with_callback(
                    "keydown",
                    k.as_ref().unchecked_ref(),
                );
            }
            dom::remove(&ov);
        })
    };
    let close_kd = close.clone();
    let kd: Closure<dyn Fn(web_sys::KeyboardEvent)> = Closure::new(move |e: web_sys::KeyboardEvent| {
        if e.key() == "Escape" {
            e.stop_propagation();
            close_kd();
        }
    });
    let _ = dom::doc().add_event_listener_with_callback_and_bool(
        "keydown",
        kd.as_ref().unchecked_ref(),
        true,
    );
    *key_holder.borrow_mut() = Some(kd);

    let html = format!(
        "<div class=\"mdlc\"><div class=\"mdlh\"><h3>{}</h3><button class=\"ib\" data-x title=\"{}\">{}</button></div>\
        <div class=\"mdlb\">\
        <div class=\"skih\">{}</div>\
        <div class=\"mp-field\"><label>{}</label><input class=\"mp-in\" id=\"skim1\" placeholder=\"{}\" spellcheck=\"false\" style=\"font-family:var(--mono)\"></div>\
        <div class=\"mdlf\" style=\"border:0;padding:0;margin-top:0\"><button class=\"btn pri\" data-impurl>{}</button></div>\
        <div class=\"skih\" style=\"margin:14px 0 8px\">{}</div>\
        <div class=\"mp-field\" style=\"margin-top:0\"><label>{}</label><input class=\"mp-in\" id=\"skim2\" placeholder=\"{}\" spellcheck=\"false\" style=\"font-family:var(--mono)\"></div>\
        <div class=\"mdlf\" style=\"border:0;padding:0;flex-wrap:wrap\"><button class=\"btn pri\" data-imppath>{}</button><span class=\"fl\"></span><button class=\"btn\" data-impzip>{}</button><button class=\"btn\" data-impdir>{}</button></div>\
        </div><div class=\"mderr\" id=\"mderr\"></div>\
        <div class=\"mdlf\"><span class=\"fl\"></span><button class=\"btn\" data-x>{}</button></div></div>",
        esc(&i18n::t("sk_import")),
        esc(&i18n::t("close")),
        icons::ic("x"),
        esc(&i18n::t("sk_imp_h")),
        esc(&i18n::t("sk_imp_url")),
        esc(&i18n::t("sk_imp_ph")),
        esc(&i18n::t("sk_imp_go")),
        esc(&i18n::t("sk_imp_or")),
        esc(&i18n::t("sk_imp_path")),
        esc(&i18n::t("sk_imp_path_ph")),
        esc(&i18n::t("sk_imp_path_go")),
        esc(&i18n::t("sk_imp_zip")),
        esc(&i18n::t("sk_imp_dir")),
        esc(&i18n::t("close")),
    );
    dom::html(&ov, &html);

    let err_box: Rc<dyn Fn(String)> = {
        let ov = ov.clone();
        Rc::new(move |msg: String| {
            if let Some(e) = dom::qs_in(&ov, "#mderr") {
                dom::text(&e, &msg);
            }
        })
    };
    let busy_box: Rc<dyn Fn(bool)> = {
        let ov = ov.clone();
        let err = err_box.clone();
        Rc::new(move |on: bool| {
            for b in dom::qsa_in(&ov, "button") {
                if dom::get_attr(&b, "data-x").is_none() {
                    dom::set_disabled(&b, on);
                }
            }
            if on {
                err(i18n::t("sk_imp_ing"));
            }
        })
    };

    let clean_path = |s: &str| -> String {
        let v = s.trim();
        v.trim_matches('"').trim().to_string()
    };
    let ov_local = ov.clone();
    let focus_local: Rc<dyn Fn()> = Rc::new(move || {
        if let Some(f) = dom::qs_in(&ov_local, "#skim2") {
            dom::focus(&f);
        }
    });

    let close_c = close.clone();
    let ov_c = ov.clone();
    let scope = sk_scope();
    let run: Rc<dyn Fn(String, String)> = Rc::new({
        let busy = busy_box.clone();
        let err = err_box.clone();
        let close = close.clone();
        move |source: String, value: String| {
            if value.is_empty() {
                err(i18n::t("sk_imp_h"));
                return;
            }
            busy(true);
            let busy2 = busy.clone();
            let err2 = err.clone();
            let close2 = close.clone();
            let scope2 = scope.clone();
            api::spawn(async move {
                match api::post(
                    "/skills/import",
                    json!({ "source": source, "value": value, "scope": scope2 }),
                )
                .await
                {
                    Ok(r) => {
                        close2();
                        let cnt = r.get("count").cloned().unwrap_or(json!(0));
                        ui_kit::toast(&i18n::tf(
                            "sk_imp_ok",
                            &[("n", &util::to_str(&cnt))],
                        ));
                        sk_load().await;
                    }
                    Err(e) => {
                        busy2(false);
                        err2(e);
                    }
                }
            });
        }
    });

    let run_c = run.clone();
    let err_c = err_box.clone();
    dom::on_click(&ov, move |ev: web_sys::Event| {
        let Some(t) = dom::target_el(&ev) else { return };
        if dom::closest(&t, "[data-x]").is_some() {
            close_c();
            return;
        }
        let v = || clean_path(&dom::val(&dom::qs_in(&ov_c, "#skim1").unwrap()));
        let vp = || clean_path(&dom::val(&dom::qs_in(&ov_c, "#skim2").unwrap()));
        if dom::closest(&t, "[data-impurl]").is_some() {
            run_c.as_ref()("url".into(), v());
            return;
        }
        if dom::closest(&t, "[data-imppath]").is_some() {
            let p = vp();
            if p.is_empty() {
                err_c(i18n::t("sk_imp_path"));
                focus_local();
                return;
            }
            if p.starts_with("http://") || p.starts_with("https://") {
                run_c.as_ref()("url".into(), p);
                return;
            }
            let kind = if p.to_lowercase().ends_with(".zip") || p.to_lowercase().ends_with(".skill") {
                "zip"
            } else {
                "dir"
            };
            run_c.as_ref()(kind.into(), p);
            return;
        }
        if dom::closest(&t, "[data-impzip]").is_some() {
            let err = err_c.clone();
            let run2 = run_c.clone();
            let foc = focus_local.clone();
            api::spawn(async move {
                match api::post("/skills/pick-zip", json!({})).await {
                    Ok(r) => {
                        if let Some(p) = r.get("path").and_then(|x| x.as_str()) {
                            run2.as_ref()("zip".into(), clean_path(p));
                        } else if r.get("unsupported").is_some() {
                            err(i18n::t("sk_imp_nofs"));
                            foc();
                        }
                    }
                    Err(e) => err(e),
                }
            });
            return;
        }
        if dom::closest(&t, "[data-impdir]").is_some() {
            let err = err_c.clone();
            let run2 = run_c.clone();
            let foc = focus_local.clone();
            api::spawn(async move {
                match api::post("/fs/pick-folder", json!({})).await {
                    Ok(r) => {
                        if let Some(p) = r.get("path").and_then(|x| x.as_str()) {
                            run2.as_ref()("dir".into(), clean_path(p));
                        } else if r.get("unsupported").is_some() {
                            err(i18n::t("sk_imp_nofs"));
                            foc();
                        }
                    }
                    Err(e) => err(e),
                }
            });
        }
    });

    let ov_focus = ov.clone();
    dom::set_timeout(40, move || {
        if let Some(f) = dom::qs_in(&ov_focus, "#skim1") {
            dom::focus(&f);
        }
    });
}

// ================================================================ 技能社区页

pub async fn hub_load() {
    let seq = {
        set_hub_seq(hub_seq() + 1);
        hub_seq()
    };
    let source = hub_source();
    let q = hub_q();
    let box_el = dom::by_id("hb-list");
    if let Some(b) = &box_el {
        dom::html(b, &format!("<div class=\"hb-state\">{}</div>", esc(&i18n::t("hub_loading"))));
    }
    set_hub_degraded(false);

    let qs = web_sys::UrlSearchParams::new().ok();
    if let Some(p) = &qs {
        let _ = p.set("source", &source);
        if !q.is_empty() {
            let _ = p.set("q", &q);
        }
    }
    let qs_str = qs.map(|p| p.to_string()).unwrap_or_default();

    match api::get(&format!("/skills/hub/search?{qs_str}")).await {
        Ok(r) => {
            if seq != hub_seq() {
                return;
            }
            set_hub_items(varr(&r, "items"));
            let sources = r.get("sources").cloned().unwrap_or(json!({}));
            let bad = sources
                .as_object()
                .map(|o| o.iter().filter(|(_, v)| v.as_str() != Some("ok")).count())
                .unwrap_or(0);
            set_hub_degraded(bad > 0 && hub_items().len() > 0);
            hub_load_installed(Some(seq)).await;
            if seq != hub_seq() {
                return;
            }
            hub_draw();
        }
        Err(e) => {
            if seq != hub_seq() {
                return;
            }
            set_hub_items(Vec::new());
            if let Some(b) = &box_el {
                dom::html(b, &format!("<div class=\"hb-state\">{}</div>", esc(&e)));
            }
        }
    }
}

pub async fn hub_load_installed(seq: Option<u32>) {
    match api::get("/skills/hub/installed?check=true").await {
        Ok(r) => {
            let mut inst = HashMap::new();
            let mut upd = HashMap::new();
            for x in varr(&r, "installed") {
                let id = vstr(&x, "id");
                inst.insert(id.clone(), true);
                if vbool(&x, "updatable", false) {
                    upd.insert(id, true);
                }
            }
            set_hub_installed(inst);
            set_hub_updatable(upd);
        }
        Err(_) => { /* 状态未知：按未安装渲染即可 */ }
    }
    let _ = seq;
}

fn hub_draw() {
    let Some(box_el) = dom::by_id("hb-list") else { return };
    if hub_items().is_empty() {
        dom::html(&box_el, &format!("<div class=\"hb-state\">{}</div>", esc(&i18n::t("hub_empty"))));
        return;
    }
    let note = if hub_degraded() {
        format!("<div class=\"hb-state\">{}</div>", esc(&i18n::t("hub_degraded")))
    } else {
        String::new()
    };
    let cards: String = hub_items().iter().map(|x| hub_card(x)).collect();
    dom::html(&box_el, &format!("{note}<div class=\"hb-list\">{cards}</div>"));
}

fn hub_card(x: &Value) -> String {
    let id = vstr(x, "id");
    let is_in = hub_installed().get(&id).copied().unwrap_or(false);
    let newer = hub_updatable().get(&id).copied().unwrap_or(false);
    let busy = hub_busy() == id;
    let author = vstr(x, "author");
    let downloads = vstr(x, "downloads");
    let version = vstr(x, "version");
    let meta: Vec<String> = [
        if !author.is_empty() { esc(&author) } else { String::new() },
        if !downloads.is_empty() {
            format!("{} {}", esc(&downloads), esc(&i18n::t("hub_downloads")))
        } else {
            String::new()
        },
        if !version.is_empty() && version != "0.0.0" {
            format!("{} {}", esc(&i18n::t("hub_ver")), esc(&version))
        } else {
            String::new()
        },
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect();
    let meta = meta.join(" · ");

    let acts = if is_in {
        let update = if newer {
            format!(
                "<button class=\"btn\" data-hb=\"update\" data-id=\"{}\"{}>{}</button>",
                esc(&id),
                if busy { " disabled" } else { "" },
                esc(&i18n::t("hub_update"))
            )
        } else {
            String::new()
        };
        format!(
            "<button class=\"btn\" data-hb=\"open\" data-id=\"{}\">{}{}</button>{}\
            <button class=\"btn danger\" data-hb=\"uninstall\" data-id=\"{}\"{}>{}</button>",
            esc(&id),
            icons::ic("ext"),
            esc(&i18n::t("hub_open")),
            update,
            esc(&id),
            if busy { " disabled" } else { "" },
            esc(&i18n::t("hub_uninstall")),
        )
    } else {
        format!(
            "<button class=\"btn\" data-hb=\"open\" data-id=\"{}\">{}{}</button>\
            <button class=\"btn pri\" data-hb=\"install\" data-id=\"{}\"{}>{}</button>",
            esc(&id),
            icons::ic("ext"),
            esc(&i18n::t("hub_open")),
            esc(&id),
            if busy { " disabled" } else { "" },
            esc(&i18n::t(if busy { "hub_installing" } else { "hub_install" })),
        )
    };

    let mut badge = if is_in {
        format!("<span class=\"hb-badge ok\">{}</span>", esc(&i18n::t("hub_installed")))
    } else {
        String::new()
    };
    if newer {
        badge.push_str(&format!("<span class=\"hb-badge new\">{}</span>", esc(&i18n::t("hub_newer"))));
    }

    let open = hub_open().get(&id).copied().unwrap_or(false);
    let detail = if open {
        format!(
            "<div class=\"hb-detail\">{}</div>",
            esc(&hub_detail().get(&id).cloned().unwrap_or_default())
        )
    } else {
        String::new()
    };
    let name = vstr(x, "name");
    let name = if name.is_empty() { id.clone() } else { name };
    let src_label = vstr(x, "source");
    let src_label = if src_label == "clawhub" {
        i18n::t("hub_clawhub")
    } else {
        i18n::t("hub_skillhub")
    };
    format!(
        "<div class=\"hb-card{open_c}\" data-id=\"{id}\"><span class=\"sktile n\">{wand}</span>\
        <div class=\"hb-main\"><div class=\"hb-row1\"><b>{name}</b>{badge}</div>\
        <div class=\"hb-meta\"><span>{src}</span>{m}<span class=\"fl\"></span></div>\
        <div class=\"hb-desc\">{desc}</div>{detail}</div>\
        <div class=\"hb-acts\">{acts}</div></div>",
        open_c = if open { " open" } else { "" },
        id = esc(&id),
        wand = icons::ic("wand"),
        name = esc(&name),
        badge = badge,
        src = esc(&src_label),
        m = if meta.is_empty() { String::new() } else { format!("<span>{}</span>", meta) },
        desc = esc(&vstr(x, "description")),
        detail = detail,
        acts = acts,
    )
}

pub async fn hub_toggle_detail(id: String) {
    let open = !hub_open().get(&id).copied().unwrap_or(false);
    set_hub_open({
        let mut m = hub_open();
        m.insert(id.clone(), open);
        m
    });
    if open && !hub_detail().contains_key(&id) {
        match api::get(&format!("/skills/hub/detail?id={}", encode(&id))).await {
            Ok(r) => {
                set_hub_detail({
                    let mut m = hub_detail();
                    m.insert(id.clone(), vstr(&r, "detail"));
                    m
                });
            }
            Err(e) => {
                set_hub_detail({
                    let mut m = hub_detail();
                    m.insert(id, e);
                    m
                });
            }
        }
    }
    hub_draw();
}

fn hub_open_url(id: &str) {
    let Some(it) = hub_items().into_iter().find(|x| vstr(x, "id") == id) else { return };
    let url = vstr(&it, "url");
    if !url.is_empty() {
        crate::sp_core::open_external(&url);
    }
}

pub async fn hub_install(id: String) {
    set_hub_busy(id.clone());
    hub_draw();
    match api::post("/skills/hub/install", json!({ "id": id })).await {
        Ok(_) => {
            ui_kit::toast(&i18n::t("hub_install_ok"));
            hub_load_installed(None).await;
            hub_draw();
        }
        Err(e) => ui_kit::toast(&e),
    }
    set_hub_busy(String::new());
    hub_draw();
}

pub fn hub_uninstall(id: String) {
    let msg = i18n::tf("sk_del_n", &[("n", &id)]);
    let id2 = id.clone();
    ui_kit::confirm_box(&msg, move |ok| {
        if !ok {
            return;
        }
        let id3 = id2.clone();
        api::spawn(async move {
            set_hub_busy(id3.clone());
            hub_draw();
            match api::post("/skills/hub/uninstall", json!({ "id": id3 })).await {
                Ok(_) => {
                    ui_kit::toast(&i18n::t("hub_uninstall_ok"));
                    hub_load_installed(None).await;
                    hub_draw();
                }
                Err(e) => ui_kit::toast(&e),
            }
            set_hub_busy(String::new());
            hub_draw();
        });
    });
}

pub async fn hub_update(id: String) {
    set_hub_busy(id.clone());
    hub_draw();
    match api::post("/skills/hub/update", json!({ "id": id })).await {
        Ok(_) => {
            ui_kit::toast(&i18n::t("hub_update_ok"));
            hub_load_installed(None).await;
            hub_draw();
        }
        Err(e) => ui_kit::toast(&e),
    }
    set_hub_busy(String::new());
    hub_draw();
}

/// `renderSkillHubPage(host, embedded)`.
pub fn render_skill_hub_page(host: &El, embedded: bool) {
    let head = if embedded {
        String::new()
    } else {
        sp_head(&i18n::t("s_skhub"), &i18n::t("hub_desc"), "")
    };
    let style = if embedded {
        String::new()
    } else {
        format!(" style=\"{}\"", SP_PAD)
    };
    let src_btn = |src: &str| -> String {
        let on = hub_source() == src;
        let label = i18n::t(if src == "clawhub" { "hub_clawhub" } else { "hub_skillhub" });
        format!(
            "<button type=\"button\" data-hbsrc=\"{src}\" aria-pressed=\"{}\" class=\"{}\">{}</button>",
            if on { "true" } else { "false" },
            if on { " on" } else { "" },
            esc(&label)
        )
    };
    let html = format!(
        "<div class=\"skpg\"{style}>{head}\
        <div class=\"hb-top\">\
        <div class=\"seg\" role=\"tablist\" aria-label=\"{label}\">{c1}{c2}</div>\
        <label class=\"skq2\">{srch}<input id=\"hbq\" placeholder=\"{ph}\" value=\"{q}\" spellcheck=\"false\"></label>\
        <button class=\"ib\" id=\"hb-ref\" title=\"{refresh_t}\">{refresh}</button></div>\
        <div id=\"hb-list\"></div></div>",
        style = style,
        head = head,
        label = esc(&i18n::t("s_skhub")),
        c1 = src_btn("clawhub"),
        c2 = src_btn("skillhub"),
        srch = icons::ic("search"),
        ph = esc(&i18n::t("hub_search_ph")),
        q = esc(&hub_q()),
        refresh_t = esc(&i18n::t("hub_refresh")),
        refresh = icons::ic("refresh"),
    );
    dom::html(host, &html);

    api::spawn(async { hub_load().await });

    let host2 = host.clone();
    let input_cb: Closure<dyn Fn(web_sys::Event)> = Closure::new(move |ev: web_sys::Event| {
        let Some(t) = dom::target_el(&ev) else { return };
        if dom::get_attr(&t, "id").as_deref() != Some("hbq") {
            return;
        }
        set_hub_q(dom::val(&t));
        let old = hub_timer();
        dom::clear_timeout(old);
        let id2 = dom::set_timeout(350, || api::spawn(async { hub_load().await }));
        set_hub_timer(id2);
    });
    let _ = js_sys::Reflect::set(&host2, &JsValue::from_str("oninput"), input_cb.as_ref());

    let click_cb: Closure<dyn Fn(web_sys::Event)> = Closure::new(move |ev: web_sys::Event| {
        let Some(target) = dom::target_el(&ev) else { return };
        let g = |sel: &str| dom::closest(&target, sel);
        if let Some(b) = g("[data-hbsrc]") {
            let next = dom::data(&b, "hbsrc");
            if hub_source() == next {
                return;
            }
            set_hub_source(next.clone());
            for b in dom::qsa_in(&host2, "[data-hbsrc]") {
                let on = dom::data(&b, "hbsrc") == next;
                dom::cls(&b, "on", on);
                dom::attr(&b, "aria-pressed", if on { "true" } else { "false" });
            }
            api::spawn(async { hub_load().await });
            return;
        }
        if dom::closest(&target, "#hb-ref").is_some() {
            api::spawn(async { hub_load().await });
            return;
        }
        let Some(act) = g("[data-hb]") else {
            if let Some(card) = dom::closest(&target, ".hb-card") {
                if dom::closest(&target, ".hb-acts").is_none() {
                    let id = dom::data(&card, "id");
                    api::spawn(async { hub_toggle_detail(id).await });
                }
            }
            return;
        };
        let id = dom::data(&act, "id");
        let what = dom::data(&act, "hb");
        if what == "open" {
            hub_open_url(&id);
            return;
        }
        if !hub_busy().is_empty() {
            return;
        }
        match what.as_str() {
            "install" => api::spawn(async { hub_install(id).await }),
            "uninstall" => hub_uninstall(id),
            "update" => api::spawn(async { hub_update(id).await }),
            _ => {}
        }
    });
    let _ = js_sys::Reflect::set(&host, &JsValue::from_str("onclick"), click_cb.as_ref());

    HOST_CBS.with(|c| {
        let mut v = c.borrow_mut();
        v.clear();
        v.push(Box::new(click_cb));
        v.push(Box::new(input_cb));
    });
}
