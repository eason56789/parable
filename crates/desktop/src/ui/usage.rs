//! 使用统计页（README §4.6）：`GET /api/usage` 汇总；失败/空时回退聚合 `GET /api/sessions`。
//!
//! 端点与字段对齐 harness `usage.rs::snapshot`：`summary` / `cost` / `models` / `daily`。

use crate::i18n::t_or;
use crate::net;
use crate::theme::Palette;
use crate::ui::widgets;
use crate::util::*;
use egui::{Align, Color32, CornerRadius, Frame, Layout, Margin, RichText, ScrollArea, Stroke};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

struct Cache {
    snap: Option<Value>,
    fallback: Option<Value>,
    loading: bool,
    err: String,
}

static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();

fn cache() -> &'static Mutex<Cache> {
    CACHE.get_or_init(|| {
        Mutex::new(Cache {
            snap: None,
            fallback: None,
            loading: false,
            err: String::new(),
        })
    })
}

fn load(force: bool) {
    let already = {
        let g = cache().lock().unwrap_or_else(|p| p.into_inner());
        g.loading || (!force && (g.snap.is_some() || g.fallback.is_some()))
    };
    if already {
        return;
    }
    if let Ok(mut g) = cache().lock() {
        g.loading = true;
        g.err.clear();
    }
    net::spawn(async move {
        let snap = net::get("/api/usage").await.ok();
        let use_snap = snap
            .as_ref()
            .map(|v| !v.is_null() && v.get("summary").is_some())
            .unwrap_or(false);
        if use_snap {
            if let Ok(mut g) = cache().lock() {
                g.snap = snap;
                g.fallback = None;
                g.loading = false;
                g.err.clear();
            }
        } else {
            match net::get("/api/sessions").await {
                Ok(v) => {
                    if let Ok(mut g) = cache().lock() {
                        g.fallback = Some(aggregate_sessions(&v));
                        g.snap = None;
                        g.loading = false;
                    }
                }
                Err(e) => {
                    if let Ok(mut g) = cache().lock() {
                        g.loading = false;
                        g.err = e;
                    }
                }
            }
        }
        crate::net::repaint();
    });
}

/// Aggregate a `/api/sessions` list into the same loose shape the snap uses.
fn aggregate_sessions(v: &Value) -> Value {
    let list = varr(v, "sessions");
    let mut models: BTreeMap<String, u64> = BTreeMap::new();
    let mut failed = 0u64;
    for s in list {
        let m = vstr(s, "model");
        if !m.is_empty() {
            *models.entry(m).or_default() += 1;
        }
        if vstr(s, "state") == "failed" || vstr(s, "outcome") == "failed" {
            failed += 1;
        }
    }
    let models_arr: Vec<Value> = models
        .into_iter()
        .map(|(id, n)| json!({ "modelId": id, "totalTokens": 0, "requestCount": n, "share": 0.0 }))
        .collect();
    json!({
        "summary": {
            "totalTokens": 0,
            "inputTokens": 0,
            "outputTokens": 0,
            "cacheReadTokens": 0,
            "cacheCreationTokens": 0,
            "cacheHitRate": 0.0,
            "totalSessions": list.len(),
            "totalTurns": 0u64,
            "activeDays": 0u64,
            "toolCalls": 0u64,
            "estimatedCostUsd": null,
            "favoriteModel": "",
            "fallback": true,
            "failed": failed,
        },
        "models": models_arr,
        "daily": [],
    })
}

fn fmt_usd(v: &Value) -> String {
    match v.as_f64() {
        Some(x) if x > 0.0 => format!("${x:.4}"),
        _ => "—".to_string(),
    }
}

fn fmt_pct(v: &Value) -> String {
    match v.as_f64() {
        Some(x) => format!("{:.1}%", x * 100.0),
        None => "—".to_string(),
    }
}

pub fn render(ui: &mut egui::Ui, p: &Palette) {
    load(false);
    let (snap, fallback, loading, err) = {
        let g = cache().lock().unwrap_or_else(|p| p.into_inner());
        (g.snap.clone(), g.fallback.clone(), g.loading, g.err.clone())
    };

    ScrollArea::vertical()
        .id_salt("parable_usage_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.set_width(ui.available_width());

            ui.horizontal(|ui| {
                ui.label(RichText::new(t_or("usage", "使用统计", "Usage")).strong().size(19.0));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button(t_or("refresh", "刷新", "Refresh")).clicked() {
                        load(true);
                    }
                });
            });
            ui.add_space(6.0);

            if !err.is_empty() {
                ui.add(egui::Label::new(RichText::new(err).color(p.err).size(12.5)).wrap());
                return;
            }
            if loading && snap.is_none() && fallback.is_none() {
                ui.vertical_centered(|ui| {
                    ui.add_space(24.0);
                    ui.spinner();
                    ui.label(RichText::new(t_or("loading", "加载中…", "Loading…")).color(p.muted));
                });
                return;
            }

            let Some(v) = snap.as_ref().or(fallback.as_ref()) else {
                widgets::muted(ui, t_or("usage_none", "暂无统计数据", "No usage yet"));
                return;
            };
            let fallback_only = v
                .get("summary")
                .and_then(|s| s.get("fallback"))
                .and_then(|x| x.as_bool())
                .unwrap_or(false);
            if fallback_only {
                Frame::new()
                    .fill(Color32::from_rgba_unmultiplied(p.warn.r(), p.warn.g(), p.warn.b(), 28))
                    .stroke(Stroke::new(1.0, p.warn))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.label(RichText::new(
                            t_or("usage_fallback", "完整用量统计暂不可用，以下为会话列表概览。", "Full usage stats unavailable; showing session overview."),
                        ).size(12.0).color(p.warn));
                    });
                ui.add_space(8.0);
            }

            let sum = v.get("summary").cloned().unwrap_or(json!({}));
            let cost = v.get("cost").cloned().unwrap_or(json!({}));
            let cost_usd = match sum.get("estimatedCostUsd") {
                Some(c) if !c.is_null() => c.clone(),
                _ => cost.get("total_usd").cloned().unwrap_or(Value::Null),
            };

            // ---- summary strip
            let cards: Vec<(String, String)> = vec![
                (t_or("ug_total", "总 Token", "Tokens"), fmt_big(vnum(&sum, "totalTokens"))),
                (t_or("ug_input", "输入", "Input"), fmt_big(vnum(&sum, "inputTokens"))),
                (t_or("ug_output", "输出", "Output"), fmt_big(vnum(&sum, "outputTokens"))),
                (t_or("ug_cache_read", "缓存读", "Cache read"), fmt_big(vnum(&sum, "cacheReadTokens"))),
                (t_or("ug_cache_write", "缓存写", "Cache write"), fmt_big(vnum(&sum, "cacheCreationTokens"))),
                (t_or("ug_cache_hit", "缓存命中率", "Cache hit"), fmt_pct(&sum.get("cacheHitRate").cloned().unwrap_or(Value::Null))),
                (t_or("ug_turns", "轮次", "Turns"), vu64(&sum, "totalTurns").to_string()),
                (t_or("ug_sessions", "会话", "Sessions"), vu64(&sum, "totalSessions").to_string()),
                (t_or("ug_cost_est", "估算费用", "Est. cost"), fmt_usd(&cost_usd)),
            ];
    egui::Grid::new("usage_summary_grid")
                .num_columns(3)
                .spacing(egui::vec2(10.0, 10.0))
                .show(ui, |ui| {
                    for row in cards.chunks(3) {
                        for (label, val) in row {
                            Frame::new()
                                .fill(p.card)
                                .stroke(Stroke::new(1.0, p.card_border))
                                .corner_radius(CornerRadius::same(10))
                                .inner_margin(Margin::symmetric(12, 10))
                                .show(ui, |ui| {
                                    ui.add(egui::Label::new(RichText::new(val.as_str()).strong().size(17.0)).extend());
                                    ui.add(egui::Label::new(RichText::new(label.as_str()).size(11.5).color(p.muted)).extend());
                                });
                        }
                        ui.end_row();
                    }
                });

            // ---- by model
            let models = varr(v, "models");
            if !models.is_empty() {
                ui.add_space(10.0);
                widgets::section(ui, t_or("ug_by_model", "按模型", "By model"));
                let max = models.iter().map(|m| vnum(m, "totalTokens")).fold(1.0, f64::max);
                for m in models {
                    let id = vstr(m, "modelId");
                    let tokens = vnum(m, "totalTokens");
                    let share = vnum(m, "share");
                    let cost_m = m.get("estimatedCostUsd").cloned().unwrap_or(Value::Null);
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(if id.is_empty() { "—".into() } else { id }).size(13.0));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(RichText::new(format!("{} · {}", fmt_big(tokens), fmt_usd(&cost_m))).size(12.0).color(p.muted));
                            });
                        });
                        bar(ui, share.max(tokens / max.max(1.0)).clamp(0.0, 1.0) as f32, p.accent, 10.0);
                    });
                    ui.add_space(4.0);
                }
            }

            // ---- by day
            let daily = varr(v, "daily");
            if !daily.is_empty() {
                ui.add_space(10.0);
                widgets::section(ui, t_or("ug_by_day", "按天", "By day"));
                let max = daily.iter().map(|d| vnum(d, "tokens")).fold(1.0, f64::max);
                for d in daily {
                    let date = vstr(d, "date");
                    let tokens = vnum(d, "tokens");
                    let turns = vu64(d, "turns");
                    ui.horizontal(|ui| {
                        // Fixed columns: date | bar (fills) | "tokens · turns".
                        // (A bare `ui.vertical(|ui| bar(ui, …))` takes the whole remaining width
                        // and pushes the right-hand label outside the window.)
                        let total = ui.available_width();
                        let date_w = 92.0_f32;
                        let meta_w = 150.0_f32;
                        let bar_w = (total - date_w - meta_w - 16.0).max(40.0);
                        ui.allocate_ui_with_layout(
                            egui::vec2(date_w, 18.0),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(if date.is_empty() { "—".into() } else { date.clone() }).size(12.5),
                                    )
                                    .extend(),
                                );
                            },
                        );
                        bar_sized(ui, bar_w, ((tokens / max.max(1.0)).clamp(0.0, 1.0)) as f32, p.accent, 14.0);
                        ui.allocate_ui_with_layout(
                            egui::vec2(meta_w, 18.0),
                            Layout::right_to_left(Align::Center),
                            |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!("{} · {} {}", fmt_big(tokens), turns, t_or("ug_turns", "轮次", "turns")))
                                            .size(12.0)
                                            .color(p.muted),
                                    )
                                    .extend(),
                                );
                            },
                        );
                    });
                    ui.add_space(4.0);
                }
            }

            // ---- top sessions
            let top = varr(v, "topSessions");
            if !top.is_empty() {
                ui.add_space(10.0);
                widgets::section(ui, t_or("ug_top", "最常用会话", "Top sessions"));
                for t in top.iter().take(10) {
                    let title = vstr(t, "title");
                    let sid = vstr(t, "sessionId");
                    let label = if title.is_empty() { sid.clone() } else { title };
                    ui.horizontal(|ui| {
                        ui.add(egui::Label::new(RichText::new(label).size(12.5)).truncate());
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(RichText::new(fmt_big(vnum(t, "totalTokens"))).size(12.0).color(p.muted));
                        });
                    });
                }
            }
        });
}

fn bar(ui: &mut egui::Ui, frac: f32, color: Color32, height: f32) {
    bar_sized(ui, ui.available_width(), frac, color, height);
}

fn bar_sized(ui: &mut egui::Ui, width: f32, frac: f32, color: Color32, height: f32) {
    let frac = frac.clamp(0.0, 1.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(4), ui.visuals().widgets.inactive.weak_bg_fill);
    if frac > 0.0 {
        let inner = egui::Rect::from_min_size(rect.min, egui::vec2(rect.width() * frac, height));
        painter.rect_filled(inner, CornerRadius::same(4), color);
    }
}
