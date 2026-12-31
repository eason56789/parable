//! One chat message renderer: user bubble (right-aligned) vs assistant flow
//! (text / thinking / tool blocks + meta row).

use crate::i18n::t;
use crate::state::{self, Block, MsgItem, Role, with, with_mut};
use crate::theme::Palette;
use crate::util::{fmt_big, fmt_clock};
use egui::{Align, Color32, CornerRadius, Layout, Margin, RichText, Stroke};

/// Render one message in the flow.
pub fn render_item(ui: &mut egui::Ui, item: &MsgItem, idx: usize, p: &Palette) {
    match item.role {
        Role::User => render_user(ui, item, p),
        Role::Assistant => render_assistant(ui, item, idx, p),
    }
}

// ------------------------------------------------------------------ user

fn render_user(ui: &mut egui::Ui, item: &MsgItem, p: &Palette) {
    let max_w = ui.available_width() * 0.78;
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
            egui::Frame::new()
                .fill(p.bubble_user)
                .stroke(Stroke::new(1.0, p.card_border))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.set_max_width(max_w);
                    if !item.text.is_empty() {
                        crate::ui::markdown::render(ui, &item.text, p);
                    }
                    if !item.atts.is_empty() {
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            for att in &item.atts {
                                let icon = if att.kind == "image" { "🖼" } else { "📄" };
                                let label = if att.size > 0 {
                                    format!("{} {} · {}", icon, att.name, fmt_big(att.size as f64))
                                } else {
                                    format!("{} {}", icon, att.name)
                                };
                                crate::ui::widgets::chip(ui, &label, p.card_border, p.muted);
                            }
                        });
                    }
    meta_row(ui, &fmt_clock(item.ts), item.plain_text(), p);
                });
        });
    });
    ui.add_space(6.0);
}

// ------------------------------------------------------------------ assistant

fn render_assistant(ui: &mut egui::Ui, item: &MsgItem, idx: usize, p: &Palette) {
    let model = if item.model.is_empty() {
        String::new()
    } else {
        with(|st| {
            let l = state::model_label(&st.models, &item.model);
            if l.is_empty() { item.model.clone() } else { l }
        })
    };

    egui::Frame::new()
        .fill(Color32::TRANSPARENT)
        .inner_margin(Margin::symmetric(4, 4))
        .show(ui, |ui| {
            let n = item.blocks.len();
            for (bi, b) in item.blocks.iter().enumerate() {
                match b {
                    Block::Text(text) => {
                        crate::ui::markdown::render(ui, text, p);
                        // Blinking caret at the end of the streaming text block.
                        if item.streaming && bi == n.saturating_sub(1) {
                            ui.add(egui::Label::new(RichText::new("▌").color(p.accent)));
                        }
                    }
                    Block::Thinking { text, ms, open } => {
                        let mut local_open = *open;
                        crate::ui::chat_tools::render_thinking(ui, idx, text, *ms, &mut local_open, p);
                        if local_open != *open {
                            with_mut(|st| {
                                if let Some(it) = st.items.get_mut(idx) {
                                    if let Some(Block::Thinking { open: o, .. }) =
                                        it.blocks.get_mut(bi)
                                    {
                                        *o = local_open;
                                    }
                                }
                            });
                        }
                    }
                    Block::Tool(tb) => {
                        // Snapshot the block locally; render_tool needs a mutable
                        // borrow, and open-state toggles are written back to state.
                        let mut local = tb.clone();
                        crate::ui::chat_tools::render_tool(ui, &mut local, p);
                        if local.open != tb.open {
                            with_mut(|st| {
                                if let Some(it) = st.items.get_mut(idx) {
                                    if let Some(Block::Tool(t)) = it.blocks.get_mut(bi) {
                                        t.open = local.open;
                                    }
                                }
                            });
                        }
                    }
                }
            }

            // Tail note (error / stopped / max steps).
            if !item.note.is_empty() {
                let color = if is_muted_note(&item.note) { p.muted } else { p.err };
                ui.add(egui::Label::new(RichText::new(&item.note).size(12.0).color(color)).wrap());
            }

            if !model.is_empty() || item.ts > 0 || item.streaming {
                ui.horizontal(|ui| {
                    if item.streaming {
                        ui.spinner();
                    }
                    if !model.is_empty() {
                        ui.add(egui::Label::new(RichText::new(model).size(11.0).color(p.muted)).truncate());
                    }
                    let clock = fmt_clock(item.ts);
                    if !clock.is_empty() {
                        ui.add(egui::Label::new(RichText::new(clock).size(11.0).color(p.muted)));
                    }
                    if ui.small_button("📋").on_hover_text(t("copy")).clicked() {
                        ui.ctx().copy_text(item.plain_text());
                    }
                });
            }
        });
    ui.add_space(6.0);
}

/// Shared meta row: clock on the right + copy button.
fn meta_row(ui: &mut egui::Ui, clock: &str, text: String, p: &Palette) {
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.small_button("📋").on_hover_text(t("copy")).clicked() {
                ui.ctx().copy_text(text);
            }
            if !clock.is_empty() {
                ui.add(egui::Label::new(RichText::new(clock).size(11.0).color(p.muted)));
            }
        });
    });
    let _ = p;
}

/// Notes that are informational rather than errors render in muted color.
fn is_muted_note(note: &str) -> bool {
    matches!(
        note,
        "已停止" | "Stopped" | "已达最大步数" | "Max steps reached"
    )
}
