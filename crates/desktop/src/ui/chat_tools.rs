//! Tool cards, thinking blocks and tool display payload rendering.
//!
//! Collapsed tool cards compress to a single line (arrow + icon + short summary +
//! status); expanding reveals the argument preview and the structured display.

use crate::i18n::{t, t_or};
use crate::state::{ToolBlock, ToolStatus};
use crate::theme::Palette;
use crate::util::{fmt_dur_ms, vbool, vnum, varr, vstr, vstr_or, vu64};
use egui::{Align, Color32, Layout, Margin, RichText};
use serde_json::Value;

// ------------------------------------------------------------------ tool card

/// Render one tool invocation card.
pub fn render_tool(ui: &mut egui::Ui, tb: &mut ToolBlock, p: &Palette) {
    let icon = tool_icon(&tb.name);
    let summary = tool_summary(tb);
    let waiting = tb.perm.is_some();

    // Single-line header (button, frameless) toggles the card open state.
    let arrow = if tb.open { "▾" } else { "▸" };
    let mut job = egui::text::LayoutJob::default();
    job.append(
        &format!("{} {} ", arrow, icon),
        0.0,
        egui::text::TextFormat::simple(egui::FontId::proportional(12.5), p.muted),
    );
    job.append(
        &summary,
        0.0,
        egui::text::TextFormat::simple(egui::FontId::proportional(12.5), ui.visuals().text_color()),
    );
    let resp = ui
        .horizontal(|ui| {
            let btn = ui.add(egui::Button::new(job).frame(false));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                status_badge(ui, tb, waiting, p);
            });
            btn
        })
        .response;
    if resp.clicked() {
        tb.open = !tb.open;
    }

    if tb.open {
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.vertical(|ui| {
                render_args(ui, tb, p);
                render_display(ui, &tb.display, &tb.output, p);
                if tb.status == ToolStatus::Running && !tb.progress.is_empty() {
                    plain_block(ui, &tb.progress, p, true);
                }
            });
        });
    }
    ui.add_space(4.0);
}

/// Compact one-line status badge.
fn status_badge(ui: &mut egui::Ui, tb: &ToolBlock, waiting: bool, p: &Palette) {
    if waiting {
        ui.add(egui::Label::new(RichText::new(t("wt")).size(11.0).color(p.warn)));
        return;
    }
    match tb.status {
        ToolStatus::Running => {
            ui.spinner();
            ui.add(egui::Label::new(
                RichText::new(t_or("running", "运行中", "Running")).size(11.0).color(p.muted),
            ));
        }
        ToolStatus::Ok => {
            ui.add(egui::Label::new(RichText::new("✓").size(12.0).color(p.ok)));
        }
        ToolStatus::Err => {
            ui.add(
                egui::Label::new(RichText::new(format!("✗ {}", t_or("failed", "失败", "Failed")))
                    .size(11.0)
                    .color(p.err)),
            );
        }
        ToolStatus::Denied => {
            ui.add(egui::Label::new(RichText::new(t_or("denied", "已拒绝", "Denied")).size(11.0).color(p.muted)));
        }
        ToolStatus::Cancelled => {
            ui.add(egui::Label::new(RichText::new(t_or("cancelled", "已取消", "Cancelled")).size(11.0).color(p.muted)));
        }
    }
}

/// Argument preview line above the display body.
fn render_args(ui: &mut egui::Ui, tb: &ToolBlock, p: &Palette) {
    let args = &tb.args;
    let line = match tb.name.as_str() {
        "bash" | "shell" => format!("$ {}", truncate(&vstr(args, "command"), 60)),
        "read_file" | "write_file" | "edit_file" => format!("📁 {}", vstr(args, "path")),
        "list_dir" => format!("📁 {}", vstr_or(args, &["path", "dir"])),
        "glob" | "grep" => format!("🔍 {}", vstr_or(args, &["pattern", "glob", "query"])),
        _ => {
            if args.is_null() {
                return;
            }
            truncate(&args.to_string(), 160)
        }
    };
    if !line.is_empty() {
        ui.add(
            egui::Label::new(RichText::new(line).monospace().size(11.5).color(p.muted)).wrap(),
        );
    }
}

// ------------------------------------------------------------------ thinking

/// Collapsible thinking block (default collapsed).
pub fn render_thinking(
    ui: &mut egui::Ui,
    idx: usize,
    text: &str,
    ms: u64,
    open: &mut bool,
    p: &Palette,
) {
    let title = if ms == 0 {
        t("thinking")
    } else {
        format!("💭 {} · {}", t_or("thinking_label", "思考", "Thinking"), fmt_dur_ms(ms as f64))
    };
    let resp = ui.add(
        egui::Button::new(RichText::new(title).size(12.0).color(p.muted)).frame(false),
    );
    if resp.clicked() {
        *open = !*open;
    }
    if *open && !text.is_empty() {
        egui::ScrollArea::vertical()
            .id_salt(format!("thinking_body_{}", idx))
            .max_height(160.0)
            .show(ui, |ui| {
                ui.add(
                    egui::Label::new(RichText::new(text).color(p.muted).size(12.0).italics()).wrap(),
                );
            });
    }
}

// ------------------------------------------------------------------ display

/// Render a structured tool display payload (falling back to raw output).
pub fn render_display(ui: &mut egui::Ui, display: &Value, output: &str, p: &Palette) {
    if display.is_null() {
        if !output.is_empty() {
            plain_block(ui, output, p, false);
        }
        return;
    }
    match vstr(display, "kind").as_str() {
        "read" => render_read(ui, display, p),
        "diff" => render_diff(ui, display, p),
        "shell" => render_shell(ui, display, p),
        "ask" => render_ask_display(ui, display, p),
        "todo" => render_todo(ui, display, p),
        "search" => render_search(ui, display, p),
        "image" => {
            ui.add(egui::Label::new(RichText::new(t_or("image_placeholder", "[图片]", "[Image]")).size(12.0).color(p.muted)));
        }
        _ => {
            let text = vstr(display, "text");
            if !text.is_empty() {
                plain_block(ui, &text, p, false);
            } else if !output.is_empty() {
                plain_block(ui, output, p, false);
            }
        }
    }
}

/// Read-file display: numbered monospace lines, capped at 40 lines.
fn render_read(ui: &mut egui::Ui, display: &Value, p: &Palette) {
    let lines = varr(display, "lines");
    if lines.is_empty() {
        return;
    }
    let cap = 40usize;
    let key = ui.make_persistent_id(("read_all", vstr(display, "path"), lines.len()));
    let all = ui.ctx().data_mut(|d| *d.get_temp_mut_or(key, false));
    let shown: Vec<&Value> = if lines.len() > cap && !all {
        lines.iter().take(cap).collect()
    } else {
        lines.iter().collect()
    };

    egui::Frame::new()
        .fill(p.code_bg)
        .corner_radius(egui::CornerRadius::same(6))
        .inner_margin(Margin::symmetric(10, 6))
        .show(ui, |ui| {
            for l in shown {
                let n = vu64(l, "n");
                let text = vstr(l, "text");
                ui.horizontal(|ui| {
                    ui.add(
                        egui::Label::new(RichText::new(format!("{:>4}", n)).monospace().size(11.5).color(p.muted)),
                    );
                    ui.add(egui::Label::new(RichText::new(text).monospace().size(11.5)).wrap());
                });
            }
            if lines.len() > cap {
                toggle_all(ui, p, key, all, lines.len());
            }
        });
}

/// Diff display: path, +/- badges and colored old/new rows.
pub fn render_diff(ui: &mut egui::Ui, display: &Value, p: &Palette) {
    let path = vstr(display, "path");
    let added = vu64(display, "added");
    let removed = vu64(display, "removed");
    let lines = varr(display, "lines");

    if !path.is_empty() {
        ui.add(egui::Label::new(RichText::new(path.as_str()).monospace().size(12.0).strong()));
    }
    if added > 0 || removed > 0 {
        ui.horizontal(|ui| {
            if added > 0 {
                crate::ui::widgets::badge(ui, &format!("+{}", added), p.ok);
            }
            if removed > 0 {
                crate::ui::widgets::badge(ui, &format!("-{}", removed), p.err);
            }
        });
    }
    if lines.is_empty() {
        return;
    }

    let cap = 60usize;
    let key = ui.make_persistent_id(("diff_all", path.clone(), lines.len()));
    let all = ui.ctx().data_mut(|d| *d.get_temp_mut_or(key, false));
    let shown: Vec<&Value> = if lines.len() > cap && !all {
        lines.iter().take(cap).collect()
    } else {
        lines.iter().collect()
    };

    egui::Frame::new().inner_margin(Margin::symmetric(0, 2)).show(ui, |ui| {
        for l in shown {
            let sign = vstr(l, "sign");
            let old = vu64(l, "old");
            let new = vu64(l, "new");
            let text = vstr(l, "text");
            let bg = match sign.as_str() {
                "+" => p.diff_add_bg,
                "-" => p.diff_del_bg,
                _ => Color32::TRANSPARENT,
            };
            egui::Frame::new()
                .fill(bg)
                .inner_margin(Margin::symmetric(8, 2))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let (old_s, new_s) = match sign.as_str() {
                            "+" => ("".to_string(), new.to_string()),
                            "-" => (old.to_string(), "".to_string()),
                            _ => (old.to_string(), new.to_string()),
                        };
                        if !old_s.is_empty() {
                            ui.add(egui::Label::new(RichText::new(old_s).monospace().size(11.5).color(p.muted)));
                        }
                        if !new_s.is_empty() {
                            ui.add(egui::Label::new(RichText::new(new_s).monospace().size(11.5).color(p.muted)));
                        }
                        ui.add(egui::Label::new(RichText::new(text).monospace().size(11.5)).wrap());
                    });
                });
        }
        if lines.len() > cap {
            toggle_all(ui, p, key, all, lines.len());
        }
    });
}

/// Shell display: command, stdout, stderr and exit code.
fn render_shell(ui: &mut egui::Ui, display: &Value, p: &Palette) {
    let cmd = vstr(display, "command");
    if !cmd.is_empty() {
        ui.add(egui::Label::new(RichText::new(format!("$ {}", truncate(&cmd, 120))).monospace().size(12.0).color(p.accent)));
    }
    let stdout = vstr(display, "stdout");
    let stderr = vstr(display, "stderr");
    if !stdout.is_empty() {
        plain_block(ui, &stdout, p, false);
    }
    if !stderr.is_empty() {
        egui::Frame::new()
            .fill(p.code_bg)
            .corner_radius(egui::CornerRadius::same(6))
            .inner_margin(Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.add(egui::Label::new(RichText::new(stderr).monospace().size(11.5).color(p.err)).wrap());
            });
    }
    if display.get("exit").is_some() {
        let exit = vnum(display, "exit");
        let color = if exit == 0.0 { p.ok } else { p.err };
        ui.add(egui::Label::new(RichText::new(format!("exit {}", exit as i64)).size(11.0).color(color)));
    }
}

/// Ask-tool display: question, options and recorded answer.
fn render_ask_display(ui: &mut egui::Ui, display: &Value, p: &Palette) {
    let q = vstr(display, "question");
    if !q.is_empty() {
        ui.add(egui::Label::new(RichText::new(q).strong().size(12.5)));
    }
    for o in varr(display, "options") {
        let label = to_str(o);
        if !label.is_empty() {
            ui.add(egui::Label::new(RichText::new(format!("· {}", label)).monospace().size(12.0).color(p.muted)));
        }
    }
    if vbool(display, "answered") {
        let answer = vstr(display, "answer");
        if !answer.is_empty() {
            ui.add(egui::Label::new(RichText::new(format!("✓ {}", answer)).size(12.0).color(p.ok)));
        }
    }
}

/// Todo list display with ☐/☑ marks.
fn render_todo(ui: &mut egui::Ui, display: &Value, p: &Palette) {
    for x in varr(display, "todos") {
        let text = vstr_or(x, &["content", "text", "title"]);
        let done = vbool(x, "completed") || vbool(x, "done") || vstr(x, "status") == "completed";
        let mark = if done { "☑" } else { "☐" };
        ui.horizontal(|ui| {
            ui.add(egui::Label::new(RichText::new(mark).size(12.0)));
            ui.add(egui::Label::new(RichText::new(text).size(12.0)).wrap());
        });
    }
    let _ = p;
}

/// Web-search result display.
fn render_search(ui: &mut egui::Ui, display: &Value, p: &Palette) {
    let query = vstr(display, "query");
    let provider = vstr(display, "provider");
    let depth = vu64(display, "depth");
    if !query.is_empty() {
        ui.add(egui::Label::new(RichText::new(format!("🔍 “{}”", query)).size(12.0).color(p.muted)));
    }
    if !provider.is_empty() {
        let meta = if depth > 0 {
            format!("{} · depth {}", provider, depth)
        } else {
            provider
        };
        ui.add(egui::Label::new(RichText::new(meta).size(11.0).color(p.muted)));
    }
    let items = varr(display, "items");
    if items.is_empty() {
        ui.add(egui::Label::new(RichText::new(t_or("no_results", "没有搜到结果", "No results")).size(12.0).color(p.muted)));
        return;
    }
    for it in items {
        let title = vstr_or(it, &["title", "name"]);
        let url = vstr(it, "url");
        let snippet = vstr(it, "snippet");
        ui.vertical(|ui| {
            if !title.is_empty() {
                ui.add(egui::Label::new(RichText::new(title).size(12.0).color(p.accent)).wrap());
            }
            if !url.is_empty() {
                ui.add(egui::Label::new(RichText::new(url).size(11.0).color(p.muted)).wrap());
            }
            if !snippet.is_empty() {
                ui.add(egui::Label::new(RichText::new(snippet).size(11.5).color(p.muted)).wrap());
            }
        });
    }
}

/// Generic monospace text block, capped at ~4000 chars with a "show all" toggle.
fn plain_block(ui: &mut egui::Ui, text: &str, p: &Palette, running: bool) {
    if text.is_empty() {
        return;
    }
    let cap = 4000usize;
    let key = ui.make_persistent_id((
        "plain_all",
        text.len(),
        text.chars().take(24).collect::<String>(),
    ));
    let all = ui.ctx().data_mut(|d| *d.get_temp_mut_or(key, false));
    let body = if !all && text.chars().count() > cap {
        truncate(text, cap)
    } else {
        text.to_string()
    };
    egui::Frame::new()
        .fill(p.code_bg)
        .corner_radius(egui::CornerRadius::same(6))
        .inner_margin(Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.add(egui::Label::new(RichText::new(body).monospace().size(11.5)).wrap());
            if running {
                ui.add(egui::Label::new(RichText::new("…").size(11.0).color(p.muted)));
            }
        });
    if text.chars().count() > cap {
        toggle_all(ui, p, key, all, text.chars().count());
    }
}

fn toggle_all(ui: &mut egui::Ui, p: &Palette, key: egui::Id, all: bool, total: usize) {
    if !all {
        if ui
            .small_button(t("body_showall"))
            .on_hover_text(format!("{} ({})", t("body_showall"), total))
            .clicked()
        {
            ui.ctx().data_mut(|d| d.insert_temp(key, true));
        }
    } else {
        ui.add(egui::Label::new(RichText::new(format!("… 共 {} 行", total)).size(11.0).color(p.muted)));
    }
}

// ------------------------------------------------------------------ labels

fn tool_icon(tool: &str) -> &'static str {
    match tool {
        "read_file" => "📄",
        "write_file" | "edit_file" | "browser_type" => "✏️",
        "list_dir" => "📁",
        "glob" | "grep" | "browser_axtree" => "🔍",
        "bash" | "shell" | "browser_key" => "⌨️",
        "todo_write" => "✅",
        "ask_user" => "❓",
        "web_fetch" | "web_search" | "deepseek_search" => "🌐",
        "spawn_agent" | "agent_list" => "👤",
        "browser_screenshot" | "browser_navigate" | "browser_click" | "browser_scroll" => "🖥",
        "team_task_create" | "team_task_list" | "team_task_get" | "team_task_update" => "👥",
        _ if tool.starts_with("mcp_") => "🔌",
        _ => "🔧",
    }
}

/// 5–15 character bilingual summary for the collapsed tool card.
fn tool_summary(tb: &ToolBlock) -> String {
    let zh = crate::i18n::is_zh();
    let args = &tb.args;
    let name = tb.name.as_str();
    let path = vstr_or(args, &["path", "dir"]);
    let cmd = vstr(args, "command");
    let pattern = vstr_or(args, &["pattern", "glob"]);
    let query = vstr_or(args, &["query", "url", "href"]);
    match name {
        "read_file" => pair(zh, "读取文件", "Read", &basename(&path)),
        "write_file" => pair(zh, "写入文件", "Write", &basename(&path)),
        "edit_file" => pair(zh, "编辑文件", "Edit", &basename(&path)),
        "list_dir" => pair(zh, "列出目录", "List dir", &basename(&path)),
        "glob" | "grep" => pair(zh, "搜索文件", "Search", &truncate(&pattern, 14)),
        "bash" | "shell" => pair(zh, "执行命令", "Run", &truncate(&cmd, 16)),
        "web_search" | "deepseek_search" => pair(zh, "联网搜索", "Web search", &truncate(&query, 14)),
        "web_fetch" => pair(zh, "抓取网页", "Fetch page", &truncate(&query, 14)),
        "ask_user" => t_or("ask_label", "询问用户", "Ask user"),
        "todo_write" => t_or("todo_plan", "更新计划", "Update plan"),
        "spawn_agent" => t_or("agent_spawn", "子代理", "Subagent"),
        "team_task_create" => t_or("task_created", "已建任务", "Task created"),
        "team_task_list" => t_or("task_listed", "任务列表", "Task list"),
        "team_task_get" => t_or("task_read", "任务详情", "Task detail"),
        "team_task_update" => t_or("task_updated", "任务已更新", "Task updated"),
        _ if name.starts_with("mcp_") => format!("🔌 {}", truncate(name, 14)),
        _ => {
            if !tb.title.is_empty() {
                truncate(&tb.title, 18)
            } else if !tb.name.is_empty() {
                truncate(&tb.name, 18)
            } else {
                t_or("tool", "工具", "Tool")
            }
        }
    }
}

fn pair(zh: bool, z: &str, en: &str, v: &str) -> String {
    let label = if zh { z } else { en };
    if v.is_empty() {
        label.to_string()
    } else {
        format!("{} · {}", label, v)
    }
}

fn basename(path: &str) -> String {
    path.rsplit(&['/', '\\'])
        .find(|s| !s.is_empty())
        .unwrap_or(path)
        .to_string()
}

fn truncate(s: &str, n: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= n {
        s.to_string()
    } else {
        format!("{}…", chars.iter().take(n).collect::<String>())
    }
}

fn to_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}
