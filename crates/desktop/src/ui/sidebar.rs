//! Left sidebar: brand row, new-chat button, navigation, grouped/filtered session list,
//! per-session context menu (rename / pin / archive / fork / delete) and a bottom status strip.
//!
//! State mirrors `st.sessions` (`GET /api/sessions`); all network calls go through `net::spawn`
//! and the results are written back into `AppState` / refreshed via `events::refresh_sessions`.

use crate::events;
use crate::i18n::{t, t_or};
use crate::net;
use crate::state::*;
use crate::theme::Palette;
use crate::ui::widgets;
use crate::util::*;
use egui::{Align, Color32, Id, Layout, Margin, RichText, Sense, Ui};
use serde_json::{json, Value};
use std::collections::BTreeMap;

// ------------------------------------------------------------------ session ops

/// `PATCH /api/sessions/{id}` with a partial body, then refresh the session list.
fn patch_session(id: &str, body: Value, ok_msg: String) {
    let id = id.to_string();
    net::spawn(async move {
        match net::patch(&format!("/api/sessions/{id}"), body).await {
            Ok(_) => {
                with_mut(|st| st.toast_ok(&ok_msg));
                events::refresh_sessions();
            }
            Err(e) => with_mut(|st| st.toast_err(format!("{}: {}", ok_msg, e))),
        }
    });
}

/// `POST /api/sessions/{id}/archive` (body `{stop:false}`) or `/unarchive`.
fn archive_session(id: &str, archiving: bool) {
    let id = id.to_string();
    let ok = if archiving { t("arch_done") } else { t("unarch_done") };
    net::spawn(async move {
        let res = if archiving {
            net::post(&format!("/api/sessions/{id}/archive"), json!({"stop": false})).await
        } else {
            net::post_empty(&format!("/api/sessions/{id}/unarchive")).await
        };
        match res {
            Ok(_) => {
                with_mut(|st| st.toast_ok(&ok));
                events::refresh_sessions();
            }
            Err(e) => with_mut(|st| st.toast_err(format!("{}: {}", ok, e))),
        }
    });
}

/// `POST /api/session/fork` — copy the whole history into a new branch session, then open it.
fn fork_session(id: &str, base_title: &str) {
    let zh = crate::i18n::is_zh();
    let fallback = t_or("untitled", "未命名", "Untitled");
    let suffix = if zh { " · 分支" } else { " · Branch" };
    let title = if base_title.is_empty() {
        fallback
    } else {
        base_title.to_string()
    };
    let body = json!({
        "session_id": id,
        "title": format!("{}{}", title, suffix),
        "side": false,
    });
    net::spawn(async move {
        match net::post("/api/session/fork", body).await {
            Ok(v) => {
                let nid = vstr(v.get("session").unwrap_or(&Value::Null), "id");
                with_mut(|st| {
                    st.toast_ok(if zh { "已创建分支会话" } else { "Branch created" });
                });
                events::refresh_sessions();
                if !nid.is_empty() {
                    events::open_session(&nid);
                }
            }
            Err(e) => with_mut(|st| st.toast_err(format!("fork: {}", e))),
        }
    });
}

/// `DELETE /api/sessions/{id}` behind a confirmation dialog; opens a new chat when the
/// deleted session was the current one.
fn delete_session(id: &str, title: &str) {
    let id = id.to_string();
    let label = if title.is_empty() { t_or("untitled", "未命名", "Untitled") } else { title.to_string() };
    widgets::ask_confirm(
        t("cm_delete"),
        format!("{}：{}\n{}", t("cm_delete"), label, t_or("cf_del_hint", "此操作不可恢复。", "This cannot be undone.")),
        t("cm_delete"),
        true,
        move || {
            net::spawn(async move {
                let was_current = with(|st| st.current_sid == id);
                match net::delete(&format!("/api/sessions/{id}")).await {
                    Ok(_) => {
                        with_mut(|st| st.toast_ok(t("cm_delete")));
                        events::refresh_sessions();
                        if was_current {
                            events::new_chat();
                        }
                    }
                    Err(e) => with_mut(|st| st.toast_err(format!("delete: {}", e))),
                }
            });
        },
    );
}

// ------------------------------------------------------------------ helpers

fn workspace_name(ws: &str) -> String {
    let name = std::path::Path::new(ws)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    if name.is_empty() {
        ws.to_string()
    } else {
        name
    }
}

/// Timeline bucket label for a session's `updated_at` (epoch ms).
fn timeline_bucket(ts_ms: u64) -> &'static str {
    if ts_ms == 0 {
        return "older";
    }
    let now = now_ms();
    let day = 86_400_000u64;
    let d = now.saturating_sub(ts_ms);
    if d < day {
        "today"
    } else if d < 2 * day {
        "yesterday"
    } else if d < 7 * day {
        "week"
    } else if d < 30 * day {
        "month"
    } else {
        "older"
    }
}

fn bucket_label(key: &str) -> String {
    match key {
        "today" => t_or("today", "今天", "Today"),
        "yesterday" => t_or("yesterday", "昨天", "Yesterday"),
        "week" => t_or("last7", "近 7 天", "Last 7 days"),
        "month" => t_or("last30", "近 30 天", "Last 30 days"),
        _ => t_or("older", "更早", "Older"),
    }
}

fn state_dot(s: &Value, p: &Palette) -> Color32 {
    match vstr(s, "state").as_str() {
        "running" => p.accent,
        "waiting" => p.warn,
        "failed" => p.err,
        _ => p.muted,
    }
}

// ------------------------------------------------------------------ row rendering

struct RowCtx {
    current: bool,
    renaming: Option<(String, String)>,
}

fn session_row(ui: &mut Ui, s: &Value, cx: &RowCtx, p: &Palette) {
    let id = vstr(s, "id");
    if id.is_empty() {
        return;
    }
    let title = {
        let t = vstr(s, "title");
        if t.is_empty() {
            t_or("untitled", "未命名", "Untitled")
        } else {
            t
        }
    };
    let ws = vstr(s, "workspace");
    let pinned = vbool(s, "pinned");
    let ts = norm_ts(vu64(s, "updated_at"));
    let ago = fmt_ago(ts, crate::i18n::is_zh());
    let dot_color = state_dot(s, p);

    // Inline rename (if this row is the one being edited).
    if let Some((rid, draft)) = &cx.renaming {
        if *rid == id {
            let mut draft = draft.clone();
            let resp = ui.add(
                egui::TextEdit::singleline(&mut draft)
                    .hint_text(&title)
                    .desired_width(ui.available_width())
                    .margin(Margin::symmetric(8, 5)),
            );
            let commit = resp.lost_focus() || ui.input(|i| i.key_pressed(egui::Key::Enter));
            let cancel = ui.input(|i| i.key_pressed(egui::Key::Escape));
            if commit && !draft.trim().is_empty() {
                patch_session(&id, json!({"title": draft.trim()}), t("cm_renamed"));
                ui.ctx().data_mut(|d| d.insert_temp(Id::unique("sb_rename"), None::<(String, String)>));
            } else if cancel {
                ui.ctx().data_mut(|d| d.insert_temp(Id::unique("sb_rename"), None::<(String, String)>));
            }
            return;
        }
    }

    // Fixed-height row: `available_rect_before_wrap()` returns the whole remaining sidebar
    // height, which made the first card swallow the entire list.
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 46.0), Sense::click());
    if cx.current {
        ui.painter().rect_filled(
            rect.shrink(1.0),
            egui::CornerRadius::same(8),
            Color32::from_rgba_unmultiplied(p.accent.r(), p.accent.g(), p.accent.b(), 26),
        );
    } else if resp.hovered() {
        ui.painter().rect_filled(
            rect.shrink(1.0),
            egui::CornerRadius::same(8),
            ui.visuals().faint_bg_color,
        );
    }

    let text_color = if cx.current { ui.visuals().strong_text_color() } else { ui.visuals().text_color() };
    let title_text = if pinned { format!("📌 {}", title) } else { title.clone() };
    let sub: String = if ws.is_empty() {
        ago
    } else {
        format!("{} · {}", workspace_name(&ws), ago)
    };

    let mut row_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(egui::vec2(10.0, 4.0)))
            .layout(Layout::left_to_right(Align::Center)),
    );
    row_ui.spacing_mut().item_spacing = egui::vec2(6.0, 2.0);
    widgets::dot(&mut row_ui, dot_color, 8.0);
    row_ui.vertical(|ui| {
        ui.set_width(rect.width() - 46.0);
        ui.spacing_mut().item_spacing.y = 1.0;
        ui.add(
            egui::Label::new(RichText::new(title_text).size(13.0).color(text_color)).truncate(),
        );
        ui.add(
            egui::Label::new(RichText::new(sub).size(11.0).color(p.muted)).truncate(),
        );
    });

    resp.context_menu(|ui| {
        let arch = vbool(s, "archived");
        if ui.button(t("cm_rename")).clicked() {
            ui.ctx().data_mut(|d| {
                d.insert_temp(Id::unique("sb_rename"), Some((id.clone(), title.clone())));
            });
            egui::Popup::close_all(ui.ctx());
        }
        if ui
            .button(if pinned { t("cm_unpin") } else { t("cm_pin") })
            .clicked()
        {
            patch_session(&id, json!({"pinned": !pinned}), t("cm_pin"));
            egui::Popup::close_all(ui.ctx());
        }
        if ui
            .button(if arch { t("cm_unarchive") } else { t("cm_archive") })
            .clicked()
        {
            archive_session(&id, !arch);
            egui::Popup::close_all(ui.ctx());
        }
        if ui.button(t("branch")).clicked() {
            fork_session(&id, &title);
            egui::Popup::close_all(ui.ctx());
        }
        ui.separator();
        let del = ui.button(RichText::new(t("cm_delete")).color(p.err));
        if del.clicked() {
            delete_session(&id, &title);
            egui::Popup::close_all(ui.ctx());
        }
    });

    if resp.clicked() {
        events::open_session(&id);
    }
}

// ------------------------------------------------------------------ main render

pub fn render(ui: &mut Ui, p: &Palette) {
    let (sessions, current_sid, page, sse_connected, busy) = with(|st| {
        (
            st.sessions.clone(),
            st.current_sid.clone(),
            st.page,
            st.sse_connected,
            st.busy,
        )
    });

    // Local UI state (egui memory, survives frames within the session).
    let (view, mut archived_only, mut query, renaming) = ui.ctx().data_mut(|d| {
        let view: String = d.get_temp_mut_or(Id::unique("sb_view"), "projects".to_string()).clone();
        let arch: bool = *d.get_temp_mut_or(Id::unique("sb_archived"), false);
        let q: String = d.get_temp_mut_or(Id::unique("sb_query"), String::new()).clone();
        let rename: Option<(String, String)> = d
            .get_temp::<Option<(String, String)>>(Id::unique("sb_rename"))
            .unwrap_or(None);
        (view, arch, q, rename)
    });

    // ---- brand + new chat
    ui.horizontal(|ui| {
        ui.label(RichText::new("Parable").strong().size(16.0).color(p.accent));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.small_button(RichText::new("⟳").size(13.0))
                .on_hover_text(t_or("refresh", "刷新", "Refresh"))
                .clicked()
            {
                events::refresh_sessions();
            }
        });
    });
    ui.add_space(6.0);

    let new_btn = widgets::pill(ui, &format!("＋ {}", t("new")), false, p.accent);
    if new_btn.clicked() {
        events::new_chat();
    }
    ui.add_space(8.0);

    // ---- navigation
    let nav: &[(&str, Page, &str)] = &[
        (&t("chats"), Page::Chat, "chat"),
        (&t("plugins"), Page::Plugins, "plugins"),
        (&t("autom"), Page::Auto, "auto"),
        (&t("team"), Page::Team, "team"),
        (&t_or("usage", "使用统计", "Usage"), Page::Usage, "usage"),
    ];
    for (label, target, _) in nav {
        let active = page == *target;
        let resp = widgets::pill(ui, label, active, p.accent);
        ui.add_space(2.0);
        if resp.clicked() {
            with_mut(|st| st.page = *target);
        }
    }
    // settings entry
    let settings_open = with(|st| st.settings_open);
    if widgets::pill(ui, &format!("⚙ {}", t("set")), settings_open, p.accent).clicked() {
        with_mut(|st| {
            st.settings_open = !st.settings_open;
        });
    }
    ui.add_space(8.0);

    // ---- filter row: view switch + archived toggle + search
    ui.horizontal_wrapped(|ui| {
        let view_proj = view == "projects";
        if widgets::pill(ui, &t("view_projects"), view_proj, p.accent).clicked() {
            ui.ctx()
                .data_mut(|d| d.insert_temp(Id::unique("sb_view"), "projects".to_string()));
        }
        if widgets::pill(ui, &t("view_timeline"), !view_proj, p.accent).clicked() {
            ui.ctx()
                .data_mut(|d| d.insert_temp(Id::unique("sb_view"), "timeline".to_string()));
        }
        let arch_label = t_or("archived", "已归档", "Archived");
        let cb = egui::Checkbox::new(&mut archived_only, &arch_label);
        if ui.add(cb).changed() {
            ui.ctx().data_mut(|d| d.insert_temp(Id::unique("sb_archived"), archived_only));
            events::refresh_sessions();
        }
    });
    ui.add_space(4.0);

    let search_resp = ui.add(
        egui::TextEdit::singleline(&mut query)
            .hint_text(&t("search"))
            .desired_width(ui.available_width())
            .margin(Margin::symmetric(8, 5)),
    );
    if search_resp.changed() {
        ui.ctx()
            .data_mut(|d| d.insert_temp(Id::unique("sb_query"), query.clone()));
    }

    // ---- filter sessions client-side
    let ql = query.trim().to_lowercase();
    let filtered: Vec<Value> = sessions
        .into_iter()
        .filter(|s| {
            let arch = vbool(s, "archived");
            if arch != archived_only {
                return false;
            }
            if ql.is_empty() {
                return true;
            }
            vstr(s, "title").to_lowercase().contains(&ql)
                || vstr(s, "workspace").to_lowercase().contains(&ql)
        })
        .collect();

    // ---- group
    let mut groups: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for s in filtered {
        let key = if view == "timeline" {
            timeline_bucket(norm_ts(vu64(&s, "updated_at"))).to_string()
        } else {
            let ws = vstr(&s, "workspace");
            if ws.is_empty() {
                t("ungrouped")
            } else {
                workspace_name(&ws)
            }
        };
        groups.entry(key).or_default().push(s);
    }

    // Timeline bucket order: today → yesterday → week → month → older.
    let timeline_order = ["today", "yesterday", "week", "month", "older"];
    let ordered: Vec<(String, Vec<Value>)> = if view == "timeline" {
        let mut out: Vec<(String, Vec<Value>)> = Vec::new();
        for k in timeline_order {
            if let Some(v) = groups.remove(k) {
                out.push((k.to_string(), v));
            }
        }
        out.extend(groups);
        out
    } else {
        groups.into_iter().collect()
    };

    ui.add_space(4.0);
    let list_rect = ui.available_rect_before_wrap();
    egui::ScrollArea::vertical()
        .id_salt("sb_list")
        .auto_shrink([false, false])
        .max_height(list_rect.height().max(80.0))
        .show(ui, |ui| {
            if ordered.is_empty() {
                ui.add_space(8.0);
                widgets::muted(ui, &t_or("dk_none_session", "暂无会话", "No conversations"));
            }
            for (key, items) in ordered {
                let label = if view == "timeline" {
                    bucket_label(&key)
                } else {
                    key.clone()
                };
                let header = format!("{}  {}", label, items.len());
                egui::CollapsingHeader::new(RichText::new(header).strong().size(12.5))
                    .id_salt(Id::unique(("sb_grp", &key)))
                    .default_open(true)
                    .show(ui, |ui| {
                        for s in &items {
                            let cx = RowCtx {
                                current: vstr(s, "id") == current_sid,
                                renaming: renaming.clone(),
                            };
                            session_row(ui, s, &cx, p);
                        }
                    });
            }
        });

    // ---- bottom status strip
    ui.add_space(6.0);
    ui.separator();
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        let dot_color = if !sse_connected { p.warn } else if busy { p.accent } else { p.ok };
        widgets::dot(
            ui,
            dot_color,
            8.0,
        )
        .on_hover_text(if sse_connected {
            t_or("connected", "已连接", "Connected")
        } else {
            t_or("reconnecting", "重连中…", "Reconnecting…")
        });
        let status_text = if !sse_connected {
            t_or("reconnecting", "重连中…", "Reconnecting…")
        } else if busy {
            t("working")
        } else {
            t_or("connected", "已连接", "Connected")
        };
        ui.add(egui::Label::new(RichText::new(status_text).size(11.5).color(p.muted)));
    });
}
