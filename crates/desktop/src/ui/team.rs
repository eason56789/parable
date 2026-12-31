//! 团队大纲页：上部团队大纲（结构化 JSON 文档，预览 / 编辑 / 保存），下部智能体定义库。
//!
//! 端点（与 Web UI 同源）：
//! - `GET /api/team-outline`、`PUT /api/team-outline`。
//! - `GET /api/agents/defs`、`POST /api/agents/defs`（新建 / 更新，rename_from 触发改名）。
//! - `DELETE /api/agents/defs/{scope}/{id}`、`POST /api/agents/defs/{scope}/{id}/enabled`。
//! - `POST /api/agents/defs/run`、`GET /api/tools`。

use crate::events;
use crate::i18n::{t, t_or};
use crate::net;
use crate::state::{with, with_mut, model_label};
use crate::theme::Palette;
use crate::ui::widgets;
use crate::util::{vbool, vstr, vstr_or, varr};
use egui::{Color32, RichText};
use serde_json::{json, Value};
use std::sync::{Mutex, OnceLock};

#[derive(Clone, Default)]
struct AgentForm {
    name: String,
    description: String,
    color: String,
    model: String,
    /// -1 = 继承父级；0..3 = thinking 等级。
    thinking: i32,
    tools_all: bool,
    tools: Vec<String>,
    system_prompt: String,
    scope: String,
    rename_from: String,
}

#[derive(Default)]
struct Cache {
    loaded: bool,
    loading: bool,
    err: String,
    last_tick: u64,
    /// 大纲文档 `{ version, revision, updatedAt, teams }`。
    outline: Value,
    outline_text: String,
    outline_editing: bool,
    agents: Vec<Value>,
    agents_loaded: bool,
    problems: Vec<Value>,
    tools: Vec<Value>,
    tools_loaded: bool,
    agent_open: bool,
    agent_new: bool,
    agent: AgentForm,
    agent_err: String,
    run_open: bool,
    run_id: String,
    run_name: String,
    run_task: String,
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
        let outline = net::get("/api/team-outline").await;
        let agents = net::get("/api/agents/defs").await;
        let tools = net::get("/api/tools").await;
        let mut err = String::new();
        let mut outline_v = Value::Null;
        let mut agents_v = Vec::new();
        let mut problems = Vec::new();
        let mut tools_v = Vec::new();
        match outline {
            Ok(v) => outline_v = v.get("outline").cloned().unwrap_or(v),
            Err(e) => err = format!("outline: {e}"),
        }
        match agents {
            Ok(v) => {
                agents_v = varr(&v, "agents").to_vec();
                problems = varr(&v, "problems").to_vec();
            }
            Err(e) => {
                if err.is_empty() {
                    err = format!("agents: {e}");
                }
            }
        }
        match tools {
            Ok(v) => tools_v = varr(&v, "tools").to_vec(),
            Err(_) => {
                // 工具清单拿不到不阻塞页面，表单退化为文本输入。
            }
        }
        let mut c = cache().lock().unwrap_or_else(|p| p.into_inner());
        c.outline = outline_v;
        c.agents = agents_v;
        c.problems = problems;
        c.tools = tools_v;
        c.tools_loaded = true;
        c.agents_loaded = true;
        c.loaded = true;
        c.loading = false;
        c.err = err;
    });
}

fn reload() {
    {
        let mut c = cache().lock().unwrap_or_else(|p| p.into_inner());
        c.loaded = false;
        c.agents_loaded = false;
    }
    load(true);
}

fn toast_ok(text: &str) {
    with_mut(|st| st.toast_ok(text.to_string()));
}

fn toast_err(e: String) {
    with_mut(|st| st.toast_err(e));
}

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

    let mut c = cache().lock().unwrap_or_else(|p| p.into_inner());

    crate::ui::page_header(ui, &t("team"), &t_or("team_sub", "团队大纲与智能体库", "Team outline and agent library"), p);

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

    egui::ScrollArea::vertical().id_salt("team_scroll").auto_shrink([false, false]).show(ui, |ui| {
        draw_outline(ui, p, &mut c);
        ui.add_space(14.0);
        draw_agents(ui, p, &mut c);
    });

    if c.agent_open {
        let ctx = ui.ctx().clone();
        widgets::modal(&ctx, "agent_form", |ui| draw_agent_form(ui, p, &mut c));
    }
    if c.run_open {
        let ctx = ui.ctx().clone();
        widgets::modal(&ctx, "agent_run", |ui| draw_run_modal(ui, p, &mut c));
    }
}

// ------------------------------------------------------------------ 团队大纲

fn draw_outline(ui: &mut egui::Ui, p: &Palette, c: &mut Cache) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(t_or("team_outline", "团队大纲", "Team outline")).strong().size(14.0));
        widgets::right_row(ui, |ui| {
            let label = if c.outline_editing {
                t_or("team_preview", "返回预览", "Preview")
            } else {
                t_or("team_edit_outline", "编辑大纲", "Edit outline")
            };
            if ui.small_button(label).clicked() {
                if c.outline_editing {
                    c.outline_editing = false;
                } else {
                    c.outline_text = serde_json::to_string_pretty(&c.outline).unwrap_or_default();
                    c.outline_editing = true;
                }
            }
        });
    });
    ui.add_space(6.0);

    let teams = c.outline.get("teams").cloned().unwrap_or(Value::Null);

    if c.outline_editing {
        ui.add(
            egui::TextEdit::multiline(&mut c.outline_text)
                .desired_rows(10)
                .desired_width(ui.available_width())
                .code_editor(),
        );
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button(t_or("team_save", "保存", "Save")).clicked() {
                save_outline(&c.outline_text, c.outline.get("revision").and_then(|r| r.as_u64()).unwrap_or(0));
            }
            if ui.button(t_or("team_cancel", "取消", "Cancel")).clicked() {
                c.outline_editing = false;
            }
        });
        return;
    }

    if teams.as_array().map(|a| a.is_empty()).unwrap_or(true) {
        widgets::muted(ui, &t_or("team_outline_empty", "大纲为空：还没有队伍，可在下方定义智能体后挂到队伍里。", "Outline is empty: define agents below, then attach them to teams."));
        return;
    }
    draw_team_tree(ui, p, &teams, 0);
}

fn draw_team_tree(ui: &mut egui::Ui, p: &Palette, teams: &Value, depth: usize) {
    let arr = match teams.as_array() {
        Some(a) => a,
        None => return,
    };
    for team in arr {
        let name = vstr(team, "name");
        let note = vstr(team, "note");
        ui.horizontal(|ui| {
            ui.add_space(8.0 * depth as f32);
            ui.label(RichText::new("▸").color(p.accent));
            ui.label(RichText::new(name).strong().size(13.0));
            if !note.is_empty() {
                ui.label(RichText::new(note).size(12.0).color(p.muted));
            }
        });
        let agents = team.get("agents").cloned().unwrap_or(Value::Null);
        if let Some(ag) = agents.as_array() {
            for a in ag {
                let aid = vstr(a, "agentId");
                let scope = vstr(a, "scope");
                ui.horizontal(|ui| {
                    ui.add_space(8.0 * depth as f32 + 16.0);
                    widgets::dot(ui, p.accent, 6.0);
                    ui.label(RichText::new(format!("@{}", aid)).monospace().size(12.0).color(p.muted));
                    widgets::chip(ui, &scope, p.code_bg, p.muted);
                });
            }
        }
        let subs = team.get("teams").cloned().unwrap_or(Value::Null);
        draw_team_tree(ui, p, &subs, depth + 1);
    }
}

fn save_outline(text: &str, revision: u64) {
    let text = text.to_string();
    net::spawn(async move {
        let parsed: Value = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(e) => {
                toast_err(format!("JSON: {e}"));
                return;
            }
        };
        let teams = match parsed.get("teams").and_then(|t| t.as_array()) {
            Some(a) => Value::Array(a.clone()),
            None => Value::Array(vec![]),
        };
        let body = json!({"expected_revision": revision, "teams": teams});
        match net::put("/api/team-outline", body).await {
            Ok(v) => {
                let mut w = cache().lock().unwrap_or_else(|p| p.into_inner());
                w.outline = v.get("outline").cloned().unwrap_or(v);
                w.outline_editing = false;
                toast_ok(&t_or("team_saved", "大纲已保存", "Outline saved"));
            }
            Err(e) => toast_err(e),
        }
    });
}

// ------------------------------------------------------------------ 智能体定义库

fn draw_agents(ui: &mut egui::Ui, p: &Palette, c: &mut Cache) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(t_or("team_agents", "智能体定义", "Agent definitions")).strong().size(14.0));
        widgets::right_row(ui, |ui| {
            if ui.button(format!("+ {}", t_or("team_new", "新建智能体", "New agent"))).clicked() {
                c.agent = AgentForm {
                    scope: "user".into(),
                    color: "blue".into(),
                    thinking: -1,
                    tools_all: true,
                    ..Default::default()
                };
                c.agent_new = true;
                c.agent_err.clear();
                c.agent_open = true;
            }
        });
    });
    ui.add_space(6.0);

    if !c.agents_loaded {
        widgets::muted(ui, &t_or("loading", "加载中…", "Loading…"));
        return;
    }
    if c.agents.is_empty() {
        widgets::muted(ui, &t_or("team_agents_empty", "还没有保存的智能体定义。", "No saved agent definitions."));
    } else {
        // 按作用域分组：user 在前，project 在后（克隆后再分组，避免借用冲突）。
        let mut user: Vec<Value> = c.agents.iter().filter(|a| vstr(a, "scope") != "project").cloned().collect();
        let mut project: Vec<Value> = c.agents.iter().filter(|a| vstr(a, "scope") == "project").cloned().collect();
        user.sort_by_key(|a| vstr(a, "name"));
        project.sort_by_key(|a| vstr(a, "name"));
        for (scope, list) in [("user", user), ("project", project)] {
            if list.is_empty() {
                continue;
            }
            widgets::section(ui, &match scope {
                "project" => t_or("team_scope_project", "当前项目", "Project"),
                _ => t_or("team_scope_user", "本机", "User"),
            });
            for def in &list {
                draw_agent_row(ui, p, c, def);
                ui.add_space(6.0);
            }
        }
    }
    for pr in c.problems.clone() {
        ui.horizontal(|ui| {
            widgets::dot(ui, p.err, 8.0);
            ui.label(RichText::new(vstr(&pr, "reason")).size(12.0).color(p.err));
            ui.label(RichText::new(vstr(&pr, "path")).monospace().size(11.0).color(p.muted));
        });
    }
}

fn draw_agent_row(ui: &mut egui::Ui, p: &Palette, c: &mut Cache, def: &Value) {
    let id = vstr(def, "id");
    let name = vstr_or(def, &["name", "id"]);
    let desc = vstr(def, "description");
    let color = vstr(def, "color");
    let model = vstr(def, "model");
    let enabled = vbool(def, "enabled");
    let tools = varr(def, "tools");
    let scope = vstr(def, "scope");

    widgets::card(ui, p.card, p.card_border, |ui| {
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    widgets::dot(ui, color_dot(&color), 10.0);
                    ui.label(RichText::new(&name).strong().size(14.0));
                    widgets::chip(ui, &scope, p.code_bg, p.muted);
                    if enabled {
                        widgets::badge(ui, &t_or("enabled", "已启用", "Enabled"), p.ok);
                    } else {
                        widgets::badge(ui, &t_or("disabled", "已停用", "Disabled"), p.muted);
                    }
                    if !model.is_empty() {
                        widgets::chip(ui, &model, p.code_bg, p.muted);
                    }
                    if tools.is_empty() {
                        widgets::chip(ui, &t_or("team_tools_all", "全部工具", "All tools"), p.code_bg, p.muted);
                    } else {
                        widgets::chip(ui, &format!("{} {}", tools.len(), t_or("team_tools", "工具", "tools")), p.code_bg, p.muted);
                    }
                });
                if !desc.is_empty() {
                    ui.label(RichText::new(desc).size(12.5).color(p.muted));
                }
            });
            widgets::right_row(ui, |ui| {
                let id_run = id.clone();
                let name_run = name.clone();
                if enabled && ui.small_button(t_or("team_run", "运行", "Run")).on_hover_text(t_or("team_run_tip", "在当前会话树里委派这个智能体", "Spawn this agent on the current session tree")).clicked() {
                    c.run_id = id_run;
                    c.run_name = name_run;
                    c.run_task.clear();
                    c.run_open = true;
                }
                if ui.small_button(t_or("team_edit", "编辑", "Edit")).clicked() {
                    open_edit(def);
                }
                let id_t = id.clone();
                let scope_t = scope.clone();
                if ui.small_button(if enabled { t_or("disable", "停用", "Disable") } else { t_or("enable", "启用", "Enable") }).clicked() {
                    let scope = scope_t.clone();
                    let id = id_t.clone();
                    net::spawn(async move {
                        match net::post(
                            &format!("/api/agents/defs/{}/{}/enabled", net::urlencode(&scope), net::urlencode(&id)),
                            json!({"enabled": !enabled}),
                        ).await {
                            Ok(_) => reload(),
                            Err(e) => toast_err(e),
                        }
                    });
                }
                let id_d = id.clone();
                let scope_d = scope.clone();
                let name_d = name.clone();
                if ui.small_button(t_or("team_delete", "删除", "Delete")).clicked() {
                    widgets::ask_confirm(
                        t_or("team_del_title", "删除智能体", "Delete agent"),
                        &format!("{}「{}」？", t_or("del_prefix", "删除", "Delete"), name_d),
                        t_or("team_delete", "删除", "Delete"),
                        true,
                        move || {
                            let scope = scope_d.clone();
                            let id = id_d.clone();
                            net::spawn(async move {
                                match net::delete(&format!("/api/agents/defs/{}/{}", net::urlencode(&scope), net::urlencode(&id))).await {
                                    Ok(_) => reload(),
                                    Err(e) => toast_err(e),
                                }
                            });
                        },
                    );
                }
            });
        });
    });
}

fn open_edit(def: &Value) {
    let tools: Vec<String> = varr(def, "tools").iter().map(|t| vstr(t, "")).collect();
    let thinking = match def.get("thinking").and_then(|t| t.as_u64()) {
        Some(n) => n as i32,
        None => -1,
    };
    let f = AgentForm {
        name: vstr(def, "name"),
        description: vstr(def, "description"),
        color: vstr_or(def, &["color"]),
        model: vstr(def, "model"),
        thinking,
        tools_all: tools.is_empty(),
        tools,
        system_prompt: vstr_or(def, &["system_prompt", "systemPrompt"]),
        scope: vstr_or(def, &["scope"]),
        rename_from: vstr(def, "id"),
    };
    let mut c = cache().lock().unwrap_or_else(|p| p.into_inner());
    c.agent = f;
    c.agent_new = false;
    c.agent_err.clear();
    c.agent_open = true;
}

// ------------------------------------------------------------------ 智能体表单

fn draw_agent_form(ui: &mut egui::Ui, p: &Palette, c: &mut Cache) {
    let f = &mut c.agent;
    ui.heading(if c.agent_new { t_or("team_new", "新建智能体", "New agent") } else { t_or("team_edit", "编辑智能体", "Edit agent") });
    ui.add_space(6.0);

    widgets::row(ui, &t_or("team_name", "名称", "Name"), "", |ui| {
        widgets::input_single(ui, &mut f.name, &t_or("team_name_ph", "如：文档整理师", "e.g. 文档整理师"));
    });
    widgets::row(ui, &t_or("team_description", "描述", "Description"), "", |ui| {
        widgets::input_single(ui, &mut f.description, &t_or("team_description_ph", "这个智能体负责什么", "What this agent does"));
    });
    widgets::row(ui, &t_or("team_color", "颜色", "Color"), "", |ui| {
        egui::ComboBox::from_id_salt("agent_color")
            .selected_text(&f.color)
            .show_ui(ui, |ui| {
                for col in ["red", "blue", "green", "yellow", "purple", "orange", "pink", "cyan"] {
                    ui.horizontal(|ui| {
                        widgets::dot(ui, color_dot(col), 10.0);
                        ui.selectable_value(&mut f.color, col.to_string(), col);
                    });
                }
            });
    });
    widgets::row(ui, &t_or("team_model", "模型", "Model"), "", |ui| {
        let models = with(|st| st.models.clone());
        let mut cur = f.model.clone();
        egui::ComboBox::from_id_salt("agent_model")
            .selected_text(if cur.is_empty() { t_or("team_inherit", "跟随默认", "Inherit") } else { cur.clone() })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut cur, String::new(), t_or("team_inherit", "跟随默认", "Inherit"));
                for m in &models {
                    let val = vstr(m, "value");
                    let label = model_label(&models, &val);
                    ui.selectable_value(&mut cur, val, label);
                }
            });
        f.model = cur;
    });
    widgets::row(ui, &t_or("team_thinking", "思考强度", "Thinking"), "", |ui| {
        egui::ComboBox::from_id_salt("agent_thinking")
            .selected_text(match f.thinking {
                -1 => t_or("team_inherit", "跟随默认", "Inherit"),
                0 => "0".into(),
                1 => "1".into(),
                2 => "2".into(),
                _ => "3".into(),
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut f.thinking, -1, t_or("team_inherit", "跟随默认", "Inherit"));
                for lvl in 0i32..=3 {
                    ui.selectable_value(&mut f.thinking, lvl, lvl.to_string());
                }
            });
    });
    widgets::row(ui, &t_or("team_scope", "作用域", "Scope"), "", |ui| {
        egui::ComboBox::from_id_salt("agent_scope")
            .selected_text(match f.scope.as_str() {
                "project" => t_or("team_scope_project", "当前项目", "Project"),
                _ => t_or("team_scope_user", "本机", "User"),
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut f.scope, "user".into(), t_or("team_scope_user", "本机", "User"));
                ui.selectable_value(&mut f.scope, "project".into(), t_or("team_scope_project", "当前项目", "Project"));
            });
    });

    widgets::section(ui, &t_or("team_tools", "工具", "Tools"));
    ui.horizontal(|ui| {
        ui.checkbox(&mut f.tools_all, t_or("team_tools_all", "全部工具", "All tools"));
    });
    if !f.tools_all {
        if !c.tools.is_empty() {
            for spec in &c.tools {
                let tname = vstr(spec, "name");
                if tname.is_empty() {
                    continue;
                }
                let on = f.tools.contains(&tname);
                let mut on_mut = on;
                let resp = ui.checkbox(&mut on_mut, &tname);
                if resp.changed() {
                    if on_mut {
                        if !f.tools.contains(&tname) {
                            f.tools.push(tname.clone());
                        }
                    } else {
                        f.tools.retain(|x| x != &tname);
                    }
                }
                let desc = vstr(spec, "description");
                if !desc.is_empty() {
                    ui.label(RichText::new(desc).size(11.0).color(p.muted));
                }
            }
        } else {
            let mut joined = f.tools.join(", ");
            let resp = widgets::input_single(ui, &mut joined, &t_or("team_tools_ph", "逗号分隔的工具名", "Comma-separated tool names"));
            let _ = resp;
            f.tools = joined.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        }
    }

    widgets::section(ui, &t_or("team_prompt", "系统提示词", "System prompt"));
    ui.add(egui::TextEdit::multiline(&mut f.system_prompt).desired_rows(5).desired_width(ui.available_width()));

    if !c.agent_err.is_empty() {
        ui.label(RichText::new(&c.agent_err).color(p.err).size(12.0));
    }

    ui.add_space(10.0);
    widgets::right_row(ui, |ui| {
        if ui.button(t_or("team_cancel", "取消", "Cancel")).clicked() {
            c.agent_open = false;
        }
        if ui.button(t_or("team_save", "保存", "Save")).clicked() {
            if f.name.trim().is_empty() {
                c.agent_err = t_or("team_err_name", "请填写名称", "Name is required");
                return;
            }
            let form = f.clone();
            c.agent_open = false;
            save_agent(form);
        }
    });
}

fn save_agent(f: AgentForm) {
    let thinking = if f.thinking < 0 { Value::Null } else { json!(f.thinking as u32) };
    let tools = if f.tools_all { Vec::new() } else { f.tools.clone() };
    let body = json!({
        "name": f.name.trim(),
        "description": f.description.trim(),
        "color": f.color,
        "model": f.model,
        "thinking": thinking,
        "tools": tools,
        "system_prompt": f.system_prompt,
        "scope": f.scope,
        "rename_from": f.rename_from,
    });
    net::spawn(async move {
        match net::post("/api/agents/defs", body).await {
            Ok(_) => {
                toast_ok(&t_or("team_saved", "已保存", "Saved"));
                reload();
            }
            Err(e) => toast_err(e),
        }
    });
}

// ------------------------------------------------------------------ 运行智能体

fn draw_run_modal(ui: &mut egui::Ui, p: &Palette, c: &mut Cache) {
    ui.heading(format!("{} @{}", t_or("team_run", "运行", "Run"), c.run_name));
    ui.add_space(6.0);
    widgets::row(ui, &t_or("team_task", "任务", "Task"), "", |ui| {
        ui.add(
            egui::TextEdit::multiline(&mut c.run_task)
                .desired_rows(3)
                .desired_width(ui.available_width()),
        );
    });
    ui.add_space(10.0);
    widgets::right_row(ui, |ui| {
        if ui.button(t_or("team_cancel", "取消", "Cancel")).clicked() {
            c.run_open = false;
        }
        if ui.button(t_or("team_run", "运行", "Run")).clicked() {
            let task = c.run_task.trim().to_string();
            let name = c.run_id.clone();
            if task.is_empty() {
                widgets::muted(ui, &t_or("team_task_ph", "先写要交给它做什么", "Describe the task first"));
                return;
            }
            let sid = with(|st| st.current_sid.clone());
            c.run_open = false;
            net::spawn(async move {
                match net::post("/api/agents/defs/run", json!({"session_id": sid, "name": name, "task": task})).await {
                    Ok(_) => {
                        toast_ok(&t_or("agent_spawned", "已委派", "Spawned"));
                        events::refresh_sessions();
                        reload();
                    }
                    Err(e) => toast_err(e),
                }
            });
        }
    });
    let _ = p;
}

fn color_dot(c: &str) -> Color32 {
    match c {
        "red" => Color32::from_rgb(220, 80, 80),
        "blue" => Color32::from_rgb(80, 140, 230),
        "green" => Color32::from_rgb(90, 190, 110),
        "yellow" => Color32::from_rgb(220, 180, 60),
        "purple" => Color32::from_rgb(160, 110, 220),
        "orange" => Color32::from_rgb(230, 140, 70),
        "pink" => Color32::from_rgb(230, 120, 170),
        "cyan" => Color32::from_rgb(90, 190, 200),
        _ => Color32::GRAY,
    }
}
