//! 插件页：本地插件（manifest / dsh）、技能（SKILL.md）、MCP 服务器。
//!
//! 数据全部走与 Web UI 相同的 `/api/*` 端点：
//! - `GET /api/plugins` — 本地插件清单（含声明的命令、工具、设置项）。
//! - `POST /api/plugins/{id}/toggle`、`DELETE /api/plugins/{id}`、`POST /api/plugins/{id}/settings`。
//! - `GET /api/skills` — 用户 / 项目作用域技能清单 + 加载诊断。
//! - `POST /api/skills/{scope}/{id}/enabled` — 启用 / 停用技能。
//! - `GET /api/mcp`、`POST /api/mcp/connect` — MCP 服务器配置与实时连接状态。

use crate::i18n::{t, t_or, is_zh};
use crate::net;
use crate::state::{with, with_mut};
use crate::theme::Palette;
use crate::ui::widgets;
use crate::util::{vbool, vnum, vstr, vstr_or, varr};
use egui::{Align, Layout, RichText};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

#[derive(Default)]
struct Cache {
    loaded: bool,
    loading: bool,
    err: String,
    last_tick: u64,
    /// 当前子页签：`plugins` | `skills` | `mcp`。
    tab: String,
    plugins: Vec<Value>,
    skills: Vec<Value>,
    problems: Vec<Value>,
    /// `{ servers: [...], status: [...] }`。
    mcp: Value,
    /// 本地未提交成功的设置值：插件 id -> 覆盖值对象。
    settings: HashMap<String, Value>,
}

fn cache() -> &'static Mutex<Cache> {
    static C: OnceLock<Mutex<Cache>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(Cache::default()))
}

fn load(force: bool) {
    {
        let c = cache().lock().unwrap_or_else(|p| p.into_inner());
        if !force && c.loaded {
            return;
        }
        if c.loading {
            return;
        }
    }
    {
        let mut c = cache().lock().unwrap_or_else(|p| p.into_inner());
        c.loading = true;
        c.err.clear();
    }
    net::spawn(async {
        let plugins = net::get("/api/plugins").await;
        let skills = net::get("/api/skills").await;
        let mcp = net::get("/api/mcp").await;
        let mut err = String::new();
        let mut plugins_v = Vec::new();
        let mut skills_v = Vec::new();
        let mut problems = Vec::new();
        let mut mcp_v = Value::Null;
        match plugins {
            Ok(v) => plugins_v = varr(&v, "plugins").to_vec(),
            Err(e) => err = format!("plugins: {e}"),
        }
        match skills {
            Ok(v) => {
                skills_v = varr(&v, "skills").to_vec();
                problems = varr(&v, "problems").to_vec();
            }
            Err(e) => {
                if err.is_empty() {
                    err = format!("skills: {e}");
                }
            }
        }
        match mcp {
            Ok(v) => mcp_v = v,
            Err(e) => {
                if err.is_empty() {
                    err = format!("mcp: {e}");
                }
            }
        }
        let mut c = cache().lock().unwrap_or_else(|p| p.into_inner());
        c.plugins = plugins_v;
        c.skills = skills_v;
        c.problems = problems;
        c.mcp = mcp_v;
        c.loaded = true;
        c.loading = false;
        c.err = err;
    });
}

fn reload() {
    {
        let mut c = cache().lock().unwrap_or_else(|p| p.into_inner());
        c.loaded = false;
    }
    load(true);
}

fn toast_ok(text: &str) {
    with_mut(|st| st.toast_ok(text.to_string()));
}

fn toast_err(e: String) {
    with_mut(|st| st.toast_err(e));
}

/// 读取 kv 里页头刷新按钮写入的时间戳，用于响应「刷新」点击。
fn refresh_tick() -> u64 {
    with(|st| st.kv_get("page_refresh").and_then(|v| v.as_u64()).unwrap_or(0))
}

pub fn page(ui: &mut egui::Ui, p: &Palette) {
    let tick = refresh_tick();
    let force = {
        let mut c = cache().lock().unwrap_or_else(|p| p.into_inner());
        let f = tick != c.last_tick;
        c.last_tick = tick;
        f
    };
    load(force);

    let current_tab = {
        let c = cache().lock().unwrap_or_else(|p| p.into_inner());
        c.tab.clone()
    };
    let mut clicked_tab: Option<String> = None;

    crate::ui::page_header(
        ui,
        &t("plugins"),
        &t_or("pl_sub", "本地插件、技能与 MCP 扩展", "Local plugins, skills and MCP servers"),
        p,
    );

    ui.horizontal(|ui| {
        let tabs = [
            ("plugins", t("plugins")),
            ("skills", t_or("sk_title", "技能", "Skills")),
            ("mcp", t_or("mcp_tab", "MCP 服务器", "MCP servers")),
        ];
        for (id, label) in tabs {
            let on = current_tab == id;
            if widgets::pill(ui, &label, on, p.accent).clicked() {
                clicked_tab = Some(id.to_string());
            }
        }
    });
    if let Some(t) = clicked_tab {
        let mut w = cache().lock().unwrap_or_else(|p| p.into_inner());
        w.tab = t;
    }
    ui.add_space(8.0);

    let c = cache().lock().unwrap_or_else(|p| p.into_inner());

    if c.loading && !c.loaded {
        ui.vertical_centered(|ui| {
            ui.add_space(20.0);
            ui.spinner();
            ui.label(RichText::new(t_or("loading", "加载中…", "Loading…")).color(p.muted));
        });
        return;
    }
    if !c.err.is_empty() {
        crate::ui::err_line(ui, &c.err, p);
        return;
    }

    egui::ScrollArea::vertical()
        .id_salt(("plugins_scroll", c.tab.as_str()))
        .auto_shrink([false, false])
        .show(ui, |ui| match c.tab.as_str() {
            "skills" => draw_skills(ui, p, &c),
            "mcp" => draw_mcp(ui, p, &c),
            _ => draw_plugins(ui, p, &c),
        });
}

// ------------------------------------------------------------------ 本地插件

fn draw_plugins(ui: &mut egui::Ui, p: &Palette, c: &Cache) {
    if c.plugins.is_empty() {
        ui.vertical_centered(|ui| {
            ui.add_space(16.0);
            ui.label(RichText::new(t_or("pl_empty", "还没有插件。把插件包放到 ~/.parable/plugins 后点刷新。", "No plugins yet. Drop a package into ~/.parable/plugins and refresh.")).color(p.muted));
        });
        return;
    }
    for pl in &c.plugins {
        let id = vstr(pl, "id");
        let name = vstr_or(pl, &["name", "id"]);
        let enabled = vbool(pl, "enabled");
        let version = vstr(pl, "version");
        let source = vstr(pl, "source");
        let desc = vstr(pl, "description");

        widgets::card(ui, p.card, p.card_border, |ui| {
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&name).strong().size(14.0));
                        if !version.is_empty() {
                            widgets::chip(ui, &version, p.code_bg, p.muted);
                        }
                        if !source.is_empty() {
                            widgets::chip(ui, &source, p.code_bg, p.muted);
                        }
                        if enabled {
                            widgets::badge(ui, &t_or("enabled", "已启用", "Enabled"), p.ok);
                        } else {
                            widgets::badge(ui, &t_or("disabled", "已停用", "Disabled"), p.muted);
                        }
                        if source == "dsh" && !vbool(pl, "extractable") {
                            widgets::badge(ui, &t_or("pl_js_only", "含 JS 代码，仅提取声明", "JS code — declarations only"), p.warn);
                        }
                    });
                    if !desc.is_empty() {
                        ui.label(RichText::new(desc).size(12.5).color(p.muted));
                    }
                    let caps = plugin_caps(pl);
                    if !caps.is_empty() {
                        ui.label(RichText::new(caps).size(12.0).color(p.muted));
                    }
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.small_button(if enabled { t_or("disable", "停用", "Disable") } else { t_or("enable", "启用", "Enable") }).clicked() {
                        let id = id.clone();
                        net::spawn(async move {
                            match net::post(&format!("/api/plugins/{}/toggle", net::urlencode(&id)), json!({})).await {
                                Ok(_) => reload(),
                                Err(e) => toast_err(e),
                            }
                        });
                    }
                    let id_del = id.clone();
                    let name_del = name.clone();
                    if ui.small_button(t_or("delete", "删除", "Delete")).on_hover_text(t_or("pl_del_tip", "删除插件目录和它定义的工具", "Remove the plugin directory and its tools")).clicked() {
                        widgets::ask_confirm(
                            t_or("pl_del_title", "删除插件", "Delete plugin"),
                            &format!("{}「{}」？", t_or("pl_del_body", "确定删除", "Delete"), name_del),
                            t_or("delete", "删除", "Delete"),
                            true,
                            move || {
                                let id = id_del.clone();
                                net::spawn(async move {
                                    match net::delete(&format!("/api/plugins/{}", net::urlencode(&id))).await {
                                        Ok(_) => reload(),
                                        Err(e) => toast_err(e),
                                    }
                                });
                            },
                        );
                    }
                });
            });

            widgets::collapsible(ui, &format!("plugin_detail_{}", id), &t_or("pl_detail", "详情", "Details"), false, |ui| {
                render_plugin_detail(ui, p, c, pl, &id);
            });
        });
        ui.add_space(6.0);
    }
}

fn plugin_caps(pl: &Value) -> String {
    let zh = is_zh();
    let mut caps: Vec<String> = Vec::new();
    let cmds = varr(pl, "commands");
    if !cmds.is_empty() {
        let names: Vec<String> = cmds.iter().map(|c| format!("/{}", vstr(c, "name"))).collect();
        caps.push(format!("{} {}", if zh { "命令" } else { "commands" }, names.join(" ")));
    }
    let tools = varr(pl, "tools");
    if !tools.is_empty() {
        let names: Vec<String> = tools.iter().map(|x| vstr(x, "name")).collect();
        caps.push(format!("{} {}", if zh { "工具" } else { "tools" }, names.join(" ")));
    }
    if !vstr(pl, "prompt").is_empty() {
        caps.push(if zh { "系统提示词注入".to_string() } else { "system prompt injection".to_string() });
    }
    if vbool(pl, "styles") {
        caps.push(if zh { "注入样式".to_string() } else { "injects CSS".to_string() });
    }
    let n = varr(pl, "settings").len();
    if n > 0 {
        caps.push(format!("{} {}", if zh { "设置项" } else { "settings" }, n));
    }
    caps.join(" · ")
}

fn render_plugin_detail(ui: &mut egui::Ui, p: &Palette, c: &Cache, pl: &Value, id: &str) {
    let cmds = varr(pl, "commands");
    if !cmds.is_empty() {
        widgets::section(ui, &t_or("pl_commands", "命令", "Commands"));
        for c in cmds {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("/{}", vstr(c, "name"))).monospace().size(12.0).color(p.accent));
                let d = vstr(c, "description");
                if !d.is_empty() {
                    ui.label(RichText::new(d).size(12.0).color(p.muted));
                }
            });
        }
    }
    let tools = varr(pl, "tools");
    if !tools.is_empty() {
        widgets::section(ui, &t_or("pl_tools", "工具", "Tools"));
        for t in tools {
            ui.horizontal(|ui| {
                ui.label(RichText::new(vstr(t, "name")).monospace().size(12.0).strong());
                let d = vstr(t, "description");
                if !d.is_empty() {
                    ui.label(RichText::new(d).size(12.0).color(p.muted));
                }
            });
            let cmd = vstr(t, "command");
            if !cmd.is_empty() {
                ui.label(RichText::new(cmd).monospace().size(11.5).color(p.muted));
            }
        }
    }
    let prompt = vstr(pl, "prompt");
    if !prompt.is_empty() {
        widgets::section(ui, &t_or("pl_prompt", "系统提示词", "System prompt"));
        crate::ui::markdown::render(ui, &prompt, p);
    }

    let decls = varr(pl, "settings");
    if !decls.is_empty() {
        widgets::section(ui, &t_or("pl_settings", "设置", "Settings"));
        let base = pl.get("settings_values").cloned().unwrap_or(Value::Null);
        let edits = c.settings.get(id).cloned().unwrap_or(Value::Null);
        for s in decls {
            let key = vstr(s, "key");
            if key.is_empty() {
                continue;
            }
            let label = if vstr(s, "label").is_empty() { key.clone() } else { vstr(s, "label") };
            let current = merged_value(&edits, &base, &key);
            let kind_raw = vstr_or(s, &["kind"]);
            let kind = if kind_raw.is_empty() { "text".to_string() } else { kind_raw };
            ui.horizontal(|ui| {
                ui.set_min_width(140.0);
                ui.label(RichText::new(label).size(12.5));
                match kind.as_str() {
                    "bool" => {
                        let mut on = current_is_true(&current);
                        if ui.checkbox(&mut on, "").changed() {
                            save_setting(c, id, &key, Value::Bool(on));
                        }
                    }
                    "select" => {
                        let mut cur = vstr(&current, "");
                        let opts = varr(s, "options").iter().map(|o| vstr(o, "")).collect::<Vec<_>>();
        egui::ComboBox::from_id_salt(format!("pl_sel_{}_{}", id, key))
                            .selected_text(if cur.is_empty() { "—".into() } else { cur.clone() })
                            .show_ui(ui, |ui| {
                                for o in opts {
                                    ui.selectable_value(&mut cur, o.clone(), o.clone());
                                }
                            });
                        if cur != vstr(&current, "") {
                            save_setting(c, id, &key, Value::String(cur));
                        }
                    }
                    "password" | "number" => {
                        let mut text = if current.is_null() { String::new() } else { vstr(&current, "") };
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut text)
                                .desired_width(220.0)
                                .password(kind == "password")
                                .hint_text(""),
                        );
                        if resp.changed() {
                            let val = if kind == "number" {
                                let n = vnum(&Value::String(text.clone()), "");
                                match serde_json::Number::from_f64(n) {
                                    Some(num) => Value::Number(num),
                                    None => Value::String(text),
                                }
                            } else {
                                Value::String(text)
                            };
                            save_setting(c, id, &key, val);
                        }
                    }
                    _ => {
                        let mut text = if current.is_null() { String::new() } else { vstr(&current, "") };
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut text).desired_width(220.0).hint_text(""),
                        );
                        if resp.changed() {
                            save_setting(c, id, &key, Value::String(text));
                        }
                    }
                }
            });
            let help = vstr(s, "help");
            if !help.is_empty() {
                widgets::muted(ui, &help);
            }
        }
    }
}

fn current_is_true(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_i64().unwrap_or(0) != 0,
        Value::String(s) => s == "true" || s == "1",
        _ => false,
    }
}

fn merged_value(edits: &Value, base: &Value, key: &str) -> Value {
    if let Some(e) = edits.get(key) {
        return e.clone();
    }
    base.get(key).cloned().unwrap_or(Value::Null)
}

fn save_setting(c: &Cache, id: &str, key: &str, val: Value) {
    // 本地先落一份乐观值，再把合并后的整包提交给后端（避免逐键覆盖丢值）。
    let merged = {
        let mut obj = serde_json::Map::new();
        if let Some(b) = c.settings.get(id) {
            if let Value::Object(b) = b {
                for (k, v) in b {
                    obj.insert(k.clone(), v.clone());
                }
            }
        }
        obj.insert(key.to_string(), val);
        Value::Object(obj)
    };
    {
        let mut w = cache().lock().unwrap_or_else(|p| p.into_inner());
        w.settings.insert(id.to_string(), merged.clone());
    }
    let id = id.to_string();
    net::spawn(async move {
        match net::post(&format!("/api/plugins/{}/settings", net::urlencode(&id)), json!({"values": merged})).await {
            Ok(_) => toast_ok(&t_or("saved", "已保存", "Saved")),
            Err(e) => toast_err(e),
        }
    });
}

// ------------------------------------------------------------------ 技能

fn draw_skills(ui: &mut egui::Ui, p: &Palette, c: &Cache) {
    if c.skills.is_empty() && c.problems.is_empty() {
        ui.vertical_centered(|ui| {
            ui.add_space(16.0);
            ui.label(RichText::new(t_or("sk_none", "还没有技能，点击「新建」或从社区导入。", "No skills yet.")).color(p.muted));
        });
        return;
    }
    for sk in &c.skills {
        let id = vstr(sk, "id");
        let name = vstr_or(sk, &["name", "id"]);
        let scope = vstr(sk, "scope");
        let enabled = vbool(sk, "enabled");
        let desc = vstr(sk, "description");
        let warnings = varr(sk, "warnings");
        widgets::card(ui, p.card, p.card_border, |ui| {
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&name).strong().size(14.0));
                        widgets::chip(ui, &scope_label(&scope), p.code_bg, p.muted);
                        if enabled {
                            widgets::badge(ui, &t_or("enabled", "已启用", "Enabled"), p.ok);
                        } else {
                            widgets::badge(ui, &t_or("disabled", "已停用", "Disabled"), p.muted);
                        }
                    });
                    if !desc.is_empty() {
                        ui.label(RichText::new(desc).size(12.5).color(p.muted));
                    }
                    for w in warnings {
                        ui.label(RichText::new(vstr(w, "")).size(11.5).color(p.warn));
                    }
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let sid = scope.clone();
                    if ui.small_button(if enabled { t_or("disable", "停用", "Disable") } else { t_or("enable", "启用", "Enable") }).clicked() {
                        let sid = sid.clone();
                        let id = id.clone();
                        net::spawn(async move {
                            match net::post(
                                &format!("/api/skills/{}/{}/enabled", net::urlencode(&sid), net::urlencode(&id)),
                                json!({"enabled": !enabled}),
                            ).await {
                                Ok(_) => reload(),
                                Err(e) => toast_err(e),
                            }
                        });
                    }
                });
            });
        });
        ui.add_space(6.0);
    }
    for pr in &c.problems {
        ui.horizontal(|ui| {
            widgets::dot(ui, p.err, 8.0);
            ui.label(RichText::new(vstr(pr, "reason")).size(12.0).color(p.err));
            ui.label(RichText::new(vstr(pr, "path")).monospace().size(11.0).color(p.muted));
        });
    }
}

fn scope_label(scope: &str) -> String {
 match scope {
        "user" => t_or("sk_user", "本机", "User"),
        "project" => t_or("sk_project", "当前项目", "Project"),
        other => other.to_string(),
    }
}

// ------------------------------------------------------------------ MCP 服务器

fn draw_mcp(ui: &mut egui::Ui, p: &Palette, c: &Cache) {
    let servers = varr(&c.mcp, "servers");
    if servers.is_empty() {
        ui.vertical_centered(|ui| {
            ui.add_space(16.0);
            ui.label(RichText::new(t_or("mcp_empty", "还没有配置 MCP 服务器，可在设置 → MCP 中添加。", "No MCP servers configured. Add one in Settings → MCP.")).color(p.muted));
        });
        return;
    }
    let status = varr(&c.mcp, "status");
    for sv in servers {
        let id = vstr(sv, "id");
        let name = vstr_or(sv, &["name", "id"]);
        let r#type = vstr_or(sv, &["type"]);
        let cmd = vstr(sv, "command");
        let url = vstr(sv, "url");
        let enabled = vbool(sv, "enabled");
        let st = status.iter().find(|s| vstr(s, "id") == id);
        let connected = st.map(|s| vbool(s, "connected")).unwrap_or(false);
        let err = st.map(|s| vstr(s, "error")).unwrap_or_default();
        let tools = st.map(|s| varr(s, "tools").len()).unwrap_or(0);

        widgets::card(ui, p.card, p.card_border, |ui| {
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&name).strong().size(14.0));
                        if !r#type.is_empty() {
                            widgets::chip(ui, &r#type, p.code_bg, p.muted);
                        }
                        if connected {
                            widgets::badge(ui, &t_or("mcp_connected", "已连接", "Connected"), p.ok);
                        } else if !enabled {
                            widgets::badge(ui, &t_or("disabled", "已停用", "Disabled"), p.muted);
                        } else {
                            widgets::badge(ui, &t_or("mcp_offline", "未连接", "Offline"), p.warn);
                        }
                        if tools > 0 {
                            widgets::chip(ui, &format!("{} tools", tools), p.code_bg, p.muted);
                        }
                    });
                    if !cmd.is_empty() {
                        ui.label(RichText::new(cmd).monospace().size(12.0).color(p.muted));
                    }
                    if !url.is_empty() {
                        ui.label(RichText::new(&url).monospace().size(12.0).color(p.muted));
                    }
                    if !err.is_empty() {
                        ui.label(RichText::new(err).size(11.5).color(p.err));
                    }
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.small_button(t_or("mcp_connect", "连接", "Connect")).clicked() {
                        let id = id.clone();
                        net::spawn(async move {
                            match net::post("/api/mcp/connect", json!({"id": id})).await {
                                Ok(_) => reload(),
                                Err(e) => toast_err(e),
                            }
                        });
                    }
                });
            });
        });
        ui.add_space(6.0);
    }
}
