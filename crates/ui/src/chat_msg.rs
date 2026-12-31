//! Port of legacy-js.txt lines 4817–6128.
//!
//! Message bubbles (user `.u` / assistant `.a`), turn header / work-status row,
//! thinking blocks, per-turn cost popover, running work status, tool-run groups
//! (`.tgrp`), and the end-of-turn change summary bar (`.chgbar`).
//!
//! Cross-module symbols that are still being ported are called by their legacy
//! snake_case names; integration aligns signatures.

use crate::api;
use crate::dom::{self, El};
use crate::icons;
use crate::i18n;
use crate::state;
use crate::ui_kit;
use crate::util::{esc, vbool, vnum, vstr};
use serde_json::Value;
use std::collections::HashMap;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

// --------------------------------------------------------------------- state

crate::gcell!(wk_timer: i32 = 0);
crate::gcell!(wk_start: f64 = 0.0);
crate::gcell!(shim_raf: bool = false);
crate::gcell!(shim_timer: i32 = 0);
crate::gcell!(tg_timer: i32 = 0);
crate::gcell!(pub think_start: f64 = 0.0);
crate::gcell!(shim_t0: f64 = 0.0);
crate::gcell!(wk_start_map: HashMap<String, f64> = HashMap::new());
crate::gcell!(turn_t0_map: HashMap<String, f64> = HashMap::new());
crate::gcell!(off_days: std::collections::HashSet<String> = std::collections::HashSet::new());

fn feed() -> Option<El> {
    dom::by_id("feed")
}
fn chat_el() -> Option<El> {
    dom::by_id("chat")
}

fn lang_zh() -> bool {
    crate::settings::s().lang == "zh"
}

// ------------------------------------------------------------- deepseek prices

#[derive(Clone, Copy)]
struct DsPrice {
    hit: f64,
    miss: f64,
    out: f64,
}
#[derive(Clone, Copy)]
struct DsFamily {
    off: DsPrice,
    peak: DsPrice,
}
struct DsPricing {
    family: String,
    peak: bool,
    hit: f64,
    miss: f64,
    out: f64,
    tier_label: String,
}

fn ds_families() -> (DsFamily, DsFamily) {
    let flash = DsFamily {
        off: DsPrice { hit: 0.02, miss: 1.0, out: 4.0 },
        peak: DsPrice { hit: 0.04, miss: 2.0, out: 8.0 },
    };
    let pro = DsFamily {
        off: DsPrice { hit: 0.15, miss: 4.5, out: 13.5 },
        peak: DsPrice { hit: 0.30, miss: 9.0, out: 27.0 },
    };
    (flash, pro)
}

/// Whether the timestamp falls in a DeepSeek peak (peak) hour.
pub fn deepseek_peak_hour(ts_ms: f64) -> bool {
    let ts = if ts_ms == 0.0 { dom::now_ms() } else { ts_ms };
    let d = js_sys::Date::new(&JsValue::from_f64(ts + 8.0 * 3600.0 * 1000.0));
    let key = format!(
        "{}-{:02}-{:02}",
        d.get_utc_full_year(),
        d.get_utc_month() + 1,
        d.get_utc_date()
    );
    let dow = d.get_utc_day();
    let mut workday = (1..=5).contains(&dow);
    if off_days().contains(&key) {
        workday = false;
    }
    let makeup = [
        "2026-01-04",
        "2026-02-14",
        "2026-02-28",
        "2026-05-09",
        "2026-09-20",
        "2026-10-10",
    ];
    if makeup.contains(&key.as_str()) {
        workday = true;
    }
    if !workday {
        return false;
    }
    let mins = d.get_utc_hours() * 60 + d.get_utc_minutes();
    (mins >= 9 * 60 && mins < 12 * 60) || (mins >= 14 * 60 && mins < 18 * 60)
}

fn deepseek_pricing_for(stats: &Value) -> DsPricing {
    let model = vstr(stats, "model").to_lowercase();
    let family = if model.matches("pro").count() > 0 { "pro" } else { "flash" };
    let peak = deepseek_peak_hour(vnum(stats, "ts", 0.0));
    let (flash, pro) = ds_families();
    let fam = if family == "pro" { pro } else { flash };
    let p = if peak { fam.peak } else { fam.off };
    let tier_label = if peak {
        if lang_zh() { "高峰时段" } else { "peak hours" }
    } else if lang_zh() {
        "空闲时段"
    } else {
        "off-peak"
    };
    DsPricing {
        family: family.to_string(),
        peak,
        hit: p.hit,
        miss: p.miss,
        out: p.out,
        tier_label: tier_label.to_string(),
    }
}

// ------------------------------------------------------------- formatting

/** 消息时间：今天 16:55 / 昨天 16:55 / 11-12 16:55。 */
pub fn fmt_when(ts: f64) -> String {
    if ts == 0.0 {
        return String::new();
    }
    let d = js_sys::Date::new(&JsValue::from_f64(ts));
    let now = js_sys::Date::new_0();
    let p = |n: u32| -> String { if n < 10 { format!("0{n}") } else { n.to_string() } };
    let hm = format!("{}:{}", p(d.get_hours()), p(d.get_minutes()));
    let a = js_sys::Date::new_with_year_month_day(d.get_full_year() as u32, d.get_month() as i32, d.get_date() as i32);
    let b = js_sys::Date::new_with_year_month_day(now.get_full_year() as u32, now.get_month() as i32, now.get_date() as i32);
    let gap = ((b.get_time() - a.get_time()) / 86_400_000.0).round() as i32;
    if gap == 0 {
        return format!("{} {hm}", if lang_zh() { "今天" } else { "Today" });
    }
    if gap == 1 {
        return format!("{} {hm}", if lang_zh() { "昨天" } else { "Yesterday" });
    }
    format!("{}-{} {hm}", d.get_month() + 1, d.get_date())
}

/** 附件芯片的类型图标：圆角色块 + 白色字形。 */
pub fn att_icon(name: &str) -> String {
    let n = name.to_lowercase();
    let ext = if n.contains('.') {
        n.rsplit('.').next().unwrap_or("").to_string()
    } else {
        String::new()
    };
    let g_zip = "<svg viewBox=\"0 0 16 16\"><path d=\"M8 1.5v13M5 3.5h6M5 6.5h6M5 9.5h6M5 12.5h6\"/></svg>";
    let g_img = "<svg viewBox=\"0 0 16 16\"><rect x=\"2\" y=\"3\" width=\"12\" height=\"10\" rx=\"1.6\"/><circle cx=\"5.6\" cy=\"6.4\" r=\"1.1\"/><path d=\"M3.2 11.6l3.1-3 2.2 2.1 2-1.9 2.3 2.2\"/></svg>";
    let g_pdf = "<svg viewBox=\"0 0 16 16\"><path d=\"M4 2h5l3 3v9H4z\"/><path d=\"M9 2v3h3\"/><path d=\"M6 9.2h4M6 11.4h4\"/></svg>";
    let g_code = "<svg viewBox=\"0 0 16 16\"><path d=\"M5.5 5L2.5 8l3 3M10.5 5l3 3-3 3\"/></svg>";
    let g_doc = "<svg viewBox=\"0 0 16 16\"><path d=\"M4 2h5l3 3v9H4z\"/><path d=\"M9 2v3h3\"/><path d=\"M6 8.6h4M6 10.8h4M6 13h2.4\"/></svg>";
    let g_file = "<svg viewBox=\"0 0 16 16\"><path d=\"M4 2h5l3 3v9H4z\"/><path d=\"M9 2v3h3\"/></svg>";
    let mut k = "file";
    let mut c = "#7c87a8";
    let zip = ["zip", "7z", "rar", "tar", "gz", "tgz", "bz2", "xz", "zst", "ota"];
    let img = ["png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "ico"];
    let code = [
        "js", "jsx", "ts", "tsx", "rs", "py", "go", "java", "c", "h", "cpp", "css",
        "html", "json", "sh", "ps1", "toml", "yaml", "yml",
    ];
    let doc = ["doc", "docx", "txt", "md", "rtf", "csv"];
    let svg;
    if zip.contains(&ext.as_str()) {
        k = "zip";
        c = "#9aac2b";
        svg = g_zip;
    } else if img.contains(&ext.as_str()) {
        k = "img";
        c = "#5b8def";
        svg = g_img;
    } else if ext == "pdf" {
        k = "pdf";
        c = "#e5484d";
        svg = g_pdf;
    } else if code.contains(&ext.as_str()) {
        k = "code";
        c = "#2f9e6b";
        svg = g_code;
    } else if doc.contains(&ext.as_str()) {
        k = "doc";
        c = "#8a93b0";
        svg = g_doc;
    } else {
        svg = g_file;
    }
    format!(
        "<span class=\"atic\" data-k=\"{k}\" style=\"--c:{c}\">{svg}</span>"
    )
}

/** Byte size in a short human form (B / KB / MB). */
pub fn fmt_bytes(n: f64) -> String {
    let n = if n.is_nan() { 0.0 } else { n };
    if n < 1024.0 {
        return format!("{} B", n as i64);
    }
    if n < 1024.0 * 1024.0 {
        return format!("{} KB", (n / 1024.0).to_fixed(if n < 10240.0 { 1 } else { 0 }));
    }
    format!(
        "{} MB",
        (n / 1024.0 / 1024.0).to_fixed(if n < 1024.0 * 1024.0 * 10.0 { 1 } else { 0 })
    )
}

/** Byte size helper: fixed-decimal formatting. */
trait Fixed {
    fn to_fixed(&self, digits: u32) -> String;
}
impl Fixed for f64 {
    fn to_fixed(&self, digits: u32) -> String {
        let m = 10u64.pow(digits) as f64;
        let v = (self * m).round() / m;
        if digits == 0 {
            format!("{}", v as i64)
        } else {
            format!("{:.*}", digits as usize, v)
        }
    }
}

pub fn fmt_tok(n: f64) -> String {
    let n = if n.is_nan() { 0.0 } else { n };
    // en-US thousands grouping
    let s = (n as i64).to_string();
    let neg = s.starts_with('-');
    let digits: String = s.trim_start_matches('-').chars().rev().collect::<Vec<_>>().chunks(3).map(|c| c.iter().collect::<String>()).collect::<Vec<_>>().join(",");
    let out: String = digits.chars().rev().collect();
    if neg { format!("-{out}") } else { out }
}

pub fn fmt_yuan(v: f64) -> String {
    let v = if v.is_nan() { 0.0 } else { v };
    if !(v > 0.0) {
        return "0 元".to_string();
    }
    if v < 0.0000005 {
        return "<0.000001 元".to_string();
    }
    let s = format!("{:.6}", v);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    format!("{s} 元")
}

pub fn fmt_dur(ms: f64) -> String {
    let s = (ms / 1000.0).round().max(1.0) as i64;
    let d = s / 86400;
    let h = (s % 86400) / 3600;
    let m = (s % 3600) / 60;
    let r = s % 60;
    let mut parts: Vec<String> = Vec::new();
    if d > 0 {
        parts.push(i18n::tf("dur_d", &[("n", &d.to_string())]));
    }
    if h > 0 {
        parts.push(i18n::tf("dur_h", &[("n", &h.to_string())]));
    }
    if m > 0 {
        parts.push(i18n::tf("dur_m", &[("n", &m.to_string())]));
    }
    if r > 0 {
        parts.push(i18n::tf("dur_s", &[("n", &r.to_string())]));
    }
    parts.join(" ")
}

// ------------------------------------------------------------- cost popover

fn cost_popover_empty() -> String {
    let z = lang_zh();
    format!(
        "<div class=\"cp-empty\">{}</div>",
        esc(if z { "本轮暂无统计" } else { "No usage recorded for this turn" })
    )
}

fn cost_popover_html(stats: Option<&Value>) -> String {
    let Some(stats) = stats else { return cost_popover_empty() };
    let z = lang_zh();
    let ds = vbool(stats, "deepseekProvider", false);
    let model = vstr(stats, "model").trim().to_string();
    let model = if model.is_empty() { "—".to_string() } else { model };
    let miss = vnum(stats, "inputTokens", 0.0);
    let hit = vnum(stats, "cacheRead", 0.0);
    let out = vnum(stats, "outputTokens", 0.0);
    let cw = vnum(stats, "cacheWrite", 0.0);
    let total_tok = miss + hit + out + cw;
    let tps = vnum(stats, "tps", 0.0);
    let tps_tx = if tps > 0.0 {
        format!("{} tok/s", tps.to_fixed(1))
    } else {
        "—".to_string()
    };
    let ttft = vnum(stats, "ttftMs", 0.0);
    let ttft_tx = if ttft > 0.0 {
        crate::events::fmt_ms(ttft)
    } else {
        "—".to_string()
    };
    let unit_price = |p: f64| -> String {
        format!("{} {}", p, if z { " 元 / 百万 tokens" } else { " CNY / 1M tokens" })
    };
    let row = |k: &str, v: &str| -> String {
        format!(
            "<div class=\"cp-row\"><span class=\"cp-k\">{}</span><span class=\"cp-v\">{}</span></div>",
            esc(k),
            esc(v)
        )
    };
    let grp = |label: &str, sub: &str, rows: &str| -> String {
        let sub = if sub.is_empty() {
            String::new()
        } else {
            format!("<small>{}</small>", esc(sub))
        };
        format!(
            "<div class=\"cp-grp\"><div class=\"cp-label\">{}{}</div><div class=\"cp-rows\">{}</div></div>",
            esc(label),
            sub,
            rows
        )
    };

    let mut cost = 0.0;
    let dp = if ds { Some(deepseek_pricing_for(stats)) } else { None };
    let pr = dp.as_ref();
    if let Some(p) = pr {
        cost = miss / 1e6 * p.miss + hit / 1e6 * p.hit + out / 1e6 * p.out + cw / 1e6 * p.miss;
    }

    let mut h = format!(
        "<div class=\"cp-hd\"><div class=\"cp-title\">{}{}</div>",
        icons::ic("coin"),
        esc(if z { "本轮消耗额度" } else { "Turn cost" })
    );
    match pr {
        Some(_) => h += &format!("<div class=\"cp-amt\">{}</div>", esc(&fmt_yuan(cost))),
        None => h += &format!(
            "<div class=\"cp-amt cp-amt-sm\">{} tokens</div>",
            esc(&fmt_tok(total_tok))
        ),
    }
    h += "</div>";

    let sub = format!("{} {model}", if z { "模型 " } else { "Model " });
    let sub_line = match pr {
        Some(p) => format!(
            "{}{}",
            sub,
            if z {
                format!(" · 按「{}」价格计算", p.tier_label)
            } else {
                format!(" · billed at {} rates", p.tier_label)
            }
        ),
        None => sub,
    };
    h += &format!("<div class=\"cp-sub\">{}</div>", esc(&sub_line));

    let tot = miss + hit + cw;
    let turn_hit = crate::events::fmt_cache_hit_pct(hit, tot, 1);
    let hit_tx = match &turn_hit {
        Some(s) => format!("{s}%"),
        None => "—".to_string(),
    };
    h += &format!(
        "<div class=\"cp-metrics\">\
        <div class=\"cp-metric\"><span>{}</span><b>{}</b></div>\
        <div class=\"cp-metric\"><span>{}</span><b>{}</b></div>\
        <div class=\"cp-metric\"><span>{}</span><b>{}</b></div>\
        </div>",
        esc(if z { "输出速度" } else { "Output speed" }),
        esc(&tps_tx),
        esc(if z { "首字时长" } else { "First token" }),
        esc(&ttft_tx),
        esc(if z { "缓存命中" } else { "Cache hit" }),
        esc(&hit_tx)
    );

    let rp = |k: &str, v: &str| row(k, v);
    let mut groups = String::new();
    if let Some(p) = pr {
        let rows = rp(if z { "单价" } else { "Unit price" }, &unit_price(p.miss))
            + &rp(if z { "用量" } else { "Usage" }, &format!("{} tokens", fmt_tok(miss)))
            + &rp(if z { "金额" } else { "Cost" }, &fmt_yuan(miss / 1e6 * p.miss));
        groups += &grp(
            if z { "输入" } else { "Input" },
            if z { "缓存未命中" } else { "Cache miss" },
            &rows,
        );
        if hit > 0.0 {
            let rows = rp(if z { "单价" } else { "Unit price" }, &unit_price(p.hit))
                + &rp(if z { "用量" } else { "Usage" }, &format!("{} tokens", fmt_tok(hit)))
                + &rp(if z { "金额" } else { "Cost" }, &fmt_yuan(hit / 1e6 * p.hit));
            groups += &grp(
                if z { "输入" } else { "Input" },
                if z { "缓存命中" } else { "Cache hit" },
                &rows,
            );
        }
        if cw > 0.0 {
            let rows = rp(if z { "单价" } else { "Unit price" }, &unit_price(p.miss))
                + &rp(if z { "用量" } else { "Usage" }, &format!("{} tokens", fmt_tok(cw)))
                + &rp(if z { "金额" } else { "Cost" }, &fmt_yuan(cw / 1e6 * p.miss));
            groups += &grp(
                if z { "输入" } else { "Input" },
                if z { "缓存写入" } else { "Cache write" },
                &rows,
            );
        }
        let rows = rp(if z { "单价" } else { "Unit price" }, &unit_price(p.out))
            + &rp(if z { "用量" } else { "Usage" }, &format!("{} tokens", fmt_tok(out)))
            + &rp(if z { "金额" } else { "Cost" }, &fmt_yuan(out / 1e6 * p.out));
        groups += &grp(if z { "输出" } else { "Output" }, "", &rows);
    } else {
        let rows = rp(if z { "用量" } else { "Usage" }, &format!("{} tokens", fmt_tok(miss)));
        groups += &grp(
            if z { "输入" } else { "Input" },
            if z { "缓存未命中" } else { "Cache miss" },
            &rows,
        );
        if hit > 0.0 {
            let rows = rp(if z { "用量" } else { "Usage" }, &format!("{} tokens", fmt_tok(hit)));
            groups += &grp(
                if z { "输入" } else { "Input" },
                if z { "缓存命中" } else { "Cache hit" },
                &rows,
            );
        }
        if cw > 0.0 {
            let rows = rp(if z { "用量" } else { "Usage" }, &format!("{} tokens", fmt_tok(cw)));
            groups += &grp(
                if z { "输入" } else { "Input" },
                if z { "缓存写入" } else { "Cache write" },
                &rows,
            );
        }
        let rows = rp(if z { "用量" } else { "Usage" }, &format!("{} tokens", fmt_tok(out)));
        groups += &grp(if z { "输出" } else { "Output" }, "", &rows);
    }
    h += &format!("<div class=\"cp-card\">{groups}</div>");

    let limit = vnum(stats, "contextLimit", 0.0);
    if limit > 0.0 {
        let used = vnum(stats, "contextUsed", 0.0);
        let pct = (used / limit * 100.0).min(100.0).round() as i64;
        h += &format!(
            "<div class=\"cp-ctx\">{}<span>{}</span></div>",
            icons::ic("circle"),
            esc(&format!(
                "{}{pct}%",
                if z { "截至本轮，对话长度已用 " } else { "Context used up to this turn: " }
            ))
        );
    }
    h
}

pub fn attach_turn_stats(a: &El, stats: &Value) {
    let Some(wrap) = dom::qs_in(a, ".costwrap") else { return };
    if let Some(pop) = dom::qs_in(&wrap, ".costpop") {
        dom::html(&pop, &cost_popover_html(Some(stats)));
    }
    if let Some(btn) = dom::qs_in(&wrap, ".costbtn") {
        let tip = if vbool(stats, "deepseekProvider", false) {
            if lang_zh() { "本轮消耗" } else { "Turn cost" }
        } else if lang_zh() {
            "本轮用量"
        } else {
            "Turn usage"
        };
        dom::attr(&btn, "title", tip);
    }
}

fn offset_prop(el: &El, prop: &str) -> f64 {
    js_sys::Reflect::get(el, &JsValue::from_str(prop))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0)
}
fn vw() -> f64 {
    dom::win()
        .inner_width()
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0)
}
fn vh() -> f64 {
    dom::win()
        .inner_height()
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0)
}

/** 浮层按按钮位置注入相对坐标（.costwrap 为定位容器）。 */
pub fn position_cost_pop(wrap: &El) {
    let Some(pop) = dom::qs_in(wrap, ".costpop") else { return };
    let Some(btn) = dom::qs_in(wrap, ".costbtn") else { return };
    let wr = wrap.get_bounding_client_rect();
    let r = btn.get_bounding_client_rect();
    let (cl, cr_x, ct, cb) = match chat_el() {
        Some(c) => {
            let x = c.get_bounding_client_rect();
            (x.left(), x.right(), x.top(), x.bottom())
        }
        None => (0.0, vw(), 0.0, vh()),
    };
    let vw = vw();
    let vh = vh();
    let gap = 8.0;
    let pw = offset_prop(&pop, "offsetWidth");
    let pw = if pw > 0.0 { pw } else { 336.0 };
    let ph = offset_prop(&pop, "offsetHeight");
    let min_l = 8.0_f64.max(cl + 4.0);
    let max_r = (vw - 8.0).min(cr_x - 4.0);
    let min_t = 8.0_f64.max(ct + 4.0);
    let max_b = (vh - 8.0).min(cb - 4.0);
    let left_v = min_l.max((r.left() - 10.0).min(max_r - pw));
    let mut above = true;
    let mut top_v = r.top() - ph - gap;
    if top_v < min_t {
        let bt = r.bottom() + gap;
        if bt + ph <= max_b {
            above = false;
            top_v = bt;
        } else {
            top_v = min_t.max(top_v.min(max_b - ph));
        }
    }
    dom::cls(&pop, "below", !above);
    dom::style(&pop, "bottom", "auto");
    dom::style(&pop, "left", &format!("{}px", left_v - wr.left()));
    dom::style(&pop, "top", &format!("{}px", top_v - wr.top()));
}

// ------------------------------------------------------------- message bubbles

/** 点击附件芯片 → 在系统文件管理器里定位到该文件。 */
pub fn reveal_file(path: &str) {
    if path.is_empty() {
        return;
    }
    let path = path.to_string();
    api::spawn(async move {
        match api::post("/files/reveal", serde_json::json!({ "path": path })).await {
            Ok(_) => ui_kit::toast(if lang_zh() { "已打开文件所在位置" } else { "Opened file location" }),
            Err(e) => ui_kit::toast(&e),
        }
    });
}

#[allow(clippy::too_many_arguments)]
pub fn u_msg(
    q: &str,
    idx: Option<f64>,
    atts: &[Value],
    host: Option<&El>,
    read_only: bool,
) -> El {
    let host = host.cloned().or_else(feed).unwrap_or_else(|| dom::body());
    let d = dom::create("div");
    dom::attr(&d, "class", "u msg");
    if let Some(i) = idx {
        dom::set_data(&d, "mi", &i.to_string());
    }
    let b = dom::create("div");
    dom::attr(&b, "class", "ub");

    let mut row: Option<El> = None;
    if !atts.is_empty() {
        let r = dom::create("div");
        dom::attr(&r, "class", "uatt");
        for a in atts {
            let s = dom::create("span");
            dom::attr(&s, "class", "att");
            let a_url = vstr(a, "url");
            let a_name = vstr(a, "name");
            let inner = if !a_url.is_empty() {
                "<img class=\"attimg\" alt=\"\">".to_string()
            } else {
                att_icon(&a_name)
            };
            dom::html(&s, &format!("{inner}<b></b>"));
            if let Some(im) = dom::qs_in(&s, ".attimg") {
                let url = a_url.clone();
                api::spawn(async move {
                    match crate::image::img_load(&url).await {
                        Ok(u) => {
                            if im.is_connected() {
                                let _ = js_sys::Reflect::set(
                                    &im,
                                    &JsValue::from_str("src"),
                                    &JsValue::from_str(&u),
                                );
                            }
                        }
                        Err(_) => dom::remove(&im),
                    }
                });
            }
            if let Some(nm) = dom::qs_in(&s, "b") {
                dom::text(&nm, &a_name);
            }
            if !a_url.is_empty() {
                dom::attr(&s, "title", &i18n::t("iv_open"));
                let url = a_url.clone();
                let name = a_name.clone();
                let path = vstr(a, "path");
                let size = vnum(a, "size", 0.0);
                let s2 = s.clone();
                dom::on_click(&s, move |_ev| {
                    let items = serde_json::json!([{
                        "src": url, "name": name, "path": path, "size": size
                    }]);
                    crate::image::open_image(items.as_array().unwrap_or(&Vec::new()).to_vec(), 0);
                    let _ = s2;
                });
            } else if !vstr(a, "path").is_empty() {
                dom::attr(&s, "title", &i18n::t("att_reveal"));
                let path = vstr(a, "path");
                dom::on_click(&s, move |_ev| reveal_file(&path));
            }
            dom::append(&r, &s);
        }
        row = Some(r);
    }

    if !q.is_empty() {
        dom::set_data(&d, "raw", q);
        let tx = dom::create("div");
        dom::text(&tx, q);
        dom::append(&b, &tx);
    }
    if let Some(r) = &row {
        dom::append(&d, r);
    }
    if !q.is_empty() {
        dom::append(&d, &b);
    }

    if !read_only {
        let acts = dom::create("div");
        dom::attr(&acts, "class", "macts");
        let idx_s = idx.map(|i| i.to_string()).unwrap_or_default();
        dom::html(
            &acts,
            &format!(
                "<button class=\"ib\" data-ur=\"{idx_s}\" title=\"{}\">{}</button>\
                 <button class=\"ib\" data-ue=\"{idx_s}\" title=\"{}\">{}</button>\
                 <button class=\"ib\" data-uc=\"{idx_s}\" title=\"{}\">{}</button>\
                 <button class=\"ib danger\" data-ud=\"{idx_s}\" title=\"{}\">{}</button>",
                esc(&i18n::t("retry_q")),
                icons::ic("retry"),
                esc(&i18n::t("editmsg_q")),
                icons::ic("edit"),
                esc(&i18n::t("copy")),
                icons::ic("copy"),
                esc(&i18n::t("delmsg")),
                icons::ic("trash"),
            ),
        );
        dom::append(&d, &acts);
    }
    dom::append(&host, &d);
    d
}

pub fn a_msg(idx: Option<f64>, spin: bool, ts: f64) -> El {
    let d = dom::create("div");
    dom::attr(&d, "class", "a msg");
    if let Some(i) = idx {
        dom::set_data(&d, "mi", &i.to_string());
    }
    let cost_tip = if lang_zh() { "本轮用量" } else { "Turn usage" };
    let inner = format!(
        "<div class=\"wktop{spin_cls}\">\
            <span class=\"wkd\"></span><span class=\"wkx\"></span>\
            <span class=\"wkchev\">{chev}</span>\
         </div>\
         <div class=\"ab\"></div>\
         <div class=\"arow\">\
            <div class=\"acts\">\
              <button class=\"ib\" data-a=\"copy\" title=\"{copy}\">{ic_copy}</button>\
              <button class=\"ib\" data-a=\"branch\" title=\"{branch}\">{ic_branch}</button>\
              <span class=\"costwrap\"><button class=\"ib costbtn\" type=\"button\" title=\"{tip}\" aria-label=\"{tip}\">{ic_coin}</button>\
              <div class=\"costpop\" role=\"tooltip\">{empty}</div></span>\
              <button class=\"ib\" data-a=\"re\" title=\"{regen}\">{ic_retry}</button>\
              <button class=\"ib\" data-a=\"edit\" title=\"{editmsg}\">{ic_edit}</button>\
              <button class=\"ib danger\" data-a=\"del\" title=\"{delmsg}\">{ic_trash}</button>\
            </div>\
            <span class=\"ts{ts_cls}\">{when}</span>\
         </div>",
        spin_cls = if spin { " on" } else { "" },
        chev = icons::ic("chev"),
        copy = esc(&i18n::t("copy")),
        branch = esc(&i18n::t("branch")),
        ic_copy = icons::ic("copy"),
        ic_branch = icons::ic("branch"),
        tip = esc(cost_tip),
        ic_coin = icons::ic("coin"),
        empty = cost_popover_empty(),
        regen = esc(&i18n::t("regen")),
        editmsg = esc(&i18n::t("editmsg")),
        delmsg = esc(&i18n::t("delmsg")),
        ic_retry = icons::ic("retry"),
        ic_edit = icons::ic("edit"),
        ic_trash = icons::ic("trash"),
        ts_cls = if spin { " hide" } else { "" },
        when = esc(&fmt_when(ts)),
    );
    dom::html(&d, &inner);
    bind_wk_top(&d);
    if let Some(cw) = dom::qs_in(&d, ".costwrap") {
        let cw2 = cw.clone();
        dom::on_event(&cw, "mouseenter", move |_ev| position_cost_pop(&cw2));
        let cw3 = cw.clone();
        dom::on_event(&cw, "focusin", move |_ev| position_cost_pop(&cw3));
    }
    if let Some(f) = feed() {
        dom::append(&f, &d);
    }
    d
}

/** 状态行开合：只在完成态（.done）可点，运行中不收起。 */
pub fn bind_wk_top(a: &El) {
    let Some(el) = dom::qs_in(a, ".wktop") else { return };
    if dom::has_cls(&el, "bound") {
        return;
    }
    dom::add_cls(&el, "bound");
    let el2 = el.clone();
    let a2 = a.clone();
    dom::on_click(&el, move |_ev| {
        if !dom::has_cls(&el2, "done") {
            return;
        }
        if dom::has_cls(&a2, "nofold") {
            return;
        }
        dom::cls(&a2, "folded", !dom::has_cls(&a2, "folded"));
    });
}

// ------------------------------------------------------------- system note

pub fn bg_note_text(exit: f64, dur_text: &str) -> String {
    let code = exit;
    let ok = !code.is_finite() || code == 0.0;
    let key = if ok { "bg_done_note" } else { "bg_done_note_fail" };
    let mut s = i18n::t(key)
        .replace("{exit}", &if code.is_finite() { (code as i64).to_string() } else { "0".into() })
        .replace("{t}", dur_text);
    if dur_text.is_empty() {
        s = s.trim_end_matches("·").trim_end().to_string();
    }
    s
}

pub fn bg_sys_note(ev: &Value) {
    let Some(f) = feed() else { return };
    let exit = vnum(ev, "exit", 0.0);
    let ms = vnum(ev, "durationMs", 0.0);
    let dur = if ms > 0.0 { fmt_dur(ms) } else { String::new() };
    let line = dom::create("div");
    dom::attr(&line, "class", "sysnote");
    dom::text(&line, &bg_note_text(exit, &dur));
    dom::set_data(&line, "call", &vstr(ev, "id"));
    dom::append(&f, &line);
    crate::stream::follow();
}

// ------------------------------------------------------------- work status row

/** 在顶部状态行上显示已用秒数。 */
pub fn wk_set_label(a: &El, text: &str) {
    let Some(el) = dom::qs_in(a, ".wktop") else { return };
    dom::set_data(&el, "wkbase", text);
    if let Some(tx) = dom::qs_in(&el, ".wkx") {
        dom::text(&tx, text);
    }
}

pub fn wk_paint(a: &El) {
    let Some(el) = dom::qs_in(a, ".wktop") else { return };
    if dom::has_cls(&el, "done") {
        return;
    }
    dom::rm_attr(&el, "data-wkbase");
    if let Some(tx) = dom::qs_in(&el, ".wkx") {
        let start = wk_start();
        let base = if start > 0.0 { start } else { dom::now_ms() };
        dom::text(
            &tx,
            &format!("{} {}", i18n::t("working"), fmt_dur(dom::now_ms() - base)),
        );
        if !dom::has_cls(&tx, "shim") {
            dom::add_cls(&tx, "shim");
            shim_sync(&tx);
        }
    }
}

/** 收掉状态行的走光（收尾/中断时调用）。 */
pub fn wk_unshim(a: &El) {
    let Some(el) = dom::qs_in(a, ".wktop") else { return };
    let Some(tx) = dom::qs_in(&el, ".wkx") else { return };
    dom::rm_cls(&tx, "shim");
    dom::style(&tx, "background-position", "");
    dom::style_rm(&tx, "--spread");
}

/** 开始计时（起点只记一次）。 */
pub fn wk_start_(a: &El) {
    let now = dom::now_ms();
    set_wk_start(now);
    let conv_id = state::conv_id();
    if !conv_id.is_empty() {
        let has = with_wk_start_map(|m| m.contains_key(&conv_id));
        if !has {
            with_wk_start_map(|m| m.insert(conv_id.clone(), now));
        }
    }
    if wk_timer() != 0 {
        dom::clear_interval(wk_timer());
    }
    wk_paint(a);
    let a2 = a.clone();
    set_wk_timer(dom::set_interval(1000, move || wk_paint(&a2)));
}

/** 接续原起点恢复计时（切回运行中的会话用）。 */
pub fn wk_resume_(a: &El) {
    let conv_id = state::conv_id();
    let from_map = with_wk_start_map(|m| m.get(&conv_id).copied());
    let from_t0 = with_turn_t0_map(|m| m.get(&conv_id).copied());
    let start = from_map.or(from_t0).unwrap_or_else(dom::now_ms);
    set_wk_start(start);
    if wk_timer() != 0 {
        dom::clear_interval(wk_timer());
    }
    wk_paint(a);
    let a2 = a.clone();
    set_wk_timer(dom::set_interval(1000, move || wk_paint(&a2)));
}

// ------------------------------------------------------------- folding

pub fn fold_turn_process(a: &El) -> i32 {
    let Some(ab) = dom::qs_in(a, ".ab") else { return 0 };
    if let Some(old_brief) = dom::qs_in(a, ":scope > .wkbrief") {
        dom::remove(&old_brief);
    }
    // 解旧壳：把壳内节点按原位插回 .ab。
    if let Some(old) = dom::qs_in(&ab, ":scope > .tfold") {
        let inner = dom::first_child(&old).unwrap_or(old.clone());
        while let Some(ch) = dom::first_child(&inner) {
            insert_before(&ab, &ch, Some(&old));
        }
        dom::remove(&old);
    }

    let kids = dom::children(&ab);
    if kids.is_empty() {
        dom::cls(a, "folded", false);
        return 0;
    }
    let is_proc = |n: &El| {
        dom::has_cls(n, "th") || dom::has_cls(n, "ec") || dom::has_cls(n, "tgrp") || dom::has_cls(n, "chgbar")
    };
    let keep_out = |n: &El| {
        dom::has_cls(n, "ec")
            && (dom::data(n, "tool") == "ask_user"
                || dom::data(n, "st") == "wait"
                || dom::qs_in(n, ":scope > .pm > *").is_some())
    };

    let mut cut = kids.len();
    while cut > 0 && is_proc(&kids[cut - 1]) && !keep_out(&kids[cut - 1]) {
        cut -= 1;
    }
    while cut > 0 && (keep_out(&kids[cut - 1]) || !is_proc(&kids[cut - 1])) {
        cut -= 1;
    }

    if cut <= 0 {
        let has_proc = kids.iter().any(|k| is_proc(k) && !keep_out(k));
        if !has_proc {
            dom::cls(a, "folded", false);
            if let Some(wt0) = dom::qs_in(a, ":scope > .wktop") {
                if let (Some(tx0), Some(b0)) = (dom::qs_in(&wt0, ".wkx"), dom::get_attr(&wt0, "data-wkbase")) {
                    dom::text(&tx0, &b0);
                }
            }
            return 0;
        }
        if dom::qs_in(a, ".wktop").is_some() {
            cut = kids.len();
        } else {
            cut = (1).min(kids.len() - 1);
            if cut <= 0 {
                return 0;
            }
        }
    } else if cut >= kids.len() {
        return 0;
    }

    let wrap = dom::create("div");
    dom::attr(&wrap, "class", "tfold");
    wrap.append_child(&dom::create("div")).ok();
    let inner = dom::first_child(&wrap).unwrap();
    insert_before(&ab, &wrap, Some(&kids[0]));
    for i in 0..cut {
        dom::append(&inner, &kids[i]);
    }
    dom::add_cls(a, "folded");

    let folded = dom::qsa_in(&inner, ".ec");
    if let Some(wt) = dom::qs_in(a, ":scope > .wktop") {
        let tx = dom::qs_in(&wt, ".wkx");
        let base = dom::get_attr(&wt, "data-wkbase")
            .or_else(|| tx.as_ref().map(|t| dom::get_text(t)))
            .unwrap_or_default();
        dom::set_data(&wt, "wkbase", &base);
        if let Some(tx) = tx {
            let text = if !folded.is_empty() {
                format!("{}{}{}", base, if lang_zh() { "，" } else { ", " }, tg_count(&folded))
            } else {
                base
            };
            dom::text(&tx, &text);
        }
    }
    cut as i32
}

pub fn fold_settled(a: &El) -> i32 {
    let Some(ab) = dom::qs_in(a, ".ab") else { return 0 };
    compact_tool_runs(&ab);
    let n = fold_turn_process(a);
    dom::cls(a, "nofold", n == 0);
    n
}

/** 停止计时并定格为最终用时；顺手折叠过程。 */
pub fn stop_spin(a: &El, ms: Option<f64>) {
    if wk_timer() != 0 {
        dom::clear_interval(wk_timer());
        set_wk_timer(0);
    }
    if let Some(el) = dom::qs_in(a, ".wktop") {
        let total = match ms {
            Some(m) => m,
            None => {
                let s = wk_start();
                if s > 0.0 { dom::now_ms() - s } else { 0.0 }
            }
        };
        dom::rm_cls(&el, "on");
        dom::add_cls(&el, "done");
        let label = i18n::tf("worked_done", &[("t", &fmt_dur(total))]);
        wk_set_label(a, &label);
    }
    wk_unshim(a);
    set_wk_start(0.0);
    tg_settle(a);
    fold_settled(a);
}

/** 定格一个被消息/压缩切开的助手气泡：停表、收工具运行态、显示操作条，但不折叠过程。 */
pub fn settle_bubble_flat(a: &El) {
    if wk_timer() != 0 {
        dom::clear_interval(wk_timer());
        set_wk_timer(0);
    }
    if let Some(el) = dom::qs_in(a, ".wktop") {
        let total = {
            let s = wk_start();
            if s > 0.0 { dom::now_ms() - s } else { 0.0 }
        };
        dom::rm_cls(&el, "on");
        dom::add_cls(&el, "done");
        let label = i18n::tf("worked_done", &[("t", &fmt_dur(total))]);
        wk_set_label(a, &label);
    }
    wk_unshim(a);
    set_wk_start(0.0);
    tg_settle(a);
    if let Some(ab) = dom::qs_in(a, ".ab") {
        compact_tool_runs(&ab);
    }
    dom::add_cls(a, "nofold");
    set_acts(a, true);
}

/** 收尾/被打断后把「运行态」收干净。 */
pub fn tg_settle(a: &El) {
    let host = if a.is_connected() { a.clone() } else { feed().unwrap_or_else(|| dom::body()) };
    for st in dom::qsa_in(&host, ".st-tx.run") {
        let Some(card) = dom::closest(&st, ".ec") else { continue };
        dom::rm_cls(&st, "run");
        let tool = dom::data(&card, "tool");
        let label = crate::tools_ui::run_label("stop", &tool);
        dom::text(&st, &label);
    }
    let was_busy = state::busy();
    state::set_busy(false);
    for g in dom::qsa_in(&host, ".tgrp") {
        tg_paint(&g);
    }
    state::set_busy(was_busy);
    for tx in dom::qsa_in(&host, ".tgrp-tx.shim") {
        dom::rm_cls(&tx, "shim");
        dom::style_rm(&tx, "--shimx");
    }
}

/** 这条消息在存储里有下标吗？ */
pub fn persisted(n: &El) -> bool {
    if dom::get_attr(n, "data-mi").is_some() {
        return true;
    }
    let msg = if state::busy() {
        if lang_zh() { "这条消息还没落库，等这一轮结束再试" } else { "This message is not stored yet — try again once the turn ends" }
    } else if lang_zh() {
        "这条消息不在存储里（本轮可能没有产出内容）"
    } else {
        "This message has no stored copy (the turn may have produced nothing)"
    };
    ui_kit::toast(msg);
    false
}

pub fn tail_virtual_from(el: &El) -> Option<f64> {
    if state::conv_id().is_empty() || state::busy() {
        return None;
    }
    let mut p = dom::prev_sibling(el);
    while let Some(c) = p.clone() {
        if dom::get_attr(&c, "data-mi").is_some() {
            break;
        }
        p = dom::prev_sibling(&c);
    }
    let p = p?;
    let mi_end = match dom::data(&p, "miEnd").as_str() {
        v if v.is_empty() || v == "null" => return None,
        v => v.to_string(),
    };
    let mut n = dom::next_sibling(&p);
    while let Some(c) = n {
        if c == *el {
            break;
        }
        if dom::get_attr(&c, "data-mi").is_some() {
            return None;
        }
        n = dom::next_sibling(&c);
    }
    let mut n = dom::next_sibling(el);
    while let Some(c) = n {
        if dom::get_attr(&c, "data-mi").is_some() {
            return None;
        }
        n = dom::next_sibling(&c);
    }
    mi_end.parse::<f64>().ok()
}

pub fn set_acts(a: &El, on: bool) {
    if let Some(ac) = dom::qs_in(a, ".acts") {
        dom::cls(&ac, "show", on);
    }
    if on {
        if let Some(ts) = dom::qs_in(a, ".ts") {
            if dom::get_text(&ts).is_empty() {
                dom::text(&ts, &fmt_when(dom::now_ms()));
            }
            dom::rm_cls(&ts, "hide");
        }
    }
}

/** 思考块标题：有实测时长就写真实秒数。 */
pub fn think_label(ms: f64) -> String {
    let sec = (ms / 1000.0).round() as i64;
    if sec <= 0 {
        return i18n::t("thought_noms");
    }
    i18n::tf("thought", &[("n", &sec.to_string())])
}

/** Finalise a thinking block: stop the shimmer and stamp the elapsed time. */
pub fn finish_think(el: &El) {
    if dom::get_attr(el, "data-done").as_deref() == Some("1") {
        return;
    }
    dom::set_data(el, "done", "1");
    dom::rm_cls(el, "open");
    let Some(shim) = dom::qs_in(el, ".shim") else { return };
    let sec = if think_start() > 0.0 {
        ((dom::now_ms() - think_start()) / 1000.0).round().max(1.0) as i64
    } else {
        1
    };
    dom::attr(&shim, "class", "");
    dom::text(&shim, &i18n::tf("thought", &[("n", &sec.to_string())]));
}

/** 结束根节点下全部思考块（legacy finishAllThink）。 */
pub fn finish_all_think(root: &El) {
    for el in dom::qsa_in(root, ".th") {
        finish_think(&el);
    }
    set_think_start(0.0);
}

/** 兼容别名：旧事件调用名 wkResume，对应 wkResume_。 */
pub fn wk_resume(a: &El) {
    wk_resume_(a);
}

/** 是否允许在 turn.end 时用存储校正气泡（只要气泡还在就允许）。 */
pub fn fold_safe(a: &El) -> bool {
    dom::qs_in(a, ".ab").is_some()
}

// ------------------------------------------------------------- tool run groups

pub fn tg_boundary(el: &El) -> bool {
    if dom::has_cls(el, "th") {
        return true;
    }
    if !dom::has_cls(el, "ec") {
        return true;
    }
    if dom::data(el, "tool") == "ask_user" {
        return true;
    }
    if dom::data(el, "st") == "wait" {
        return true;
    }
    dom::qs_in(el, ":scope > .pm > *").is_some()
}

pub fn tg_is_cmd(el: &El) -> bool {
    let t = dom::data(el, "tool");
    t == "bash" || t == "shell"
}

/** 过程组的计数摘要：折叠态那一行，永远只报数量。 */
pub fn tg_count(cards: &[El]) -> String {
    let zh = lang_zh();
    let mut cmd = 0;
    let mut tool = 0;
    for c in cards {
        if tg_is_cmd(c) {
            cmd += 1;
        } else {
            tool += 1;
        }
    }
    let mut parts: Vec<String> = Vec::new();
    if cmd > 0 {
        parts.push(if zh {
            format!("已执行 {cmd} 条命令")
        } else if cmd == 1 {
            "Ran 1 command".to_string()
        } else {
            format!("Ran {cmd} commands")
        });
    }
    if tool > 0 {
        parts.push(if zh {
            format!("调用 {tool} 个工具")
        } else if tool == 1 {
            "Called 1 tool".to_string()
        } else {
            format!("Called {tool} tools")
        });
    }
    parts.join(if zh { "，" } else { ", " })
}

pub fn tg_stats(cards: &[El]) -> String {
    let zh = lang_zh();
    let is_run = |c: &El| -> bool {
        dom::qs_in(c, ".st-tx")
            .map(|st| dom::has_cls(&st, "run"))
            .unwrap_or(false)
    };
    let any_run = cards.iter().any(is_run);
    if cards.len() == 1 {
        let c = &cards[0];
        let fi = dom::qs_in(c, ".fi b");
        let fi_text = fi.map(|f| dom::get_text(&f)).unwrap_or_default();
        let desc = fi_text.trim().to_string();
        let desc = if !desc.is_empty() {
            desc
        } else {
            let d = dom::data(c, "desc");
            if !d.is_empty() { d } else { dom::data(c, "tool") }
        };
        if !desc.is_empty() {
            return desc;
        }
        return if tg_is_cmd(c) {
            if zh { "命令" } else { "Command" }
        } else if zh {
            "工具调用"
        } else {
            "Tool call"
        }
        .to_string();
    }
    let mut cmd = 0;
    let mut tool = 0;
    let mut r_cmd = 0;
    let mut r_tool = 0;
    for c in cards {
        let r = is_run(c);
        if tg_is_cmd(c) {
            cmd += 1;
            if r {
                r_cmd += 1;
            }
        } else {
            tool += 1;
            if r {
                r_tool += 1;
            }
        }
    }
    let mut parts: Vec<String> = Vec::new();
    if any_run {
        if r_cmd > 0 {
            parts.push(if zh {
                format!("正在执行 {r_cmd} 命令")
            } else if r_cmd == 1 {
                "Running 1 command".to_string()
            } else {
                format!("Running {r_cmd} commands")
            });
        }
        if r_tool > 0 {
            parts.push(if zh {
                format!("正在调用 {r_tool} 工具")
            } else if r_tool == 1 {
                "Calling 1 tool".to_string()
            } else {
                format!("Calling {r_tool} tools")
            });
        }
        if cmd - r_cmd > 0 {
            parts.push(if zh { format!("已执行 {}", cmd - r_cmd) } else { format!("ran {}", cmd - r_cmd) });
        }
        if tool - r_tool > 0 {
            parts.push(if zh { format!("调用 {}", tool - r_tool) } else { format!("called {}", tool - r_tool) });
        }
    } else {
        if cmd > 0 {
            parts.push(if zh {
                format!("已执行 {cmd} 命令")
            } else if cmd == 1 {
                "Ran 1 command".to_string()
            } else {
                format!("Ran {cmd} commands")
            });
        }
        if tool > 0 {
            parts.push(if zh {
                format!("调用 {tool} 工具")
            } else if tool == 1 {
                "Called 1 tool".to_string()
            } else {
                format!("Called {tool} tools")
            });
        }
    }
    parts.join(if zh { "，" } else { ", " })
}

/** 预览选取：最后一张仍在运行的卡，退化到最后一张。 */
pub fn tg_active_card(cards: &[El]) -> El {
    for c in cards.iter().rev() {
        let st = dom::qs_in(c, ".st-tx");
        if let Some(st) = st {
            if dom::has_cls(&st, "run") {
                return c.clone();
            }
        }
    }
    cards[cards.len() - 1].clone()
}

/** 展开的组体粘底跟随。 */
pub fn tg_follow(bin: &El) {
    let at_bottom = dom::scroll_height(bin) - dom::scroll_top(bin) - dom::client_height(bin) < 48.0;
    if at_bottom {
        dom::set_scroll_top(bin, dom::scroll_height(bin));
    }
}

const SHIM_P: f64 = 2.0;

/** 走光驱动器：把所有可见 `.shim` 的背景位置推着走。 */
pub fn shim_tick() -> i32 {
    let sec = (dom::now_ms() - shim_t0()) / 1000.0;
    let phase = (sec / SHIM_P) % 1.0;
    let pos = format!("{}% center, 0 0", (100.0 - phase * 100.0).to_fixed(2));
    let nodes = dom::qsa(".shim");
    for el in &nodes {
        let rect = el.get_bounding_client_rect();
        if rect.width() == 0.0 && rect.height() == 0.0 {
            continue;
        }
        let n = dom::get_text(el).chars().count();
        dom::style(el, "--spread", &format!("{}px", 40.0f64.max(n as f64 * 2.0)));
        dom::style(el, "background-position", &pos);
    }
    nodes.len() as i32
}

pub fn shim_drive() {
    let n = shim_tick();
    if n == 0 {
        set_shim_raf(false);
        if shim_timer() != 0 {
            dom::clear_interval(shim_timer());
            set_shim_timer(0);
        }
        return;
    }
    let scheduled = shim_raf();
    if !scheduled {
        set_shim_raf(true);
    }
    dom::raf(|| {
        set_shim_raf(false);
        shim_drive();
    });
}

/** 确保走光循环在跑（有 .shim 时启动，没有时自然停）。 */
pub fn shim_sync(el: &El) -> &El {
    shim_tick();
    if !shim_raf() && !dom::doc().hidden() {
        set_shim_raf(true);
        dom::raf(|| {
            set_shim_raf(false);
            shim_drive();
        });
    }
    if shim_timer() == 0 {
        let timer = dom::set_interval(2500, || {
            let n = shim_tick();
            if n == 0 {
                dom::clear_interval(shim_timer());
                set_shim_timer(0);
            }
        });
        set_shim_timer(timer);
    }
    el
}

/** 刷新组头：运行中（收起态）显示滚动预览，其余显示统计。 */
pub fn tg_paint(g: &El) {
    let Some(bin) = dom::qs_in(g, ".tgrp-bin") else { return };
    let cards = dom::children(&bin);
    if cards.is_empty() {
        return;
    }
    let lone = cards.len() == 1;
    for c in &cards {
        dom::cls(c, "lone", lone);
    }
    let Some(head) = dom::qs_in(g, ".tgrp-h") else { return };
    let Some(ic_el) = dom::qs_in(&head, ".tgrp-ic") else { return };

    let k = if cards.iter().all(|c| tg_is_cmd(c)) {
        "terminal".to_string()
    } else if cards.iter().all(|c| dom::data(c, "tool") == dom::data(&cards[0], "tool")) {
        crate::tools_ui::tool_icon(&dom::data(&cards[0], "tool")).to_string()
    } else {
        "wrench".to_string()
    };
    if dom::get_attr(&ic_el, "data-k").as_deref() != Some(k.as_str()) {
        dom::set_data(&ic_el, "k", &k);
        dom::html(&ic_el, &icons::ic(&k));
    }

    let tx = dom::qs_in(&head, ".tgrp-tx").unwrap();
    let parent = dom::parent(g);
    let is_tail = state::busy()
        && parent
            .as_ref()
            .and_then(|p| last_child(p))
            .map(|last| &last == g)
            .unwrap_or(false);
    let any_run = cards.iter().any(|c| {
        dom::qs_in(c, ".st-tx")
            .map(|st| dom::has_cls(&st, "run"))
            .unwrap_or(false)
    });

    let mut want: String;
    if any_run && is_tail {
        if !dom::has_cls(g, "open") {
            let act = tg_active_card(&cards);
            let fi = dom::qs_in(&act, ".fi b");
            let fi_text = fi.map(|f| dom::get_text(&f)).unwrap_or_default();
            want = if !fi_text.trim().is_empty() {
                fi_text.trim().to_string()
            } else {
                let d = dom::data(&act, "desc");
                if !d.is_empty() { d } else { dom::data(&act, "tool") }
            };
            dom::add_cls(&tx, "shim");
            shim_sync(&tx);
        } else {
            want = tg_stats(&cards);
            if lone {
                dom::add_cls(&tx, "shim");
                shim_sync(&tx);
            } else {
                dom::rm_cls(&tx, "shim");
            }
        }
    } else {
        want = tg_stats(&cards);
        dom::rm_cls(&tx, "shim");
    }
    if dom::get_text(&tx) != want {
        dom::text(&tx, &want);
    }
}

/** 把一个气泡的连续工具卡折叠成组。返回是否有 DOM 变化。 */
pub fn compact_tool_runs(ab: &El) -> bool {
    let host = dom::closest(ab, ".a");
    if let Some(h) = &host {
        if dom::has_cls(h, "folded") {
            return false;
        }
    }
    let mut changed = false;

    let mut need_split: Vec<El> = Vec::new();
    for g in dom::children(ab) {
        if !dom::has_cls(&g, "tgrp") {
            continue;
        }
        let Some(bin) = dom::qs_in(&g, ".tgrp-bin") else { continue };
        let kids = dom::children(&bin);
        if kids.iter().any(|k| tg_boundary(k)) {
            need_split.push(g);
        }
    }
    for g in need_split {
        let Some(bin) = dom::qs_in(&g, ".tgrp-bin") else { continue };
        let kids = dom::children(&bin);
        for card in kids {
            insert_before(ab, &card, Some(&g));
        }
        dom::remove(&g);
        changed = true;
    }

    if !changed {
        let mut needs_work = false;
        for el in dom::children(ab) {
            if dom::has_cls(&el, "tgrp") {
                let bin = dom::qs_in(&el, ".tgrp-bin");
                let bin_ok = bin.as_ref().map(|b| dom::children(b).len() >= 2).unwrap_or(false);
                if !bin_ok {
                    needs_work = true;
                    break;
                }
                continue;
            }
            if !tg_boundary(&el) {
                needs_work = true;
                break;
            }
        }
        if !needs_work {
            for g in dom::children(ab) {
                if dom::has_cls(&g, "tgrp") {
                    tg_paint(&g);
                }
            }
            return false;
        }
    }

    struct Run {
        cards: Vec<El>,
        gs: Vec<El>,
    }
    let mut runs: Vec<Run> = Vec::new();
    for el in dom::children(ab) {
        if dom::has_cls(&el, "tgrp") {
            let Some(bin) = dom::qs_in(&el, ".tgrp-bin") else { continue };
            let cards = dom::children(&bin);
            if cards.is_empty() {
                dom::remove(&el);
                changed = true;
                continue;
            }
            for card in cards {
                let last = runs.last_mut();
                match last {
                    Some(l) => {
                        l.cards.push(card.clone());
                        if !l.gs.contains(&el) {
                            l.gs.push(el.clone());
                        }
                    }
                    None => runs.push(Run { cards: vec![card], gs: vec![el.clone()] }),
                }
            }
        } else if !tg_boundary(&el) {
            match runs.last_mut() {
                Some(l) => l.cards.push(el.clone()),
                None => runs.push(Run { cards: vec![el], gs: vec![] }),
            }
        } else {
            runs.push(Run { cards: vec![], gs: vec![] });
            runs.last_mut().unwrap().gs.push(el);
        }
    }

    for run in &mut runs {
        if run.cards.is_empty() {
            continue;
        }
        let g0 = run.gs.first().cloned();
        let anchor = match &g0 {
            Some(g) => {
                let bin = dom::qs_in(g, ".tgrp-bin");
                let contains = bin
                    .as_ref()
                    .map(|b| dom::contains(b, &run.cards[0]))
                    .unwrap_or(false);
                if contains { g.clone() } else { run.cards[0].clone() }
            }
            None => run.cards[0].clone(),
        };
        if run.cards.len() >= 2 {
            let mut g = g0.clone();
            if g.is_none() {
                let el = dom::create("div");
                dom::attr(&el, "class", "tgrp");
                dom::html(
                    &el,
                    &format!(
                        "<button class=\"tgrp-h\" type=\"button\"><span class=\"tgrp-ic\"></span>\
                         <span class=\"tgrp-tx\"></span>{chev}</button>\
                         <div class=\"tgrp-b\"><div><div class=\"tgrp-bin\"></div></div></div>",
                        chev = icons::ic("chev")
                    ),
                );
                let el2 = el.clone();
                dom::on_click(dom::qs_in(&el, ".tgrp-h").as_ref().unwrap(), move |_ev| {
                    dom::cls(&el2, "open", !dom::has_cls(&el2, "open"));
                    let open = dom::has_cls(&el2, "open");
                    if open {
                        if let Some(bin) = dom::qs_in(&el2, ".tgrp-bin") {
                            dom::set_scroll_top(&bin, dom::scroll_height(&bin));
                        }
                    }
                    if let Some(lone) = dom::qs_in(&el2, ".tgrp-bin > .ec.lone") {
                        dom::cls(&lone, "collapsed", !open);
                    }
                });
                insert_before(ab, &el, Some(&anchor));
                g = Some(el);
                changed = true;
            } else if g != Some(anchor.clone()) {
                let gnext = g.as_ref().and_then(|x| dom::next_sibling(x));
                if gnext.as_ref() != Some(&anchor) {
                    insert_before(ab, g.as_ref().unwrap(), Some(&anchor));
                    changed = true;
                }
            }
            let g = g.unwrap();
            let Some(bin) = dom::qs_in(&g, ".tgrp-bin") else { continue };
            let bin_cards = dom::children(&bin);
            let same_order = bin_cards.len() == run.cards.len()
                && bin_cards.iter().zip(run.cards.iter()).all(|(a, b)| a == b);
            if !same_order {
                for card in &run.cards {
                    dom::append(&bin, card);
                    tg_follow(&bin);
                }
                changed = true;
            }
            for i in 1..run.gs.len() {
                dom::remove(&run.gs[i]);
                changed = true;
            }
        } else if let Some(g0) = g0 {
            insert_before(ab, &run.cards[0], Some(&g0));
            dom::remove(&g0);
            changed = true;
        }
    }
    for g in dom::children(ab) {
        if dom::has_cls(&g, "tgrp") {
            tg_paint(&g);
        }
    }
    changed
}

/** 主对话流的所有气泡跑一遍折叠。 */
pub fn tg_compact_all() {
    let Some(f) = feed() else { return };
    for ab in dom::qsa_in(&f, ":scope > .a > .ab") {
        compact_tool_runs(&ab);
    }
}

pub fn tg_schedule() {
    if tg_timer() != 0 {
        return;
    }
    let id = dom::set_timeout(60, || {
        set_tg_timer(0);
        tg_compact_all();
    });
    set_tg_timer(id);
}

// ------------------------------------------------------------- change bar

pub fn ext_tint(path: &str) -> String {
    let ext = path.rsplit('.').next().unwrap_or("").to_lowercase();
    let map = [
        ("html", "#e5623a"), ("htm", "#e5623a"), ("css", "#5b8def"), ("js", "#d6c55a"),
        ("mjs", "#d6c55a"), ("ts", "#4a9be0"), ("tsx", "#4a9be0"), ("jsx", "#d6c55a"),
        ("py", "#5aa469"), ("rs", "#e0a584"), ("go", "#5aa4d6"), ("md", "#6a9fb5"),
        ("json", "#c9b458"), ("yml", "#c17156"), ("yaml", "#c17156"), ("toml", "#b0765a"),
        ("sh", "#89c471"), ("bat", "#a8b86a"), ("sql", "#c99a5a"), ("txt", "#8a8a8a"),
        ("xlsx", "#4f9e6b"), ("docx", "#5b8dd6"), ("pptx", "#d67e5a"), ("pdf", "#d65a5a"),
        ("lock", "#8a8a8a"),
    ];
    map.iter()
        .find(|(k, _)| *k == ext.as_str())
        .map(|(_, v)| v.to_string())
        .unwrap_or_else(|| "var(--fg2)".to_string())
}

/** 组装摘要条 DOM。ck: {turn, files:[{path,status,added,removed}]}。 */
pub fn build_change_bar(ck: &Value, sid: &str) -> Option<El> {
    let zh = lang_zh();
    let files: Vec<Value> = varr_filtered(ck);
    if files.is_empty() {
        return None;
    }
    let a: f64 = files.iter().map(|f| vnum(f, "added", 0.0)).sum();
    let b: f64 = files.iter().map(|f| vnum(f, "removed", 0.0)).sum();
    let n = files.len();
    let label = if zh {
        format!("{n} 个文件已更改")
    } else if n == 1 {
        "1 file changed".to_string()
    } else {
        format!("{n} files changed")
    };

    let dirs: Vec<String> = files
        .iter()
        .map(|f| {
            let p = vstr(f, "path").replace('\\', "/");
            let slash = p.rfind('/').map(|i| i + 1).unwrap_or(0);
            p[..slash].to_string()
        })
        .collect();
    let mut prefix = dirs.first().cloned().unwrap_or_default();
    for d in dirs.iter().skip(1) {
        let mut i = 0;
        let lim = prefix.len().min(d.len());
        while i < lim && prefix.chars().nth(i) == d.chars().nth(i) {
            i += 1;
        }
        prefix = prefix[..i].to_string();
        if prefix.is_empty() {
            break;
        }
    }
    let slash = prefix.rfind('/');
    prefix = match slash {
        Some(i) => prefix[..=i].to_string(),
        None => String::new(),
    };

    let names = files
        .iter()
        .map(|f| {
            let p = vstr(f, "path").replace('\\', "/");
            let d = p[..p.rfind('/').map(|i| i + 1).unwrap_or(0)].to_string();
            let name = p[p.rfind('/').map(|i| i + 1).unwrap_or(0)..].to_string();
            let rel = if d.starts_with(&prefix) { d[prefix.len()..].to_string() } else { d };
            format!("{rel}{name}")
        })
        .collect::<Vec<_>>()
        .join(if zh { "、" } else { ", " });

    let bar = dom::create("div");
    dom::attr(&bar, "class", "chgbar");
    dom::set_data(&bar, "turn", &vstr(ck, "turn"));

    let file_rows = files
        .iter()
        .map(|f| {
            let p = vstr(f, "path").replace('\\', "/");
            let slash_at = p.rfind('/');
            let name = slash_at.map(|i| &p[i + 1..]).unwrap_or(&p).to_string();
            let dir = slash_at.map(|i| &p[..=i]).unwrap_or("").to_string();
            let status = vstr(f, "status");
            let st_map = match status.as_str() {
                "created" => Some(i18n::t("chg_created")),
                "deleted" => Some(i18n::t("chg_deleted")),
                _ => None,
            };
            let tint = ext_tint(&p);
            let added = vnum(f, "added", 0.0);
            let removed = vnum(f, "removed", 0.0);
            let st_html = st_map.map(|s| format!("<span class=\"chg-st\">{}</span>", esc(&s))).unwrap_or_default();
            let add_html = if added > 0.0 {
                format!("<span class=\"add\">+{}</span>", added as i64)
            } else {
                String::new()
            };
            let del_html = if removed > 0.0 {
                format!("<span class=\"del\">-{}</span>", removed as i64)
            } else {
                String::new()
            };
            format!(
                "<div class=\"chg-r2\" data-path=\"{}\">\
                 <span class=\"chg-ic\" style=\"color:{}\">{}</span>\
                 <span class=\"chg-nm\">{}</span>\
                 <span class=\"chg-dir\">{}</span>{st_html}{add_html}{del_html}\
                 <button class=\"chg-btn\" data-a=\"review\">{}</button>\
                 <button class=\"chg-btn\" data-a=\"open\">{}</button>\
                 </div>",
                esc(&vstr(f, "path")),
                tint,
                icons::ic("file"),
                esc(&name),
                esc(&dir),
                esc(&i18n::t("chg_review")),
                esc(&i18n::t("chg_open")),
            )
        })
        .collect::<Vec<_>>()
        .join("");

    dom::html(
        &bar,
        &format!(
            "<div class=\"chg-r1\">\
                <span class=\"chg-cv\">{chev}</span>\
                <span class=\"chg-t\"><b>{}</b><span class=\"chg-names\">{}</span>{add_a}{del_b}</span>\
                <button class=\"chg-u\" type=\"button\">{ic_retry}<span>{}</span></button>\
             </div>\
             <div class=\"chg-list\"><div class=\"chg-in\">{file_rows}</div></div>",
            esc(&label),
            esc(&names),
            esc(&i18n::t("chg_undo")),
            chev = icons::ic("chev"),
            add_a = if a > 0.0 { format!("<span class=\"add\">+{}</span>", a as i64) } else { String::new() },
            del_b = if b > 0.0 { format!("<span class=\"del\">-{}</span>", b as i64) } else { String::new() },
            ic_retry = icons::ic("retry"),
        ),
    );

    let bar2 = bar.clone();
    if let Some(r1) = dom::qs_in(&bar, ".chg-r1") {
        dom::on_click(&r1, move |_ev| {
            dom::cls(&bar2, "open", !dom::has_cls(&bar2, "open"));
        });
    }

    for row in dom::qsa_in(&bar, ".chg-r2") {
        let path = dom::data(&row, "path");
        if let Some(rv) = dom::qs_in(&row, "[data-a=\"review\"]") {
            let path2 = path.clone();
            let sid2 = sid.to_string();
            let turn = vstr(ck, "turn");
            dom::on_click(&rv, move |ev| {
                dom::stop(&ev);
                let opts = serde_json::json!({ "sid": sid2, "turn": turn, "path": path2 });
                crate::sp_core::sp_open("changes", Some(opts));
            });
        }
        if let Some(op) = dom::qs_in(&row, "[data-a=\"open\"]") {
            let path2 = path.clone();
            let root = crate::tools_ui::pf_root();
            dom::on_click(&op, move |ev| {
                dom::stop(&ev);
                open_in_files_pane(&path2, Some(&root));
            });
        }
    }

    let undo_btn = dom::qs_in(&bar, ".chg-u");
    if let Some(undo) = undo_btn {
        let undo_h = undo.clone();
        let bar3 = bar.clone();
        let sid2 = sid.to_string();
        let turn = vstr(ck, "turn");
        dom::on_click(&undo_h, move |ev: web_sys::Event| {
            dom::stop(&ev);
            if dom::has_cls(&bar3, "undone") || dom::disabled(&undo) {
                return;
            }
            dom::set_disabled(&undo, true);
            let bar4 = bar3.clone();
            let undo2 = undo.clone();
            let turn = turn.clone();
            let sid2 = sid2.clone();
            api::spawn(async move {
                let body = serde_json::json!({ "turn": turn });
                match api::post(&format!("/sessions/{sid2}/rewind"), body).await {
                    Ok(r) => {
                        dom::add_cls(&bar4, "undone");
                        if let Some(sp) = dom::qs_in(&undo2, "span") {
                            dom::text(&sp, &i18n::t("chg_undone"));
                        }
                        dom::attr(&undo2, "title", &i18n::t("chg_undone_tip"));
                        let k = r.get("files").map(|f| f.as_array().map(|a| a.len()).unwrap_or(0)).unwrap_or(0);
                        ui_kit::toast(&i18n::tf("chg_undo_done", &[("n", &k.to_string())]));
                    }
                    Err(e) => {
                        dom::set_disabled(&undo2, false);
                        ui_kit::toast(&e);
                    }
                }
            });
        });
    }
    Some(bar)
}

fn varr_filtered(ck: &Value) -> Vec<Value> {
    crate::util::varr(ck, "files")
        .into_iter()
        .filter(|f| {
            let st = vstr(f, "status");
            st != "unchanged" && st != "gone"
        })
        .collect()
}

/** 在侧栏文件面板里定位到一个文件。 */
pub fn open_in_files_pane(path: &str, root: Option<&str>) -> Option<crate::sp_sidechat::SpTab> {
    let norm = path.replace('\\', "/");
    let slash = norm.rfind('/');
    let dir = slash.map(|i| &norm[..i]).unwrap_or("").to_string();
    let root_norm = root.unwrap_or("").trim_matches(|c: char| c == '\\' || c == '/').to_string();
    let tab = crate::sp_core::sp_open("files", Some(serde_json::json!({
        "path": dir, "previewOnly": true, "root": root_norm
    })));
    if let Some(t) = &tab {
        let t2 = t.clone();
        let norm2 = norm.clone();
        let root2 = root_norm.clone();
        dom::set_timeout(60, move || {
            api::spawn(async move {
                crate::sp_core::sp_files_open(&t2, &norm2, &root2).await;
            });
        });
    }
    tab
}

/** turn 收尾后挂摘要条：拉检查点 → 有实际改动才渲染。 */
pub fn attach_change_bar(a0: &El, sid: &str, gen0: u32, turn_id: &str) {
    if sid.is_empty() || turn_id.is_empty() {
        return;
    }
    let sid2 = sid.to_string();
    let turn_id2 = turn_id.to_string();
    let a = a0.clone();
    api::spawn(async move {
        let Ok(r) = api::get(&format!("/sessions/{sid2}/checkpoints")).await else { return };
        if gen0 != state::gen_now() || state::conv_id() != sid2 {
            return;
        }
        let ck = crate::util::varr(&r, "checkpoints")
            .iter()
            .find(|c| vstr(c, "turn") == turn_id2)
            .cloned();
        let Some(ck) = ck else { return };
        if let Some(bar) = build_change_bar(&ck, &sid2) {
            if let Some(ab) = dom::qs_in(&a, ".ab") {
                dom::append(&ab, &bar);
            }
        }
    });
}

// ------------------------------------------------------------- init

pub fn init() {
    // 展开 2026 法定节假日（DeepSeek 空闲时段）。
    let ranges = [
        ("2026-01-01", "2026-01-03"),
        ("2026-02-15", "2026-02-23"),
        ("2026-04-04", "2026-04-06"),
        ("2026-05-01", "2026-05-05"),
        ("2026-06-19", "2026-06-21"),
        ("2026-09-25", "2026-09-27"),
        ("2026-10-01", "2026-10-07"),
    ];
    let mut off: std::collections::HashSet<String> = std::collections::HashSet::new();
    for (a, b) in ranges {
        let mut t = js_sys::Date::parse(&format!("{a}T00:00:00Z"));
        let end = js_sys::Date::parse(&format!("{b}T00:00:00Z"));
        while t <= end {
            let d = js_sys::Date::new(&JsValue::from_f64(t));
            off.insert(format!(
                "{}-{:02}-{:02}",
                d.get_utc_full_year(),
                d.get_utc_month() + 1,
                d.get_utc_date()
            ));
            t += 86_400_000.0;
        }
    }
    set_off_days(off);
    set_shim_t0(dom::now_ms());

    // 文档滚动：重定位已打开的费用浮层（捕获阶段）。
    if let Some(f) = feed() {
        let f2 = f.clone();
        dom::on_event(&dom::body(), "scroll", move |_ev| {
            for w in dom::qsa_in(&f2, ".costwrap.open") {
                position_cost_pop(&w);
            }
        });
    }

    // 窗口尺寸变化：重定位已打开的费用浮层。
    {
        let cb = Closure::<dyn Fn(web_sys::Event)>::new(move |_ev| {
            if let Some(f) = feed() {
                for w in dom::qsa_in(&f, ".costwrap.open") {
                    position_cost_pop(&w);
                }
            }
        });
        let _ = dom::win().add_event_listener_with_callback("resize", cb.as_ref().unchecked_ref());
        cb.forget();
    }

    // 页面从后台回到前台：恢复走光循环。
    {
        let cb = Closure::<dyn Fn(web_sys::Event)>::new(move |_ev| {
            if !dom::doc().hidden() && !shim_raf() && dom::qs(".shim").is_some() {
                set_shim_raf(true);
                dom::raf(|| {
                    set_shim_raf(false);
                    shim_drive();
                });
            }
        });
        let _ = dom::doc().add_event_listener_with_callback("visibilitychange", cb.as_ref().unchecked_ref());
        cb.forget();
    }

    // 卡片插入/删除/授权状态变化最终落到 feed 的 DOM，观察者统一兜底。
    if let Some(f) = feed() {
        let cb = Closure::<dyn Fn(js_sys::Array, web_sys::MutationObserver)>::new(move |_r, _o| {
            tg_schedule();
        });
        if let Ok(obs) =
            web_sys::MutationObserver::new(cb.as_ref().unchecked_ref::<js_sys::Function>())
        {
            let opts = js_sys::Object::new();
            let _ = js_sys::Reflect::set(&opts, &JsValue::from_str("childList"), &JsValue::TRUE);
            let _ = js_sys::Reflect::set(&opts, &JsValue::from_str("subtree"), &JsValue::TRUE);
            if let Some(of) = js_sys::Reflect::get(&obs, &JsValue::from_str("observe"))
                .ok()
                .and_then(|v| v.dyn_into::<js_sys::Function>().ok())
            {
                let _ = of.call2(&obs, &f, &opts);
            }
            std::mem::forget(obs);
        }
        cb.forget();
    }
}

// helper: insert_before / last_child wrappers (not in dom.rs).
fn insert_before(parent: &El, child: &El, anchor: Option<&El>) {
    let p: &web_sys::Node = parent.unchecked_ref();
    let c: &web_sys::Node = child.unchecked_ref();
    let a = anchor.map(|x| x.unchecked_ref::<web_sys::Node>());
    let _ = p.insert_before(c, a.as_deref());
}
fn last_child(el: &El) -> Option<El> {
    el.last_element_child()
}
