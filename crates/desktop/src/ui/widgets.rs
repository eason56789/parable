//! UI helpers shared across the desktop shell: cards, chips, modals, confirm dialog, toasts.

use crate::i18n::t_or;
use crate::state::*;
use crate::theme::Palette;
use egui::{Align, Align2, Color32, CornerRadius, Id, Layout, Margin, Response, RichText, Stroke, Ui};
use std::sync::{Mutex, OnceLock};

pub fn card<R>(ui: &mut Ui, fill: Color32, border: Color32, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(12, 9))
        .show(ui, add)
        .inner
}

pub fn card_plain<R>(ui: &mut Ui, fill: Color32, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .fill(fill)
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(12, 9))
        .show(ui, add)
        .inner
}

/// Rounded pill button used for tabs, filters and toggles.
pub fn pill(ui: &mut Ui, text: impl AsRef<str>, active: bool, accent: Color32) -> Response {
    let text = text.as_ref();
    let (fill, stroke, fg) = if active {
        (
            Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), if ui.visuals().dark_mode { 56 } else { 36 }),
            Stroke::new(1.0, accent),
            ui.visuals().strong_text_color(),
        )
    } else {
        (
            ui.visuals().widgets.inactive.weak_bg_fill,
            Stroke::new(1.0, ui.visuals().widgets.inactive.bg_stroke.color),
            ui.visuals().text_color(),
        )
    };
    ui.add(
        egui::Button::new(RichText::new(text).color(fg))
            .fill(fill)
            .stroke(stroke)
            .corner_radius(CornerRadius::same(14)),
    )
}

/// Small non-interactive tag/chip.
pub fn chip(ui: &mut Ui, text: impl AsRef<str>, bg: Color32, fg: Color32) -> Response {
    let text = text.as_ref();
    egui::Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(7, 2))
        .show(ui, |ui| ui.add(egui::Label::new(RichText::new(text).color(fg).size(11.5)).selectable(false)))
        .inner
}

pub fn muted(ui: &mut Ui, text: impl AsRef<str>) -> Response {
    let text = text.as_ref();
    ui.add(egui::Label::new(RichText::new(text).color(ui.visuals().weak_text_color()).size(12.0)))
}

pub fn section(ui: &mut Ui, text: impl AsRef<str>) {
    let text = text.as_ref();
    ui.add_space(4.0);
    ui.add(egui::Label::new(RichText::new(text).strong().size(13.0)));
    ui.add_space(2.0);
}

pub fn dot(ui: &mut Ui, color: Color32, size: f32) -> Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(size + 4.0, size + 4.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), size * 0.5, color);
    resp
}

/// A small coloured status pill: `[● text]`.
pub fn badge(ui: &mut Ui, text: impl AsRef<str>, color: Color32) -> Response {
    let text = text.as_ref();
    let bg = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 36);
    chip(ui, text, bg, color)
}

/// Full-width horizontal separator with breathing room.
pub fn sep(ui: &mut Ui) {
    ui.add_space(4.0);
    ui.separator();
    ui.add_space(4.0);
}

/// Text input that fills the available width and reports Enter (single line).
pub fn input_single(ui: &mut Ui, value: &mut String, hint: impl AsRef<str>) -> Response {
    let hint = hint.as_ref();
    let w = ui.available_width();
    ui.add(
        egui::TextEdit::singleline(value)
            .hint_text(hint)
            .desired_width(w)
            .margin(Margin::symmetric(8, 6)),
    )
}

/// Password-style input with a show/hide eye toggle. Returns true when changed.
pub fn input_secret(ui: &mut Ui, value: &mut String, hint: impl AsRef<str>, show: &mut bool) -> bool {
    let hint = hint.as_ref();
    let mut changed = false;
    ui.horizontal(|ui| {
        let w = (ui.available_width() - 44.0).max(80.0);
        let r = ui.add(
            egui::TextEdit::singleline(value)
                .hint_text(hint)
                .desired_width(w)
                .password(!*show)
                .margin(Margin::symmetric(8, 6)),
        );
        changed |= r.changed();
        if ui.small_button(if *show { "🙈" } else { "👁" }).clicked() {
            *show = !*show;
        }
    });
    changed
}

/// A labelled row: label on the left, widget on the right. Returns whatever `add` returns.
pub fn row<R>(ui: &mut Ui, label: impl AsRef<str>, hint: impl AsRef<str>, add: impl FnOnce(&mut Ui) -> R) -> R {
    let label = label.as_ref();
    let hint = hint.as_ref();
    ui.horizontal(|ui| {
        let total = ui.available_width();
        ui.vertical(|ui| {
            ui.set_width((total * 0.42).clamp(120.0, 320.0));
            ui.add(egui::Label::new(RichText::new(label).size(13.0)));
            if !hint.is_empty() {
                ui.add(egui::Label::new(RichText::new(hint).size(11.0).color(ui.visuals().weak_text_color())));
            }
        });
        ui.vertical(|ui| {
            ui.set_width((total * 0.56).max(120.0));
            add(ui)
        })
        .inner
    })
    .inner
}

/// Generic modal window shell (centered, dim backdrop via `egui::Modal`).
pub fn modal<R>(ctx: &egui::Context, id: &str, add: impl FnOnce(&mut Ui) -> R) -> std::option::Option<R> {
    let m = egui::Modal::new(Id::unique(("parable_modal", id))).show(ctx, |ui| {
        ui.set_max_width(640.0);
        add(ui)
    });
    if m.should_close() {
        None
    } else {
        Some(m.inner)
    }
}

// ------------------------------------------------------------------ single right-aligned row

/// One right-aligned row of fixed height (`interact_size.y`).
///
/// A bare `ui.with_layout(Layout::right_to_left(Align::Center), …)` at the top level of a
/// vertical container takes the *whole* remaining height (centering the button vertically),
/// which stretches the composer card / modals to fill the window. Use this helper instead
/// whenever the row is not already nested inside a `ui.horizontal(…)`.
pub fn right_row<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let h = ui.spacing().interact_size.y;
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), h),
        Layout::right_to_left(Align::Center),
        add,
    )
    .inner
}

// ------------------------------------------------------------------ confirm dialog

struct Confirm {
    title: String,
    body: String,
    ok: String,
    danger: bool,
    action: Option<Box<dyn FnOnce() + Send>>,
}

static CONFIRM: OnceLock<Mutex<Option<Confirm>>> = OnceLock::new();

fn confirm_slot() -> &'static Mutex<Option<Confirm>> {
    CONFIRM.get_or_init(|| Mutex::new(None))
}

/// Queue a modal confirmation dialog; `action` runs on OK.
pub fn ask_confirm(
    title: impl Into<String>,
    body: impl Into<String>,
    ok_text: impl Into<String>,
    danger: bool,
    action: impl FnOnce() + Send + 'static,
) {
    let mut g = confirm_slot().lock().unwrap_or_else(|p| p.into_inner());
    *g = Some(Confirm {
        title: title.into(),
        body: body.into(),
        ok: ok_text.into(),
        danger,
        action: Some(Box::new(action)),
    });
}

/// Paint the confirmation modal when one is queued. Call once per frame from the app root.
pub fn show_confirm(ctx: &egui::Context) {
    let (title, body, ok, danger) = {
        let g = confirm_slot().lock().unwrap_or_else(|p| p.into_inner());
        match g.as_ref() {
            Some(c) => (c.title.clone(), c.body.clone(), c.ok.clone(), c.danger),
            None => return,
        }
    };
    let mut decision: Option<bool> = None;
    let m = egui::Modal::new(Id::unique("parable_confirm")).show(ctx, |ui| {
        ui.set_max_width(440.0);
        ui.heading(&title);
        ui.add_space(6.0);
        ui.label(&body);
        ui.add_space(14.0);
        right_row(ui, |ui| {
            let ok_btn = if danger {
                egui::Button::new(RichText::new(&ok).color(Color32::WHITE)).fill(Color32::from_rgb(190, 55, 55))
            } else {
                egui::Button::new(&ok)
            };
            if ui.add(ok_btn).clicked() {
                decision = Some(true);
            }
            if ui.button(t_or("cancel", "取消", "Cancel")).clicked() {
                decision = Some(false);
            }
        });
    });
    if m.should_close() {
        decision = Some(false);
    }
    if let Some(okay) = decision {
        let action = {
            let mut g = confirm_slot().lock().unwrap_or_else(|p| p.into_inner());
            g.take().and_then(|c| c.action)
        };
        if okay {
            if let Some(f) = action {
                f();
            }
        }
        crate::net::repaint();
    }
}

// ------------------------------------------------------------------ toasts

/// Paint the transient toast stack (top center) and expire old entries.
pub fn show_toasts(ctx: &egui::Context, p: &Palette) {
    let (items, has_any) = with_mut(|st| {
        st.prune_toasts();
        let now = crate::util::now_ms() as f64 / 1000.0;
        let v: Vec<(String, ToastKind, f32)> = st
            .toasts
            .iter()
            .map(|t| (t.text.clone(), t.kind, ((t.until - now).max(0.0)) as f32))
            .collect();
        let any = !v.is_empty();
        (v, any)
    });
    if !has_any {
        return;
    }
    egui::Area::new(Id::unique("parable_toasts"))
        .anchor(Align2::CENTER_TOP, egui::vec2(0.0, 48.0))
        .order(egui::Order::Foreground)
        .interactable(false)
        .show(ctx, |ui| {
            for (text, kind, _left) in items {
                let (bg, fg) = match kind {
                    ToastKind::Info => (p.card, ui.visuals().text_color()),
                    ToastKind::Ok => (Color32::from_rgb(32, 92, 56), Color32::WHITE),
                    ToastKind::Err => (Color32::from_rgb(140, 40, 40), Color32::WHITE),
                };
                egui::Frame::new()
                    .fill(bg)
                    .stroke(Stroke::new(1.0, p.card_border))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::symmetric(14, 8))
                    .outer_margin(Margin::symmetric(0, 3))
                    .show(ui, |ui| {
                        ui.add(egui::Label::new(RichText::new(&text).color(fg)).wrap());
                    });
            }
        });
    // keep the fade-out animating
    ctx.request_repaint_after(std::time::Duration::from_millis(250));
}

/// A collapsible "advanced" section that persists its open state in egui memory.
pub fn collapsible<R>(ui: &mut Ui, id: &str, label: impl AsRef<str>, default_open: bool, add: impl FnOnce(&mut Ui) -> R) -> R {
    let label = label.as_ref();
    let id = Id::unique(("parable_coll", id));
    let mut open = ui.ctx().data_mut(|d| *d.get_temp_mut_or(id, default_open));
    let resp = egui::CollapsingHeader::new(RichText::new(label).strong())
        .id_salt(id)
        .default_open(default_open)
        .open(Some(open))
        .show(ui, |ui| add(ui));
    if resp.header_response.clicked() {
        ui.ctx().data_mut(|d| d.insert_temp(id, !open));
        open = !open;
    }
    let _ = open;
    resp.body_returned.unwrap_or_else(|| panic!("collapsible body"))
}