//! Port of legacy-js.txt lines 1920–2700: 自动化（定时任务）页 + 任务弹窗 + 插件与技能页.
//!
//! 对应旧函数：durLabel / fmtDT / auWeekdayLabel / auWeekdaysLabel / taskTimingLabel /
//! auLocalToRFC3339 / auRFCToLocalInput / auZone / auFormFields / auWireForm / auHint /
//! renderAutoPage / auLoadRuns / auApplyFilter / bindAutoPage / auOpenTask /
//! renderPluginsPage / pluginsRowsHtml / bindPluginRows / plMountTab / bindPluginsPage.

use crate::api;
use crate::dom;
use crate::dom::El;
use crate::i18n;
use crate::icons;
use crate::settings;
use crate::state;
use crate::ui_kit;
use crate::util;
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::*;

// ------------------------------------------------------------------ 顶层状态

#[derive(Clone, Default)]
pub struct AuState {
    pub filter: String,
    pub q: String,
    pub edit_id: String,
}
#[derive(Clone, Default)]
pub struct PlState {
    pub tab: String,
}

crate::gcell!(au: AuState = AuState { filter: "all".into(), q: String::new(), edit_id: String::new() });
// 最近一次拉到的任务列表：编辑面板与运行历史都从这里取，避免二次请求。
crate::gcell!(au_tasks: Vec<Value> = Vec::new());
crate::gcell!(pl: PlState = PlState { tab: "plugins".into() });

/// `encodeURIComponent(s)` — js_sys 包装。
fn enc(s: &str) -> String {
    js_sys::encode_uri_component(s).as_string().unwrap_or_default()
}

// ------------------------------------------------------------------ 时间/标签小工具

/// `durLabel(s)` — 秒数 → 人性化时长。
pub fn dur_label(s: f64) -> String {
    let s = if s.is_nan() { 0.0 } else { s };
    let z = settings::s().lang == "zh";
    if s < 60.0 {
        format!("{}{}", s as i64, if z { " 秒" } else { "s" })
    } else if s < 3600.0 {
        format!("{}{}", (s / 60.0).round() as i64, if z { " 分" } else { "m" })
    } else {
        let mut h = format!("{:.1}", s / 3600.0);
        if h.ends_with(".0") {
            h.truncate(h.len() - 2);
        }
        format!("{h}{}", if z { " 小时" } else { "h" })
    }
}

/// `fmtDT(iso)` — ISO 串 → 本地可读时间。
pub fn fmt_dt(iso: &str) -> String {
    if iso.is_empty() {
        return "—".into();
    }
    let d = js_sys::Date::new(&JsValue::from_str(iso));
    if d.get_time().is_nan() {
        return iso.to_string();
    }
    let lang = if settings::s().lang == "zh" { "zh-CN" } else { "en" };
    let opts = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&opts, &JsValue::from_str("hour12"), &JsValue::FALSE);
    let opts_v = JsValue::from(opts);
    d.to_locale_string(lang, &opts_v).as_string().unwrap_or_else(|| iso.to_string())
}

const AU_WD_ZH: [&str; 7] = ["一", "二", "三", "四", "五", "六", "日"];
const AU_WD_EN: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

/// ISO 星期（1=周一 .. 7=周日）→ 短标签。
pub fn au_weekday_label(n: f64) -> String {
    let i = (n as i64) - 1;
    if i < 0 || i > 6 {
        return format!("{n}");
    }
    if settings::s().lang == "zh" {
        format!("周{}", AU_WD_ZH[i as usize])
    } else {
        AU_WD_EN[i as usize].to_string()
    }
}

pub fn au_weekdays_label(list: &Value) -> String {
    let arr: Vec<f64> = util::varr(list, "")
        .iter()
        .map(|x| x.as_f64().unwrap_or(0.0))
        .filter(|x| *x >= 1.0 && *x <= 7.0)
        .collect();
    if arr.is_empty() {
        return String::new();
    }
    arr.iter()
        .map(|x| au_weekday_label(*x))
        .collect::<Vec<_>>()
        .join(if settings::s().lang == "zh" { "、" } else { ", " })
}

fn tz_label(tm: &Value) -> String {
    let v = util::vstr(tm, "timeZone");
    if v.is_empty() { util::vstr(tm, "time_zone") } else { v }
}

pub fn task_timing_label(tm: &Value) -> String {
    let z = settings::s().lang == "zh";
    if tm.is_null() || tm.get("kind").is_none() {
        return "—".into();
    }
    let kind = util::vstr(tm, "kind");
    match kind.as_str() {
        "every" => format!(
            "{}{}",
            if z { "每 " } else { "every " },
            dur_label(util::vnum(tm, "every_seconds", 0.0))
        ),
        "after" => format!(
            "{}{}{}",
            if z { "" } else { "in " },
            dur_label(util::vnum(tm, "after_seconds", 0.0)),
            if z { "后" } else { "" }
        ),
        "at" => format!("{}{}", if z { "于 " } else { "at " }, fmt_dt(&util::vstr(tm, "at"))),
        "daily" => format!(
            "{} {} · {}",
            if z { "每天 " } else { "daily " },
            util::vstr(tm, "time"),
            tz_label(tm)
        ),
        "weekly" => {
            let wd = au_weekdays_label(&util::vget(tm, "weekdays"));
            format!(
                "{}{}{} · {}",
                if z { "每" } else { "weekly " },
                if wd.is_empty() { String::new() } else { format!("{wd} ") },
                util::vstr(tm, "time"),
                tz_label(tm)
            )
        }
        "cron" => format!("cron {}", util::vstr(tm, "expression")),
        _ => kind,
    }
}

/// `<input type="datetime-local">` 的本地值 → RFC 3339 UTC 串。
pub fn au_local_to_rfc3339(v: &str) -> String {
    if v.is_empty() {
        return String::new();
    }
    let d = js_sys::Date::new(&JsValue::from_str(v));
    if d.get_time().is_nan() {
        return String::new();
    }
    d.to_iso_string().as_string().unwrap_or_default()
}

/// RFC 3339 UTC 串 → `<input type="datetime-local">` 需要的本地值。
pub fn au_rfc_to_local_input(iso: &str) -> String {
    if iso.is_empty() {
        return String::new();
    }
    let d = js_sys::Date::new(&JsValue::from_str(iso));
    if d.get_time().is_nan() {
        return String::new();
    }
    let p = |n: u32| format!("{n:02}");
    format!(
        "{}-{}-{}T{}:{}",
        d.get_full_year(),
        p(d.get_month() + 1),
        p(d.get_date()),
        p(d.get_hours()),
        p(d.get_minutes())
    )
}

pub fn au_zone() -> String {
    match js_sys::eval("new Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC'") {
        Ok(v) => v.as_string().unwrap_or_else(|| "UTC".into()),
        Err(_) => "UTC".into(),
    }
}

// ------------------------------------------------------------------ 表单

/// 表单字段 HTML。p = id 前缀。
pub fn au_form_fields(p: &str) -> String {
    let mut wd = String::new();
    for i in 1..=7 {
        wd.push_str(&format!(
            "<label class=\"tk-wdl\" for=\"{p}-wd-{i}\"><input type=\"checkbox\" id=\"{p}-wd-{i}\" value=\"{i}\"{}>{}</label>",
            if i == 1 { " checked" } else { "" },
            util::esc(&au_weekday_label(i as f64))
        ));
    }
    format!(
        "<div class=\"tk-row\">\
<label class=\"tk-lbl\" for=\"{p}-name\">{}</label>\
<input id=\"{p}-name\" style=\"flex:1;min-width:180px\" placeholder=\"{}\">\
</div>\
<div class=\"tk-row\">\
<label class=\"tk-lbl\" for=\"{p}-action\">{}</label>\
<select id=\"{p}-action\" aria-label=\"{}\">\
<option value=\"agent\">{}</option>\
<option value=\"shell\">{}</option>\
</select>\
<span class=\"fl\"></span>\
</div>\
<textarea id=\"{p}-prompt\" rows=\"2\" aria-label=\"{}\" placeholder=\"{}\"></textarea>\
<textarea id=\"{p}-command\" rows=\"2\" style=\"display:none;font-family:var(--mono);font-size:12.5px\" aria-label=\"{}\" placeholder=\"{}\"></textarea>\
<div class=\"tk-row\">\
<label class=\"tk-lbl\" for=\"{p}-kind\">{}</label>\
<select id=\"{p}-kind\" aria-label=\"{}\">\
<option value=\"every\">{}</option>\
<option value=\"daily\">{}</option>\
<option value=\"weekly\">{}</option>\
<option value=\"after\">{}</option>\
<option value=\"at\">{}</option>\
<option value=\"cron\">{}</option>\
</select>\
<input id=\"{p}-num\" type=\"number\" min=\"1\" value=\"5\" style=\"width:64px\" aria-label=\"{}\">\
<select id=\"{p}-unit\" aria-label=\"{}\"><option value=\"min\">{}</option><option value=\"hour\">{}</option></select>\
<input id=\"{p}-time\" type=\"time\" value=\"09:00\" style=\"display:none\" aria-label=\"{}\">\
<input id=\"{p}-at\" type=\"datetime-local\" style=\"display:none\" aria-label=\"{}\">\
<input id=\"{p}-cron\" placeholder=\"*/15 * * * *\" style=\"display:none;width:150px;font-family:var(--mono)\" aria-label=\"{}\">\
</div>\
<div class=\"tk-row\" id=\"{p}-wdrow\" style=\"display:none\">\
<span class=\"tk-lbl\">{}</span>\
<span class=\"tk-wd\">{}</span>\
</div>\
<div class=\"tk-hint\" id=\"{p}-hint\" style=\"display:none\"></div>\
<div class=\"tk-row\">\
<label class=\"tk-lbl\" for=\"{p}-target\">{}</label>\
<select id=\"{p}-target\" aria-label=\"{}\">\
<option value=\"reuse\">{}</option>\
<option value=\"new\">{}</option>\
<option value=\"existing\">{}</option>\
</select>\
<select id=\"{p}-model\" style=\"max-width:220px\" aria-label=\"{}\"><option value=\"\">{}</option></select>\
<span class=\"fl\"></span>\
</div>\
<div class=\"tk-hint\" id=\"{p}-modelhint\" style=\"display:none\"></div>",
        util::esc(&i18n::t("auto_f_name")),
        util::esc(&i18n::t("auto_f_name_ph")),
        util::esc(&i18n::t("auto_f_action")),
        util::esc(&i18n::t("auto_f_action")),
        util::esc(&i18n::t("auto_f_action_agent")),
        util::esc(&i18n::t("auto_f_action_shell")),
        util::esc(&i18n::t("auto_f_prompt")),
        util::esc(&i18n::t("auto_f_prompt_ph")),
        util::esc(&i18n::t("auto_f_command")),
        util::esc(&i18n::t("auto_f_command_ph")),
        util::esc(&i18n::t("auto_f_when")),
        util::esc(&i18n::t("auto_f_when")),
        util::esc(&i18n::t("auto_f_every")),
        util::esc(&i18n::t("auto_f_daily")),
        util::esc(&i18n::t("auto_f_weekly")),
        util::esc(&i18n::t("auto_f_after")),
        util::esc(&i18n::t("auto_f_at")),
        util::esc(&i18n::t("auto_f_cron")),
        util::esc(&i18n::t("auto_f_interval")),
        util::esc(&i18n::t("auto_f_unit")),
        util::esc(&i18n::t("auto_f_min")),
        util::esc(&i18n::t("auto_f_hour")),
        util::esc(&i18n::t("auto_f_time")),
        util::esc(&i18n::t("auto_f_at")),
        util::esc(&i18n::t("auto_f_cron")),
        util::esc(&i18n::t("auto_f_weekdays")),
        wd,
        util::esc(&i18n::t("auto_f_target")),
        util::esc(&i18n::t("auto_f_target")),
        util::esc(&i18n::t("auto_f_t_reuse")),
        util::esc(&i18n::t("auto_f_t_new")),
        util::esc(&i18n::t("auto_f_t_existing")),
        util::esc(&i18n::t("auto_f_model")),
        util::esc(&i18n::t("auto_f_model_follow")),
    )
}

/// 表单内提示行：msg 为 None 时隐藏。
fn au_hint(el: Option<&El>, msg: Option<&str>, is_err: bool) {
    let Some(el) = el else { return };
    match msg {
        None => {
            dom::style(el, "display", "none");
            dom::text(el, "");
            dom::rm_cls(el, "err");
        }
        Some(m) => {
            dom::style(el, "display", "");
            dom::text(el, m);
            dom::cls(el, "err", is_err);
        }
    }
}

/// 读出的一份表单公共数据。
pub struct Common {
    pub name: String,
    pub prompt: String,
    pub command: String,
    pub is_shell: bool,
    pub timing: Value,
    pub tgt: String,
}

/// `auWireForm(root, p, task)` — 把一份表单接上交互：时机/动作联动、模型下拉、校验、提交。
pub struct WireForm {
    root: El,
    prefix: String,
    kind_sel: Option<El>,
    time_inp: Option<El>,
    cron_inp: Option<El>,
    at_inp: Option<El>,
    num_inp: Option<El>,
    unit_sel: Option<El>,
    act_sel: Option<El>,
    prompt_inp: Option<El>,
    cmd_inp: Option<El>,
    model_sel: Option<El>,
    tgt_sel: Option<El>,
    name_inp: Option<El>,
    hint: Option<El>,
    wd_row: Option<El>,
    task: Value,
}

impl WireForm {
    fn q(&self, id: &str) -> Option<El> {
        dom::qs_in(&self.root, &format!("#{}-{id}", self.prefix))
    }

    fn sync_kind(&self) {
        let Some(kind_sel) = &self.kind_sel else { return };
        let k = dom::val(kind_sel);
        if let Some(t) = &self.time_inp {
            dom::style(t, "display", if k == "daily" || k == "weekly" { "" } else { "none" });
        }
        if let Some(c) = &self.cron_inp {
            dom::style(c, "display", if k == "cron" { "" } else { "none" });
        }
        if let Some(a) = &self.at_inp {
            dom::style(a, "display", if k == "at" { "" } else { "none" });
        }
        if let Some(w) = &self.wd_row {
            dom::style(w, "display", if k == "weekly" { "" } else { "none" });
        }
        let simple = k == "every" || k == "after";
        if let Some(n) = &self.num_inp {
            dom::style(n, "display", if simple { "" } else { "none" });
        }
        if let Some(u) = &self.unit_sel {
            dom::style(u, "display", if simple { "" } else { "none" });
        }
        let hint = self.hint.clone();
        match k.as_str() {
            "cron" => au_hint(hint.as_ref(), Some(&i18n::t("auto_cron_hint")), false),
            "weekly" => au_hint(hint.as_ref(), Some(&i18n::t("auto_weekly_hint")), false),
            "at" => au_hint(hint.as_ref(), Some(&i18n::t("auto_at_hint")), false),
            _ => au_hint(hint.as_ref(), None, false),
        }
    }

    fn sync_action(&self) {
        let Some(act_sel) = &self.act_sel else { return };
        let shell = dom::val(act_sel) == "shell";
        if let Some(c) = &self.cmd_inp {
            dom::style(c, "display", if shell { "" } else { "none" });
        }
        if let Some(p) = &self.prompt_inp {
            dom::style(p, "display", if shell { "none" } else { "" });
        }
        if let Some(t) = &self.tgt_sel {
            dom::style(t, "display", if shell { "none" } else { "" });
        }
        if let Some(m) = &self.model_sel {
            dom::style(m, "display", if shell { "none" } else { "" });
        }
    }

    fn clear_bad(&self) {
        for e in dom::qsa_in(&self.root, ".tk-bad") {
            dom::rm_cls(&e, "tk-bad");
        }
    }

    /// 校验失败：就地高亮 + 提示，返回 false。
    fn fail(&self, el: Option<&El>, msg: &str) -> bool {
        self.clear_bad();
        if let Some(e) = el {
            dom::add_cls(e, "tk-bad");
        }
        au_hint(self.hint.as_ref(), Some(msg), true);
        if let Some(e) = el {
            dom::focus(e);
        }
        false
    }

    /// 从表单读出 timing；失败返回 None 并已就地提示。
    fn read_timing(&self) -> Option<Value> {
        let Some(kind_sel) = &self.kind_sel else { return None };
        let zone = au_zone();
        let k = dom::val(kind_sel);
        let n = self.num_inp.as_ref().map(|e| dom::val(e)).unwrap_or_default();
        let n = n.parse::<f64>().unwrap_or(1.0).max(1.0);
        let secs = if self.unit_sel.as_ref().map(|e| dom::val(e)) == Some("hour".into()) {
            n * 3600.0
        } else {
            n * 60.0
        };
        match k.as_str() {
            "every" => Some(serde_json::json!({ "kind": "every", "every_seconds": secs.max(60.0) })),
            "after" => Some(serde_json::json!({ "kind": "after", "after_seconds": secs })),
            "daily" => Some(serde_json::json!({
                "kind": "daily",
                "time": self.time_inp.as_ref().map(|e| dom::val(e)).unwrap_or_default().if_empty("09:00"),
                "timeZone": zone
            })),
            "weekly" => {
                let mut wd: Vec<f64> = Vec::new();
                for cb in dom::qsa_in(&self.root, &format!("#{}-wdrow input[type=checkbox]", self.prefix)) {
                    if dom::checked(&cb) {
                        wd.push(dom::val(&cb).parse::<f64>().unwrap_or(0.0));
                    }
                }
                if wd.is_empty() {
                    self.fail(self.wd_row.as_ref(), &i18n::t("auto_err_weekday"));
                    return None;
                }
                Some(serde_json::json!({
                    "kind": "weekly",
                    "time": self.time_inp.as_ref().map(|e| dom::val(e)).unwrap_or_default().if_empty("09:00"),
                    "timeZone": zone,
                    "weekdays": wd
                }))
            }
            "at" => {
                let v = self.at_inp.as_ref().map(|e| dom::val(e)).unwrap_or_default();
                if v.is_empty() {
                    self.fail(self.at_inp.as_ref(), &i18n::t("auto_err_at"));
                    return None;
                }
                let iso = au_local_to_rfc3339(&v);
                if iso.is_empty() {
                    self.fail(self.at_inp.as_ref(), &i18n::t("auto_err_at"));
                    return None;
                }
                Some(serde_json::json!({ "kind": "at", "at": iso }))
            }
            "cron" => {
                let expr = self
                    .cron_inp
                    .as_ref()
                    .map(|e| dom::val(e))
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                if expr.is_empty() {
                    self.fail(self.cron_inp.as_ref(), &i18n::t("auto_err_cron"));
                    return None;
                }
                Some(serde_json::json!({ "kind": "cron", "expression": expr, "timeZone": zone }))
            }
            _ => None,
        }
    }

    pub fn read_common(&self) -> Option<Common> {
        let name = self
            .name_inp
            .as_ref()
            .map(|e| dom::val(e))
            .unwrap_or_default()
            .trim()
            .to_string();
        let is_shell = self.act_sel.as_ref().map(|e| dom::val(e)) == Some("shell".into());
        let prompt = if is_shell {
            String::new()
        } else {
            self.prompt_inp
                .as_ref()
                .map(|e| dom::val(e))
                .unwrap_or_default()
                .trim()
                .to_string()
        };
        let command = if is_shell {
            self.cmd_inp
                .as_ref()
                .map(|e| dom::val(e))
                .unwrap_or_default()
                .trim()
                .to_string()
        } else {
            String::new()
        };
        if name.is_empty() {
            self.fail(self.name_inp.as_ref(), &i18n::t("auto_err_name"));
            return None;
        }
        if is_shell && command.is_empty() {
            self.fail(self.cmd_inp.as_ref(), &i18n::t("auto_err_command"));
            return None;
        }
        if !is_shell && prompt.is_empty() {
            self.fail(self.prompt_inp.as_ref(), &i18n::t("auto_err_prompt"));
            return None;
        }
        let timing = self.read_timing()?;
        let tgt = self.tgt_sel.as_ref().map(|e| dom::val(e)).unwrap_or_default();
        if !is_shell && tgt == "existing" && state::conv_id().is_empty() {
            self.fail(self.tgt_sel.as_ref(), &i18n::t("auto_err_no_chat"));
            return None;
        }
        Some(Common {
            name,
            prompt,
            command,
            is_shell,
            timing,
            tgt,
        })
    }
}

/// 共享模型清单（旧 JS 全局 `MODELS`；集成阶段改读 settings_core/models_page 的共享状态）。
fn shared_models() -> Vec<Value> {
    let _ = state::conv();
    Vec::new()
}

pub fn au_wire_form(root: &El, p: &str, task: &Value) -> Option<Rc<WireForm>> {
    let z = settings::s().lang == "zh";
    let pick = |id: &str| dom::qs_in(root, &format!("#{p}-{id}"));
    let kind_sel = pick("kind")?;

    let form = Rc::new(WireForm {
        root: root.clone(),
        prefix: p.to_string(),
        kind_sel: Some(kind_sel.clone()),
        time_inp: pick("time"),
        cron_inp: pick("cron"),
        at_inp: pick("at"),
        num_inp: pick("num"),
        unit_sel: pick("unit"),
        act_sel: pick("action"),
        prompt_inp: pick("prompt"),
        cmd_inp: pick("command"),
        model_sel: pick("model"),
        tgt_sel: pick("target"),
        name_inp: pick("name"),
        hint: pick("hint"),
        wd_row: pick("wdrow"),
        task: task.clone(),
    });

    // —— 时机字段联动 ——
    {
        let f = form.clone();
        dom::on_change(&kind_sel, move |_| f.sync_kind());
    }

    // —— 动作切换：shell 任务不需要会话/模型，agent 任务不需要命令行 ——
    if let Some(act) = &form.act_sel {
        let f = form.clone();
        dom::on_change(act, move |_| f.sync_action());
    }

    // —— 模型下拉：跟随全局 + 全部已配置模型 ——
    if let Some(model_sel) = &form.model_sel {
        for m in shared_models() {
            let o = dom::create("option");
            let _ = js_sys::Reflect::set(&o, &JsValue::from_str("value"), &JsValue::from_str(&util::vstr(&m, "value")));
            let label = format!(
                "{}{}",
                if util::vstr(&m, "provider").is_empty() {
                    String::new()
                } else {
                    format!("{} · ", util::vstr(&m, "provider"))
                },
                if util::vstr(&m, "label").is_empty() {
                    util::vstr(&m, "value")
                } else {
                    util::vstr(&m, "label")
                }
            );
            dom::text(&o, &label);
            dom::append(model_sel, &o);
        }
        let mh = form.q("modelhint");
        if let Some(mh) = mh {
            if shared_models().is_empty() {
                dom::style(&mh, "display", "");
                dom::text(&mh, &i18n::t("auto_model_none"));
            } else {
                dom::style(&mh, "display", "none");
            }
        }
    }

    // 没有活动会话时「投递到当前会话」没有意义：禁用该选项并标注原因。
    // 编辑态例外：任务本身可能已绑定了一个会话（boundSid），那仍然可以继续用它。
    let bound_sid = match task.get("target") {
        Some(tgt) => {
            let v = util::vstr(tgt, "session_id");
            if v.is_empty() { util::vstr(tgt, "sessionId") } else { v }
        }
        _ => String::new(),
    };
    if let Some(tgt_sel) = &form.tgt_sel {
        let ex_opt = dom::qs_in(tgt_sel, "option[value=\"existing\"]");
        if let Some(ex_opt) = ex_opt {
            if state::conv_id().is_empty() && bound_sid.is_empty() {
                dom::set_disabled(&ex_opt, true);
                let cur = dom::get_text(&ex_opt);
                dom::text(&ex_opt, &format!("{cur}{}", if z { "（当前没有会话）" } else { " (no active chat)" }));
            }
        }
    }

    form.sync_kind();
    form.sync_action();
    Some(form)
}

// ------------------------------------------------------------------ 自动化页

/// `renderAutoPage()` — 拉取任务列表并渲染整页 HTML。
pub async fn render_auto_page() -> String {
    let z = settings::s().lang == "zh";
    let tasks: Vec<Value> = match api::get("/schedule").await {
        Ok(res) => util::varr(&res, "tasks"),
        Err(_) => Vec::new(),
    };
    set_au_tasks(tasks.clone());

    let rows: String = tasks
        .iter()
        .map(|tk| {
            let st = util::vstr(tk, "status").to_lowercase();
            let st = if st.is_empty() { "active".into() } else { st };
            let stl = match st.as_str() {
                "active" => i18n::t("auto_st_active"),
                "paused" => i18n::t("auto_st_paused"),
                _ => i18n::t("auto_st_ended"),
            };
            let action = tk.get("action");
            let is_shell = action.map(|a| util::vstr(a, "kind") == "shell").unwrap_or(false);
            let what = if is_shell {
                format!(
                    "{} {}",
                    if z { "命令 " } else { "cmd " },
                    util::vstr(action.unwrap_or(&Value::Null), "command")
                )
            } else {
                format!("{} {}", if z { "消息 " } else { "msg " }, util::vstr(tk, "prompt"))
            };
            let mdl = if is_shell {
                String::new()
            } else {
                let v = util::vstr(tk, "modelSel");
                if v.is_empty() { util::vstr(tk, "model_sel") } else { v }
            };
            let last_at = {
                let v = util::vstr(tk, "lastRunAt");
                if v.is_empty() { util::vstr(tk, "last_run_at") } else { v }
            };
            let last_ok: Option<bool> = match tk.get("lastRunOk").or_else(|| tk.get("last_run_ok")) {
                Some(Value::Bool(b)) => Some(*b),
                _ => None,
            };
            let last_txt = if last_at.is_empty() {
                String::new()
            } else {
                let mut s = format!("{} {}", i18n::t("auto_last"), fmt_dt(&last_at));
                if let Some(ok) = last_ok {
                    s.push_str(if ok { " ✓" } else { " ✗" });
                }
                s
            };
            let name = {
                let v = util::vstr(tk, "name");
                if v.is_empty() { util::vstr(tk, "id") } else { v }
            };
            let mdl_short = mdl.rsplit('/').next().unwrap_or("").to_string();
            let mut acts = String::new();
            if st == "active" {
                acts.push_str(&format!(
                    "<button type=\"button\" class=\"btn\" data-act=\"pause\" title=\"{}\">{}</button>",
                    util::esc(&i18n::t("auto_pause_tip")),
                    i18n::t("auto_pause")
                ));
            }
            if st == "paused" {
                acts.push_str(&format!(
                    "<button type=\"button\" class=\"btn\" data-act=\"resume\" title=\"{}\">{}</button>",
                    util::esc(&i18n::t("auto_resume_tip")),
                    i18n::t("auto_resume")
                ));
            }
            if st != "ended" {
                acts.push_str(&format!(
                    "<button type=\"button\" class=\"btn\" data-act=\"run\" title=\"{}\">{}</button>",
                    util::esc(&i18n::t("auto_run_tip")),
                    i18n::t("auto_run_now")
                ));
            }
            acts.push_str(&format!(
                "<button type=\"button\" class=\"btn\" data-act=\"edit\" title=\"{}\">{}</button>",
                util::esc(&i18n::t("auto_edit_task_tip")),
                i18n::t("auto_edit_btn")
            ));
            acts.push_str(&format!(
                "<button type=\"button\" class=\"btn danger\" data-act=\"del\" title=\"{}\">{}</button>",
                util::esc(&i18n::t("auto_del_tip")),
                i18n::t("auto_delete")
            ));
            let mdl_html = if mdl.is_empty() {
                String::new()
            } else {
                format!("<span class=\"tk-model\">{}</span>", util::esc(&mdl_short))
            };
            let kind_label = if is_shell { "shell".into() } else { i18n::t("auto_kind_agent") };
            let last_html = if last_txt.is_empty() {
                String::new()
            } else {
                format!(" <span class=\"tk-dot\">·</span> {}", util::esc(&last_txt))
            };
            format!(
                "<div class=\"taskrow col\" data-id=\"{}\" data-st=\"{}\" data-name=\"{}\">\
<div class=\"tk-top\">\
<button type=\"button\" class=\"tk-name\" data-act=\"edit\" title=\"{}\">{}</button>\
<span class=\"tk-kind\">{}</span>{}\
<span class=\"tk-st {}\">{}</span>\
<div class=\"tk-acts\">{}</div>\
</div>\
<div class=\"tk-meta\">{} <span class=\"tk-dot\">·</span> {} {} <span class=\"tk-dot\">·</span> {} {} {} {}</div>\
<button type=\"button\" class=\"tk-prompt\" data-toggle=\"1\" aria-expanded=\"false\" title=\"{}\">{}</button>\
<div class=\"tk-runs\" data-runs=\"{}\" hidden></div>\
</div>",
                util::esc(&util::vstr(tk, "id")),
                util::esc(&st),
                util::esc(&name),
                util::esc(&i18n::t("auto_edit_task_tip")),
                util::esc(&name),
                kind_label,
                mdl_html,
                util::esc(&st),
                util::esc(&stl),
                acts,
                util::esc(&task_timing_label(&util::vget(tk, "timing"))),
                i18n::t("auto_next"),
                util::esc(&fmt_dt(&util::vstr(tk, "scheduledAt"))),
                i18n::t("auto_ran"),
                util::vnum(tk, "runCount", 0.0) as i64,
                if z { " 次" } else { "×" },
                last_html,
                util::esc(&i18n::t("auto_expand_tip")),
                util::esc(&what),
                util::esc(&util::vstr(tk, "id")),
            )
        })
        .collect();

    let au = au();
    let segs: String = [
        ("all", i18n::t("auto_f_all")),
        ("active", i18n::t("auto_f_active")),
        ("paused", i18n::t("auto_f_paused")),
        ("ended", i18n::t("auto_f_ended")),
    ]
    .iter()
    .map(|(k, label)| {
        let on = au.filter == *k;
        format!(
            "<button type=\"button\" data-seg=\"{}\" class=\"{}\" aria-pressed=\"{}\">{}</button>",
            k,
            if on { "on" } else { "" },
            if on { "true" } else { "false" },
            util::esc(label)
        )
    })
    .collect();

    let seg_bar = format!(
        "<div class=\"tk-seg\" role=\"group\" aria-label=\"{}\">{}</div>\
<input id=\"au-q\" class=\"tk-search\" type=\"search\" placeholder=\"{}\" aria-label=\"{}\" value=\"{}\">",
        util::esc(&i18n::t("auto_filter_label")),
        segs,
        util::esc(&i18n::t("auto_search_ph")),
        util::esc(&i18n::t("auto_search_ph")),
        util::esc(&au.q)
    );

    let total = tasks.len();
    let list_body = if total == 0 {
        format!("<div class=\"pempty\">{}</div>", util::esc(&i18n::t("auto_empty_none")))
    } else {
        format!("{}<div class=\"pempty\" id=\"au-nomatch\" hidden>{}</div>", rows, util::esc(&i18n::t("auto_empty_nomatch")))
    };

    format!(
        "<div class=\"pg-head\"><h2>{}</h2><p>{}</p></div>\
<div class=\"sksh\"><b>{}</b><em>{}</em></div>\
<div class=\"tk-filters\">{}\
<button type=\"button\" class=\"btn auto-new\" id=\"au-new\">{}<span>{}</span></button>\
</div>\
<div class=\"skl\" id=\"au-list\">{}</div>",
        if z { "自动化" } else { "Automation" },
        if z {
            "定时执行命令或投递对话——比如每小时巡检、每天晨报、定时跑构建。"
        } else {
            "Run a command or deliver a prompt on a schedule — hourly checks, daily digests, timed builds."
        },
        if z { "定时任务" } else { "Scheduled tasks" },
        total,
        seg_bar,
        icons::ic("plus"),
        if z { "新建任务" } else { "New task" },
        list_body
    )
}

/// 任务卡展开后拉取运行历史；接口未就绪时静默隐藏该区域。
pub async fn au_load_runs(box_el: &El, task_id: &str) {
    let runs: Option<Vec<Value>> = match api::get(&format!(
        "/schedule/runs?task={}",
        enc(task_id)
    ))
    .await
    {
        Ok(res) => Some(util::varr(&res, "runs")),
        Err(_) => None,
    };
    // 接口不可用（后端还没上线 / 路径不对）→ 隐藏运行历史区域，不报错。
    let Some(runs) = runs else {
        dom::set_hidden(box_el, true);
        dom::html(box_el, "");
        return;
    };
    if runs.is_empty() {
        dom::set_hidden(box_el, false);
        dom::html(
            box_el,
            &format!(
                "<div class=\"tk-runs-h\">{}</div><div class=\"tk-hint\">{}</div>",
                util::esc(&i18n::t("auto_runs_title")),
                util::esc(&i18n::t("auto_runs_empty"))
            ),
        );
        return;
    }
    let rows: String = runs
        .iter()
        .take(20)
        .map(|r| {
            let ok = util::vbool(r, "ok", false);
            let badge = format!(
                "<span class=\"tk-badge {}\">{}</span>",
                if ok { "ok" } else { "bad" },
                util::esc(&i18n::t(if ok { "auto_run_ok" } else { "auto_run_fail" }))
            );
            let code = match r.get("exitCode").or_else(|| r.get("exit_code")) {
                Some(Value::Null) | None => String::new(),
                Some(_) => format!(
                    "<span class=\"tk-rcode\">{}</span>",
                    util::esc(&format!("{} {}", i18n::t("auto_run_exit"), util::to_str(r.get("exitCode").or_else(|| r.get("exit_code")).unwrap_or(&Value::Null))))
                ),
            };
            let sid = {
                let v = util::vstr(r, "sessionId");
                if v.is_empty() { util::vstr(r, "session_id") } else { v }
            };
            let link = if sid.is_empty() {
                String::new()
            } else {
                format!(
                    "<button type=\"button\" class=\"btn tk-rlink\" data-sid=\"{}\">{}</button>",
                    util::esc(&sid),
                    util::esc(&i18n::t("auto_run_session"))
                )
            };
            let err = match r.get("error") {
                Some(Value::String(e)) if !e.is_empty() => format!("<div class=\"tk-hint err\">{}</div>", util::esc(e)),
                _ => String::new(),
            };
            let out = util::vstr(r, "output").trim().to_string();
            let out_el = if out.is_empty() {
                String::new()
            } else {
                let slice: String = if out.chars().count() > 4000 {
                    out.chars().rev().take(4000).collect::<Vec<_>>().into_iter().rev().collect()
                } else {
                    out
                };
                format!("<pre class=\"tk-rout\">{}</pre>", util::esc(&slice))
            };
            let when = {
                let v = util::vstr(r, "startedAt");
                if v.is_empty() { util::vstr(r, "started_at") } else { v }
            };
            format!(
                "<div class=\"tk-run\"><div class=\"tk-run-t\">{}\
<span class=\"tk-rtime\">{}</span>{}{}</div>{}{}</div>",
                badge,
                util::esc(&fmt_dt(&when)),
                code,
                link,
                err,
                out_el
            )
        })
        .collect();
    dom::set_hidden(box_el, false);
    dom::html(
        box_el,
        &format!("<div class=\"tk-runs-h\">{}</div>{}", util::esc(&i18n::t("auto_runs_title")), rows),
    );
    for b in dom::qsa_in(box_el, "[data-sid]") {
        let sid = dom::data(&b, "sid");
        dom::on_click0(&b, move || {
            let sid = sid.clone();
            api::spawn(async move {
                // 集成阶段对齐 crate::session::open_session(&sid, None)
                if let Err(e) = crate::session::open_session(&sid, None).await {
                    ui_kit::toast(&e);
                }
            });
        });
    }
}

/// 按当前筛选/搜索条件就地过滤任务行（不重新请求）。
pub fn au_apply_filter(root: &El) {
    let au = au();
    let q = au.q.trim().to_lowercase();
    let mut shown = 0;
    let rows = dom::qsa_in(root, "#au-list .taskrow");
    for row in &rows {
        let st = dom::data(row, "st");
        let st = if st.is_empty() { "active".into() } else { st };
        let nm = dom::data(row, "name").to_lowercase();
        let ok_st = au.filter == "all" || st == au.filter;
        let ok_q = q.is_empty() || nm.contains(&q);
        let show = ok_st && ok_q;
        dom::cls(row, "hide", !show);
        if show {
            shown += 1;
        }
    }
    if let Some(nm) = dom::qs_in(root, "#au-nomatch") {
        dom::set_hidden(&nm, !(shown == 0 && !rows.is_empty()));
    }
}

/// `bindAutoPage(root)` — 绑定筛选/搜索、任务行展开与操作按钮。
pub fn bind_auto_page(root: &El) {
    // —— 状态筛选分段控件 + 名称搜索 ——
    for b in dom::qsa_in(root, "[data-seg]") {
        let b2 = b.clone();
        let root_c = root.clone();
        dom::on_click0(&b, move || {
            let seg = dom::data(&b2, "seg");
            with_au(|a| a.filter = seg);
            for x in dom::qsa_in(&root_c, "[data-seg]") {
                let on = dom::data(&x, "seg") == au().filter;
                dom::cls(&x, "on", on);
                dom::attr(&x, "aria-pressed", if on { "true" } else { "false" });
            }
            au_apply_filter(&root_c);
        });
    }
    if let Some(q_inp) = dom::qs_in(root, "#au-q") {
        let root_c = root.clone();
        dom::on_input(&q_inp, move |v| {
            with_au(|a| a.q = v);
            au_apply_filter(&root_c);
        });
    }
    au_apply_filter(root);

    // —— 任务行：展开/收起 + 操作按钮 ——
    for row in dom::qsa_in(root, ".taskrow") {
        let row = row.clone();
        let id = dom::data(&row, "id");
        let pr = dom::qs_in(&row, ".tk-prompt");
        if let Some(pr) = &pr {
            let pr2 = pr.clone();
            let row_c = row.clone();
            let id_c = id.clone();
            dom::on_click(pr, move |_| {
                let open = !dom::has_cls(&row_c, "open");
                dom::cls(&row_c, "open", open);
                dom::attr(&pr2, "aria-expanded", if open { "true" } else { "false" });
                if let Some(box_el) = dom::qs_in(&row_c, ".tk-runs") {
                    if open {
                        dom::set_hidden(&box_el, false);
                        let id_c = id_c.clone();
                        api::spawn(async move { au_load_runs(&box_el, &id_c).await });
                    }
                }
            });
        }
        for b in dom::qsa_in(&row, "[data-act]") {
            let b2 = b.clone();
            let row_c = row.clone();
            let id_c = id.clone();
            let pr_c = pr.clone();
            dom::on_click(&b, move |_| {
                let act = dom::data(&b2, "act");
                if act == "edit" {
                    with_au(|a| a.edit_id = id_c.clone());
                    ui_kit::go_spawn(Some("auto"), true);
                    return;
                }
                let id2 = id_c.clone();
                let row2 = row_c.clone();
                let pr2 = pr_c.clone();
                match act.as_str() {
                    "del" => {
                        let id3 = id2.clone();
                        ui_kit::confirm_box(&i18n::t("auto_del_confirm"), move |ok| {
                            if !ok {
                                return;
                            }
                            let id4 = id3.clone();
                            api::spawn(async move {
                                if let Err(e) = api::delete(&format!("/schedule/{}", enc(&id4))).await {
                                    ui_kit::toast(&e);
                                    return;
                                }
                                ui_kit::go_spawn(Some("auto"), true);
                            });
                        });
                    }
                    "run" => {
                        api::spawn(async move {
                            if let Err(e) = api::post(&format!("/schedule/{}/run", enc(&id2)), serde_json::json!({})).await {
                                ui_kit::toast(&e);
                                return;
                            }
                            ui_kit::toast(&i18n::t("auto_triggered"));
                            if let Some(box_el) = dom::qs_in(&row2, ".tk-runs") {
                                dom::add_cls(&row2, "open");
                                if let Some(pr2) = &pr2 {
                                    dom::attr(pr2, "aria-expanded", "true");
                                }
                                dom::set_hidden(&box_el, false);
                                let id3 = id2.clone();
                                api::spawn(async move { au_load_runs(&box_el, &id3).await });
                            }
                        });
                    }
                    _ => {
                        let act2 = act.clone();
                        api::spawn(async move {
                            if let Err(e) = api::patch(
                                &format!("/schedule/{}", enc(&id2)),
                                serde_json::json!({ "action": act2 }),
                            )
                            .await
                            {
                                ui_kit::toast(&e);
                                return;
                            }
                            ui_kit::go_spawn(Some("auto"), true);
                        });
                    }
                }
            });
        }
    }

    // —— 新建 / 编辑：同一个弹窗（#aum），卡片样式与动效沿用确认框 ——
    if let Some(new_btn) = dom::qs_in(root, "#au-new") {
        dom::on_click0(&new_btn, || au_open_task(""));
    }
    // 注意：第二次赋值 onclick 覆盖上面 [data-act] 循环里 edit 按钮的处理器（与旧 JS 一致）。
    for b in dom::qsa_in(root, ".taskrow [data-act=\"edit\"]") {
        let b2 = b.clone();
        dom::on_click(&b, move |ev| {
            dom::stop(&ev);
            let id = dom::closest(&b2, ".taskrow").map(|r| dom::data(&r, "id")).unwrap_or_default();
            au_open_task(&id);
        });
    }
}

// ------------------------------------------------------------------ 任务弹窗

/// `auOpenTask(taskId)` — taskId 为空 = 新建，否则编辑（回填既有值）。
pub fn au_open_task(task_id: &str) {
    let z = settings::s().lang == "zh";
    let Some(wrap) = dom::by_id("aum") else { return };
    let Some(bd) = dom::by_id("aum-fields") else { return };
    let task = if task_id.is_empty() {
        Value::Null
    } else {
        au_tasks()
            .into_iter()
            .find(|x| util::vstr(x, "id") == task_id)
            .unwrap_or(Value::Null)
    };
    let is_edit = !task.is_null();

    if let Some(t) = dom::by_id("aum-title") {
        dom::text(&t, &if is_edit {
            i18n::t("auto_edit_title")
        } else if z {
            "新建任务".into()
        } else {
            "New task".into()
        });
    }
    if let Some(b) = dom::by_id("aum-save") {
        dom::text(&b, &if is_edit {
            i18n::t("auto_save")
        } else if z {
            "创建".into()
        } else {
            "Create".into()
        });
    }
    if let Some(b) = dom::by_id("aum-cancel") {
        dom::text(&b, &i18n::t("auto_cancel"));
    }

    // 字段套一层 .tk-form：控件基础样式（背景/边框/圆角/内边距）都定义在它下面。
    dom::html(&bd, &format!("<div class=\"tk-form\" id=\"ns-form\">{}</div>", au_form_fields("ns")));
    let Some(form) = au_wire_form(&bd, "ns", &task) else { return };

    if is_edit {
        let g = |id: &str| dom::qs_in(&bd, &format!("#ns-{id}"));
        let tm = task.get("timing").cloned().unwrap_or(Value::Null);
        let action = task.get("action");
        let is_shell = action.map(|a| util::vstr(a, "kind") == "shell").unwrap_or(false);
        if let Some(e) = g("name") {
            dom::set_val(&e, &util::vstr(&task, "name"));
        }
        if let Some(e) = g("action") {
            dom::set_val(&e, if is_shell { "shell" } else { "agent" });
        }
        if let Some(e) = g("prompt") {
            dom::set_val(&e, &util::vstr(&task, "prompt"));
        }
        if let Some(e) = g("command") {
            dom::set_val(&e, &util::vstr(action.unwrap_or(&Value::Null), "command"));
        }
        if let Some(e) = g("target") {
            dom::set_val(&e, "reuse");
        }
        let mdl = {
            let v = util::vstr(&task, "modelSel");
            if v.is_empty() { util::vstr(&task, "model_sel") } else { v }
        };
        if !mdl.is_empty() {
            let mut found = false;
            if let Some(ms) = &form.model_sel {
                for o in dom::qsa_in(ms, "option") {
                    if dom::val(&o) == mdl {
                        found = true;
                    }
                }
                if !found {
                    let o = dom::create("option");
                    let _ = js_sys::Reflect::set(&o, &JsValue::from_str("value"), &JsValue::from_str(&mdl));
                    dom::text(&o, &mdl);
                    dom::append(ms, &o);
                }
                dom::set_val(ms, &mdl);
            }
        }
        let kind = util::vstr(&tm, "kind");
        let kind = if ["every", "daily", "weekly", "after", "at", "cron"].contains(&kind.as_str()) {
            kind
        } else {
            "every".into()
        };
        if let Some(e) = g("kind") {
            dom::set_val(&e, &kind);
        }
        match kind.as_str() {
            "every" => {
                let s = util::vnum(&tm, "every_seconds", 300.0).max(60.0);
                if let (Some(n), Some(u)) = (g("num"), g("unit")) {
                    if s % 3600.0 == 0.0 && s >= 3600.0 {
                        dom::set_val(&n, &format!("{}", (s / 3600.0) as i64));
                        dom::set_val(&u, "hour");
                    } else {
                        dom::set_val(&n, &format!("{}", (s / 60.0).max(1.0).round() as i64));
                        dom::set_val(&u, "min");
                    }
                }
            }
            "after" => {
                let s = util::vnum(&tm, "after_seconds", 5.0).max(1.0);
                if let (Some(n), Some(u)) = (g("num"), g("unit")) {
                    if s % 3600.0 == 0.0 && s >= 3600.0 {
                        dom::set_val(&n, &format!("{}", (s / 3600.0) as i64));
                        dom::set_val(&u, "hour");
                    } else {
                        dom::set_val(&n, &format!("{}", s as i64));
                        dom::set_val(&u, "min");
                    }
                }
            }
            "daily" => {
                if let Some(e) = g("time") {
                    dom::set_val(&e, &if util::vstr(&tm, "time").is_empty() { "09:00".into() } else { util::vstr(&tm, "time") });
                }
            }
            "weekly" => {
                if let Some(e) = g("time") {
                    dom::set_val(&e, &if util::vstr(&tm, "time").is_empty() { "09:00".into() } else { util::vstr(&tm, "time") });
                }
                let wd: Vec<f64> = util::varr(&tm, "weekdays")
                    .iter()
                    .map(|x| x.as_f64().unwrap_or(0.0))
                    .collect();
                for cb in dom::qsa_in(&bd, "#ns-wdrow input[type=checkbox]") {
                    let v = dom::val(&cb).parse::<f64>().unwrap_or(0.0);
                    dom::set_checked(&cb, wd.contains(&v));
                }
            }
            "at" => {
                if let Some(e) = g("at") {
                    dom::set_val(&e, &au_rfc_to_local_input(&util::vstr(&tm, "at")));
                }
            }
            "cron" => {
                if let Some(e) = g("cron") {
                    dom::set_val(&e, &util::vstr(&tm, "expression"));
                }
            }
            _ => {}
        }
        let tgt = task.get("target").cloned().unwrap_or(Value::Null);
        let tgt_kind = match tgt {
            Value::Object(_) => util::vstr(&tgt, "kind"),
            _ => util::to_str(&tgt),
        };
        if let Some(e) = g("target") {
            if tgt_kind == "existing" {
                let bound_sid = match tgt.get("session_id").or_else(|| tgt.get("sessionId")) {
                    Some(v) => util::to_str(v),
                    None => String::new(),
                };
                dom::set_val(&e, if bound_sid.is_empty() { "reuse" } else { "existing" });
            } else if tgt_kind == "new_each_time" || tgt_kind == "new" {
                dom::set_val(&e, "new");
            } else {
                dom::set_val(&e, "reuse");
            }
        }
        // 等价于 dispatchEvent(new Event('change'))
        form.sync_kind();
        form.sync_action();
    }

    let done = Rc::new(Cell::new(false));
    let prev_focus = dom::active_element();
    let on_key_holder: Rc<RefCell<Option<Closure<dyn Fn(web_sys::KeyboardEvent)>>>> = Rc::new(RefCell::new(None));

    let finish: Rc<dyn Fn()> = {
        let wrap = wrap.clone();
        let done = done.clone();
        let on_key_holder = on_key_holder.clone();
        let prev_focus = prev_focus.clone();
        Rc::new(move || {
            if done.replace(true) {
                return;
            }
            dom::rm_cls(&wrap, "open");
            dom::body_cls("modal-open", false);
            if let Some(k) = on_key_holder.borrow_mut().take() {
                let _ = dom::doc().remove_event_listener_with_callback("keydown", k.as_ref().unchecked_ref());
            }
            dom::clear_click(&wrap);
            if let Some(pf) = &prev_focus {
                dom::focus(pf);
            }
        })
    };

    let on_key: Closure<dyn Fn(web_sys::KeyboardEvent)> = {
        let finish = finish.clone();
        Closure::new(move |e: web_sys::KeyboardEvent| {
            if e.key() == "Escape" {
                e.prevent_default();
                e.stop_propagation();
                finish();
            }
        })
    };
    let _ = dom::doc().add_event_listener_with_callback_and_bool("keydown", on_key.as_ref().unchecked_ref(), true);
    *on_key_holder.borrow_mut() = Some(on_key);

    {
        let finish = finish.clone();
        let wrap2 = wrap.clone();
        dom::on_click(&wrap, move |ev| {
            if dom::target_el(&ev).as_ref() == Some(&wrap2) {
                finish();
            }
        });
    }
    if let Some(x) = dom::by_id("aum-x") {
        let finish = finish.clone();
        dom::on_click0(&x, move || finish());
    }
    if let Some(c) = dom::by_id("aum-cancel") {
        let finish = finish.clone();
        dom::on_click0(&c, move || finish());
    }

    let form_c = form.clone();
    let task_c = task.clone();
    let finish_c = finish.clone();
    if let Some(btn) = dom::by_id("aum-save") {
        let btn_c = btn.clone();
        dom::on_click(&btn, move |_| {
            let Some(c) = form_c.read_common() else { return };
            dom::set_disabled(&btn_c, true);
            let form_d = form_c.clone();
            let task_d = task_c.clone();
            let finish_d = finish_c.clone();
            let btn_d = btn_c.clone();
            api::spawn(async move {
                let res: Result<Value, String> = if !task_d.is_null() {
                    let mut body = serde_json::json!({
                        "name": c.name,
                        "prompt": c.prompt,
                        "action": if c.is_shell {
                            serde_json::json!({ "kind": "shell", "command": c.command })
                        } else {
                            serde_json::json!({ "kind": "agent" })
                        },
                        "timing": c.timing,
                        "model": if c.is_shell {
                            String::new()
                        } else {
                            form_d.model_sel.as_ref().map(|e| dom::val(e)).unwrap_or_default()
                        }
                    });
                    if c.is_shell {
                        body["command"] = Value::String(c.command.clone());
                    }
                    if !c.is_shell {
                        if c.tgt == "existing" {
                            let bound = match task_d.get("target") {
                                Some(Value::Object(_)) => {
                                    let v = util::vstr(task_d.get("target").unwrap_or(&Value::Null), "session_id");
                                    if v.is_empty() {
                                        util::vstr(task_d.get("target").unwrap_or(&Value::Null), "sessionId")
                                    } else {
                                        v
                                    }
                                }
                                _ => String::new(),
                            };
                            body["target"] = serde_json::json!({
                                "kind": "existing",
                                "session_id": if state::conv_id().is_empty() { bound } else { state::conv_id() }
                            });
                        } else {
                            body["target"] = Value::String(if c.tgt == "new" { "new".into() } else { "reuse".into() });
                        }
                    }
                    let id = util::vstr(&task_d, "id");
                    api::patch(&format!("/schedule/{}", enc(&id)), body).await
                } else {
                    let body = serde_json::json!({
                        "name": c.name,
                        "prompt": c.prompt,
                        "action": if c.is_shell {
                            serde_json::json!({ "kind": "shell", "command": c.command })
                        } else {
                            serde_json::json!({ "kind": "agent" })
                        },
                        "model": if c.is_shell {
                            String::new()
                        } else {
                            form_d.model_sel.as_ref().map(|e| dom::val(e)).unwrap_or_default()
                        },
                        "timing": c.timing,
                        "target": if c.tgt == "existing" {
                            serde_json::json!({ "kind": "existing", "session_id": state::conv_id() })
                        } else {
                            Value::String(c.tgt.clone())
                        },
                        "session_id": state::conv_id()
                    });
                    api::post("/schedule", body).await
                };
                match res {
                    Ok(_) => {
                        ui_kit::toast(&if !task_d.is_null() {
                            i18n::t("auto_saved")
                        } else {
                            i18n::t("auto_created")
                        });
                        finish_d();
                        with_au(|a| a.edit_id = String::new());
                        ui_kit::go_spawn(Some("auto"), true);
                    }
                    Err(e) => ui_kit::toast(&e),
                }
                dom::set_disabled(&btn_d, false);
            });
        });
    }

    dom::body_cls("modal-open", true);
    dom::add_cls(&wrap, "open");
}

// ------------------------------------------------------------------ 插件与技能

/// `renderPluginsPage()` — 插件/技能/技能社区页框架。
pub async fn render_plugins_page() -> String {
    let z = settings::s().lang == "zh";
    let pl = pl();
    let tabs = [
        ("plugins", i18n::t("plugins")),
        ("skills", i18n::t("sk_title")),
        ("hub", i18n::t("s_skhub")),
    ];
    let tabs_html: String = tabs
        .iter()
        .map(|(k, l)| {
            let on = pl.tab == *k;
            format!(
                "<button type=\"button\" role=\"tab\" data-pltab=\"{}\" aria-selected=\"{}\" class=\"{}\">{}</button>",
                k,
                if on { "true" } else { "false" },
                if on { "on" } else { "" },
                util::esc(l)
            )
        })
        .collect();
    format!(
        "<div class=\"plpg\">\
<div class=\"pg-head\"><h2>{}</h2><p>{}</p></div>\
<div class=\"pl-tabs\" role=\"tablist\">{}</div>\
<div class=\"pl-sub\" id=\"pl-sub\"><div class=\"pload\"></div></div>\
</div>",
        util::esc(&i18n::t("plugins")),
        if z {
            "插件、本地技能与技能社区统一在这里管理。插件目录 ~/.parable/plugins，Agent 可用 plugin_create 自建工具和斜杠命令；技能是可复用的工作流（SKILL.md），按需自动调用；技能社区可浏览并一键安装 ClawHub / SkillHub 上的技能。"
        } else {
            "Manage plugins, local skills and the skill community in one place. Plugins live in ~/.parable/plugins — agents can create tools and slash commands with plugin_create. Skills are reusable SKILL.md workflows loaded on demand, and the skill community lets you browse and install skills from ClawHub / SkillHub."
        },
        tabs_html
    )
}

/// `pluginsRowsHtml(plugins)` — 已安装插件列表 HTML。
pub fn plugins_rows_html(plugins: &Value) -> String {
    let z = settings::s().lang == "zh";
    let list = util::varr(plugins, "");
    let rows: String = list
        .iter()
        .map(|p| {
            let src = if util::vstr(p, "source") == "dsh" { "dsh" } else { "manifest" };
            let mut caps: Vec<String> = Vec::new();
            if !util::varr(p, "commands").is_empty() {
                let names: Vec<String> = util::varr(p, "commands")
                    .iter()
                    .map(|c| format!("/{}", util::vstr(c, "name")))
                    .collect();
                caps.push(format!("{} {}", if z { "命令 " } else { "commands " }, names.join(" ")));
            }
            if !util::varr(p, "tools").is_empty() {
                let names: Vec<String> = util::varr(p, "tools").iter().map(|x| util::vstr(x, "name")).collect();
                caps.push(format!("{} {}", if z { "工具 " } else { "tools " }, names.join(" ")));
            }
            if util::vget(p, "prompt").is_string() {
                caps.push(if z { "系统提示词注入" } else { "system prompt injection" }.into());
            }
            if util::truthy(&util::vget(p, "styles")) {
                caps.push(if z { "注入样式" } else { "injects CSS" }.into());
            }
            let decls = util::varr(p, "settings");
            if !decls.is_empty() {
                caps.push(format!("{} {}", if z { "设置项 " } else { "settings " }, decls.len()));
            }
            // 声明式设置：宿主渲染表单，值按插件写到 <plugin>/settings.json。
            let vals = util::vget(p, "settings_values");
            let fields: String = decls
                .iter()
                .map(|s| {
                    let v = vals.get(util::vstr(s, "key").as_str()).cloned().unwrap_or(Value::Null);
                    let lab = format!("<label class=\"plsl\">{}</label>", util::esc(&util::vstr(s, "label").if_empty(&util::vstr(s, "key"))));
                    let input = match util::vstr(s, "kind").as_str() {
                        "bool" => {
                            let on = util::truthy(&v);
                            format!(
                                "<label class=\"tg{}\" data-plset=\"{}\" data-plkind=\"bool\"></label>",
                                if on { " on" } else { "" },
                                util::esc(&util::vstr(s, "key"))
                            )
                        }
                        "select" => {
                            let opts: String = util::varr(s, "options")
                                .iter()
                                .map(|o| {
                                    let ov = util::to_str(o);
                                    format!(
                                        "<option value=\"{}\"{}>{}</option>",
                                        util::esc(&ov),
                                        if util::to_str(&v) == ov { " selected" } else { "" },
                                        util::esc(&ov)
                                    )
                                })
                                .collect();
                            format!(
                                "<select class=\"mp-in\" data-plset=\"{}\" data-plkind=\"select\">{}</select>",
                                util::esc(&util::vstr(s, "key")),
                                opts
                            )
                        }
                        kind => {
                            let ty = if kind == "password" { "password" } else if kind == "number" { "number" } else { "text" };
                            let vv = if v.is_null() { String::new() } else { util::to_str(&v) };
                            format!(
                                "<input class=\"mp-in\" data-plset=\"{}\" data-plkind=\"{}\" type=\"{}\" value=\"{}\" spellcheck=\"false\">",
                                util::esc(&util::vstr(s, "key")),
                                util::esc(kind),
                                ty,
                                util::esc(&vv)
                            )
                        }
                    };
                    let help = match s.get("help") {
                        Some(Value::String(h)) if !h.is_empty() => format!("<div class=\"plsh\">{}</div>", util::esc(h)),
                        _ => String::new(),
                    };
                    format!("<div class=\"plsf\">{}{}{}</div>", lab, input, help)
                })
                .collect();
            let enabled = util::vbool(p, "enabled", false);
            let warn = if util::vstr(p, "source") == "dsh" && !util::vbool(p, "extractable", false) {
                format!("<span class=\"tk-warn\">{}</span>", if z { "含 JS 代码，仅提取声明" } else { "JS code — declarations only" })
            } else {
                String::new()
            };
            format!(
                "<div class=\"taskrow plugrow\" data-id=\"{}\">\
<div class=\"tk-main\">\
<div class=\"tk-top\"><b class=\"tk-name\">{}</b>\
<span class=\"tk-st {}\">{}</span>\
<span class=\"tk-ver\">{} · {}</span>\
</div>\
<div class=\"tk-meta\">{}</div>\
{}{}\
</div>\
<div class=\"tk-acts\">\
<button class=\"btn\" data-act=\"toggle\">{}</button>\
<button class=\"btn\" data-act=\"del\" style=\"color:var(--danger-text);border-color:rgba(192,57,43,.35)\">{}</button>\
{}\
</div></div>",
                util::esc(&util::vstr(p, "id")),
                util::esc(&if util::vstr(p, "name").is_empty() { util::vstr(p, "id") } else { util::vstr(p, "name") }),
                if enabled { "active" } else { "paused" },
                if enabled {
                    if z { "已启用" } else { "Enabled" }
                } else {
                    if z { "已停用" } else { "Disabled" }
                },
                util::esc(&util::vstr(p, "version")),
                src,
                util::esc(&util::vstr(p, "description")),
                if caps.is_empty() { String::new() } else { format!("<div class=\"tk-prompt\">{}</div>", util::esc(&caps.join(" · "))) },
                if fields.is_empty() { String::new() } else { format!("<div class=\"plset\">{}</div>", fields) },
                if enabled { if z { "停用" } else { "Disable" } } else { if z { "启用" } else { "Enable" } },
                if z { "删除" } else { "Delete" },
                warn
            )
        })
        .collect();
    let empty = if z {
        "还没有插件。把插件包放进 ~/.parable/plugins 后点刷新。"
    } else {
        "No plugins yet. Drop a package into ~/.parable/plugins and refresh."
    };
    format!(
        "<div class=\"sksh\"><b>{}</b><em>{}</em><span class=\"fl\"></span>\
<button class=\"ib\" id=\"pl-refresh\" title=\"{}\">{}</button></div>\
<div class=\"skl\">{}</div>",
        if z { "已安装" } else { "Installed" },
        list.len(),
        if z { "重新扫描插件目录" } else { "Rescan the plugin directory" },
        icons::ic("refresh"),
        if rows.is_empty() {
            format!("<div class=\"pempty\">{}</div>", util::esc(empty))
        } else {
            rows
        }
    )
}

/// `bindPluginRows(root)` — 插件行：启用/停用、删除、设置项改动即保存。
pub fn bind_plugin_rows(root: &El) {
    let z = settings::s().lang == "zh";
    for row in dom::qsa_in(root, ".plugrow") {
        let row = row.clone();
        let id = dom::data(&row, "id");
        if let Some(b) = dom::qs_in(&row, "[data-act=\"toggle\"]") {
            let id_c = id.clone();
            dom::on_click0(&b, move || {
                let id2 = id_c.clone();
                api::spawn(async move {
                    if let Err(e) = api::post(&format!("/plugins/{}/toggle", enc(&id2)), serde_json::json!({})).await {
                        ui_kit::toast(&e);
                        return;
                    }
                    // 集成阶段对齐 crate::chat_run::load_plugin_cmds().await
                    let _ = crate::chat_run::load_plugin_cmds().await;
                    ui_kit::go_spawn(Some("plugins"), true);
                });
            });
        }
        if let Some(d) = dom::qs_in(&row, "[data-act=\"del\"]") {
            let id_c = id.clone();
            dom::on_click0(&d, move || {
                let id2 = id_c.clone();
                let msg = format!(
                    "{}{}{}",
                    if z { "删除插件 " } else { "Delete plugin " },
                    id2,
                    if z { "？插件目录和它定义的工具都会被删除。" } else { "? Its directory and tools will be removed." }
                );
                ui_kit::confirm_box_opts(&msg, true, if z { Some("删除") } else { Some("Delete") }, None, move |ok| {
                    if !ok {
                        return;
                    }
                    let id3 = id2.clone();
                    api::spawn(async move {
                        if let Err(e) = api::delete(&format!("/plugins/{}", enc(&id3))).await {
                            ui_kit::toast(&e);
                            return;
                        }
                        let _ = crate::chat_run::load_plugin_cmds().await;
                        ui_kit::go_spawn(Some("plugins"), true);
                    });
                });
            });
        }
        // 设置项：改动即保存（一次提交整行，避免逐键覆盖把其它键写丢）。
        let save_row = {
            let row = row.clone();
            let id = id.clone();
            move || {
                let mut values = serde_json::Map::new();
                for el in dom::qsa_in(&row, "[data-plset]") {
                    let k = dom::data(&el, "plset");
                    let kind = dom::data(&el, "plkind");
                    let v: Value = match kind.as_str() {
                        "bool" => Value::Bool(dom::has_cls(&el, "on")),
                        "number" => {
                            let v = dom::val(&el);
                            if v.is_empty() {
                                Value::from(0)
                            } else {
                                Value::from(v.parse::<f64>().unwrap_or(0.0))
                            }
                        }
                        _ => Value::String(dom::val(&el)),
                    };
                    values.insert(k, v);
                }
                let id2 = id.clone();
                api::spawn(async move {
                    if let Err(e) = api::post(
                        &format!("/plugins/{}/settings", enc(&id2)),
                        serde_json::json!({ "values": Value::Object(values) }),
                    )
                    .await
                    {
                        ui_kit::toast(&e);
                        return;
                    }
                    ui_kit::toast(if z { "已保存" } else { "Saved" });
                });
            }
        };
        for el in dom::qsa_in(&row, "[data-plset]") {
            let kind = dom::data(&el, "plkind");
            let el_c = el.clone();
            if kind == "bool" {
                let save_row = save_row.clone();
                dom::on_click0(&el, move || {
                    dom::cls(&el_c, "on", !dom::has_cls(&el_c, "on"));
                    save_row();
                });
            } else {
                let value = save_row.clone();
                dom::on_change(&el, move |_| value());
            }
        }
    }
    if let Some(r) = dom::qs_in(root, "#pl-refresh") {
        dom::on_click0(&r, || ui_kit::go_spawn(Some("plugins"), true));
    }
}

/// `plMountTab(root)` — 按当前 tab 挂载子页（插件列表 / 技能页 / 技能社区）。
pub async fn pl_mount_tab(root: &El) {
    let Some(sub) = dom::qs_in(root, "#pl-sub") else { return };
    let tab = pl().tab;
    if tab == "skills" {
        // 集成阶段对齐 crate::memory_skills::render_skills_page(&sub, true)
        crate::memory_skills::render_skills_page(&sub, true);
        return;
    }
    if tab == "hub" {
        crate::memory_skills::render_skill_hub_page(&sub, true);
        return;
    }
    dom::html(&sub, "<div class=\"pload\"></div>");
    let plugins: Vec<Value> = match api::get("/plugins").await {
        Ok(res) => util::varr(&res, "plugins"),
        Err(e) => {
            if sub.is_connected() && pl().tab == "plugins" {
                dom::html(&sub, &format!("<div class=\"pempty\">{}</div>", util::esc(&e)));
            }
            return;
        }
    };
    // 切 tab / 切页之后异步返回的旧响应丢弃，避免覆盖当前内容。
    if !sub.is_connected() || pl().tab != "plugins" {
        return;
    }
    dom::html(&sub, &plugins_rows_html(&Value::Array(plugins)));
    bind_plugin_rows(&sub);
}

/// `bindPluginsPage(root)` — tab 切换 + 首次挂载。
pub fn bind_plugins_page(root: &El) {
    for b in dom::qsa_in(root, "[data-pltab]") {
        let b2 = b.clone();
        let root_c = root.clone();
        dom::on_click0(&b, move || {
            let k = dom::data(&b2, "pltab");
            if pl().tab == k {
                return;
            }
            with_pl(|p| p.tab = k);
            for x in dom::qsa_in(&root_c, "[data-pltab]") {
                let on = dom::data(&x, "pltab") == pl().tab;
                dom::cls(&x, "on", on);
                dom::attr(&x, "aria-selected", if on { "true" } else { "false" });
            }
            let root2 = root_c.clone();
            api::spawn(async move { pl_mount_tab(&root2).await });
        });
    }
    let root_c = root.clone();
    api::spawn(async move { pl_mount_tab(&root_c).await });
}

/// 模块 init（旧 JS 本区间无顶层可执行语句）。
pub fn init() {}

// ------------------------------------------------------------------ 小扩展

trait StrIfEmpty {
    fn if_empty(&self, fallback: &str) -> String;
}
impl StrIfEmpty for String {
    fn if_empty(&self, fallback: &str) -> String {
        if self.is_empty() { fallback.to_string() } else { self.clone() }
    }
}
