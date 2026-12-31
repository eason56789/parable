//! Native desktop UI root: `App` (eframe) + page routing + top bar / status bar wiring.
//!
//! Page modules live next to this file and each expose a tiny `pub fn ...(ui, &Palette)` entry
//! point; all shared state goes through `crate::state::{with, with_mut}` and all network work
//! through `crate::net` / `crate::events`.

pub mod markdown;
pub mod widgets;

pub mod automation;
pub mod chat_flow;
pub mod chat_msg;
pub mod chat_perm;
pub mod chat_tools;
pub mod cmdk;
pub mod composer;
pub mod plugins;
pub mod settings;
pub mod sidebar;
pub mod statusbar;
pub mod team;
pub mod usage;

use crate::events;
use crate::i18n::{t, t_or};
use crate::net;
use crate::state::*;
use crate::theme::{self, Palette};
use crate::util::*;
use egui::{Align, Layout, Margin, RichText, Stroke};
use serde_json::json;

pub struct App {
    pub smoke_frames: Option<u32>,
    pub frames: u32,
    pub sidebar_w: f32,
    pub last_title: String,
    pub close_sent: bool,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, smoke_frames: Option<u32>) -> Self {
        theme::install_fonts(&cc.egui_ctx);
        net::set_ctx(cc.egui_ctx.clone());
        events::boot();
        let sidebar_w = with(|st| st.sidebar_width);
        App {
            smoke_frames,
            frames: 0,
            sidebar_w,
            last_title: String::new(),
            close_sent: false,
        }
    }

    fn top_bar(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let (page, ready, title, ws, theme_pref) = with(|st| {
            (
                st.page,
                st.ready,
                st.title.clone(),
                st.workspace.clone(),
                st.cfg_str("theme", "auto"),
            )
        });
        let frame = egui::Frame::new()
            .fill(if p.dark {
                egui::Color32::from_rgb(20, 20, 24)
            } else {
                egui::Color32::from_rgb(243, 242, 238)
            })
            .stroke(Stroke::new(1.0, p.card_border))
            .inner_margin(Margin::symmetric(12, 8));
        egui::Panel::top("parable_topbar")
            .frame(frame)
            .exact_size(46.0)
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    // brand
                    ui.label(RichText::new("Parable").strong().size(16.0).color(p.accent));
                    ui.add_space(6.0);
                    let set_page = |ui: &mut egui::Ui, target: Page, label: String| {
                        if widgets::pill(ui, &label, page == target, p.accent).clicked() {
                            with_mut(|st| {
                                st.page = target;
                                if target == Page::Chat {
                                    st.stats_open = false;
                                }
                            });
                        }
                    };
                    set_page(ui, Page::Chat, t("chats"));
                    set_page(ui, Page::Plugins, t("plugins"));
                    set_page(ui, Page::Auto, t("autom"));
                    set_page(ui, Page::Team, t("team"));
                    set_page(ui, Page::Usage, t_or("usage", "使用统计", "Usage"));
                    if page == Page::Chat && !title.is_empty() {
                        ui.separator();
                        ui.add(
                            egui::Label::new(RichText::new(&title).size(13.0).color(p.muted))
                                .truncate(),
                        );
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        // settings
                        if widgets::pill(ui, &format!("⚙ {}", t("set")), false, p.accent).clicked() {
                            with_mut(|st| {
                                st.settings_open = !st.settings_open;
                            });
                        }
                        // theme quick toggle cycles auto → light → dark
                        let (glyph, next) = match theme_pref.as_str() {
                            "light" => ("☀", "dark"),
                            "dark" => ("☾", "auto"),
                            _ => ("◐", "light"),
                        };
                        if ui
                            .button(RichText::new(glyph).size(15.0))
                            .on_hover_text(format!("{}: {}", t("theme"), theme_pref))
                            .clicked()
                        {
                            events::patch_config(json!({"theme": next}));
                            with_mut(|st| {
                                if let Some(o) = st.config.as_object_mut() {
                                    o.insert("theme".into(), json!(next));
                                }
                            });
                        }
                        // sidebar toggle
                        let sb_open = with(|st| st.sidebar_open);
                        if ui
                            .button(RichText::new("☰").size(15.0))
                            .on_hover_text(t_or("sidebar", "侧栏", "Sidebar"))
                            .clicked()
                        {
                            with_mut(|st| st.sidebar_open = !sb_open);
                        }
                        // workspace chip
                        if page == Page::Chat && !ws.is_empty() {
                            let name = std::path::Path::new(&ws)
                                .file_name()
                                .map(|s| s.to_string_lossy().to_string())
                                .unwrap_or_else(|| ws.clone());
                            ui.add(
                                egui::Label::new(RichText::new(format!("📁 {}", name)).size(12.0).color(p.muted))
                                    .truncate(),
                            )
                            .on_hover_text(&ws);
                        }
                        let _ = ready;
                    });
                });
            });
    }

    fn sync_title(&mut self, ctx: &egui::Context) {
        let desired = with(|st| {
            if st.page == Page::Chat && !st.title.is_empty() {
                format!("{} — Parable", st.title)
            } else {
                "Parable".to_string()
            }
        });
        if desired != self.last_title {
            self.last_title = desired.clone();
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(desired));
        }
    }

    fn frame(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        // smoke-test auto close: `--smoke-frames N`
        if let Some(n) = self.smoke_frames {
            if self.frames >= n && !self.close_sent {
                self.close_sent = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        self.frames = self.frames.saturating_add(1);

        theme::install_fonts(ctx);
        let (theme_pref, accent, size, code_size, ui_size, density) = with(|st| {
            (
                st.cfg_str("theme", "auto"),
                st.cfg_str("accent", "#d97757"),
                st.cfg_f32("size", 15.0),
                st.cfg_f32("code_size", 13.0),
                st.cfg_f32("ui_size", 13.0),
                st.cfg_str("density", "comfortable"),
            )
        });
        theme::apply(ctx, &theme_pref, &accent, size, code_size, ui_size, &density);
        let p = theme::palette(ctx, &accent);

        // ---- global shortcuts
        let (cmd_k, esc) = ctx.input(|i| {
            (
                (i.modifiers.command || i.modifiers.ctrl) && i.key_pressed(egui::Key::K),
                i.key_pressed(egui::Key::Escape),
            )
        });
        if cmd_k {
            with_mut(|st| {
                st.palette_open = !st.palette_open;
                st.palette_q.clear();
                st.palette_idx = 0;
            });
        }
        if esc {
            with_mut(|st| {
                if st.palette_open {
                    st.palette_open = false;
                } else if st.settings_open {
                    st.settings_open = false;
                } else if st.stats_open {
                    st.stats_open = false;
                }
            });
        }

        if self.close_sent {
            return;
        }

        // ---- chrome
        self.top_bar(ui, &p);
        let cur_page = with(|st| st.page);
        let sb_open = with(|st| st.sidebar_open);
        if sb_open && cur_page == Page::Chat {
            let side_w = self.sidebar_w;
            let sb_frame = egui::Frame::new()
                .fill(if p.dark {
                    egui::Color32::from_rgb(20, 20, 24)
                } else {
                    egui::Color32::from_rgb(243, 242, 238)
                })
                .inner_margin(Margin::symmetric(10, 10));
            let resp = egui::Panel::left("parable_sidebar")
                .resizable(true)
                .default_size(side_w)
                .min_size(210.0)
                .max_size(460.0)
                .frame(sb_frame)
                .show(ui, |ui| {
                    sidebar::render(ui, &p);
                });
            let w = resp.response.rect.width();
            if (w - self.sidebar_w).abs() > 1.0 {
                self.sidebar_w = w;
                with_mut(|st| st.sidebar_width = w);
            }
        }
        egui::Panel::bottom("parable_statusbar")
            .frame(
                egui::Frame::new()
                    .fill(if p.dark {
                        egui::Color32::from_rgb(20, 20, 24)
                    } else {
                        egui::Color32::from_rgb(243, 242, 238)
                    })
                    .stroke(Stroke::new(1.0, p.card_border))
                    .inner_margin(Margin::symmetric(12, 4)),
            )
            .show(ui, |ui| {
                statusbar::render(ui, &p);
            });

        egui::CentralPanel::default().show(ui, |ui| {
            let (ready, boot_error, booting) = with(|st| (st.ready, st.boot_error.clone(), st.booting));
            if !ready {
                ui.vertical_centered(|ui| {
                    ui.add_space(ui.available_height() * 0.3);
                    if !boot_error.is_empty() {
                        ui.label(RichText::new(t_or("boot_failed", "启动失败", "Startup failed")).strong().color(p.err));
                        ui.add_space(4.0);
                        ui.label(RichText::new(&boot_error).color(p.muted));
                        ui.add_space(8.0);
                        if ui.button(t_or("retry", "重试", "Retry")).clicked() {
                            events::boot();
                        }
                    } else {
                        ui.spinner();
                        ui.label(RichText::new(t_or("connecting", "正在连接后端…", "Connecting to backend…")).color(p.muted));
                        let _ = booting;
                    }
                });
                if !boot_error.is_empty() {
                    ctx.request_repaint_after(std::time::Duration::from_millis(400));
                } else {
                    ctx.request_repaint_after(std::time::Duration::from_millis(120));
                }
                return;
            }
            match cur_page {
                Page::Chat => chat_flow::page(ui, &p),
                Page::Plugins => plugins::page(ui, &p),
                Page::Auto => automation::page(ui, &p),
                Page::Team => team::page(ui, &p),
                Page::Usage => usage::render(ui, &p),
            }
        });

        // ---- overlays
        widgets::show_confirm(ctx);
        if with(|st| st.settings_open) {
            settings::window(ctx, &p);
        }
        if with(|st| st.palette_open) {
            cmdk::window(ctx, &p);
        }
        if with(|st| st.stats_open) {
            statusbar::stats_popover(ctx, &p);
        }
        widgets::show_toasts(ctx, &p);

        self.sync_title(ctx);

        // keep spinners / reconnect dot ticking
        let need_tick = with(|st| {
            st.busy
                || !st.toasts.is_empty()
                || !st.sse_connected
                || st.ask.is_some()
                || !st.perm_asks.is_empty()
                || st.items.last().map(|i| i.streaming).unwrap_or(false)
        });
        if need_tick {
            ctx.request_repaint_after(std::time::Duration::from_millis(120));
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.frame(ui, &ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        tracing::info!("parable-desktop: window closed, stopping in-process harness");
        net::repaint();
    }
}

/// Helper shared by pages: display an error string as a red muted line.
pub fn err_line(ui: &mut egui::Ui, err: &str, p: &Palette) {
    if !err.is_empty() {
        ui.add(egui::Label::new(RichText::new(err).color(p.err).size(12.5)).wrap());
    }
}

/// Helper shared by pages: page title row.
pub fn page_header(ui: &mut egui::Ui, title: &str, subtitle: &str, p: &Palette) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).strong().size(19.0));
        if !subtitle.is_empty() {
            ui.add(egui::Label::new(RichText::new(subtitle).size(12.0).color(p.muted)));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.button(t_or("refresh", "刷新", "Refresh")).clicked() {
                with_mut(|st| {
                    st.kv.insert("page_refresh".into(), json!(now_ms()));
                });
            }
        });
    });
    ui.add_space(4.0);
    let _ = p;
}