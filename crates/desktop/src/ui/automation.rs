//! 自动化页：定时 / 自动化任务列表、新建 / 编辑、立即运行、暂停恢复、删除、运行历史。
//!
//! 端点（与 Web UI 同源）：
//! - `GET /api/schedule` — 任务列表（含 lastRunOk / lastRunAt）。
//! - `POST /api/schedule`、`PATCH /api/schedule/{id}`、`DELETE /api/schedule/{id}`。
//! - `POST /api/schedule/{id}/run` — 立即触发一次。
//! - `GET /api/schedule/runs` — 运行历史（可带 `task=<id>`）。

use crate::i18n::{t, t_or, is_zh};
use crate::net;
use crate::state::{with, with_mut, model_label};
use crate::theme::Palette;
use crate::ui::widgets;
use crate::util::{vbool, vnum, vstr, vstr_or, varr, vu64};
use egui::{Align, Layout, RichText};
use serde_json::{json, Value};
use std::sync::{Mutex, OnceLock};

#[derive(Clone)]
struct Form {
    name: String,
    prompt: String,
    command: String,
    /// agent | shell
    action: String,
    /// every | daily | weekly | after | at | cron
    kind: String,
    num: String,
    /// min | hour
    unit: String,
    time: String,
    at: String,
    cron: String,
    weekdays: Vec<u8>,
    /// reuse | new | existing
    tgt: String,
    model: String,
    enabled: bool,
}

impl Default for Form {
    fn default() -> Self {
        Form {
            name: String::new(),
            prompt: String::new(),
            command: String::new(),
            action: "agent".into(),
            kind: "every".into(),
            num: "5".into(),
            unit: "min".into(),
            time: "09:00".into(),
            at: String::new(),
            cron: String::new(),
            weekdays: vec![1],
            tgt: "reuse".into(),
            model: String::new(),
            enabled: true,
        }
    }
}

#[derive(Default)]
struct Cache {
    loaded: bool,
    loading: bool,
    err: String,
    last_tick: u64,
    q: String,
    filter: String,
    tasks: Vec<Value>,
    runs: Vec<Value>,
    runs_loaded: bool,
    editing: bool,
    edit_id: String,
    form: Form,
    err_hint: String,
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
        let tasks = net::get("/api/schedule").await;
        let runs = net::get("/api/schedule/runs").await;
        let mut err = String::new();
        let mut tasks_v = Vec::new();
        let mut runs_v = Vec::new();
        match tasks {
            Ok(v) => tasks_v = varr(&v, "tasks").to_vec(),
            Err(e) => err = format!("schedule: {e}"),
        }
        match runs {
            Ok(v) => runs_v = varr(&v, "runs").to_vec(),
            Err(e) => {
                if err.is_empty() {
                    err = format!("runs: {e}");
                }
            }
        }
        let mut c = cache().lock().unwrap_or_else(|p| p.into_inner());
        c.tasks = tasks_v;
        c.runs = runs_v;
        c.runs_loaded = true;
        c.loaded = true;
        c.loading = false;
        c.err = err;
    });
}

fn reload() {
    {
        let mut c = cache().lock().unwrap_or_else(|p| p.into_inner());
        c.loaded = false;
        c.runs_loaded = false;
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

    crate::ui::page_header(ui, &t("autom"), &t_or("auto_sub", "定时任务：到点投递消息或执行命令", "Scheduled tasks: fire prompts or commands"), p);

    // 工具栏：搜索 + 状态筛选 + 新建
    ui.horizontal(|ui| {
        // Fixed-width search box (input_single stretches to all available width and would
        // push the filter pills + "new task" button off the row).
        ui.allocate_ui_with_layout(
            egui::vec2(240.0, ui.spacing().interact_size.y),
            Layout::left_to_right(Align::Center),
            |ui| {
                widgets::input_single(ui, &mut c.q, &t("auto_search_ph"));
            },
        );
        ui.add_space(4.0);
        let filters = [
            ("all", t("auto_f_all")),
            ("active", t("auto_st_active")),
            ("paused", t("auto_st_paused")),
            ("ended", t("auto_st_ended")),
        ];
        for (id, label) in filters {
            if widgets::pill(ui, &label, c.filter == id, p.accent).clicked() {
                c.filter = id.to_string();
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.button(format!("+ {}", t_or("auto_new", "新建任务", "New task"))).clicked() {
                c.form = Form::default();
                c.edit_id.clear();
                c.err_hint.clear();
                c.editing = true;
            }
        });
    });
    ui.add_space(8.0);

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

    egui::ScrollArea::vertical().id_salt("auto_scroll").auto_shrink([false, false]).show(ui, |ui| {
        let q = c.q.trim().to_lowercase();
        let filtered: Vec<Value> = c
            .tasks
            .iter()
            .filter(|task| match c.filter.as_str() {
                "active" => vstr(task, "status") == "active",
                "paused" => vstr(task, "status") == "paused",
                "ended" => vstr(task, "status") == "ended",
                _ => true,
            })
            .filter(|task| {
                if q.is_empty() {
                    return true;
                }
                vstr(task, "name").to_lowercase().contains(&q) || vstr(task, "prompt").to_lowercase().contains(&q)
            })
            .cloned()
            .collect();

        if c.tasks.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(16.0);
                ui.label(RichText::new(t("auto_empty_none")).color(p.muted));
            });
        } else if filtered.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(16.0);
                ui.label(RichText::new(t("auto_empty_nomatch")).color(p.muted));
            });
        } else {
            for task in &filtered {
                draw_task(ui, p, task);
                ui.add_space(6.0);
            }
        }

        ui.add_space(10.0);
        draw_runs(ui, p, &c);
    });

    if c.editing {
        let ctx = ui.ctx().clone();
        widgets::modal(&ctx, "auto_form", |ui| draw_form(ui, p, &mut c));
    }
}

// ------------------------------------------------------------------ 任务列表

fn draw_task(ui: &mut egui::Ui, p: &Palette, task: &Value) {
    let id = vstr(task, "id");
    let name = vstr_or(task, &["name", "id"]);
    let status = vstr(task, "status");
    let tm = task.get("timing").cloned().unwrap_or(Value::Null);
    let action = task.get("action").cloned().unwrap_or(Value::Null);
    let is_shell = vstr(&action, "kind") == "shell";
    let prompt = vstr(task, "prompt");
    let next_at = vstr(task, "scheduledAt");
    let last_at = vstr_or(task, &["lastRunAt", "last_run_at"]);
    let last_ok = match task.get("lastRunOk") {
        Some(Value::Bool(b)) => Some(*b),
        _ => None,
    };
    let run_count = vu64(task, "runCount");

    widgets::card(ui, p.card, p.card_border, |ui| {
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&name).strong().size(14.0));
                    if status == "active" {
                        widgets::badge(ui, &t("auto_st_active"), p.ok);
                    } else if status == "paused" {
                        widgets::badge(ui, &t("auto_st_paused"), p.muted);
                    } else if status == "ended" {
                        widgets::badge(ui, &t("auto_st_ended"), p.muted);
                    }
                    let action_label = if is_shell { t("auto_f_action_shell") } else { t("auto_f_action_agent") };
                    widgets::chip(ui, &action_label, p.code_bg, p.muted);
                    if run_count > 0 {
                        widgets::chip(ui, &format!("{} {}", t("auto_ran"), run_count), p.code_bg, p.muted);
                    }
                });
                ui.label(RichText::new(timing_label(&tm)).size(12.5).color(p.muted));
                if is_shell {
                    let cmd = vstr(&action, "command");
                    if !cmd.is_empty() {
                        ui.label(RichText::new(cmd).monospace().size(11.5).color(p.muted));
                    }
                } else if !prompt.is_empty() {
                    ui.label(RichText::new(prompt).size(12.0).color(p.muted));
                }
                ui.horizontal(|ui| {
                    if !next_at.is_empty() {
                        ui.label(RichText::new(format!("{}: {}", t("auto_next"), fmt_dt(&next_at))).size(11.5).color(p.muted));
                    }
                    if !last_at.is_empty() {
                        ui.label(RichText::new(format!("{}: {}", t("auto_last"), fmt_dt(&last_at))).size(11.5).color(p.muted));
                    }
                    if let Some(ok) = last_ok {
                        if ok {
                            widgets::badge(ui, &t("auto_run_ok"), p.ok);
                        } else {
                            widgets::badge(ui, &t("auto_run_fail"), p.err);
                        }
                    }
                });
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let id_run = id.clone();
                if ui.small_button(t("auto_run_now")).on_hover_text(t("auto_run_tip")).clicked() {
                    net::spawn(async move {
                        match net::post(&format!("/api/schedule/{}/run", net::urlencode(&id_run)), json!({})).await {
                            Ok(_) => {
                                toast_ok(&t("auto_run_ok"));
                                reload();
                            }
                            Err(e) => toast_err(e),
                        }
                    });
                }
                let id_t = id.clone();
                if status == "paused" {
                    if ui.small_button(t("auto_resume")).on_hover_text(t("auto_resume_tip")).clicked() {
                        patch_status(&id_t, "active");
                    }
                } else {
                    if ui.small_button(t("auto_pause")).on_hover_text(t("auto_pause_tip")).clicked() {
                        patch_status(&id_t, "paused");
                    }
                }
                if ui.small_button(t("auto_edit_btn")).on_hover_text(t("auto_edit_task_tip")).clicked() {
                    open_edit(task);
                }
                let id_d = id.clone();
                let name_d = name.clone();
                if ui.small_button(t("auto_delete")).on_hover_text(t("auto_del_tip")).clicked() {
                    widgets::ask_confirm(
                        t("auto_edit_title"),
                        &format!("{}「{}」？{}", t_or("del_prefix", "删除", "Delete"), name_d, t("auto_del_confirm")),
                        t("auto_delete"),
                        true,
                        move || {
                            let id = id_d.clone();
                            net::spawn(async move {
                                match net::delete(&format!("/api/schedule/{}", net::urlencode(&id))).await {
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

fn patch_status(id: &str, status: &str) {
    let id = id.to_string();
    let status = status.to_string();
    net::spawn(async move {
        match net::patch(&format!("/api/schedule/{}", net::urlencode(&id)), json!({"status": status})).await {
            Ok(_) => reload(),
            Err(e) => toast_err(e),
        }
    });
}

fn open_edit(task: &Value) {
    let mut f = Form::default();
    f.name = vstr(task, "name");
    f.prompt = vstr(task, "prompt");
    f.model = vstr_or(task, &["modelSel", "model"]);
    let action = task.get("action").cloned().unwrap_or(Value::Null);
    if vstr(&action, "kind") == "shell" {
        f.action = "shell".into();
        f.command = vstr(&action, "command");
    }
    let tm = task.get("timing").cloned().unwrap_or(Value::Null);
    match vstr(&tm, "kind").as_str() {
        "every" => {
            f.kind = "every".into();
            let secs = vnum(&tm, "every_seconds");
            f.unit = if secs >= 3600.0 { "hour".into() } else { "min".into() };
            f.num = if secs >= 3600.0 { (secs / 3600.0).to_string() } else { (secs / 60.0).to_string() };
        }
        "after" => {
            f.kind = "after".into();
            let secs = vnum(&tm, "after_seconds");
            f.unit = if secs >= 3600.0 { "hour".into() } else { "min".into() };
            f.num = if secs >= 3600.0 { (secs / 3600.0).to_string() } else { (secs / 60.0).to_string() };
        }
        "daily" => {
            f.kind = "daily".into();
            f.time = vstr(&tm, "time");
        }
        "weekly" => {
            f.kind = "weekly".into();
            f.time = vstr(&tm, "time");
            f.weekdays = varr(&tm, "weekdays").iter().filter_map(|w| w.as_u64().map(|x| x as u8)).collect();
            if f.weekdays.is_empty() {
                f.weekdays = vec![1];
            }
        }
        "at" => {
            f.kind = "at".into();
            f.at = rfc_to_local_input(&vstr(&tm, "at"));
        }
        "cron" => {
            f.kind = "cron".into();
            f.cron = vstr(&tm, "expression");
        }
        _ => {}
    }
    let target = task.get("target").cloned().unwrap_or(Value::Null);
    match target.get("kind").and_then(|k| k.as_str()) {
        Some("existing") => f.tgt = "existing".into(),
        Some("new_each_time") => f.tgt = "new".into(),
        _ => {
            if vstr(&target, "kind").is_empty() {
                f.tgt = "reuse".into();
            }
        }
    }
    f.enabled = vstr(task, "status") != "paused";
    let mut c = cache().lock().unwrap_or_else(|p| p.into_inner());
    c.form = f;
    c.edit_id = vstr(task, "id");
    c.err_hint.clear();
    c.editing = true;
}

// ------------------------------------------------------------------ 运行历史

fn draw_runs(ui: &mut egui::Ui, p: &Palette, c: &Cache) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(t("auto_runs_title")).strong().size(13.0));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.small_button(t_or("refresh", "刷新", "Refresh")).clicked() {
                reload();
            }
        });
    });
    ui.add_space(4.0);
    if !c.runs_loaded {
        ui.label(RichText::new(t_or("loading", "加载中…", "Loading…")).color(p.muted));
        return;
    }
    if c.runs.is_empty() {
        widgets::muted(ui, &t("auto_runs_empty"));
        return;
    }
    for run in c.runs.iter().take(30) {
        let ok = vbool(run, "ok");
        let finished = vstr(run, "finishedAt");
        let exit_code = run.get("exitCode").and_then(|e| e.as_i64());
        let err = vstr(run, "error");
        let output = vstr(run, "output");
        ui.horizontal(|ui| {
            widgets::dot(ui, if ok { p.ok } else { p.err }, 8.0);
            ui.label(RichText::new(fmt_dt(&vstr(run, "startedAt"))).size(12.0).color(p.muted));
            if !finished.is_empty() {
                let run_label = if ok { t("auto_run_ok") } else { t("auto_run_fail") };
                widgets::badge(ui, &run_label, if ok { p.ok } else { p.err });
            } else {
                widgets::badge(ui, &t_or("auto_running", "进行中", "Running"), p.warn);
            }
            if let Some(code) = exit_code {
                widgets::chip(ui, &format!("{} {}", t("auto_run_exit"), code), p.code_bg, p.muted);
            }
            let task_name = vstr(run, "taskName");
            if !task_name.is_empty() {
                ui.label(RichText::new(task_name).size(12.0));
            }
        });
        if !err.is_empty() {
            ui.label(RichText::new(err).size(11.5).color(p.err));
        } else if !output.is_empty() {
            let show: String = output.chars().take(160).collect();
            ui.label(RichText::new(show).monospace().size(11.0).color(p.muted));
        }
    }
}

// ------------------------------------------------------------------ 表单

fn draw_form(ui: &mut egui::Ui, p: &Palette, c: &mut Cache) {
    let f = &mut c.form;
    ui.heading(if c.edit_id.is_empty() { t("auto_edit_title") } else { t("auto_edit_task_tip") });
    ui.add_space(6.0);

    widgets::row(ui, &t("auto_f_name"), "", |ui| {
        widgets::input_single(ui, &mut f.name, &t("auto_f_name_ph"));
    });
    widgets::row(ui, &t("auto_f_action"), "", |ui| {
        egui::ComboBox::from_id_salt("auto_action")
            .selected_text(if f.action == "shell" { t("auto_f_action_shell") } else { t("auto_f_action_agent") })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut f.action, "agent".into(), t("auto_f_action_agent"));
                ui.selectable_value(&mut f.action, "shell".into(), t("auto_f_action_shell"));
            });
    });

    if f.action == "shell" {
        widgets::row(ui, &t("auto_f_command"), "", |ui| {
            ui.add(egui::TextEdit::multiline(&mut f.command).desired_rows(2).desired_width(320.0));
        });
    } else {
        widgets::row(ui, &t("auto_f_prompt"), "", |ui| {
            ui.add(egui::TextEdit::multiline(&mut f.prompt).desired_rows(2).desired_width(320.0));
        });
    }

    widgets::section(ui, &t("auto_f_when"));
    widgets::row(ui, &t("auto_f_when"), "", |ui| {
        egui::ComboBox::from_id_salt("auto_kind")
            .selected_text(kind_label(&f.kind))
            .show_ui(ui, |ui| {
                for k in ["every", "daily", "weekly", "after", "at", "cron"] {
                    ui.selectable_value(&mut f.kind, k.to_string(), kind_label(k));
                }
            });
    });
    match f.kind.as_str() {
        "every" | "after" => {
            widgets::row(ui, &t("auto_f_interval"), "", |ui| {
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut f.num).desired_width(70.0));
                    egui::ComboBox::from_id_salt("auto_unit")
                        .selected_text(if f.unit == "hour" { t("auto_f_hour") } else { t("auto_f_min") })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut f.unit, "min".into(), t("auto_f_min"));
                            ui.selectable_value(&mut f.unit, "hour".into(), t("auto_f_hour"));
                        });
                });
            });
        }
        "daily" => {
            widgets::row(ui, &t("auto_f_time"), "", |ui| {
                ui.add(egui::TextEdit::singleline(&mut f.time).desired_width(140.0).hint_text("HH:MM"));
            });
        }
        "weekly" => {
            widgets::row(ui, &t("auto_f_time"), "", |ui| {
                ui.add(egui::TextEdit::singleline(&mut f.time).desired_width(140.0).hint_text("HH:MM"));
            });
            widgets::row(ui, &t("auto_f_weekdays"), "", |ui| {
                ui.horizontal_wrapped(|ui| {
                    for w in 1u8..=7 {
                        let mut on = f.weekdays.contains(&w);
                        if ui.checkbox(&mut on, weekday_label(w)).clicked() {
                            if on {
                                if !f.weekdays.contains(&w) {
                                    f.weekdays.push(w);
                                }
                            } else {
                                f.weekdays.retain(|x| *x != w);
                            }
                        }
                    }
                });
            });
        }
        "at" => {
            widgets::row(ui, &t("auto_f_at"), "", |ui| {
                ui.add(egui::TextEdit::singleline(&mut f.at).desired_width(220.0).hint_text("YYYY-MM-DDTHH:MM"));
            });
        }
        "cron" => {
            widgets::row(ui, &t("auto_f_cron"), "", |ui| {
                ui.add(egui::TextEdit::singleline(&mut f.cron).desired_width(220.0).hint_text("*/15 * * * *"));
            });
            widgets::muted(ui, &t("auto_cron_hint"));
        }
        _ => {}
    }

    if f.action != "shell" {
        widgets::row(ui, &t("auto_f_target"), "", |ui| {
            egui::ComboBox::from_id_salt("auto_tgt")
                .selected_text(match f.tgt.as_str() {
                    "new" => t("auto_f_t_new"),
                    "existing" => t("auto_f_t_existing"),
                    _ => t("auto_f_t_reuse"),
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut f.tgt, "reuse".into(), t("auto_f_t_reuse"));
                    ui.selectable_value(&mut f.tgt, "new".into(), t("auto_f_t_new"));
                    ui.selectable_value(&mut f.tgt, "existing".into(), t("auto_f_t_existing"));
                });
        });
        widgets::row(ui, &t("auto_f_model"), "", |ui| {
            let models = with(|st| st.models.clone());
            let mut cur = f.model.clone();
            egui::ComboBox::from_id_salt("auto_model")
                .selected_text(if cur.is_empty() { t("auto_f_model_follow") } else { cur.clone() })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut cur, String::new(), t("auto_f_model_follow"));
                    for m in &models {
                        let val = vstr(m, "value");
                        let label = model_label(&models, &val);
                        ui.selectable_value(&mut cur, val, label);
                    }
                });
            f.model = cur;
        });
    }

    ui.horizontal(|ui| {
        ui.checkbox(&mut f.enabled, t_or("enabled", "启用", "Enabled"));
    });

    if !c.err_hint.is_empty() {
        ui.label(RichText::new(&c.err_hint).color(p.err).size(12.0));
    }

    ui.add_space(10.0);
    widgets::right_row(ui, |ui| {
        if ui.button(t("auto_cancel")).clicked() {
            c.editing = false;
        }
        if ui.button(t("auto_save")).clicked() {
            if let Some(hint) = validate(f) {
                c.err_hint = hint;
                return;
            }
            let form = f.clone();
            let edit_id = c.edit_id.clone();
            c.editing = false;
            save_form(form, edit_id);
        }
    });
}

fn validate(f: &Form) -> Option<String> {
    if f.name.trim().is_empty() {
        return Some(t("auto_err_name"));
    }
    if f.action == "shell" {
        if f.command.trim().is_empty() {
            return Some(t("auto_err_command"));
        }
    } else if f.prompt.trim().is_empty() {
        return Some(t("auto_err_prompt"));
    }
    match f.kind.as_str() {
        "weekly" if f.weekdays.is_empty() => return Some(t("auto_err_weekday")),
        "at" if f.at.trim().is_empty() => return Some(t("auto_err_at")),
        "cron" if f.cron.trim().is_empty() => return Some(t("auto_err_cron")),
        _ => {}
    }
    None
}

fn save_form(f: Form, edit_id: String) {
    let cur_sid = with(|st| st.current_sid.clone());
    let timing = match build_timing(&f) {
        Ok(v) => v,
        Err(e) => {
            toast_err(e);
            return;
        }
    };
    let action = if f.action == "shell" {
        json!({"kind": "shell", "command": f.command.trim()})
    } else {
        json!({"kind": "agent"})
    };
    let target = match f.tgt.as_str() {
        "new" => json!("new"),
        "existing" => json!({"kind": "existing", "session_id": cur_sid}),
        _ => json!("reuse"),
    };
    let status = if f.enabled { "active".to_string() } else { "paused".to_string() };

    net::spawn(async move {
        let res = if edit_id.is_empty() {
            let body = json!({
                "name": f.name.trim(),
                "prompt": f.prompt.trim(),
                "action": action,
                "model": f.model,
                "timing": timing,
                "target": target,
                "session_id": cur_sid,
            });
            net::post("/api/schedule", body).await
        } else {
            let body = json!({
                "name": f.name.trim(),
                "prompt": f.prompt.trim(),
                "action": action,
                "model": f.model,
                "timing": timing,
                "target": target,
                "status": status,
            });
            net::patch(&format!("/api/schedule/{}", net::urlencode(&edit_id)), body).await
        };
 match res {
            Ok(v) => {
                // 创建接口不接收 status；新任务若选了停用，拿到 id 后补一次状态。
                if edit_id.is_empty() && !f.enabled {
                    let new_id = vstr(&v, "id");
                    if !new_id.is_empty() {
                        let _ = net::patch(&format!("/api/schedule/{}", net::urlencode(&new_id)), json!({"status": "paused"})).await;
                    }
                }
                let msg = if edit_id.is_empty() { t("auto_created") } else { t("auto_saved") };
                toast_ok(&msg);
                reload();
            }
            Err(e) => toast_err(e),
        }
    });
}

fn build_timing(f: &Form) -> Result<Value, String> {
    let zone = local_zone();
    let num = f.num.parse::<f64>().unwrap_or(1.0).max(1.0);
    let secs = if f.unit == "hour" { num * 3600.0 } else { num * 60.0 };
    match f.kind.as_str() {
        "every" => Ok(json!({"kind": "every", "every_seconds": secs.max(60.0) as u64})),
        "after" => Ok(json!({"kind": "after", "after_seconds": secs as u64})),
        "daily" => Ok(json!({"kind": "daily", "time": f.time.trim(), "timeZone": zone})),
        "weekly" => Ok(json!({"kind": "weekly", "time": f.time.trim(), "timeZone": zone, "weekdays": f.weekdays})),
        "at" => {
            let iso = local_input_to_rfc(&f.at);
            if iso.is_empty() {
                return Err(t("auto_err_at"));
            }
            Ok(json!({"kind": "at", "at": iso}))
        }
        "cron" => Ok(json!({"kind": "cron", "expression": f.cron.trim(), "timeZone": zone})),
        k => Err(format!("unknown timing: {k}")),
    }
}

// ------------------------------------------------------------------ 文案 / 时间工具

fn kind_label(k: &str) -> String {
    match k {
        "every" => t("auto_f_every"),
        "daily" => t("auto_f_daily"),
        "weekly" => t("auto_f_weekly"),
        "after" => t("auto_f_after"),
        "at" => t("auto_f_at"),
        "cron" => t("auto_f_cron"),
        _ => k.to_string(),
    }
}

fn weekday_label(w: u8) -> String {
    let zh = is_zh();
 match w {
        1 => if zh { "一".into() } else { "Mon".into() },
        2 => if zh { "二".into() } else { "Tue".into() },
        3 => if zh { "三".into() } else { "Wed".into() },
        4 => if zh { "四".into() } else { "Thu".into() },
        5 => if zh { "五".into() } else { "Fri".into() },
        6 => if zh { "六".into() } else { "Sat".into() },
        _ => if zh { "日".into() } else { "Sun".into() },
    }
}

fn timing_label(tm: &Value) -> String {
    let zh = is_zh();
    if tm.is_null() || tm.get("kind").is_none() {
        return "—".into();
    }
    match vstr(tm, "kind").as_str() {
        "every" => format!("{} {}", if zh { "每" } else { "every" }, dur_label(vnum(tm, "every_seconds"))),
        "after" => format!("{} {}{}", if zh { "" } else { "in " }, dur_label(vnum(tm, "after_seconds")), if zh { " 后" } else { "" }),
        "at" => format!("{} {}", if zh { "于 " } else { "at " }, fmt_dt(&vstr(tm, "at"))),
        "daily" => format!("{} {} · {}", if zh { "每天 " } else { "daily " }, vstr(tm, "time"), tz_label(tm)),
        "weekly" => {
            let wd = varr(tm, "weekdays")
                .iter()
                .filter_map(|w| w.as_u64().map(|x| x as u8))
                .map(weekday_label)
                .collect::<Vec<_>>()
                .join(if zh { "、" } else { ", " });
            format!("{}{} {} · {}", if zh { "每" } else { "weekly " }, wd, vstr(tm, "time"), tz_label(tm))
        }
        "cron" => format!("cron {}", vstr(tm, "expression")),
        k => k.to_string(),
    }
}

fn tz_label(tm: &Value) -> String {
    let v = vstr(tm, "timeZone");
    if v.is_empty() { vstr(tm, "time_zone") } else { v }
}

fn dur_label(secs: f64) -> String {
    let s = if secs.is_nan() { 0.0 } else { secs };
    let zh = is_zh();
    if s < 60.0 {
        format!("{}{}", s as i64, if zh { " 秒" } else { "s" })
    } else if s < 3600.0 {
        format!("{}{}", (s / 60.0).round() as i64, if zh { " 分" } else { "m" })
    } else {
        format!("{:.1}{}", s / 3600.0, if zh { " 小时" } else { "h" })
    }
}

/// RFC 3339 → 本地可读字符串。
fn fmt_dt(iso: &str) -> String {
    if iso.is_empty() {
        return "—".into();
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(iso) {
        let local = dt.with_timezone(&chrono::Local);
        local.format("%m-%d %H:%M").to_string()
    } else {
        iso.to_string()
    }
}

fn rfc_to_local_input(iso: &str) -> String {
    if iso.is_empty() {
        return String::new();
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(iso) {
        dt.with_timezone(&chrono::Local).format("%Y-%m-%dT%H:%M").to_string()
    } else {
        iso.to_string()
    }
}

fn local_input_to_rfc(v: &str) -> String {
    let v = v.trim();
    if v.is_empty() {
        return String::new();
    }
    let naive = match chrono::NaiveDateTime::parse_from_str(v, "%Y-%m-%dT%H:%M")
        .or_else(|_| chrono::NaiveDateTime::parse_from_str(v, "%Y-%m-%d %H:%M"))
    {
        Ok(n) => n,
        Err(_) => return String::new(),
    };
    use chrono::TimeZone;
    let local = match chrono::Local.from_local_datetime(&naive).single() {
        Some(d) => d,
        None => return String::new(),
    };
    local.with_timezone(&chrono::Utc).to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn local_zone() -> String {
    if let Ok(tz) = std::env::var("TZ") {
        if !tz.trim().is_empty() {
            return tz;
        }
    }
    if let Ok(tz) = std::fs::read_to_string("/etc/timezone") {
        let tz = tz.trim().to_string();
        if !tz.is_empty() {
            return tz;
        }
    }
    if is_zh() { "Asia/Shanghai".into() } else { "UTC".into() }
}
