//! Permission approvals, ask-user questions and the plan review bar.
//!
//! All backend traffic goes through `crate::net::spawn`; state snapshots are cloned
//! before the UI lock is released.

use crate::events;
use crate::i18n::{t, t_or};
use crate::net;
use crate::state::{with, with_mut};
use crate::theme::Palette;
use crate::util::{vbool, vnum, varr, vstr};
use egui::{Margin, RichText};
use serde_json::{json, Value};

// ------------------------------------------------------------------ permissions

/// Render pending permission prompts (first one detailed, rest summarized).
pub fn render_perms(ui: &mut egui::Ui, p: &Palette) {
    let asks = with(|st| st.perm_asks.clone());
    if asks.is_empty() {
        return;
    }
    let cur_sid = with(|st| st.current_sid.clone());
    let rest = asks.len().saturating_sub(1);
    let v = &asks[0];

    let call_id = vstr(v, "callId");
    let tool = vstr(v, "tool");
    let path = vstr(v, "path");
    let risk = vstr(v, "risk").to_lowercase();
    let reason = vstr(v, "reason");
    let sid = vstr(v, "sessionId");
    let cross = !cur_sid.is_empty() && !sid.is_empty() && sid != cur_sid;

    let risk_color = match risk.as_str() {
        "shell" | "exec" | "danger" | "network" => p.err,
        "write" | "delete" => p.warn,
        _ => p.muted,
    };

    crate::ui::widgets::card(ui, p.card, p.card_border, |ui| {
        ui.horizontal(|ui| {
            ui.add(egui::Label::new(RichText::new(t_or("perm_title", "需要你的授权", "Permission requested")).strong().size(13.0)));
            if !tool.is_empty() {
                crate::ui::widgets::chip(ui, &tool, p.card_border, ui.visuals().text_color());
            }
            if !risk.is_empty() {
                crate::ui::widgets::badge(ui, &risk, risk_color);
            }
            if cross {
                let short: String = sid.chars().take(8).collect();
                crate::ui::widgets::badge(ui, &short, p.muted);
            }
        });

        if !reason.is_empty() {
            ui.add(egui::Label::new(RichText::new(reason).size(12.5).color(p.muted)).wrap());
        }
        if !path.is_empty() {
            let full = path.clone();
            ui.add(
                egui::Label::new(RichText::new(path).monospace().size(12.0).color(p.muted)).truncate(),
            )
            .on_hover_text(full);
        }

        if let Some(d) = v.get("diffPreview") {
            let dtext = match d {
                Value::String(s) => s.clone(),
                Value::Null => String::new(),
                other => other.to_string(),
            };
            if !dtext.is_empty() {
                egui::Frame::new()
                    .fill(p.code_bg)
                    .corner_radius(egui::CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(10, 6))
                    .show(ui, |ui| {
                        ui.add(egui::Label::new(RichText::new(dtext).monospace().size(11.5)).wrap());
                    });
            }
        }

        ui.horizontal(|ui| {
            if ui.button(t("a1")).clicked() {
                events::answer_permission(&call_id, "once");
            }
            if ui.button(t("aa")).clicked() {
                events::answer_permission(&call_id, "always");
            }
            if ui
                .button(RichText::new(t("dy")).color(p.err))
                .clicked()
            {
                events::answer_permission(&call_id, "deny");
            }
            if rest > 0 {
                ui.add(
                    egui::Label::new(
                        RichText::new(t_or("more_perms", "还有 {n} 个待处理", "{n} more pending")
                            .replace("{n}", &rest.to_string()))
                        .size(11.5)
                        .color(p.muted),
                    ),
                );
            }
        });
    });
}

// ------------------------------------------------------------------ ask question

/// Render the active ask-user question card.
pub fn render_ask(ui: &mut egui::Ui, p: &Palette) {
    let ask = with(|st| st.ask.clone());
    let Some(a) = ask else { return };

    crate::ui::widgets::card(ui, p.card, p.accent, |ui| {
        let key = ui.make_persistent_id(("ask_input", a.call_id.as_str()));
        ui.add(egui::Label::new(RichText::new(t("q_wait")).strong().size(13.0)));
        if !a.question.is_empty() {
            ui.add(egui::Label::new(RichText::new(a.question.as_str()).size(13.0)).wrap());
        }

        for opt in &a.options {
            if ui.button(opt.as_str()).clicked() {
                events::answer_question(&a.call_id, opt);
            }
        }

        let mut text = ui.ctx().data_mut(|d| d.get_temp_mut_or(key, String::new()).clone());
        crate::ui::widgets::input_single(ui, &mut text, &t("q_hint"));
        ui.ctx().data_mut(|d| d.insert_temp(key, text.clone()));

        if ui.button(t("send_answer")).clicked() {
            let val = text.trim().to_string();
            if val.is_empty() {
                with_mut(|st| st.toast_err(t("q_need")));
            } else {
                events::answer_question(&a.call_id, &val);
            }
        }
    });
}

// ------------------------------------------------------------------ plan review

/// Render the plan review card (approve / request changes / exit plan mode).
pub fn render_plan(_ctx: &egui::Context, ui: &mut egui::Ui, p: &Palette) {
    let (plan, sid) = with(|st| (st.plan.clone(), st.current_sid.clone()));
    if plan.is_null() {
        return;
    }
    let versions = varr(&plan, "versions");
    let active = vbool(&plan, "active");
    if !active && versions.is_empty() {
        return;
    }
    if sid.is_empty() {
        return;
    }

    let cur_idx = (vnum(&plan, "current") as usize)
        .min(versions.len().saturating_sub(1))
        .max(0);
    let sel_key = ui.make_persistent_id(("plan_ver", sid.as_str()));
    let sel: u32 = ui.ctx().data_mut(|d| *d.get_temp_mut_or(sel_key, cur_idx as u32));
    let sel_idx = (sel as usize).min(versions.len().saturating_sub(1)).max(0);

    let cur = versions.get(sel_idx).cloned().unwrap_or(Value::Null);
    let cur_markdown = vstr(&cur, "markdown");
    let status = vstr(&cur, "status");
    let feedback = vstr(&cur, "feedback");

    let changes_key = ui.make_persistent_id(("plan_changes_open", sid.as_str()));
    let changes_open = ui.ctx().data_mut(|d| *d.get_temp_mut_or(changes_key, false));
    let feedback_key = ui.make_persistent_id(("plan_feedback", sid.as_str()));
    let mut feedback_text = ui.ctx().data_mut(|d| d.get_temp_mut_or(feedback_key, String::new()).clone());

    crate::ui::widgets::card(ui, p.card, p.accent, |ui| {
        ui.horizontal(|ui| {
            ui.add(egui::Label::new(RichText::new(t("plan_title")).strong().size(13.0)));
            for (i, v) in versions.iter().enumerate() {
                let ver = vstr(v, "version");
                let on = i == sel_idx;
                if crate::ui::widgets::pill(ui, &format!("v{}", ver), on, p.accent).clicked() {
                    ui.ctx().data_mut(|d| d.insert_temp(sel_key, i as u32));
                }
            }
            if !status.is_empty() {
                let (label, color) = plan_badge(&status, p);
                crate::ui::widgets::badge(ui, &label, color);
            }
        });

        egui::ScrollArea::vertical()
            .id_salt("plan_md_body")
            .max_height(260.0)
            .show(ui, |ui| {
                if !cur_markdown.is_empty() {
                    crate::ui::markdown::render(ui, &cur_markdown, p);
                }
            });

        if status == "changes_requested" && !feedback.is_empty() {
            ui.add(egui::Label::new(RichText::new(feedback).color(p.warn).size(12.0)).wrap());
        }

        let can_review = status != "approved";
        ui.horizontal(|ui| {
            if can_review {
                if ui.button(RichText::new(t("plan_approve")).strong()).clicked() {
                    plan_approve(&sid);
                }
                if ui.button(t("plan_changes_btn")).clicked() {
                    ui.ctx().data_mut(|d| d.insert_temp(changes_key, !changes_open));
                }
            }
            if ui.button(t("plan_exit")).clicked() {
                plan_exit(&sid);
            }
        });

        if changes_open {
            ui.add(
                egui::TextEdit::multiline(&mut feedback_text)
                    .desired_rows(3)
                    .desired_width(f32::INFINITY)
                    .margin(Margin::symmetric(8, 6)),
            );
            ui.ctx().data_mut(|d| d.insert_temp(feedback_key, feedback_text.clone()));
            let can_submit = feedback_text.trim().is_empty();
            if ui
                .add_enabled(!can_submit, egui::Button::new(t("send_answer")))
                .clicked()
            {
                if !can_submit {
                    plan_changes(&sid, feedback_text.trim().to_string());
                }
            }
        }
    });
}

fn plan_badge(status: &str, p: &Palette) -> (String, egui::Color32) {
    match status {
        "approved" => (t("plan_approved"), p.ok),
        "changes_requested" => (t("plan_changes"), p.warn),
        _ => (t("plan_pending"), p.muted),
    }
}

// ------------------------------------------------------------------ API calls

fn plan_approve(sid: &str) {
    let sid = sid.to_string();
    net::spawn(async move {
        match net::post(&format!("/api/sessions/{}/plan/approve", sid), json!({})).await {
            Ok(_) => {
                events::load_plan();
                with_mut(|st| st.toast_ok(t_or("plan_approved", "已批准", "Approved")));
            }
            Err(e) => with_mut(|st| st.toast_err(format!("plan: {}", e))),
        }
    });
}

fn plan_changes(sid: &str, feedback: String) {
    let sid = sid.to_string();
    net::spawn(async move {
        match net::post(&format!("/api/sessions/{}/plan/changes", sid), json!({"feedback": feedback})).await {
            Ok(_) => {
                events::load_plan();
                with_mut(|st| st.toast(t_or("plan_changes_sent", "修改意见已提交", "Feedback sent")));
            }
            Err(e) => with_mut(|st| st.toast_err(format!("plan: {}", e))),
        }
    });
}

fn plan_exit(sid: &str) {
    let sid = sid.to_string();
    net::spawn(async move {
        match net::post(&format!("/api/sessions/{}/plan/exit", sid), json!({})).await {
            Ok(_) => {
                events::load_plan();
                with_mut(|st| st.toast(t_or("plan_exited", "已退出计划模式", "Exited plan mode")));
            }
            Err(e) => with_mut(|st| st.toast_err(format!("plan: {}", e))),
        }
    });
}
