//! Bottom status bar (connection / live activity / model / compact stats) and the detailed
//! statistics popover (turns, steps, tokens, cache hit, context occupancy).

use crate::i18n::{t, t_or};
use crate::state::*;
use crate::theme::Palette;
use crate::ui::widgets;
use crate::util::*;
use egui::{Align, Align2, Layout, RichText};
use serde_json::Value;

/// Localised label key for the statistics popover title ("统计" / "Statistics").
pub fn stats_title() -> String {
    t_or("stats", "统计", "Stats")
}

fn stat_num(v: &Value, key: &str) -> u64 {
    vu64(v, key)
}

/// Compact summary line shown in the status bar (also used by the popover header).
pub fn summary_text(st: &AppState) -> String {
    let zh = crate::i18n::is_zh();
    let stats = &st.live_stats;
    let has_live = stats.get("tokens").is_some();
    let mut parts: Vec<String> = Vec::new();
    if has_live {
        let tokens = stats.get("tokens").unwrap_or(&Value::Null);
        let turns = vu64(stats, "turns");
        let steps = vu64(stats, "steps");
        parts.push(if zh { format!("{} 轮 / {} 步", turns, steps) } else { format!("{} turns / {} steps", turns, steps) });
        parts.push(format!("{} tok", fmt_big(stat_num(tokens, "total") as f64)));
        let hit = vu64(tokens, "cacheHit");
        parts.push(if zh { format!("缓存 {}%", hit) } else { format!("cache {}%", hit) });
    } else if st.usage.turns > 0 {
        parts.push(format!("{} tok", fmt_big(st.usage.total_tokens() as f64)));
    }
    if let Some(ctx) = stats.get("context") {
        let used = vu64(ctx, "used");
        let limit = vu64(ctx, "limit");
        if limit > 0 {
            let pct = (used as f64 / limit as f64 * 100.0).round() as u64;
            parts.push(if zh { format!("上下文 {}%", pct) } else { format!("ctx {}%", pct) });
        }
    }
    parts.join(" · ")
}

pub fn render(ui: &mut egui::Ui, p: &Palette) {
    let (connected, busy, model_lbl, summary, open, port_hint) = with(|st| {
        let summary = summary_text(st);
        let port_hint = vstr(&st.status, "version");
        (
            st.sse_connected,
            st.busy,
            model_label(&st.models, &st.model_sel),
            summary,
            st.stats_open,
            port_hint,
        )
    });
    ui.horizontal(|ui| {
        let dot_color = if !connected { p.warn } else if busy { p.accent } else { p.ok };
        widgets::dot(ui, dot_color, 8.0).on_hover_text(if connected {
            t_or("connected", "已连接", "Connected")
        } else {
            t_or("reconnecting", "重连中…", "Reconnecting…")
        });
        if busy {
            ui.spinner();
            ui.label(RichText::new(t("working")).size(11.5).color(p.muted));
        }
        if !model_lbl.is_empty() {
            ui.add(egui::Label::new(RichText::new(&model_lbl).size(11.5).color(p.muted)).truncate())
                .on_hover_text(&model_lbl);
        }
        if !port_hint.trim().is_empty() {
            ui.add(egui::Label::new(RichText::new(format!("v{}", port_hint)).size(11.0).color(p.muted)));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let label = if summary.is_empty() {
                if open {
                    format!("▾ {}", stats_title())
                } else {
                    format!("▸ {}", stats_title())
                }
            } else {
                format!("{} {}", if open { "▾" } else { "▸" }, summary)
            };
            let resp = ui
                .add(egui::Button::new(RichText::new(label).size(11.5).color(p.muted)).frame(false))
                .on_hover_text(stats_title());
            if resp.clicked() {
                with_mut(|st| st.stats_open = !st.stats_open);
            }
        });
    });
}

fn kv_row(ui: &mut egui::Ui, k: &str, v: &str, p: &Palette) {
    ui.horizontal(|ui| {
        ui.add(egui::Label::new(RichText::new(k).size(12.0).color(p.muted)));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add(egui::Label::new(RichText::new(v).size(12.5).strong()));
        });
    });
}

/// Floating detailed statistics panel, opened by clicking the status bar summary.
pub fn stats_popover(ctx: &egui::Context, p: &Palette) {
    let (stats, usage, last_ms, last_usage, busy) = with(|st| {
        (
            st.live_stats.clone(),
            st.usage.clone(),
            st.last_turn_ms,
            st.last_usage.clone(),
            st.busy,
        )
    });
    let zh = crate::i18n::is_zh();
    let mut open = true;
    egui::Window::new(stats_title())
        .open(&mut open)
        .anchor(Align2::RIGHT_BOTTOM, [-14.0, -38.0])
        .collapsible(false)
        .resizable(false)
        .default_width(300.0)
        .frame(egui::Frame::new().fill(p.card).stroke(egui::Stroke::new(1.0, p.card_border)).corner_radius(10).inner_margin(12))
        .show(ctx, |ui| {
            ui.set_width(290.0);
            // ---- live / last turn
            if stats.get("tokens").is_some() {
                widgets::section(ui, if zh { "本会话（实时）" } else { "This session (live)" });
                let tokens = stats.get("tokens").cloned().unwrap_or(Value::Null);
                kv_row(ui, &t_or("turns", "轮次", "Turns"), &vu64(&stats, "turns").to_string(), p);
                kv_row(ui, &t_or("steps", "步数", "Steps"), &vu64(&stats, "steps").to_string(), p);
                let tps = vnum(&stats, "tps");
                if tps > 0.0 {
                    kv_row(ui, &t_or("speed_stat", "速度", "Speed"), &format!("{:.0} tok/s", tps), p);
                }
                kv_row(ui, &t_or("tokens_total", "总 tokens", "Total tokens"), &format!("{} ({})", fmt_big(vu64(&tokens, "total") as f64), vu64(&tokens, "total")), p);
                kv_row(ui, &t_or("tokens_uncached", "未缓存输入", "Uncached input"), &fmt_big(vu64(&tokens, "uncached") as f64), p);
                kv_row(ui, &t_or("tokens_cache_read", "缓存读取", "Cache read"), &fmt_big(vu64(&tokens, "cacheRead") as f64), p);
                kv_row(ui, &t_or("tokens_output", "输出", "Output"), &fmt_big(vu64(&tokens, "output") as f64), p);
                kv_row(ui, &t("cache_hit"), &format!("{}%", vu64(&tokens, "cacheHit")), p);
                if stats.get("ttftMs").is_some() {
                    kv_row(ui, &t_or("ttft", "首字延迟", "TTFT"), &fmt_dur_ms(vnum(&stats, "ttftMs")), p);
                }
                if stats.get("modelMs").is_some() {
                    kv_row(ui, &t_or("model_time", "模型耗时", "Model time"), &fmt_dur_ms(vnum(&stats, "modelMs")), p);
                }
                if stats.get("toolMs").is_some() {
                    kv_row(ui, &t_or("tool_time", "工具耗时", "Tool time"), &fmt_dur_ms(vnum(&stats, "toolMs")), p);
                }
                if let Some(c) = stats.get("context") {
                    let used = vu64(c, "used");
                    let limit = vu64(c, "limit");
                    let frac = if limit > 0 { used as f32 / limit as f32 } else { 0.0 };
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(t_or("context_usage", "上下文占用", "Context usage")).size(12.0).color(p.muted));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(RichText::new(format!("{} / {}", fmt_big(used as f64), fmt_big(limit as f64))).size(12.5).strong());
                        });
                    });
                    let bar_color = if frac > 0.9 { p.err } else if frac > 0.7 { p.warn } else { p.ok };
                    ui.add(egui::ProgressBar::new(frac.clamp(0.0, 1.0)).fill(bar_color).desired_height(8.0));
                    ui.horizontal(|ui| {
                        ui.add_space(2.0);
                        ui.add(egui::Label::new(RichText::new(format!(
                            "{} {} · {} {} · {} {}",
                            if zh { "系统" } else { "sys" }, fmt_big(vu64(c, "system") as f64),
                            if zh { "工具" } else { "tools" }, fmt_big(vu64(c, "tools") as f64),
                            if zh { "消息" } else { "msgs" }, fmt_big(vu64(c, "messages") as f64),
                        )).size(11.0).color(p.muted)));
                    });
                }
            } else {
                ui.label(RichText::new(if zh { "还没有可显示的统计" } else { "No statistics yet" }).color(p.muted));
            }
            // ---- last turn
            if last_ms > 0.0 || last_usage.is_object() {
                widgets::sep(ui);
                widgets::section(ui, if zh { "上一轮" } else { "Last turn" });
                if last_ms > 0.0 {
                    kv_row(ui, &t_or("turn_time", "本轮耗时", "Turn time"), &fmt_dur_ms(last_ms), p);
                }
                if last_usage.is_object() {
                    kv_row(ui, "input", &format!("{} (cache read {})", vu64(&last_usage, "input_tokens"), vu64(&last_usage, "cache_read_input_tokens")), p);
                    kv_row(ui, "output", &vu64(&last_usage, "output_tokens").to_string(), p);
                    kv_row(ui, "cache write", &vu64(&last_usage, "cache_creation_input_tokens").to_string(), p);
                }
            }
            // ---- session aggregate (since client start)
            if usage.turns > 0 {
                widgets::sep(ui);
                widgets::section(ui, if zh { "累计（本次启动）" } else { "Totals (this launch)" });
                kv_row(ui, &t_or("turns", "轮次", "Turns"), &usage.turns.to_string(), p);
                kv_row(ui, "input", &fmt_big(usage.input as f64), p);
                kv_row(ui, "output", &fmt_big(usage.output as f64), p);
                kv_row(ui, &t_or("tokens_cache_read", "缓存读取", "Cache read"), &fmt_big(usage.cache_read as f64), p);
                kv_row(ui, "cache write", &fmt_big(usage.cache_write as f64), p);
                let total = usage.total_tokens();
                let hit = if usage.input + usage.cache_read > 0 {
                    usage.cache_read as f64 / (usage.input + usage.cache_read) as f64 * 100.0
                } else {
                    0.0
                };
                kv_row(ui, &t_or("tokens_total", "总 tokens", "Total tokens"), &fmt_big(total as f64), p);
                kv_row(ui, &t("cache_hit"), &format!("{:.0}%", hit), p);
            }
            if busy {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new(t("working")).size(12.0).color(p.muted));
                });
            }
        });
    if !open {
        with_mut(|st| st.stats_open = false);
    }
}