//! Ctrl+K command palette: filtered command list, keyboard navigation (↑/↓/Enter),
//! backdrop click / Esc to close.
//!
//! Command ids carry the action prefix; `run` dispatches on them. Real backend calls go
//! through `events::*` or `net::spawn`; nothing here is a placeholder.

use crate::events;
use crate::i18n::{t, t_or};
use crate::net;
use crate::state::*;
use crate::theme::Palette;
use crate::ui::widgets;
use crate::util::*;
use egui::{Align, Color32, Id, Layout, Margin, RichText, ScrollArea, Sense};
use serde_json::{json, Value};

// ------------------------------------------------------------------ command builder

/// Build the full command list for the current state. Public by contract.
pub fn items(st: &AppState) -> Vec<CmdItem> {
    let zh = crate::i18n::is_zh();
    let mut out: Vec<CmdItem> = Vec::new();

    let act = t("actions");
    let pages = t_or("pages", "页面", "Pages");
    let settings = t("set");
    let model_g = t_or("model", "模型", "Model");
    let perm_g = t("permT");
    let rec_g = t("rec");
    let theme_g = t("theme");

    // ---- global actions
    out.push(CmdItem {
        id: "new".into(),
        title: t("new"),
        group: act.clone(),
        hint: "".into(),
        keywords: "new chat 新对话 新建".into(),
    });
    out.push(CmdItem {
        id: "refresh".into(),
        title: t_or("refresh", "刷新会话列表", "Refresh sessions"),
        group: act.clone(),
        hint: "".into(),
        keywords: "refresh 刷新 会话列表".into(),
    });

    // ---- current session actions (only when one is open)
    if !st.current_sid.is_empty() {
        let cur = st
            .sessions
            .iter()
            .find(|s| vstr(s, "id") == st.current_sid);
        let archived = cur.map(|s| vbool(s, "archived")).unwrap_or(false);
        if archived {
            out.push(CmdItem {
                id: "unarchive".into(),
                title: t("cm_unarchive"),
                group: act.clone(),
                hint: "".into(),
                keywords: "unarchive 取消归档".into(),
            });
        } else {
            out.push(CmdItem {
                id: "archive".into(),
                title: t("cm_archive"),
                group: act.clone(),
                hint: "".into(),
                keywords: "archive 归档".into(),
            });
        }
        out.push(CmdItem {
            id: "fork".into(),
            title: t("branch"),
            group: act.clone(),
            hint: "".into(),
            keywords: "fork branch 分支 分叉".into(),
        });
        out.push(CmdItem {
            id: "compact".into(),
            title: t_or("compact", "压缩上下文", "Compact context"),
            group: act.clone(),
            hint: "".into(),
            keywords: "compact 压缩 上下文 context".into(),
        });
        out.push(CmdItem {
            id: "delete".into(),
            title: t("cm_delete"),
            group: act.clone(),
            hint: "".into(),
            keywords: "delete 删除 移除".into(),
        });
    }

    // ---- settings tabs
    out.push(CmdItem {
        id: "set:g".into(),
        title: t_or("set_g", "设置 · 通用", "Settings · General"),
        group: settings.clone(),
        hint: "".into(),
        keywords: "settings general 通用 设置".into(),
    });
    out.push(CmdItem {
        id: "set:s".into(),
        title: t_or("set_s", "设置 · 供应商 / 模型", "Settings · Providers"),
        group: settings.clone(),
        hint: "".into(),
        keywords: "settings providers 供应商 模型".into(),
    });
    out.push(CmdItem {
        id: "pairing".into(),
        title: t_or("pairing", "手机配对", "Pair phone"),
        group: settings.clone(),
        hint: "".into(),
        keywords: "pairing phone 配对 手机 二维码".into(),
    });

    // ---- theme
    let cur_theme = st.cfg_str("theme", "auto");
    for th in ["light", "dark", "auto"] {
        let label = match th {
            "light" => t_or("theme_light", "浅色模式", "Light"),
            "dark" => t_or("theme_dark", "深色模式", "Dark"),
            _ => t_or("theme_auto", "跟随系统", "System"),
        };
        out.push(CmdItem {
            id: format!("theme:{}", th),
            title: format!("{} · {}", t("theme"), label),
            group: theme_g.clone(),
            hint: if cur_theme == th { "✓".into() } else { String::new() },
            keywords: "theme color light dark auto 主题 配色 浅色 深色".into(),
        });
    }

    // ---- pages
    out.push(CmdItem {
        id: "page:plugins".into(),
        title: t("plugins"),
        group: pages.clone(),
        hint: "".into(),
        keywords: "plugins 插件".into(),
    });
    out.push(CmdItem {
        id: "page:auto".into(),
        title: t("autom"),
        group: pages.clone(),
        hint: "".into(),
        keywords: "automation 自动化 定时".into(),
    });
    out.push(CmdItem {
        id: "page:team".into(),
        title: t("team"),
        group: pages.clone(),
        hint: "".into(),
        keywords: "team 团队 大纲".into(),
    });
    out.push(CmdItem {
        id: "page:usage".into(),
        title: t_or("usage", "使用统计", "Usage"),
        group: pages.clone(),
        hint: "".into(),
        keywords: "usage stats 统计 用量".into(),
    });

    // ---- models
    for m in &st.models {
        let val = vstr(m, "value");
        if val.is_empty() {
            continue;
        }
        out.push(CmdItem {
            id: format!("model:{}", val),
            title: model_label(&st.models, &val),
            group: model_g.clone(),
            hint: "".into(),
            keywords: format!("model 模型 provider {}", vstr(m, "provider")),
        });
    }

    // ---- permission modes
    for mode in ["ask", "ws", "full"] {
        let label = match mode {
            "ws" => t("p_ws"),
            "full" => t("p_full"),
            _ => t("p_ask"),
        };
        out.push(CmdItem {
            id: format!("perm:{}", mode),
            title: format!("{} · {}", t("permT"), label),
            group: perm_g.clone(),
            hint: if st.perm_mode == mode { "✓".into() } else { String::new() },
            keywords: "permission perm 权限 询问 完全 工作区".into(),
        });
    }

    // ---- recent sessions
    for s in st
        .sessions
        .iter()
        .filter(|s| !vbool(s, "archived"))
        .take(12)
    {
        let sid = vstr(s, "id");
        if sid.is_empty() {
            continue;
        }
        let title = {
            let t = vstr(s, "title");
            if t.is_empty() {
                t_or("untitled", "未命名", "Untitled")
            } else {
                t
            }
        };
        let ago = fmt_ago(norm_ts(vu64(s, "updated_at")), zh);
        out.push(CmdItem {
            id: format!("session:{}", sid),
            title,
            group: rec_g.clone(),
            hint: ago,
            keywords: format!("chat session {}", vstr(s, "workspace")),
        });
    }

    out.push(CmdItem {
        id: "quit".into(),
        title: t_or("quit", "退出应用", "Quit app"),
        group: act.clone(),
        hint: "".into(),
        keywords: "quit exit 退出 关闭 窗口".into(),
    });

    out
}

// ------------------------------------------------------------------ actions

fn close_panel() {
    with_mut(|st| {
        st.palette_open = false;
        st.palette_q.clear();
        st.palette_idx = 0;
    });
}

fn patch_theme(th: &str) {
    events::patch_config(json!({"theme": th}));
    with_mut(|st| {
        if let Some(o) = st.config.as_object_mut() {
            o.insert("theme".into(), json!(th));
        }
    });
}

fn fork_current() {
    let (sid, base) = with(|st| {
        (
            st.current_sid.clone(),
            st.sessions
                .iter()
                .find(|s| vstr(s, "id") == st.current_sid)
                .map(|s| vstr(s, "title"))
                .unwrap_or_default(),
        )
    });
    if sid.is_empty() {
        return;
    }
    let zh = crate::i18n::is_zh();
    let suffix = if zh { " · 分支" } else { " · Branch" };
    let title = if base.is_empty() {
        t_or("untitled", "未命名", "Untitled")
    } else {
        base
    };
    let body = json!({"session_id": sid, "title": format!("{}{}", title, suffix), "side": false});
    net::spawn(async move {
        match net::post("/api/session/fork", body).await {
            Ok(v) => {
                let nid = vstr(v.get("session").unwrap_or(&Value::Null), "id");
                with_mut(|st| st.toast_ok(if zh { "已创建分支会话" } else { "Branch created" }));
                events::refresh_sessions();
                if !nid.is_empty() {
                    events::open_session(&nid);
                }
            }
            Err(e) => with_mut(|st| st.toast_err(format!("fork: {}", e))),
        }
    });
}

fn delete_current() {
    let (sid, title) = with(|st| {
        (
            st.current_sid.clone(),
            st.sessions
                .iter()
                .find(|s| vstr(s, "id") == st.current_sid)
                .map(|s| vstr(s, "title"))
                .unwrap_or_default(),
        )
    });
    if sid.is_empty() {
        return;
    }
    widgets::ask_confirm(
        t("cm_delete"),
        format!("{}：{}\n{}", t("cm_delete"), title, t_or("cf_del_hint", "此操作不可恢复。", "This cannot be undone.")),
        t("cm_delete"),
        true,
        move || {
            net::spawn(async move {
                let was_current = with(|st| st.current_sid == sid);
                match net::delete(&format!("/api/sessions/{}", sid)).await {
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

fn run(ctx: &egui::Context, cmd: &CmdItem) {
    match cmd.id.as_str() {
        "new" => events::new_chat(),
        "refresh" => events::refresh_sessions(),
        "archive" => {
            let sid = with(|st| st.current_sid.clone());
            if !sid.is_empty() {
                net::spawn(async move {
                    match net::post(&format!("/api/sessions/{}/archive", sid), json!({"stop": false})).await {
                        Ok(_) => with_mut(|st| st.toast_ok(t("arch_done"))),
                        Err(e) => with_mut(|st| st.toast_err(format!("archive: {}", e))),
                    }
                    events::refresh_sessions();
                });
            }
        }
        "unarchive" => {
            let sid = with(|st| st.current_sid.clone());
            if !sid.is_empty() {
                net::spawn(async move {
                    match net::post_empty(&format!("/api/sessions/{}/unarchive", sid)).await {
                        Ok(_) => with_mut(|st| st.toast_ok(t("unarch_done"))),
                        Err(e) => with_mut(|st| st.toast_err(format!("unarchive: {}", e))),
                    }
                    events::refresh_sessions();
                });
            }
        }
        "fork" => fork_current(),
        "delete" => delete_current(),
        "compact" => {
            let sid = with(|st| st.current_sid.clone());
            if !sid.is_empty() {
                net::spawn(async move {
                    match net::post(&format!("/api/sessions/{}/compact", sid), json!({})).await {
                        Ok(_) => with_mut(|st| st.toast_ok(t_or("compact_ok", "已触发上下文压缩", "Compacting context…"))),
                        Err(e) => with_mut(|st| st.toast_err(format!("compact: {}", e))),
                    }
                });
            }
        }
        "set:g" => with_mut(|st| {
            st.settings_open = true;
            st.settings_tab = "g".into();
        }),
        "set:s" => with_mut(|st| {
            st.settings_open = true;
            st.settings_tab = "s".into();
        }),
        "pairing" => with_mut(|st| {
            st.settings_open = true;
            st.settings_tab = "phone".into();
        }),
        "theme:light" => patch_theme("light"),
        "theme:dark" => patch_theme("dark"),
        "theme:auto" => patch_theme("auto"),
        "page:plugins" => with_mut(|st| st.page = Page::Plugins),
        "page:auto" => with_mut(|st| st.page = Page::Auto),
        "page:team" => with_mut(|st| st.page = Page::Team),
        "page:usage" => with_mut(|st| st.page = Page::Usage),
        "quit" => {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        other => {
            if let Some(v) = other.strip_prefix("model:") {
                let val = v.to_string();
                with_mut(|st| {
                    st.model_sel = val.clone();
                    st.set_pref("model_sel", json!(val));
                });
                events::patch_config(json!({"model": val}));
            } else if let Some(m) = other.strip_prefix("perm:") {
                if matches!(m, "ask" | "ws" | "full") {
                    with_mut(|st| {
                        st.perm_mode = m.into();
                        st.set_pref("perm_mode", json!(m));
                    });
                }
            } else if let Some(sid) = other.strip_prefix("session:") {
                events::open_session(sid);
            }
        }
    }
}

// ------------------------------------------------------------------ window

pub fn window(ctx: &egui::Context, p: &Palette) {
    let all = with(|st| items(st));
    let q = with(|st| st.palette_q.clone());
    let idx0 = with(|st| st.palette_idx);

    let ql = q.trim().to_lowercase();
    let filtered: Vec<CmdItem> = all
        .into_iter()
        .filter(|c| {
            ql.is_empty()
                || c.title.to_lowercase().contains(&ql)
                || c.keywords.to_lowercase().contains(&ql)
        })
        .collect();
    let n = filtered.len();

    let mut idx = idx0.min(n.saturating_sub(1));

    let modal = egui::Modal::new(Id::unique("parable_cmdk")).show(ctx, |ui| {
        ui.set_max_width(560.0);
        let mut query = q.clone();
        let resp = ui.add(
            egui::TextEdit::singleline(&mut query)
                .hint_text(&t("search"))
                .desired_width(ui.available_width())
                .margin(Margin::symmetric(10, 8)),
        );
        resp.request_focus();
        if resp.changed() {
            with_mut(|st| {
                st.palette_q = query.clone();
                st.palette_idx = 0;
            });
        }

        // keyboard navigation
        let up = ctx.input(|i| i.key_pressed(egui::Key::ArrowUp));
        let down = ctx.input(|i| i.key_pressed(egui::Key::ArrowDown));
        let enter = ctx.input(|i| i.key_pressed(egui::Key::Enter));
        if n > 0 {
            if up {
                idx = (idx + n - 1) % n;
            }
            if down {
                idx = (idx + 1) % n;
            }
        }
        with_mut(|st| st.palette_idx = idx);

        ui.add_space(6.0);
        ScrollArea::vertical()
            .id_salt("cmdk_list")
            .auto_shrink([false, false])
            .max_height(360.0)
            .show(ui, |ui| {
                if filtered.is_empty() {
                    ui.add_space(8.0);
                    widgets::muted(ui, &t("noresult"));
                    return;
                }
                let mut group: Option<String> = None;
                for (i, cmd) in filtered.iter().enumerate() {
                    if group.as_deref() != Some(cmd.group.as_str()) {
                        group = Some(cmd.group.clone());
                        ui.add_space(4.0);
                        ui.add(egui::Label::new(RichText::new(&cmd.group).strong().size(11.5).color(p.muted)));
                    }
                    let selected = i == idx;
                    // Fixed-height row (available_rect_before_wrap() is the whole remaining
                    // list height, which made one row swallow the entire palette).
                    let (rect, resp) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), 34.0),
                        Sense::click(),
                    );
                    if selected {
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
                    let mut row = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(rect.shrink2(egui::vec2(12.0, 0.0)))
                            .layout(Layout::left_to_right(Align::Center)),
                    );
                    row.add(egui::Label::new(RichText::new(&cmd.title).size(13.0)).truncate());
                    row.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add(egui::Label::new(RichText::new(&cmd.hint).size(11.0).color(p.muted)).truncate());
                    });
                    if resp.clicked() {
                        idx = i;
                        run(ctx, cmd);
                        close_panel();
                    }
                }
            });

        if n > 0 && enter {
            if let Some(cmd) = filtered.get(idx) {
                run(ctx, cmd);
            }
            close_panel();
        }
    });

    if modal.should_close() {
        close_panel();
    }
}
