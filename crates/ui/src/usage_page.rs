//! Port of legacy-js.txt lines 17984–18421: the usage dashboard.
//!
//! `renderUsagePage` / `loadUsage` / `paintUsage`, tool table (`ugTools`),
//! heatmap (`heat*`), trend line chart (`drawTrend`), model pie (`ugPie`),
//! token breakdown (`ugComposition`), active hours (`ugActivity`) and top
//! sessions (`ugTopSessions`).
//!
//! The trend chart is an inline `<svg>` (the legacy code never used a 2D canvas).

use crate::api;
use crate::dom::{self, El};
use crate::icons;
use crate::i18n;
use crate::state;
use crate::util::{esc, vbool, vnum, vstr, varr};
use serde_json::{json, Value};
use std::collections::HashMap;
use wasm_bindgen::JsCast;

// --------------------------------------------------------------------- state

const UCH: [&str; 6] = ["--uch1", "--uch2", "--uch3", "--uch4", "--uch5", "--uch6"];
const SP_PAD: &str = "padding:38px 44px 60px";

crate::gcell!(ug_range: String = "30d".to_string());
crate::gcell!(ug_hm_mode: String = "daily".to_string());
crate::gcell!(ug_snap: Option<Value> = None);
crate::gcell!(ug_loading: bool = false);
crate::gcell!(ug_req: i32 = 0);
crate::gcell!(ug_last_refresh: Option<f64> = None);
crate::gcell!(ug_model_names: HashMap<String, String> = HashMap::new());

// ------------------------------------------------------- shared small helpers

/// `fmtBig(n)` — 大数字格式化（中文 万/亿，英文 K/M/B）。
fn fmt_big(n: f64) -> String {
    let n = if n.is_nan() { 0.0 } else { n };
    let z = crate::settings::s().lang == "zh";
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

/// `Number(v)` 直接取值（v 本身可能是数字 / 字符串 / Null）。
fn as_num(v: &Value) -> f64 {
    match v {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::String(s) => s.parse().unwrap_or(0.0),
        Value::Bool(b) => b.then_some(1.0).unwrap_or(0.0),
        _ => 0.0,
    }
}

/// `fmtUsd(v)` — `$0.0123`；0 / 缺价格表时显示 —。
fn fmt_usd(v: &Value) -> String {
    let n = as_num(v);
    if n == 0.0 || !(n > 0.0) {
        return "—".to_string();
    }
    format!("${:.4}", n)
}

/// `fmtLongMs(ms)` — 时长格式化。
fn fmt_long_ms(ms: f64) -> String {
    let z = crate::settings::s().lang == "zh";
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
fn fmt_day(iso: &str) -> String {
    if iso.is_empty() {
        return String::new();
    }
    let p: Vec<&str> = iso.split('-').collect();
    if p.len() < 3 {
        return iso.to_string();
    }
    let lang = crate::settings::s().lang;
    if lang == "zh" {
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
fn ug_model_name(id: &str) -> String {
    if id == "__legacy__" {
        return i18n::t("ug_legacy");
    }
    if let Some(n) = ug_model_names().get(id) {
        return n.clone();
    }
    // 供应商目录由 models_page 维护；集成阶段接上其 providers() 读取。
    id.to_string()
}

// ----------------------------------------------------------------- entry page

/// `renderUsagePage(host)`.
pub fn render_usage_page(host: &El) {
    let html = format!(
        r#"<div class="ug" style="{pad}"><div class="hd"><div><h2>{title}</h2><p>{desc}</p></div><div class="ug-ha"><span class="lr" id="uglr"></span><button class="btn" data-ugref="1">{ic}<span>{refresh}</span></button></div></div><div id="ugbody"><div class="ld"><b>{loading}</b>{loading_h}</div></div></div>"#,
        pad = SP_PAD,
        title = esc(&i18n::t("ug_title")),
        desc = esc(&i18n::t("ug_desc")),
        ic = icons::ic("refresh"),
        refresh = esc(&i18n::t("ug_refresh")),
        loading = esc(&i18n::t("ug_loading")),
        loading_h = esc(&i18n::t("ug_loading_h")),
    );
    dom::html(host, &html);
    load_usage();
}

/// `loadUsage()` — 递增令牌，只认最后一次发出的请求。
pub async fn load_usage() {
    let Some(body) = dom::by_id("ugbody") else { return };
    let my = with_ug_req(|r| {
        *r += 1;
        *r
    });
    set_ug_loading(true);
    let range = ug_range();
    let res = api::get(&format!("/usage?range={}", range)).await;
    match res {
        Ok(s) => {
            if my != ug_req() || !body.is_connected() {
                return;
            }
            set_ug_snap(Some(s.clone()));
            set_ug_last_refresh(Some(dom::now_ms()));
            paint_usage(&body, &s);
        }
        Err(e) => {
            if my != ug_req() || !body.is_connected() {
                return;
            }
            let msg = esc(&e);
            dom::html(
                &body,
                &format!(
                    r#"<div class="ld"><b>{} ✗</b>{}</div>"#,
                    esc(&i18n::t("ug_refresh")),
                    msg
                ),
            );
        }
    }
    if my == ug_req() {
        set_ug_loading(false);
    }
}

// -------------------------------------------------------------- main render

/// `paintUsage(body, s)`.
fn paint_usage(body: &El, s: &Value) {
    let sum = s.get("summary").cloned().unwrap_or(json!({}));
    let daily = varr(s, "daily");
    let models = varr(s, "models");

    // 最近刷新时间
    if let Some(lr) = dom::by_id("uglr") {
        if let Some(ts) = ug_last_refresh() {
            let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(ts));
            let when = format!(
                "{:02}:{:02}:{:02}",
                d.get_hours(),
                d.get_minutes(),
                d.get_seconds()
            );
            dom::text(&lr, &i18n::tf("ug_updated", &[("t", &when)]));
        }
    }

    // 顶部概览（5 项 + 估算成本）
    let cost_usd = match sum.get("estimatedCostUsd") {
        Some(v) if !v.is_null() => v.clone(),
        _ => match s.get("cost").and_then(|c| c.get("total_usd")) {
            Some(v) if !v.is_null() => v.clone(),
            _ => Value::Null,
        },
    };
    let lang_zh = crate::settings::s().lang == "zh";
    let strip_items: [(&str, String); 6] = [
        (&i18n::t("ug_total"), fmt_big(vnum(&sum, "totalTokens", 0.0))),
        (&i18n::t("ug_peak"), fmt_big(vnum(&sum, "peakDayTokens", 0.0))),
        (&i18n::t("ug_longest"), fmt_long_ms(vnum(&sum, "longestSessionMs", 0.0))),
        (
            &i18n::t("ug_streak_now"),
            format!(
                "{}{}",
                vnum(&sum, "currentStreakDays", 0.0) as i64,
                if lang_zh { " 天" } else { "d" }
            ),
        ),
        (
            &i18n::t("ug_streak_max"),
            format!(
                "{}{}",
                vnum(&sum, "longestStreakDays", 0.0) as i64,
                if lang_zh { " 天" } else { "d" }
            ),
        ),
        (&i18n::t("ug_cost_est"), fmt_usd(&cost_usd)),
    ];
    let strip = format!(
        r#"<div class="ug-sum">{}</div>"#,
        strip_items
            .iter()
            .map(|(label, val)| {
                format!("<div><b>{}</b><span>{}</span></div>", esc(val), esc(label))
            })
            .collect::<String>()
    );

    // 热力图卡
    let hm_modes = [("daily", "ug_daily"), ("weekly", "ug_weekly"), ("cumulative", "ug_cumulative")];
    let hm_btns = hm_modes
        .iter()
        .map(|(mode, key)| {
            let on = if ug_hm_mode() == *mode { "on" } else { "" };
            format!(
                r#"<button data-ughm="{mode}" class="{on}">{}</button>"#,
                esc(&i18n::t(key))
            )
        })
        .collect::<String>();
    let heat = format!(
        r#"<div class="card" id="hc"><div class="ch"><h3>{}</h3><div class="seg" id="hs">{}</div></div>{}{}</div>"#,
        esc(&i18n::t("ug_activity")),
        hm_btns,
        heat_html(),
        heat_legend()
    );

    // 时间范围 + 趋势图
    let ranges = [("7d", "ug_7d"), ("30d", "ug_30d"), ("all", "ug_all")];
    let range_btns = ranges
        .iter()
        .map(|(r, key)| {
            let on = if ug_range() == *r { "on" } else { "" };
            format!(
                r#"<button data-ugrange="{r}" class="{on}">{}</button>"#,
                esc(&i18n::t(key))
            )
        })
        .collect::<String>();
    let mut perf: Vec<String> = Vec::new();
    if sum.get("avgTimeToFirstTokenMs").map(|v| !v.is_null()).unwrap_or(false) {
        let ms = vnum(&sum, "avgTimeToFirstTokenMs", 0.0);
        perf.push(i18n::tf("ug_ttft", &[("t", &format!("{ms} ms"))]));
    }
    if sum.get("avgTurnDurationMs").map(|v| !v.is_null()).unwrap_or(false) {
        perf.push(i18n::tf(
            "ug_turndur",
            &[("t", &fmt_long_ms(vnum(&sum, "avgTurnDurationMs", 0.0)))],
        ));
    }
    let perf_txt = if perf.is_empty() {
        String::new()
    } else {
        format!(" · {}", perf.join(" · "))
    };
    let trend_card = format!(
        r#"<div class="card"><div class="ch"><h3>{}</h3><em>{}{}</em></div><div class="rowh"><b>{}</b><div class="seg" id="rg">{}</div></div><div class="tw" id="ugtw" style="margin-top:12px"></div></div>"#,
        esc(&i18n::t("ug_trend")),
        esc(&i18n::tf("ug_days_n", &[("n", &daily.len().to_string())])),
        esc(&perf_txt),
        esc(&i18n::t("ug_range")),
        range_btns,
    );

    // 其余四张卡
    let tools_card = ug_tools(&varr(s, "tools"), &sum);
    let pie_card = ug_pie(&models);
    let comp_card = ug_composition(&sum);
    let act = s.get("activity").cloned().unwrap_or(json!({}));
    let hours_card = ug_activity(&act);
    let top_card = ug_top_sessions(&varr(s, "topSessions"));

    dom::html(
        body,
        &format!(
            r#"<div class="ug">{}{}{}{}{}{}{}{}</div>"#,
            strip, heat, trend_card, tools_card, pie_card, comp_card, hours_card, top_card
        ),
    );
    draw_trend(&daily);
}

// ------------------------------------------------------------- 工具调用表

/// `ugTools(tools, sum)`.
fn ug_tools(tools: &[Value], sum: &Value) -> String {
    let mut list: Vec<Value> = tools.to_vec();
    list.sort_by(|a, b| vnum(b, "calls", 0.0).partial_cmp(&vnum(a, "calls", 0.0)).unwrap_or(std::cmp::Ordering::Equal));
    if list.is_empty() {
        return format!(
            r#"<div class="card"><div class="ch"><h3>{}</h3></div><div class="ug-empty">{}</div></div>"#,
            esc(&i18n::t("ug_tools")),
            esc(&i18n::t("ug_tools_none"))
        );
    }
    let mx = list
        .iter()
        .map(|x| vnum(x, "calls", 0.0))
        .fold(1.0, f64::max);
    let err_rate = (vnum(sum, "toolErrorRate", 0.0) * 1000.0).round() / 10.0;
    let rows = list
        .iter()
        .map(|x| {
            let calls = vnum(x, "calls", 0.0);
            let errs = vnum(x, "errors", 0.0);
            let rate = if calls > 0.0 { (errs / calls * 1000.0).round() / 10.0 } else { 0.0 };
            let avg = match x.get("avgMs") {
                Some(v) if !v.is_null() && vnum(x, "avgMs", 0.0) > 0.0 => {
                    let ms = vnum(x, "avgMs", 0.0);
                    if ms >= 1000.0 {
                        format!("{:.1} s", ms / 1000.0)
                    } else {
                        format!("{ms} ms")
                    }
                }
                _ => "—".to_string(),
            };
            let errs_html = if errs > 0.0 {
                format!(r#"<span class="ue bad">{errs:.0} ✗ · {rate}%</span>"#)
            } else {
                r#"<span class="ue">—</span>"#.to_string()
            };
            format!(
                r#"<div class="utr"><span class="un">{}</span><span class="ubar"><i style="width:{}%"></i></span><b>{}</b>{}<span class="ua">{}</span></div>"#,
                esc(&vstr(x, "name")),
                (calls / mx * 100.0).max(2.0),
                fmt_big(calls),
                errs_html,
                esc(&avg)
            )
        })
        .collect::<String>();
    format!(
        r#"<div class="card"><div class="ch"><h3>{}</h3><em>{} · {}</em></div><div class="ugtw">{}</div></div>"#,
        esc(&i18n::t("ug_tools")),
        esc(&i18n::tf("ug_tools_n", &[("n", &fmt_big(vnum(sum, "toolCalls", 0.0)))])),
        esc(&i18n::tf("ug_tools_err", &[("r", &format!("{err_rate}%"))])),
        rows
    )
}

// ------------------------------------------------------------------ 热力图

fn heat_level_cell(level: i64, total: f64, tip: &str) -> String {
    let u = if total > 0.0 { " u" } else { "" };
    let title = if tip.is_empty() {
        String::new()
    } else {
        format!(r#" title="{}""#, esc(tip))
    };
    format!(r#"<i class="l{level}{u}"{title}></i>"#)
}

/// `heatHtml()`.
fn heat_html() -> String {
    let hm = ug_snap().and_then(|s| s.get("heatmap").cloned()).unwrap_or(json!({}));
    let weeks = varr(&hm, "weeks");
    if weeks.is_empty() {
        return format!(r#"<div class="ug-empty">{}</div>"#, esc(&i18n::t("ug_empty")));
    }

    // daily：直接按后端算好的分位等级上色
    if ug_hm_mode() == "daily" {
        let cols = weeks
            .iter()
            .map(|w| {
                let days = varr(w, "days");
                let cells = days
                    .iter()
                    .map(|d| {
                        if d.is_null() {
                            return r#"<i class="n"></i>"#.to_string();
                        }
                        let tip = format!(
                            "{}\n{} {} · {} · {}",
                            fmt_day(&vstr(d, "date")),
                            fmt_big(vnum(d, "totalTokens", 0.0)),
                            i18n::t("ug_tokens"),
                            i18n::tf("ug_turns_n", &[("n", &vnum(d, "turnCount", 0.0).to_string())]),
                            i18n::tf("ug_calls_n", &[("n", &vnum(d, "toolCalls", 0.0).to_string())])
                        );
                        heat_level_cell(
                            vnum(d, "level", 0.0) as i64,
                            vnum(d, "totalTokens", 0.0),
                            &tip,
                        )
                    })
                    .collect::<String>();
                format!(r#"<div class="hmc">{cells}</div>"#)
            })
            .collect::<String>();
        return format!(r#"<div class="hmg">{cols}</div>{}"#, heat_months(&weeks));
    }

    // weekly / cumulative：把每天聚合成列值，再按列重新定级
    let totals: Vec<f64> = weeks
        .iter()
        .map(|w| varr(w, "days").iter().map(|d| vnum(d, "totalTokens", 0.0)).sum())
        .collect();
    let turns: Vec<f64> = weeks
        .iter()
        .map(|w| varr(w, "days").iter().map(|d| vnum(d, "turnCount", 0.0)).sum())
        .collect();
    let cum = |arr: &[f64]| -> Vec<f64> {
        let mut out: Vec<f64> = Vec::new();
        let mut acc = 0.0;
        for v in arr {
            acc += v;
            out.push(acc);
        }
        out
    };
    let series = if ug_hm_mode() == "weekly" { totals.clone() } else { cum(&totals) };
    let tseries = if ug_hm_mode() == "weekly" { turns.clone() } else { cum(&turns) };
    let mx = series.iter().copied().fold(1.0, f64::max);
    let lv_of = |v: f64| -> i64 {
        if v <= 0.0 {
            0
        } else {
            ((v / mx * 4.0).ceil() as i64).clamp(1, 4)
        }
    };

    let cols = weeks
        .iter()
        .enumerate()
        .map(|(i, w)| {
            let days = varr(w, "days");
            let last = days.iter().filter(|d| !d.is_null()).last().cloned();
            let last_date = last.as_ref().map(|d| vstr(d, "date")).unwrap_or_default();
            let filled = if ug_hm_mode() == "weekly" {
                7.0
            } else {
                ((series[i] / mx * 7.0).round()).max(1.0)
            };
            let lv = lv_of(series[i]);
            let tip = if ug_hm_mode() == "weekly" {
                fmt_day(&last_date)
            } else {
                i18n::tf("ug_hm_total", &[("d", &fmt_day(&last_date))])
            };
            let tip = format!(
                "{tip}\n{} {} · {}",
                fmt_big(series[i]),
                i18n::t("ug_tokens"),
                i18n::tf("ug_turns_n", &[("n", &tseries[i].to_string())])
            );
            let cells = days
                .iter()
                .enumerate()
                .map(|(j, _d)| {
                    let on = j >= 7 - filled as usize && series[i] > 0.0;
                    heat_level_cell(if on { lv } else { 0 }, if on { 1.0 } else { 0.0 }, "")
                })
                .collect::<String>();
            format!(r#"<div class="hmc col" title="{}">{cells}</div>"#, esc(&tip))
        })
        .collect::<String>();
    format!(r#"<div class="hmg">{cols}</div>{}"#, heat_months(&weeks))
}

/// `heatMonths(weeks)` — 月份标签：同月合并，只保留最近 12 个。
fn heat_months(weeks: &[Value]) -> String {
    struct M {
        k: String,
        s: i64,
        t: String,
    }
    let mut ms: Vec<M> = Vec::new();
    let lang_zh = crate::settings::s().lang == "zh";
    for w in weeks {
        let days = varr(w, "days");
        let Some(first) = days.iter().find(|d| !d.is_null()).cloned() else { continue };
        let date = vstr(&first, "date");
        let k: String = date.chars().take(7).collect();
        let last_same = ms.last().map(|l| l.k == k).unwrap_or(false);
        if !last_same {
            let t = if lang_zh {
                let mo: i64 = k.chars().skip(5).collect::<String>().parse().unwrap_or(0);
                format!("{mo}月")
            } else {
                fmt_day(&date).split_whitespace().next().unwrap_or_default().to_string()
            };
            ms.push(M { k, s: 1, t });
        } else if let Some(last) = ms.last_mut() {
            last.s += 1;
        }
    }
    let total = ms.len();
    for (i, m) in ms.iter_mut().enumerate() {
        if i < total - 12 {
            m.t.clear();
        }
    }
    if ms.is_empty() {
        return String::new();
    }
    let inner = ms
        .iter()
        .map(|m| {
            format!(r#"<span style="grid-column:span {}">{}</span>"#, m.s, esc(&m.t))
        })
        .collect::<String>();
    format!(r#"<div class="hmg hml">{inner}</div>"#)
}

/// `heatLegend()`.
fn heat_legend() -> String {
    format!(
        r#"<div class="hlg"><span>{less}</span><i></i><i class="l1"></i><i class="l2"></i><i class="l3"></i><i class="l4"></i><span>{more}</span></div>"#,
        less = esc(&i18n::t("ug_less")),
        more = esc(&i18n::t("ug_more"))
    )
}

// -------------------------------------------------------------- 趋势折线图

/// `drawTrend(daily)`.
fn draw_trend(daily: &[Value]) {
    let Some(tw) = dom::by_id("ugtw") else { return };
    let n = match ug_range().as_str() {
        "7d" => 7,
        "30d" => 30,
        _ => daily.len(),
    };
    let rd: Vec<Value> = if ug_range() == "all" {
        daily.to_vec()
    } else {
        let start = daily.len().saturating_sub(n);
        daily[start..].to_vec()
    };
    if rd.is_empty() {
        dom::html(&tw, &format!(r#"<div class="ug-empty">{}</div>"#, esc(&i18n::t("ug_empty"))));
        return;
    }

    // 区间内 token 最多的前 5 个模型各画一条线
    let mut acc: HashMap<String, f64> = HashMap::new();
    for d in &rd {
        for m in varr(d, "models") {
            let mid = vstr(&m, "modelId");
            *acc.entry(mid).or_insert(0.0) += vnum(&m, "totalTokens", 0.0);
        }
    }
    let mut top: Vec<String> = acc.keys().cloned().collect();
    top.sort_by(|a, b| acc[b].partial_cmp(&acc[a]).unwrap_or(std::cmp::Ordering::Equal));
    top.truncate(5);

    let w = 800.0;
    let h = 240.0;
    let pl = 40.0;
    let pr = 24.0;
    let pt = 12.0;
    let pb = 28.0;
    let cnt = rd.len();
    let mx = rd
        .iter()
        .map(|d| vnum(d, "totalTokens", 0.0))
        .fold(1.0, f64::max);
    let x = |i: usize| -> f64 {
        pl + if cnt == 1 {
            (w - pl - pr) / 2.0
        } else {
            i as f64 * (w - pl - pr) / (cnt - 1) as f64
        }
    };
    let y = |v: f64| -> f64 { pt + (1.0 - v / mx) * (h - pt - pb) };

    // 网格 + 纵轴标签
    let mut grid = String::new();
    for k in 0..=4 {
        let gy = pt + k as f64 * (h - pt - pb) / 4.0;
        grid.push_str(&format!(
            r#"<line x1="{pl}" x2="{}" y1="{gy}" y2="{gy}" stroke="var(--line)" stroke-dasharray="3 3"/>"#,
            w - pr
        ));
        grid.push_str(&format!(
            r#"<text x="{}" y="{}" text-anchor="end" font-size="10" fill="var(--fg2)">{}</text>"#,
            pl - 8.0,
            gy + 4.0,
            esc(&fmt_big(mx * (1.0 - k as f64 / 4.0)))
        ));
    }
    // 横轴日期标签
    let step = if cnt <= 7 { 1 } else { (cnt as f64 / 6.0).ceil() as usize };
    let mut xl = String::new();
    for (i, d) in rd.iter().enumerate() {
        if i % step == 0 || i == cnt - 1 {
            xl.push_str(&format!(
                r#"<text x="{}" y="{}" text-anchor="middle" font-size="10" fill="var(--fg2)">{}</text>"#,
                format!("{:.1}", x(i)),
                h - 8.0,
                esc(&fmt_day(&vstr(d, "date")))
            ));
        }
    }

    // 折线
    let lines = top
        .iter()
        .enumerate()
        .map(|(k, mid)| {
            let d = rd
                .iter()
                .enumerate()
                .map(|(i, d)| {
                    let hit = varr(d, "models")
                        .iter()
                        .find(|m| vstr(m, "modelId") == *mid)
                        .cloned();
                    let v = hit.map(|m| vnum(&m, "totalTokens", 0.0)).unwrap_or(0.0);
                    let cmd = if i == 0 { "M" } else { "L" };
                    format!("{}{:.1},{:.1}", cmd, x(i), y(v))
                })
                .collect::<String>();
            format!(
                r#"<path d="{d}" fill="none" stroke="var({})" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
                UCH[k % UCH.len()]
            )
        })
        .collect::<String>();

    let legend = format!(
        r#"<div class="lg">{}</div>"#,
        top.iter()
            .enumerate()
            .map(|(k, mid)| {
                format!(
                    r#"<span><i style="background:var({})"></i>{}</span>"#,
                    UCH[k % UCH.len()],
                    esc(&ug_model_name(mid))
                )
            })
            .collect::<String>()
    );

    dom::html(
        &tw,
        &format!(
            r#"{legend}<svg viewBox="0 0 {w} {h}">{grid}{xl}{lines}<line id="ugvl" y1="{pt}" y2="{}" stroke="var(--fg2)" stroke-opacity=".5" visibility="hidden"/></svg><div class="tip" id="ugtp"></div>"#,
            h - pb
        ),
    );

    let Some(svg) = dom::qs_in(&tw, "svg") else { return };
    let Some(tp) = dom::by_id("ugtp") else { return };
    let Some(vl) = dom::by_id("ugvl") else { return };

    let svg_c = svg.clone();
    let tp_c = tp.clone();
    let vl_c = vl.clone();
    let rd_c = rd.clone();
    let top_c = top.clone();
    let cnt_c = cnt;
    let x0 = pl;
    let w_c = w;
    let pl_c = pl;
    let pr_c = pr;

    dom::on_event(&tw, "mousemove", move |ev: web_sys::Event| {
        let Some(me) = ev.dyn_ref::<web_sys::MouseEvent>() else { return };
        let b = svg_c.get_bounding_client_rect();
        let x = (me.client_x() as f64 - b.left()) / b.width() * w_c;
        let denom = (w_c - pl_c - pr_c) / cnt_c.max(1) as f64;
        let mut i = ((x - x0) / denom).round() as i64;
        i = i.clamp(0, cnt_c as i64 - 1);
        let d = &rd_c[i as usize];
        let mut rows = varr(d, "models");
        rows.sort_by(|a, b| vnum(b, "totalTokens", 0.0).partial_cmp(&vnum(a, "totalTokens", 0.0)).unwrap_or(std::cmp::Ordering::Equal));
        rows.truncate(6);
        let rows_html = if rows.is_empty() {
            format!(r#"<div style="color:var(--fg2)">{}</div>"#, esc(&i18n::t("ug_empty")))
        } else {
            rows.iter()
                .map(|r| {
                    let mid = vstr(r, "modelId");
                    let idx = top_c
                        .iter()
                        .position(|t| t == &mid)
                        .map(|p| p as i32)
                        .unwrap_or(-1);
                    let color = UCH[((idx + 6).rem_euclid(6)) as usize];
                    format!(
                        r#"<div class="r"><span><i style="background:var({color})"></i>{}</span><code>{}</code></div>"#,
                        esc(&ug_model_name(&mid)),
                        esc(&fmt_big(vnum(r, "totalTokens", 0.0)))
                    )
                })
                .collect::<String>()
        };
        dom::html(
            &tp_c,
            &format!(
                r#"<div class="t">{} · {} {}</div>{}"#,
                esc(&fmt_day(&vstr(d, "date"))),
                esc(&fmt_big(vnum(d, "totalTokens", 0.0))),
                esc(&i18n::t("ug_tokens")),
                rows_html
            ),
        );
        let vx = x0 + i as f64 * denom;
        let left = (vx / w_c * 100.0).clamp(14.0, 86.0);
        dom::style(&tp_c, "left", &format!("{left}%"));
        dom::style(&tp_c, "opacity", "1");
        let vxs = format!("{:.1}", vx);
        let _ = vl_c.set_attribute("x1", &vxs);
        let _ = vl_c.set_attribute("x2", &vxs);
        let _ = vl_c.set_attribute("visibility", "visible");
    });

    let tp_leave = tp.clone();
    let vl_leave = vl.clone();
    dom::on_event(&tw, "mouseleave", move |_ev: web_sys::Event| {
        dom::style(&tp_leave, "opacity", "0");
        let _ = vl_leave.set_attribute("visibility", "hidden");
    });
}

// --------------------------------------------------------------- 模型环图

/// `ugPie(models)`.
fn ug_pie(models: &[Value]) -> String {
    if models.is_empty() {
        return format!(
            r#"<div class="card"><div class="ch"><h3>{}</h3></div><div class="ug-empty">{}</div></div>"#,
            esc(&i18n::t("ug_model_usage")),
            esc(&i18n::t("ug_empty"))
        );
    }
    let total: f64 = models.iter().map(|m| vnum(m, "totalTokens", 0.0)).sum();
    let total = if total == 0.0 { 1.0 } else { total };

    struct Slice {
        n: String,
        v: f64,
        c: String,
        usd: Value,
    }
    let mut top: Vec<Slice> = models
        .iter()
        .take(6)
        .enumerate()
        .map(|(i, m)| Slice {
            n: ug_model_name(&vstr(m, "modelId")),
            v: vnum(m, "totalTokens", 0.0),
            c: format!("var({})", UCH[i % UCH.len()]),
            usd: m.get("estimatedCostUsd").cloned().unwrap_or(Value::Null),
        })
        .collect();
    let rest: f64 = models.iter().skip(6).map(|m| vnum(m, "totalTokens", 0.0)).sum();
    let rest_usd: f64 = models
        .iter()
        .skip(6)
        .map(|m| vnum(m, "estimatedCostUsd", 0.0))
        .sum();
    if rest > 0.0 {
        top.push(Slice {
            n: i18n::t("ug_other"),
            v: rest,
            c: "var(--fg2)".to_string(),
            usd: json!(rest_usd),
        });
    }

    let r = 70.0;
    let circ = 2.0 * std::f64::consts::PI * r;
    let mut off = 0.0;
    let arcs = top
        .iter()
        .map(|m| {
            let len = m.v / total * circ;
            let dash = (len - 2.0).max(0.0);
            let s = format!(
                r#"<circle cx="100" cy="100" r="{r}" fill="none" stroke="{}" stroke-width="24" stroke-dasharray="{} {}" stroke-dashoffset="{}" transform="rotate(-90 100 100)"><title>{} {:.1}%</title></circle>"#,
                m.c,
                dash,
                circ - dash,
                -off,
                esc(&m.n),
                m.v / total * 100.0
            );
            off += len;
            s
        })
        .collect::<String>();

    let head = format!(
        r#"{} · {:.0}%"#,
        esc(&top[0].n),
        top[0].v / total * 100.0
    );
    let legend = top
        .iter()
        .map(|m| {
            let pct = m.v / total * 100.0;
            let pct_txt = if pct >= 10.0 {
                format!("{:.0}", pct)
            } else {
                format!("{:.1}", pct).trim_end_matches('0').trim_end_matches('.').to_string()
            };
            format!(
                r#"<div><i style="background:{}"></i><b>{}</b><em>{} {}</em><em title="{}">{}</em><span>{}%</span></div>"#,
                m.c,
                esc(&m.n),
                fmt_big(m.v),
                esc(&i18n::t("ug_tokens")),
                esc(&i18n::t("ug_cost_est")),
                esc(&fmt_usd(&m.usd)),
                pct_txt
            )
        })
        .collect::<String>();

    format!(
        r#"<div class="card"><div class="ch"><h3>{}</h3><em>{}</em></div><div class="pie"><svg viewBox="0 0 200 200">{}<text x="100" y="98" text-anchor="middle" font-size="22" font-weight="600" fill="var(--fg)">{}</text><text x="100" y="118" text-anchor="middle" font-size="11" fill="var(--fg2)">{}</text></svg><div class="pl">{}</div></div></div>"#,
        esc(&i18n::t("ug_model_usage")),
        head,
        arcs,
        esc(&fmt_big(total)),
        esc(&i18n::t("ug_tokens")),
        legend
    )
}

// ------------------------------------------------------------- Token 构成

/// `ugComposition(sum)`.
fn ug_composition(sum: &Value) -> String {
    let parts: [(&str, f64, &str); 4] = [
        ("ug_comp_in", vnum(sum, "inputTokens", 0.0), "var(--uch1)"),
        ("ug_comp_out", vnum(sum, "outputTokens", 0.0), "var(--uch5)"),
        ("ug_comp_cr", vnum(sum, "cacheReadTokens", 0.0), "var(--uch2)"),
        ("ug_comp_cw", vnum(sum, "cacheCreationTokens", 0.0), "var(--uch3)"),
    ];
    let parts: Vec<(&str, f64, &str)> = parts.iter().copied().filter(|p| p.1 > 0.0).collect();
    if parts.is_empty() {
        return format!(
            r#"<div class="card"><div class="ch"><h3>{}</h3></div><div class="ug-empty">{}</div></div>"#,
            esc(&i18n::t("ug_comp")),
            esc(&i18n::t("ug_comp_none"))
        );
    }
    let total: f64 = parts.iter().map(|p| p.1).sum();
    let total = if total == 0.0 { 1.0 } else { total };
    let c_read = vnum(sum, "cacheReadTokens", 0.0);
    let c_in = vnum(sum, "inputTokens", 0.0);
    let c_write = vnum(sum, "cacheCreationTokens", 0.0);
    let denom = c_in + c_read + c_write;
    let hit = if denom > 0.0 {
        format!("{:.2}%", (c_read / denom).min(1.0) * 100.0)
    } else {
        "—".to_string()
    };
    let bar = parts
        .iter()
        .map(|p| {
            format!(
                r#"<i style="width:{}%;background:{}"></i>"#,
                (p.1 / total * 100.0).max(1.0),
                p.2
            )
        })
        .collect::<String>();
    let leg = parts
        .iter()
        .map(|p| {
            format!(
                r#"<div><i style="background:{}"></i>{}<b>{}</b></div>"#,
                p.2,
                esc(&i18n::t(p.0)),
                esc(&fmt_big(p.1))
            )
        })
        .collect::<String>();
    format!(
        r#"<div class="card"><div class="ch"><h3>{}</h3><em>{} {}</em></div><div class="cbar">{}</div><div class="cleg">{}</div></div>"#,
        esc(&i18n::t("ug_comp")),
        esc(&i18n::t("ug_cache_hit")),
        esc(&hit),
        bar,
        leg
    )
}

// -------------------------------------------------------------- 活跃时段

/// `ugActivity(act)`.
fn ug_activity(act: &Value) -> String {
    let hours = varr(act, "hours");
    let empty = format!(
        r#"<div class="card"><div class="ch"><h3>{}</h3></div><div class="ug-empty">{}</div></div>"#,
        esc(&i18n::t("ug_act")),
        esc(&i18n::t("ug_empty"))
    );
    if hours.is_empty() {
        return empty;
    }
    let vals: Vec<f64> = hours.iter().map(|h| vnum(h, "tokens", 0.0)).collect();
    if !vals.iter().any(|v| *v > 0.0) {
        return empty;
    }
    let mx = vals.iter().copied().fold(1.0, f64::max);
    let pk = vals.iter().copied().position(|v| v == mx).unwrap_or(0);
    let has_peak = act
        .get("peakHour")
        .map(|v| !v.is_null())
        .unwrap_or(false)
        && mx > 0.0;
    let peak_hour = vnum(act, "peakHour", 0.0) as i64;
    let head_em = if has_peak {
        format!(
            r#"<em>{} {:02}:00 · {} {}</em>"#,
            esc(&i18n::t("ug_peak_hour")),
            peak_hour,
            esc(&fmt_big(vals.get(peak_hour as usize).copied().unwrap_or(0.0))),
            esc(&i18n::t("ug_tokens"))
        )
    } else {
        String::new()
    };
    let bars = vals
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let cls = if i == pk && *v > 0.0 { "pk" } else { "" };
            format!(
                r#"<i class="{cls}" style="height:{}%" title="{:02}:00 · {} {}"></i>"#,
                (v / mx * 100.0).max(3.0),
                i,
                esc(&fmt_big(*v)),
                esc(&i18n::t("ug_tokens"))
            )
        })
        .collect::<String>();
    format!(
        r#"<div class="card"><div class="ch"><h3>{}</h3>{}</div><div class="hrs">{}</div><div class="hax"><span>00</span><span>06</span><span>12</span><span>18</span><span>23</span></div></div>"#,
        esc(&i18n::t("ug_act")),
        head_em,
        bars
    )
}

// ------------------------------------------------------------- 用量最高会话

/// `ugTopSessions(list)`.
fn ug_top_sessions(list: &[Value]) -> String {
    if list.is_empty() {
        return format!(
            r#"<div class="card"><div class="ch"><h3>{}</h3></div><div class="ug-empty">{}</div></div>"#,
            esc(&i18n::t("ug_tops")),
            esc(&i18n::t("ug_tops_empty"))
        );
    }
    let first = vnum(&list[0], "totalTokens", 1.0).max(1.0);
    let rows = list
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let tid = vstr(s, "sessionId");
            let title = vstr(s, "title");
            let title = if title.is_empty() { tid.clone() } else { title };
            let pct = (vnum(s, "totalTokens", 0.0) / first * 100.0).max(2.0);
            format!(
                r#"<div class="ug-ts-r" data-ugsess="{}"><span class="rank">{}</span><div class="nm"><b>{}</b><small>{} · {}</small></div><div class="bar"><i style="width:{}%"></i></div><span class="val">{}</span></div>"#,
                esc(&tid),
                i + 1,
                esc(&title),
                esc(&ug_model_name(&vstr(s, "model"))),
                esc(&i18n::tf("ug_turns_n", &[("n", &vnum(s, "turns", 0.0).to_string())])),
                pct,
                esc(&fmt_big(vnum(s, "totalTokens", 0.0)))
            )
        })
        .collect::<String>();
    format!(
        r#"<div class="card"><div class="ch"><h3>{}</h3></div><div class="ug-ts">{}</div></div>"#,
        esc(&i18n::t("ug_tops")),
        rows
    )
}

// ------------------------------------------------------------------- wiring

/// `init()` — 绑定设置面板 `#sp` 的点击委托（用量页相关分支）。
pub fn init() {
    let Some(sp) = dom::by_id("sp") else { return };
    dom::on_event(&sp, "click", move |ev: web_sys::Event| {
        let Some(t) = dom::target_el(&ev) else { return };

        // 时间范围
        if let Some(r) = dom::closest(&t, "[data-ugrange]") {
            set_ug_range(dom::data(&r, "ugrange"));
            api::spawn(async move { load_usage().await });
            return;
        }
        // 热力图模式
        if let Some(hm) = dom::closest(&t, "[data-ughm]") {
            set_ug_hm_mode(dom::data(&hm, "ughm"));
            if let Some(body) = dom::by_id("ugbody") {
                if let Some(s) = ug_snap() {
                    paint_usage(&body, &s);
                }
            }
            return;
        }
        // 趋势图形态按钮位（已固定为折线，由时间范围接管）
        if dom::closest(&t, "[data-ugtrend]").is_some() {
            return;
        }
        // 用量最高的会话一行 → 关掉设置、打开那个会话
        if let Some(ts) = dom::closest(&t, "[data-ugsess]") {
            let id = dom::data(&ts, "ugsess");
            if id.is_empty() {
                return;
            }
            close_set();
            api::spawn(async move {
                let known = state::convs().into_iter().any(|c| vstr(&c, "id") == id);
                if !known {
                    if let Ok(res) = api::get("/sessions").await {
                        let arr: Vec<Value> = match res.get("sessions") {
                            Some(a) => a.as_array().cloned().unwrap_or_default(),
                            None if res.is_array() => res.as_array().cloned().unwrap_or_default(),
                            _ => Vec::new(),
                        };
                        let mapped: Vec<Value> = arr
                            .iter()
                            .map(|s| {
                                json!({
                                    "id": vstr(s, "id"),
                                    "t": vstr(s, "title"),
                                    "u": vstr(s, "updated_at"),
                                    "pin": vbool(s, "pinned", false),
                                    "arch": vbool(s, "archived", false),
                                })
                            })
                            .collect();
                        state::set_convs(mapped);
                    }
                }
                let _ = crate::session::open_session(&id, None).await;
            });
            return;
        }
        // 刷新
        if dom::closest(&t, "[data-ugref]").is_some() {
            api::spawn(async move { load_usage().await });
        }
    });
}

/// 关闭设置弹窗（与 legacy `closeSet` 对齐；sp_core 的矩形恢复按原样容错跳过）。
fn close_set() {
    if let Some(m) = dom::by_id("modal") {
        dom::rm_cls(&m, "open");
    }
    dom::body_cls("setopen", false);
    if let Some(dock) = dom::by_id("dock") {
        dom::rm_cls(&dock, "set-hide");
    }
}
