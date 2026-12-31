//! Chat page: session header, composer / permission / question / plan bottom bars,
//! and the scrollable message flow.
//!
//! Layout follows `README.md` §4.2: the composer bar is opened first (bottom-most),
//! then the plan / ask / permission bars stack above it; the remaining area holds
//! the message `ScrollArea`.

use crate::events;
use crate::i18n::{t, t_arr, t_or};
use crate::state::{with, with_mut, Role};
use crate::theme::Palette;
use crate::util::{fmt_ago, vbool, vstr, vstr_or, varr, vu64};
use egui::{Align, Layout, RichText, Sense};

/// Top-level chat page rendered inside the central panel.
pub fn page(ui: &mut egui::Ui, p: &Palette) {
    // Snapshot everything we need up front; the lock is held only briefly.
    let (title, workspace, plan_mode, busy, sid, item_count, pending, streaming_empty) =
        with(|st| {
            let streaming_empty = matches!(
                st.items.last(),
                Some(it) if it.role == Role::Assistant
                    && it.streaming
                    && it.blocks.is_empty()
            );
            (
                st.title.clone(),
                st.workspace.clone(),
                st.plan_mode,
                st.busy,
                st.current_sid.clone(),
                st.items.len(),
                st.pending.clone(),
                streaming_empty,
            )
        });

    // ---- header row -------------------------------------------------------
    ui.horizontal(|ui| {
        let head = if title.is_empty() {
            t_or("new_chat", "新对话", "New conversation")
        } else {
            title.clone()
        };
        ui.add(egui::Label::new(RichText::new(head).strong().size(15.0)).truncate());
        if !workspace.is_empty() {
            let name = std::path::Path::new(&workspace)
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| workspace.clone());
            ui.add(
                egui::Label::new(RichText::new(format!("📁 {}", name)).size(12.0).color(p.muted))
                    .truncate(),
            )
            .on_hover_text(&workspace);
        }
        if plan_mode {
            crate::ui::widgets::chip(ui, &t("plan_mode"), p.card_border, p.accent);
        }
        if item_count > 0 {
            let count_label = t_or("msg_count", "{n} 条消息", "{n} messages")
                .replace("{n}", &item_count.to_string());
            ui.add(
                egui::Label::new(RichText::new(count_label).size(11.5).color(p.muted)).truncate(),
            );
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if busy {
                if ui
                    .button(RichText::new("■ ").size(13.0).color(p.err))
                    .on_hover_text(t_or("stop", "停止", "Stop"))
                    .clicked()
                {
                    events::interrupt();
                }
            }
            if ui
                .small_button(t("refresh"))
                .on_hover_text(t_or("refresh", "刷新", "Refresh"))
                .clicked()
            {
                events::load_plan();
                events::reload_messages(&sid);
            }
        });
    });
    ui.add_space(4.0);

    // ---- fixed bottom bars (opened bottom-most first) --------------------
    let ctx = ui.ctx().clone();

    // Composer bar always fixed at the bottom.
    egui::Panel::bottom("composer_bar")
        .frame(egui::Frame::NONE)
        .show(ui, |ui| {
            crate::ui::composer::render(ui, p);
        });

    // Permission prompts (rendered below the ask / plan bars).
    let has_perms = with(|st| !st.perm_asks.is_empty());
    if has_perms {
        egui::Panel::bottom("perm_bar")
            .frame(egui::Frame::NONE)
            .show(ui, |ui| crate::ui::chat_perm::render_perms(ui, p));
    }

    // Ask-user question bar.
    let has_ask = with(|st| st.ask.is_some());
    if has_ask {
        egui::Panel::bottom("ask_bar")
            .frame(egui::Frame::NONE)
            .show(ui, |ui| crate::ui::chat_perm::render_ask(ui, p));
    }

    // Plan review bar.
    if has_plan_state() {
        egui::Panel::bottom("plan_bar")
            .frame(egui::Frame::NONE)
            .show(ui, |ui| crate::ui::chat_perm::render_plan(&ctx, ui, p));
    }

    // ---- scrollable message flow -----------------------------------------
    egui::ScrollArea::vertical()
        .id_salt("chat_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if item_count == 0 && pending.is_empty() {
                render_welcome(ui, p);
            } else {
                let items = with(|st| st.items.clone());
                for (idx, item) in items.iter().enumerate() {
                    crate::ui::chat_msg::render_item(ui, item, idx, p);
                }

                // Streaming assistant turn that has not produced any block yet.
                if busy && streaming_empty {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.add(egui::Label::new(
                            RichText::new(t("thinking")).size(13.0).color(p.muted),
                        ));
                    });
                }

                // Background pending queue (read-only summary).
                if !pending.is_empty() {
                    ui.add_space(6.0);
                    for v in &pending {
                        let kind = vstr(v, "kind");
                        let text = vstr_or(v, &["text", "message"]);
                        let icon = if kind == "steer" { "✏️" } else { "⏳" };
                        let when = fmt_ago(vu64(v, "created_at"), crate::i18n::is_zh());
                        ui.horizontal(|ui| {
                            ui.add(egui::Label::new(RichText::new(icon).size(12.0)));
                            ui.add(egui::Label::new(RichText::new(text).size(12.0).color(p.muted)).wrap());
                            if !when.is_empty() {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!("· {}", when)).size(11.0).color(p.muted),
                                    ),
                                );
                            }
                        });
                    }
                }
            }

            // Auto-scroll to the bottom when requested by the event state machine.
            let need_scroll = with(|st| st.scroll_bottom);
            if need_scroll {
                let resp = ui.allocate_response(egui::vec2(1.0, 1.0), Sense::hover());
                resp.scroll_to_me(Some(Align::BOTTOM));
                with_mut(|st| st.scroll_bottom = false);
            }
        });
}

/// Welcome / empty state: greeting + suggestion chips.
fn render_welcome(ui: &mut egui::Ui, p: &Palette) {
    ui.add_space(ui.available_height() * 0.18);
    ui.vertical_centered(|ui| {
        ui.add(egui::Label::new(RichText::new(t("ph")).strong().size(22.0)));
        ui.add_space(10.0);
        let chips = t_arr("chips");
        if !chips.is_empty() {
            ui.horizontal_wrapped(|ui| {
                for chip in chips {
                    if ui
                        .button(RichText::new(chip.as_str()).size(13.0))
                        .on_hover_text(t_or("chip_send", "点击填入输入框", "Click to insert"))
                        .clicked()
                    {
                        with_mut(|st| {
                            st.input = chip;
                            st.focus_input = true;
                        });
                    }
                }
            });
        }
    });
    let _ = p;
}

/// Whether there is any plan worth showing (active draft or stored versions).
fn has_plan_state() -> bool {
    with(|st| {
        let plan = &st.plan;
        if plan.is_null() {
            return false;
        }
        vbool(plan, "active") || !varr(plan, "versions").is_empty()
    })
}
