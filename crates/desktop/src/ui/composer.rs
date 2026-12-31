//! Composer card: attachment chips + drop/upload, multiline input, model selector, permission
//! pills, thinking level, plan-mode toggle, send / stop button.
//!
//! Keyboard: Enter sends (Shift+Enter newline, Ctrl+Enter also sends); the send is suppressed
//! while the IME is composing a candidate.

use crate::events;
use crate::i18n::{t, t_or};
use crate::net;
use crate::state::*;
use crate::theme::Palette;
use crate::ui::widgets;
use crate::util::*;
use egui::{Align, CornerRadius, Layout, Margin, RichText, Stroke, Ui};
use serde_json::{json, Value};

// ------------------------------------------------------------------ attachment upload

/// Read a file from disk and upload it via `POST /api/attachments`; pushes the `Att` on success.
fn upload_path(path: std::path::PathBuf) {
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    net::spawn(async move {
        match std::fs::read(&path) {
            Ok(bytes) => match net::upload_attachment(&name, bytes).await {
                Ok(resp) => with_mut(|st| st.atts.push(Att::from_json(&resp))),
                Err(e) => with_mut(|st| st.toast_err(format!("upload: {}", e))),
            },
            Err(e) => with_mut(|st| st.toast_err(format!("read {}: {}", name, e))),
        }
        net::repaint();
    });
}

/// Blocking native file picker on a dedicated thread, then upload the picked files.
fn pick_files() {
    std::thread::spawn(|| {
        if let Some(files) = rfd::FileDialog::new().pick_files() {
            for path in files {
                upload_path(path);
            }
        }
    });
}

// ------------------------------------------------------------------ helpers

fn perm_label(mode: &str) -> String {
    match mode {
        "ws" => t("p_ws"),
        "full" => t("p_full"),
        _ => t("p_ask"),
    }
}

fn think_label(lvl: u32) -> String {
    let zh = crate::i18n::is_zh();
    match lvl {
        1 => if zh { "低" } else { "Low" }.into(),
        2 => if zh { "中" } else { "Mid" }.into(),
        3 => if zh { "高" } else { "High" }.into(),
        _ => if zh { "关闭" } else { "Off" }.into(),
    }
}

fn model_label_full(m: &Value) -> String {
    let label = vstr(m, "label");
    let provider = vstr(m, "provider");
    if label.is_empty() {
        vstr(m, "value")
    } else if provider.is_empty() {
        label
    } else {
        format!("{} · {}", provider, label)
    }
}

pub fn render(ui: &mut Ui, p: &Palette) {
    let g = crate::state::guard();
    let models = g.models.clone();
    let mut model_sel = g.model_sel.clone();
    let perm_mode = g.perm_mode.clone();
    let think_lvl = g.think_lvl;
    let plan_mode = g.plan_mode;
    let busy = g.busy;
    let atts = g.atts.clone();
    let input_len = g.input.chars().count();
    let can_send = !g.input.trim().is_empty() || !g.atts.is_empty();
    let need_focus = g.focus_input;
    let model_thinks = model_thinking(&models, &model_sel);
    drop(g);

    egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0, p.card_border))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            // ---- attachment chips row
            if !atts.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    for att in &atts {
                        let icon = if att.kind == "image" { "🖼" } else { "📄" };
                        let size = if att.size > 0 {
                            format!(" ({})", fmt_big(att.size as f64))
                        } else {
                            String::new()
                        };
                        widgets::chip(
                            ui,
                            &format!("{} {}{}", icon, att.name, size),
                            p.code_bg,
                            ui.visuals().text_color(),
                        );
                        let remove = ui.small_button("✕");
                        if remove.clicked() {
                            let id = att.path.clone();
                            with_mut(|st| st.atts.retain(|a| a.path != id));
                        }
                    }
                    let add = ui.small_button(format!("＋ {}", t_or("add_att", "附件", "Attach")));
                    if add.clicked() {
                        pick_files();
                    }
                });
                ui.add_space(6.0);
            } else {
                // Keep the add-attachment affordance above the text field.
                // (Fixed-height row: a bare right_to_left(Center) layout would swallow the
                // whole remaining height and stretch the composer card over the chat area.)
                widgets::right_row(ui, |ui| {
                    if ui.small_button(format!("＋ {}", t_or("add_att", "附件", "Attach"))).clicked() {
                        pick_files();
                    }
                });
            }

            // ---- main input
            let resp = {
                let mut g = crate::state::guard();
                ui.add(
                    egui::TextEdit::multiline(&mut g.input)
                        .desired_rows(2)
                        .desired_width(f32::INFINITY)
                        .hint_text(&t("ph2"))
                        .margin(Margin::symmetric(8, 6)),
                )
            };
            if need_focus {
                with_mut(|st| st.focus_input = false);
                resp.request_focus();
            }

            // ---- drop files onto the composer (native: read bytes from the dropped handle)
            let dropped = ui.ctx().input(|i| i.raw.dropped_files.clone());
            if !dropped.is_empty() {
                for f in dropped {
                    match f.bytes() {
                        Ok(bytes) => {
                            let name = f
                                .path()
                                .file_name()
                                .map(|s| s.to_string_lossy().to_string())
                                .unwrap_or_else(|| "attachment".into());
                            net::spawn(async move {
                                match net::upload_attachment(&name, bytes).await {
                                    Ok(resp) => with_mut(|st| st.atts.push(Att::from_json(&resp))),
                                    Err(e) => with_mut(|st| st.toast_err(format!("upload: {}", e))),
                                }
                                net::repaint();
                            });
                        }
                        Err(e) => with_mut(|st| st.toast_err(format!("drop: {}", e))),
                    }
                }
            }

            // Enter sends (Shift+Enter newline, Ctrl+Enter also sends). IME composition
            // (a non-empty preedit in the same frame) must NOT trigger the send.
            let composing = ui.ctx().input(|i| {
                i.events.iter().any(|e| {
                    matches!(e, egui::Event::Ime(egui::ImeEvent::Preedit { text, .. }) if !text.is_empty())
                })
            });
            let enter = ui.ctx().input(|i| {
                i.key_pressed(egui::Key::Enter) && !i.modifiers.shift && !i.modifiers.ctrl
            });
            let ctrl_enter = ui.ctx().input(|i| {
                i.key_pressed(egui::Key::Enter) && i.modifiers.ctrl
            });
            if resp.has_focus() && !composing && (enter || ctrl_enter) {
                events::send_current();
            }

            // ---- bottom tool row
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                // model selector
                let model_text = model_label_full(
                    models.iter().find(|m| vstr(m, "value") == model_sel).unwrap_or(&json!({})),
                );
                let combo = egui::ComboBox::from_id_salt("composer_model")
                    .selected_text(if model_text.is_empty() { t_or("model", "模型", "Model") } else { model_text })
                    .width(220.0);
                combo.show_ui(ui, |ui| {
                    for m in &models {
                        let val = vstr(m, "value");
                        let mut badges = String::new();
                        if vbool(m, "vision") {
                            badges.push_str(" 👁");
                        }
                        if vbool(m, "thinking") {
                            badges.push_str(" 💭");
                        }
                        let ctx = vu64(m, "context");
                        if ctx > 0 {
                            badges.push_str(&format!(" ·{}", fmt_big(ctx as f64)));
                        }
                        let label = format!("{}{}", model_label_full(m), badges);
                        let resp = ui.selectable_value(&mut model_sel, val.clone(), label);
                        if resp.clicked() {
                            with_mut(|st| {
                                st.model_sel = val.clone();
                                st.set_pref("model_sel", json!(val));
                            });
                            events::patch_config(json!({"model": val}));
                        }
                    }
                });

                // permission mode pills
                for mode in ["ask", "ws", "full"] {
                    let active = perm_mode == mode;
                    if widgets::pill(ui, &perm_label(mode), active, p.accent).clicked() {
                        with_mut(|st| {
                            st.perm_mode = mode.into();
                            st.set_pref("perm_mode", json!(mode));
                        });
                    }
                }

                // thinking level (only when the selected model advertises thinking)
                if model_thinks {
                    ui.add_space(4.0);
                    for lvl in 0..=3u32 {
                        let active = think_lvl == lvl;
                        if widgets::pill(ui, &think_label(lvl), active, p.accent).clicked() {
                            with_mut(|st| {
                                st.think_lvl = lvl;
                                st.set_pref("think_lvl", json!(lvl));
                            });
                        }
                    }
                }

                // plan mode toggle
                let plan = widgets::pill(ui, &t("plan_mode"), plan_mode, p.accent);
                if plan.clicked() {
                    with_mut(|st| st.plan_mode = !st.plan_mode);
                }

                // right side: char count + send/stop
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if busy {
                        let stop_label = format!("■ {}", t_or("stop", "停止", "Stop"));
                        if ui.button(RichText::new(stop_label).color(p.err).strong()).clicked() {
                            events::interrupt();
                        }
                    } else {
                        let send_label = format!("➤ {}", t_or("send", "发送", "Send"));
                        let send = ui.add_enabled(
                            can_send,
                            egui::Button::new(RichText::new(send_label).strong()),
                        );
                        if send.clicked() {
                            events::send_current();
                        }
                    }
                    ui.add_space(6.0);
                    let hint = t_or("cmd_k_hint", "Ctrl+K", "Ctrl+K");
                    ui.add(egui::Label::new(RichText::new(hint).size(11.0).color(p.muted)));
                    ui.add_space(4.0);
                    ui.add(
                        egui::Label::new(RichText::new(input_len.to_string()).size(11.0).color(p.muted)),
                    );
                });
            });
        });
}
