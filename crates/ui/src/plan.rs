//! 计划模式审阅面板（legacy-js.txt 25551–25660）。
//!
//! 旧全局：`PLAN`（当前计划对象）、`PLAN_VER`（选中版本号）、`PLAN_OPEN`（面板开合）。
//! 跨模块状态走 `crate::state`（当前会话）；markdown 正文复用 `crate::md`。

use crate::api;
use crate::dom;
use crate::i18n;
use crate::state;
use crate::ui_kit;
use crate::util::{esc, vnum, vstr, varr};
use serde_json::{json, Value};

// ------------------------------------------------------------------ 顶层状态

crate::gcell!(plan_data: Option<Value> = None);
crate::gcell!(plan_ver_sel: Option<Value> = None);
crate::gcell!(plan_open_flag: bool = false);

// ------------------------------------------------------------------ 状态读取

/// `planCurrent()` — 选中版本（默认当前版本；`PLAN_VER` 命中时切到对应版本）。
pub fn plan_current() -> Option<Value> {
    let p = plan_data()?;
    let versions = varr(&p, "versions");
    if versions.is_empty() {
        return None;
    }
    let mut idx = vnum(&p, "current", 0.0) as usize;
    let ver = plan_ver_sel();
    if ver.is_some() {
        if let Some(f) = versions.iter().position(|v| v.get("version") == ver.as_ref()) {
            idx = f;
        }
    }
    let cur = versions
        .get(idx)
        .cloned()
        .or_else(|| versions.first().cloned())
        .unwrap_or(Value::Null);
    if cur.is_null() {
        None
    } else {
        Some(cur)
    }
}

/// `planHasData()` — 是否存在计划版本。
pub fn plan_has_data() -> bool {
    plan_data().map(|p| !varr(&p, "versions").is_empty()).unwrap_or(false)
}

/// `planBadgeText(status)` — 状态徽标文案。
pub fn plan_badge_text(status: &str) -> String {
    match status {
        "approved" => i18n::t("plan_approved"),
        "changes_requested" => i18n::t("plan_changes"),
        _ => i18n::t("plan_pending"),
    }
}

/// `PLAN_OPEN` 读取（事件回调侧使用）。
pub fn plan_open() -> bool {
    plan_open_flag()
}

/// 事件回调侧写入 PLAN（`res.plan`，Null 视为无计划）。
pub fn set_plan(v: Value) {
    with_plan_data(|p| *p = if v.is_null() { None } else { Some(v) });
}

/// 事件回调侧写入选中版本号（`None` = 回到默认版本）。
pub fn set_plan_ver(v: Option<Value>) {
    with_plan_ver_sel(|c| *c = v);
}

// ------------------------------------------------------------------ 数据加载

/// `loadPlan()` — 拉取当前会话的计划草稿并刷新面板。
pub async fn load_plan() {
    let id = state::conv_id();
    if id.is_empty() {
        set_plan(Value::Null);
        set_plan_ver(None);
        render_plan();
        return;
    }
    match api::get(&format!("/sessions/{id}/plan")).await {
        Ok(res) => {
            let pl = res.get("plan").cloned().unwrap_or(Value::Null);
            set_plan(pl);
            set_plan_ver(None);
        }
        Err(_) => set_plan(Value::Null),
    }
    render_plan();
}

// ------------------------------------------------------------------ 渲染

/// `renderPlan()` — 重绘计划面板（版本行 / 正文 / 徽标 / 修改意见 / 操作按钮）。
pub fn render_plan() {
    let Some(_panel) = dom::by_id("planpanel") else { return };
    let Some(body) = dom::by_id("plan-body") else { return };
    let badge = dom::by_id("plan-badge");
    let btn = dom::by_id("plan-btn");

    let has = plan_has_data();
    if let Some(b) = &btn {
        dom::set_hidden(b, !has);
    }

    if !has {
        dom::html(
            &body,
            &format!("<div class=\"plan-empty\">{}</div>", esc(&i18n::t("plan_empty"))),
        );
        if let Some(b) = &badge {
            dom::set_hidden(b, true);
        }
        if let Some(v) = dom::by_id("plan-versions") {
            dom::set_hidden(&v, true);
        }
        if let Some(f) = dom::by_id("plan-feedback") {
            dom::set_hidden(&f, true);
        }
        return;
    }

    let Some(cur) = plan_current() else { return };
    let versions = plan_data().map(|p| varr(&p, "versions")).unwrap_or_default();
    let status = vstr(&cur, "status");

    // 版本切换行（仅一个版本时隐藏）
    let vrow = dom::by_id("plan-versions");
    if let Some(vrow) = &vrow {
        dom::set_hidden(vrow, versions.len() <= 1);
        let mut html = String::new();
        for v in &versions {
            let on = if v.get("version") == cur.get("version") { " on" } else { "" };
            let ver = vstr(v, "version");
            html.push_str(&format!(
                "<button class=\"plan-ver{}\" data-v=\"{}\">{} {}</button>",
                on,
                esc(&ver),
                i18n::t("plan_version"),
                esc(&ver)
            ));
        }
        dom::html(vrow, &html);
        for b in dom::qsa_in(vrow, ".plan-ver") {
            let b2 = b.clone();
            dom::on_click(&b, move |_ev| {
                let ds = dom::data(&b2, "v");
                let ver = match ds.parse::<f64>() {
                    Ok(n) => Value::Number(serde_json::Number::from_f64(n).unwrap_or(0.into())),
                    Err(_) => Value::String(ds),
                };
                set_plan_ver(Some(ver));
                render_plan();
            });
        }
    }

    // 计划正文（复用对话 markdown 渲染）
    dom::html(&body, "");
    crate::md::render_blocks(&body, &vstr(&cur, "markdown"));

    // 状态徽标
    if let Some(b) = &badge {
        dom::set_hidden(b, false);
        let _ = b.set_attribute("class", &format!("plan-badge {}", status));
        dom::text(b, &plan_badge_text(&status));
    }

    // 修改意见（仅 changes_requested 且有 feedback 时展示）
    let fb = dom::by_id("plan-feedback");
    if let Some(fb) = &fb {
        let feedback = vstr(&cur, "feedback");
        if status == "changes_requested" && !feedback.is_empty() {
            dom::set_hidden(fb, false);
            if let Some(t) = dom::by_id("plan-feedback-text") {
                dom::text(&t, &feedback);
            }
        } else {
            dom::set_hidden(fb, true);
        }
    }

    // 操作按钮：仅待批准版本可批准 / 要求修改
    let pending = status == "pending";
    if let Some(a) = dom::by_id("plan-approve") {
        dom::style(&a, "display", if pending { "" } else { "none" });
    }
    if let Some(c) = dom::by_id("plan-changes-btn") {
        dom::style(&c, "display", if pending { "" } else { "none" });
    }
    if let Some(s) = dom::by_id("plan-changes-send") {
        dom::set_hidden(&s, true);
    }
    if let Some(i) = dom::by_id("plan-feedback-in") {
        dom::set_hidden(&i, true);
    }
}

// ------------------------------------------------------------------ 开合

/// `planApplyOpen()` — 按 `PLAN_OPEN` 同步面板显隐 / body 类 / 按钮态。
pub fn plan_apply_open() {
    let open = plan_open_flag();
    if let Some(panel) = dom::by_id("planpanel") {
        dom::set_hidden(&panel, !open);
    }
    dom::body_cls("plan-open", open);
    if let Some(btn) = dom::by_id("plan-btn") {
        dom::cls(&btn, "on", open);
        dom::attr(&btn, "aria-expanded", &open.to_string());
    }
}

/// `openPlan()`。
pub fn open_plan() {
    set_plan_open_flag(true);
    plan_apply_open();
    render_plan();
}

/// `closePlan()`。
pub fn close_plan() {
    set_plan_open_flag(false);
    plan_apply_open();
}

// ------------------------------------------------------------------ 操作

/// `planApprove()` — 批准当前计划。
pub async fn plan_approve() {
    let id = state::conv_id();
    if id.is_empty() {
        return;
    }
    match api::post(&format!("/sessions/{id}/plan/approve"), json!({})).await {
        Ok(res) => {
            if let Some(pl) = res.get("plan") {
                set_plan(pl.clone());
            }
            set_plan_ver(None);
            render_plan();
        }
        Err(e) => ui_kit::toast(&e),
    }
}

/// `planSubmitChanges()` — 提交修改意见。
pub async fn plan_submit_changes() {
    let inp = dom::by_id("plan-feedback-in");
    let feedback = inp
        .as_ref()
        .map(|i| dom::val(i).trim().to_string())
        .unwrap_or_default();
    if feedback.is_empty() {
        ui_kit::toast(&i18n::t("plan_feedback_ph"));
        return;
    }
    let id = state::conv_id();
    if id.is_empty() {
        return;
    }
    match api::post(&format!("/sessions/{id}/plan/changes"), json!({ "feedback": feedback })).await {
        Ok(res) => {
            if let Some(pl) = res.get("plan") {
                set_plan(pl.clone());
            }
            set_plan_ver(None);
            if let Some(i) = &inp {
                dom::set_val(i, "");
            }
            render_plan();
        }
        Err(e) => ui_kit::toast(&e),
    }
}

/// `planExitPlan()` — 退出计划模式。
pub async fn plan_exit_plan() {
    let id = state::conv_id();
    if id.is_empty() {
        return;
    }
    match api::post(&format!("/sessions/{id}/plan/exit"), json!({})).await {
        Ok(res) => {
            if let Some(pl) = res.get("plan") {
                set_plan(pl.clone());
            }
            set_plan_ver(None);
            render_plan();
        }
        Err(e) => ui_kit::toast(&e),
    }
}

// ------------------------------------------------------------------ 事件绑定（旧顶层语句）

pub fn init() {
    if let Some(btn) = dom::by_id("plan-btn") {
        dom::on_click(&btn, move |_ev| {
            if plan_open_flag() {
                close_plan();
            } else {
                open_plan();
            }
        });
    }
    if let Some(x) = dom::by_id("plan-x") {
        dom::on_click0(&x, close_plan);
    }
    if let Some(a) = dom::by_id("plan-approve") {
        dom::on_click0(&a, || api::spawn(async move { plan_approve().await }));
    }
    if let Some(b) = dom::by_id("plan-changes-btn") {
        dom::on_click0(&b, || {
            let Some(inp) = dom::by_id("plan-feedback-in") else { return };
            let Some(send) = dom::by_id("plan-changes-send") else { return };
            let show = dom::is_hidden(&inp);
            dom::set_hidden(&inp, !show);
            dom::set_hidden(&send, !show);
            if show {
                dom::focus(&inp);
            }
        });
    }
    if let Some(s) = dom::by_id("plan-changes-send") {
        dom::on_click0(&s, || api::spawn(async move { plan_submit_changes().await }));
    }
    if let Some(i) = dom::by_id("plan-feedback-in") {
        dom::on_keydown(&i, |e| {
            if e.key() == "Enter" && (e.meta_key() || e.ctrl_key()) {
                api::spawn(async move { plan_submit_changes().await });
            }
        });
    }
    if let Some(x) = dom::by_id("plan-exit") {
        dom::on_click0(&x, || api::spawn(async move { plan_exit_plan().await }));
    }
}
