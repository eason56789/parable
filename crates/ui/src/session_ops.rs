//! Port of legacy-js.txt lines 13016–13557.
//!
//! Tool-call short labels (`toolDesc`/`toolTitle`/`runLabel`), the session
//! context menu (rename / pin / archive / branch / copy id / rewind / prompt /
//! delete), inline rename, delete chat, new chat, fork branch, checkpoint
//! rewind and Markdown export.
//!
//! Cross-module symbols that are still being ported are called by their legacy
//! snake_case names; integration aligns signatures.

use crate::api;
use crate::dom::{self, El};
use crate::i18n;
use crate::icons;
use crate::settings;
use crate::state;
use crate::ui_kit;
use crate::util::{esc, to_str, varr, vbool, vget, vnum, vstr};
use serde_json::{json, Value};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

// --------------------------------------------------------------------- state

// Legacy `cmTarget = { c, el }` (conversation entry + sidebar row element).
crate::gcell!(cm_target: (Option<Value>, Option<El>) = (None, None));

// ------------------------------------------------------------------ helpers

fn prop_f64(el: &El, prop: &str) -> f64 {
    js_sys::Reflect::get(el, &JsValue::from_str(prop))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0)
}

/// `String(v ?? '')` with whitespace collapsed, trimmed (JS `clean`).
fn clean(v: &Value) -> String {
    to_str(v)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn truncate(s: &str, n: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() > n {
        let take: String = chars[..n].iter().collect();
        format!("{take}…")
    } else {
        s.to_string()
    }
}

// --------------------------------------------- sliceAfterNormalizedPrefix

/// Port of `sliceAfterNormalizedPrefix(raw, n)`.
pub fn slice_after_normalized_prefix(raw: &str, n: usize) -> String {
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0;
    let mut count = 0;
    while i < chars.len() && chars[i].is_whitespace() {
        i += 1;
    }
    while i < chars.len() && count < n {
        if chars[i].is_whitespace() {
            while i < chars.len() && chars[i].is_whitespace() {
                i += 1;
            }
            count += 1;
        } else {
            i += 1;
            count += 1;
        }
    }
    chars[i..].iter().collect()
}

// ---------------------------------------------------------------- normParts

/// Port of `normParts(v)`: neutral Msg JSON -> ordered list of parts.
pub fn norm_parts(v: &Value) -> Vec<Value> {
    let mut out = Vec::new();
    if v.is_null() {
        return out;
    }
    let key = if v.get("User").is_some() {
        "User"
    } else if v.get("Assistant").is_some() {
        "Assistant"
    } else {
        return out;
    };
    let arr = vget(v, key);
    let parts = match &arr {
        Value::Array(a) => a.clone(),
        _ => Vec::new(),
    };
    for p in &parts {
        if let Some(s) = p.as_str() {
            out.push(json!({"k": "text", "text": s}));
            continue;
        }
        if p.get("Text").is_some() {
            out.push(json!({"k": "text", "text": vstr(p, "Text")}));
        } else if p.get("Thinking").is_some() {
            let th = vget(p, "Thinking");
            let text = if let Some(s) = th.as_str() {
                s.to_string()
            } else {
                vstr(&th, "text")
            };
            let ms = match th.get("ms") {
                Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
                _ => 0.0,
            };
            out.push(json!({"k": "think", "text": text, "ms": ms}));
        } else if p.get("ToolUse").is_some() {
            let tu = vget(p, "ToolUse");
            out.push(json!({
                "k": "tool",
                "id": vstr(&tu, "id"),
                "name": vstr(&tu, "name"),
                "args": vget(&tu, "args"),
            }));
        } else if p.get("ToolResult").is_some() {
            let tr = vget(p, "ToolResult");
            out.push(json!({
                "k": "result",
                "id": vstr(&tr, "id"),
                "text": vstr(&tr, "content"),
                "error": vbool(&tr, "is_error", false),
            }));
        } else if p.get("File").is_some() {
            let f = vget(p, "File");
            let size = match f.get("size") {
                Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
                _ => 0.0,
            };
            out.push(json!({
                "k": "file",
                "name": vstr(&f, "name"),
                "path": vstr(&f, "path"),
                "size": size,
            }));
        }
    }
    out
}

// ------------------------------------------------------------------ toolDesc

/// Short human label for a tool call, derived from its arguments (legacy `toolDesc`).
pub fn tool_desc(name: &str, args: &Value) -> String {
    let args = if args.is_null() { &json!({}) } else { args };

    // Model-supplied intent wins; keyword summaries only fall back.
    let intent = clean(&vget(args, "description"));
    if !intent.is_empty() {
        return truncate(&intent, 60);
    }

    let base = |p: &Value| -> String {
        let s = clean(p).replace('\\', "/");
        let b = s.rsplit('/').filter(|x| !x.is_empty()).next().unwrap_or(&s);
        truncate(b, 12)
    };
    let tail = |s: &str, n: usize| truncate(s, n);

    let cmd = clean(&vget(args, "command"));
    let cmd = if cmd.is_empty() { clean(&vget(args, "cmd")) } else { cmd };

    if name == "bash" || name == "shell" {
        let segs: Vec<&str> = cmd
            .split(|c: char| c == '&' || c == '|' || c == ';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        let trivial = |s: &str| {
            s.split_whitespace()
                .next()
                .map(|t| matches!(t, "cd" | "export" | "set" | "true" | "false" | "exit" | ":"))
                .unwrap_or(false)
        };
        let subject = segs
            .iter()
            .find(|s| !trivial(s))
            .copied()
            .or_else(|| segs.first().copied())
            .unwrap_or(&cmd);
        let c = format!(" {} ", subject.to_lowercase());
        let has = |re: &str| c.contains(re);
        let d: &str = if has("date") || has("get-date") {
            "查看系统时间"
        } else if has(" pwd ") {
            "查看当前目录"
        } else if has("ls ") || has("dir ") || has("get-childitem") {
            "列出目录文件"
        } else if has("cat ") || has("type ") || has("head ") || has("tail ") || has("get-content") {
            "查看文件内容"
        } else if has(" rg ") || has("grep") || has("select-string") || has("findstr") {
            "搜索文本内容"
        } else if has("find ") || has("where ") {
            "查找匹配文件"
        } else if has("cargo build") {
            "编译 Rust 项目"
        } else if has("cargo test") {
            "运行 Rust 测试"
        } else if has("cargo run") {
            "启动 Rust 程序"
        } else if has("git status") {
            "查看 Git 状态"
        } else if has("git diff") || has("git log") {
            "查看代码改动"
        } else if has("git commit") || has("git push") || has("git add") {
            "提交代码改动"
        } else if has("npm install") || has("pnpm install") || has("yarn install") || has("bun install")
            || has("npm i ") || has("pnpm i ") || has("yarn i ") || has("bun i ")
        {
            "安装项目依赖"
        } else if has("build") && (has("npm run") || has("pnpm run") || has("yarn run") || has("bun run")) {
            "构建前端项目"
        } else if has("test") || has("vitest") || has("jest") {
            "运行前端测试"
        } else if has("python") || has("py -") {
            "运行 Python 脚本"
        } else if has("node") {
            "运行 Node 脚本"
        } else if has("curl") || has("invoke-webrequest") || has("invoke-restmethod") {
            "请求网络接口"
        } else if has("mkdir") || has("new-item -itemtype directory") {
            "创建新目录"
        } else if has(" rm ") || has("remove-item") || has("del ") {
            "删除指定文件"
        } else if has(" cp ") || has("copy-item") {
            "复制目标文件"
        } else if has(" mv ") || has("move-item") {
            "移动目标文件"
        } else if has("echo") || has("write-output") {
            "输出文本内容"
        } else if has("tasklist") || has("get-process") || has(" ps ") {
            "查看进程列表"
        } else if has("whoami") {
            "查看当前用户"
        } else if has("ping ") {
            "测试网络连通"
        } else {
            let tok = subject
                .split(|c: char| c.is_whitespace() || c == '|' || c == '&' || c == ';')
                .next()
                .unwrap_or("")
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-' || *c == '_')
                .collect::<String>();
            if tok.is_empty() {
                "执行终端命令"
            } else {
                return format!("执行 {} 命令", truncate(&tok, 8));
            }
        };
        return d.to_string();
    }

    match name {
        "read_file" => format!("读取 {}", base(&vget(args, "path"))),
        "write_file" => format!("写入 {}", base(&vget(args, "path"))),
        "edit_file" => format!("修改 {}", base(&vget(args, "path"))),
        "list_dir" => {
            let p = vstr(args, "path");
            if !p.is_empty() && p != "." {
                format!("列出 {} 目录", base(&vget(args, "path")))
            } else {
                "列出目录内容".to_string()
            }
        }
        "glob" => "查找匹配文件".to_string(),
        "grep" => "搜索文件内容".to_string(),
        "web_search" | "deepseek_search" => {
            let q = clean(&vget(args, "query"));
            let q = if q.is_empty() { clean(&vget(args, "q")) } else { q };
            if q.is_empty() {
                "搜索网页".to_string()
            } else {
                format!("搜索 {}", tail(&q, 60))
            }
        }
        "web_fetch" => "打开网页链接".to_string(),
        "todo_write" => "更新任务清单".to_string(),
        "ask_user" => "询问用户问题".to_string(),
        "spawn_agent" => "派发子智能体".to_string(),
        "agent_wait" => "等待子智能体".to_string(),
        "agent_list" => "查看智能体列表".to_string(),
        "agent_interrupt" => "停止子智能体".to_string(),
        "team_task_create" => "创建团队任务".to_string(),
        "team_task_list" => "查看任务列表".to_string(),
        "team_task_get" => "读取任务详情".to_string(),
        "team_task_update" => "更新任务状态".to_string(),
        "browser_snapshot" => "读取浏览器页面".to_string(),
        "browser_screenshot" => "截取浏览器画面".to_string(),
        "browser_axtree" => "读取浏览器结构".to_string(),
        "browser_extract" => "读取网页正文".to_string(),
        "browser_click" => "点击网页元素".to_string(),
        "browser_type" => "在网页输入".to_string(),
        "browser_key" => "向网页发按键".to_string(),
        "browser_scroll" => "滚动网页".to_string(),
        "browser_navigate" => "打开网页地址".to_string(),
        "browser_tabs" => "管理浏览器标签".to_string(),
        "browser_wait" => "等待页面加载".to_string(),
        "desktop_snapshot" => "截取电脑屏幕".to_string(),
        "desktop_screenshot" => "截取电脑画面".to_string(),
        _ => {
            let n = if name.is_empty() { "工具" } else { name };
            format!("调用 {} 工具", n)
        }
    }
}

/// Port of `toolTitle(name, args)`.
pub fn tool_title(name: &str, args: &Value) -> String {
    let d = tool_desc(name, args);
    truncate(&d, 120)
}

/// Port of `runLabel(state, tool)`.
pub fn run_label(state: &str, tool: &str) -> String {
    let zh = settings::s().lang == "zh";
    let cmd = tool == "bash" || tool == "shell";
    match state {
        "run" => {
            if zh {
                if cmd { "正在运行命令" } else { "正在运行" }
            } else {
                "Running"
            }
        }
        "err" => {
            if zh {
                if cmd { "命令失败" } else { "运行失败" }
            } else {
                "Failed"
            }
        }
        "stop" => {
            if zh {
                if cmd { "命令已中断" } else { "已中断" }
            } else {
                "Stopped"
            }
        }
        _ => {
            if zh {
                if cmd { "已运行命令" } else { "已运行" }
            } else {
                "Ran"
            }
        }
    }
    .to_string()
}

// ------------------------------------------------------------- context menu

fn menu_item(k: &str, label: &str, cls: &str) -> String {
    format!(
        "<div class=\"cmi{}\" role=\"menuitem\" data-cm=\"{}\">{}</div>",
        cls, k, label
    )
}

/// Port of `openChatMenu(c, el, x, y)`.
pub fn open_chat_menu(c: &Value, el: &El, x: f64, y: f64) {
    set_cm_target((Some(c.clone()), Some(el.clone())));

    let pinned = dom::has_cls(el, "pin");
    let archd = vbool(c, "arch", false) || dom::has_cls(el, "arch");
    let indep = settings::s().independent_prompt;

    let mut h = String::new();
    h.push_str(&menu_item(
        "arch",
        &i18n::t(if archd { "cm_unarchive" } else { "cm_archive" }),
        "",
    ));
    if !archd {
        h.push_str(&menu_item(
            "pin",
            &i18n::t(if pinned { "cm_unpin" } else { "cm_pin" }),
            "",
        ));
    }
    h.push_str(&menu_item("rename", &i18n::t("cm_rename"), ""));
    h.push_str(&menu_item("branch", &i18n::t("branch"), ""));
    h.push_str(&menu_item("cid", &i18n::t("cm_cpid"), ""));
    h.push_str(&menu_item("rewind", &i18n::t("cm_rewind"), ""));
    if indep {
        h.push_str(&menu_item("prompt", &i18n::t("pr_sess_open"), ""));
    }
    h.push_str(&menu_item("set", &i18n::t("setnav"), ""));
    h.push_str("<div class=\"csep\"></div>");
    h.push_str(&menu_item("delete", &i18n::t("cm_delete"), " danger"));

    let Some(cm) = dom::by_id("cm") else { return };
    dom::html(&cm, &h);
    dom::add_cls(&cm, "open");

    let w = prop_f64(&cm, "offsetWidth");
    let hgt = prop_f64(&cm, "offsetHeight");
    let iw = js_sys::Reflect::get(&dom::win(), &JsValue::from_str("inner_width"))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(800.0);
    let ih = js_sys::Reflect::get(&dom::win(), &JsValue::from_str("inner_height"))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(600.0);
    let left = (x.max(8.0)).min(iw - w - 8.0).max(8.0);
    let top = (y.max(8.0)).min(ih - hgt - 8.0).max(8.0);
    dom::style(&cm, "left", &format!("{left:.0}px"));
    dom::style(&cm, "top", &format!("{top:.0}px"));

    for e in dom::qsa(".rc.menu") {
        dom::rm_cls(&e, "menu");
    }
    dom::add_cls(el, "menu");
}

/// Port of `closeChatMenu()`.
pub fn close_chat_menu() {
    // The lightbox (iv) menu shares the same #cm node; its z-class cleanup is
    // owned by the image module.
    if let Some(cm) = dom::by_id("cm") {
        if dom::has_cls(&cm, "ivmenu") {
            return;
        }
        dom::rm_cls(&cm, "open");
    }
    set_cm_target((None, None));
    for e in dom::qsa(".rc.menu") {
        dom::rm_cls(&e, "menu");
    }
}

// -------------------------------------------------------- session prompt

/// Port of `openSessionPrompt(c)` — per-conversation system prompt override.
pub async fn open_session_prompt(c: &Value) {
    let id = vstr(c, "id");
    if id.is_empty() {
        ui_kit::toast(&i18n::t("pr_sess_open"));
        return;
    }
    let current = vstr(c, "sp");

    let ov = dom::create("div");
    dom::add_cls(&ov, "mdl");
    let inner = format!(
        "<div class=\"mdlc\" style=\"width:min(620px,94vw)\"><div class=\"mdlh\"><h3>{h}</h3><button class=\"ib\" data-x>{x}</button></div><div class=\"mdlb\"><p style=\"opacity:.7;font-size:12.5px;margin:0 0 10px\">{hh}</p><textarea class=\"prta\" id=\"sess-pr\" style=\"min-height:220px;resize:vertical\">{cur}</textarea><div style=\"display:flex;gap:8px;justify-content:flex-end;margin-top:12px\"><button class=\"btn ghost\" data-clear>{clr}</button><button class=\"btn\" data-save>{sv}</button></div></div></div>",
        h = esc(&i18n::t("pr_sess_title")),
        x = icons::ic("x"),
        hh = esc(&i18n::t("pr_sess_h")),
        cur = esc(&current),
        clr = esc(&i18n::t("pr_sess_clear")),
        sv = esc(&i18n::t("auto_save")),
    );
    dom::html(&ov, &inner);
    dom::append(&dom::body(), &ov);
    let ov2 = ov.clone();
    dom::raf(move || {
        dom::add_cls(&ov2, "open");
    });

    let close: std::rc::Rc<dyn Fn()> = std::rc::Rc::new({
        let ov2 = ov.clone();
        move || {
            dom::rm_cls(&ov2, "open");
            let ov3 = ov2.clone();
            dom::set_timeout(200, move || dom::remove(&ov3));
        }
    });

    if let Some(x) = dom::qs_in(&ov, "[data-x]") {
        let close2 = close.clone();
        dom::on_click(&x, move |_ev| close2());
    }
    let close2 = close.clone();
    let ov3 = ov.clone();
    dom::on_event(&ov, "click", move |ev| {
        let t = dom::target_el(&ev);
        if t.as_ref() == Some(&ov3) {
            close2();
        }
    });

    let id2 = id.clone();
    let save = dom::qs_in(&ov, "[data-save]");
    let clear = dom::qs_in(&ov, "[data-clear]");

    if let Some(save) = save {
        let close_s = close.clone();
        let id_s = id2.clone();
        dom::on_click(&save, move |ev| {
            let btn = dom::current_target_el(&ev).clone();
            if let Some(b) = btn.clone() {
                dom::set_disabled(&b, true);
            }
            let ta = dom::by_id("sess-pr");
            let val = ta.map(|t| dom::val(&t)).unwrap_or_default();
            let close4 = close_s.clone();
            let id3 = id_s.clone();
            api::spawn(async move {
                let ok = api::patch(
                    &format!("/sessions/{id3}"),
                    json!({"systemPrompt": val}),
                )
                .await
                .is_ok();
                if ok {
                    let mut convs = state::convs();
                    for cc in convs.iter_mut() {
                        if vstr(cc, "id") == id3 {
                            cc["sp"] = json!(val);
                        }
                    }
                    state::set_convs(convs);
                    ui_kit::toast(&i18n::t("pr_sess_saved"));
                    close4();
                }
                if let Some(b) = btn {
                    dom::set_disabled(&b, false);
                }
            });
        });
    }
    if let Some(clear) = clear {
        let close_c = close.clone();
        let id_c = id2.clone();
        dom::on_click(&clear, move |ev| {
            let btn = dom::current_target_el(&ev).clone();
            if let Some(b) = btn.clone() {
                dom::set_disabled(&b, true);
            }
            let close4 = close_c.clone();
            let id3 = id_c.clone();
            api::spawn(async move {
                let ok = api::patch(
                    &format!("/sessions/{id3}"),
                    json!({"systemPrompt": ""}),
                )
                .await
                .is_ok();
                if ok {
                    let mut convs = state::convs();
                    for cc in convs.iter_mut() {
                        if vstr(cc, "id") == id3 {
                            cc["sp"] = json!("");
                        }
                    }
                    state::set_convs(convs);
                    ui_kit::toast(&i18n::t("pr_sess_cleared"));
                    close4();
                }
                if let Some(b) = btn {
                    dom::set_disabled(&b, false);
                }
            });
        });
    }

    if let Some(ta) = dom::by_id("sess-pr") {
        dom::focus(&ta);
        if let Ok(ta_el) = ta.dyn_into::<web_sys::HtmlTextAreaElement>() {
            let len = ta_el.value().len() as u32;
            let _ = ta_el.set_selection_range(len, len);
        }
    }
}

// ------------------------------------------------------------------ rewind

/// Port of `openRewind(c)` — checkpoint list + one-click restore.
pub async fn open_rewind(c: &Value) {
    let id = vstr(c, "id");
    let list: Vec<Value> = match api::get(&format!("/sessions/{id}/checkpoints")).await {
        Ok(r) => varr(&r, "checkpoints"),
        Err(e) => {
            ui_kit::toast(&e);
            return;
        }
    };

    let ov = dom::create("div");
    dom::add_cls(&ov, "mdl");
    let mut rows = String::new();
    if list.is_empty() {
        rows = format!("<p style=\"opacity:.6\">{}</p>", esc(&i18n::t("rw_empty")));
    } else {
        for (i, cp) in list.iter().enumerate() {
            let ts = vnum(cp, "ts", 0.0);
            let when = if ts > 0.0 {
                let d = js_sys::Date::new(&JsValue::from_f64(ts));
                d.to_locale_string("zh-CN", &JsValue::UNDEFINED)
                    .as_string()
                    .unwrap_or_default()
            } else {
                String::new()
            };
            let turn = vstr(cp, "turn");
            let files: Vec<String> = match cp.get("files") {
                Some(Value::Array(a)) => a.iter().map(|f| to_str(f)).collect(),
                _ => Vec::new(),
            };
            rows.push_str(&format!(
                "<div class=\"rwrow\" data-i=\"{i}\"><div style=\"flex:1;min-width:0\"><b>{when}</b><span class=\"rwf\">{turn}</span><div style=\"opacity:.6;font-size:11px\">{files}</div></div><button class=\"btn\" data-rw=\"{i}\">{do_btn}</button></div>",
                i = i,
                when = esc(&when),
                turn = esc(&turn),
                files = esc(&files.join("  ")),
                do_btn = esc(&i18n::t("rw_do")),
            ));
        }
    }
    let inner = format!(
        "<div class=\"mdlc\"><div class=\"mdlh\"><h3>{t}</h3><button class=\"ib\" data-x>{x}</button></div><div class=\"mdlb\"><p style=\"opacity:.65;font-size:12px;margin:0 0 10px\">{h}</p>{rows}</div></div></div>",
        t = esc(&i18n::t("rw_title")),
        x = icons::ic("x"),
        h = esc(&i18n::t("rw_hint")),
        rows = rows,
    );
    dom::html(&ov, &inner);
    dom::append(&dom::body(), &ov);
    let ov2 = ov.clone();
    dom::raf(move || dom::add_cls(&ov2, "open"));

    let close: std::rc::Rc<dyn Fn()> = std::rc::Rc::new({
        let ov2 = ov.clone();
        move || {
            dom::rm_cls(&ov2, "open");
            let ov3 = ov2.clone();
            dom::set_timeout(200, move || dom::remove(&ov3));
        }
    });
    if let Some(x) = dom::qs_in(&ov, "[data-x]") {
        let close2 = close.clone();
        dom::on_click(&x, move |_ev| close2());
    }
    let close2 = close.clone();
    let ov3 = ov.clone();
    dom::on_event(&ov, "click", move |ev| {
        let t = dom::target_el(&ev);
        if t.as_ref() == Some(&ov3) {
            close2();
        }
    });

    let id2 = id.clone();
    for b in dom::qsa_in(&ov, "[data-rw]") {
        let b2 = b.clone();
        let close3 = close.clone();
        let id3 = id2.clone();
        let list2 = list.clone();
        dom::on_click(&b, move |_ev| {
            let b3 = b2.clone();
            let close4 = close3.clone();
            let id4 = id3.clone();
            let idx = dom::data(&b2, "rw")
                .parse::<usize>()
                .unwrap_or(0);
            let cp = list2.get(idx).cloned().unwrap_or(Value::Null);
            let turn = vstr(&cp, "turn");
            dom::set_disabled(&b3, true);
            api::spawn(async move {
                match api::post(
                    &format!("/sessions/{id4}/rewind"),
                    json!({"turn": turn}),
                )
                .await
                {
                    Ok(r) => {
                        let n = match r.get("files") {
                            Some(Value::Array(a)) => a.len(),
                            _ => 0,
                        };
                        let msg = i18n::t("rw_done").replace("{n}", &n.to_string());
                        ui_kit::toast(&msg);
                        close4();
                    }
                    Err(e) => {
                        ui_kit::toast(&e);
                        dom::set_disabled(&b3, false);
                    }
                }
            });
        });
    }
}

// ------------------------------------------------------------ inline rename

/// Port of `renameChat(c, el)`.
pub fn rename_chat(c: &Value, el: &El) {
    let Some(box_el) = dom::qs_in(el, ".rct") else { return };
    if dom::qs_in(&box_el, ".rc-in").is_some() {
        return;
    }
    let old = vstr(c, "t");
    let inp = dom::create("input");
    dom::add_cls(&inp, "rc-in");
    dom::set_val(&inp, &old);
    dom::attr(&inp, "spellcheck", "false");
    dom::text(&box_el, "");
    dom::append(&box_el, &inp);
    dom::focus(&inp);
    dom::select_all(&inp);

    let done = std::rc::Rc::new(std::cell::Cell::new(false));
    let c_id = vstr(c, "id");
    let box2 = box_el.clone();
    let inp2 = inp.clone();

    let fin: std::rc::Rc<dyn Fn(bool)> = std::rc::Rc::new({
        let done = done.clone();
        move |ok: bool| {
            if done.get() {
                return;
            }
            done.set(true);
            let v = dom::val(&inp2).trim().to_string();
            let nt = if ok && !v.is_empty() { v } else { old.clone() };
            dom::text(&box2, &nt);
            if nt == old {
                return;
            }
            let c_id2 = c_id.clone();
            let box3 = box2.clone();
            let old2 = old.clone();
            api::spawn(async move {
                match api::patch(
                    &format!("/sessions/{c_id2}"),
                    json!({"title": nt}),
                )
                .await
                {
                    Ok(_) => {
                        let mut convs = state::convs();
                        for cc in convs.iter_mut() {
                            if vstr(cc, "id") == c_id2 {
                                cc["t"] = json!(nt);
                            }
                        }
                        state::set_convs(convs);
                        ui_kit::toast(&i18n::t("cm_renamed"));
                    }
                    Err(_) => {
                        // Roll back: server kept the old title.
                        dom::text(&box3, &old2);
                        if let Some(cur) = state::conv() {
                            if vstr(&cur, "id") == c_id2 {
                                if let Some(ttl) = dom::by_id("ttl") {
                                    dom::text(&ttl, &old2);
                                }
                            }
                        }
                        ui_kit::toast("rename failed");
                    }
                }
            });
        }
    });

    let fin2 = fin.clone();
    let fin3 = fin.clone();
    dom::on_keydown(&inp, move |ev| {
        dom::stop(&ev);
        match dom::key_of(&ev).as_str() {
            "Enter" => {
                dom::prevent(&ev);
                fin2(true);
            }
            "Escape" => {
                dom::prevent(&ev);
                fin3(false);
            }
            _ => {}
        }
    });
    let inp3 = inp.clone();
    dom::on_click(&inp3, move |ev| dom::stop(&ev));
    let fin4 = fin.clone();
    dom::on_event(&inp, "blur", move |_ev| fin4(true));
}

// ------------------------------------------------------------------ delete

/// Port of `deleteChat(c, el)`.
pub fn delete_chat(c: &Value, el: &El) {
    let el2 = el.clone();
    let c2 = c.clone();
    ui_kit::confirm_box(&i18n::t("cf_del_chat"), move |ok| {
        if !ok {
            return;
        }
        let el3 = el2.clone();
        let c3 = c2.clone();
        api::spawn(async move {
            dom::style(&el3, "pointer-events", "none");
            let id = vstr(&c3, "id");
            if api::delete(&format!("/sessions/{id}")).await.is_err() {
                dom::style(&el3, "pointer-events", "");
                ui_kit::toast("delete failed");
                return;
            }
            let h = prop_f64(&el3, "offsetHeight");
            dom::style(&el3, "height", &format!("{h:.0}px"));
            let _ = prop_f64(&el3, "offsetHeight");
            dom::add_cls(&el3, "out");
            let el4 = el3.clone();
            let el5 = el3.clone();
            dom::set_timeout(settings::a_ms(360.0) as i32, move || {
                dom::style(&el4, "height", "0px");
                dom::style(&el4, "padding-top", "0px");
                dom::style(&el4, "padding-bottom", "0px");
            });
            dom::set_timeout(settings::a_ms(760.0) as i32, move || {
                dom::remove(&el5);
                let mut convs = state::convs();
                convs.retain(|x| vstr(x, "id") != id);
                state::set_convs(convs);
                crate::sidebar::render_sidebar();
                if let Some(cur) = state::conv() {
                    if vstr(&cur, "id") == id {
                        new_chat();
                    }
                }
            });
        });
    });
}

// ------------------------------------------------------------------ new chat

/// Port of `newChat()`.
pub fn new_chat() {
    crate::chat_perm::qs_reset(true);
    api::spawn(async move {
        let _ = ui_kit::go(None, false).await;
        // Legacy `sig.stop = true` — race token for the active stream writer.
        crate::chat_run::sig_stop();
        state::set_busy(false);
        state::set_ignore_sid("");
        state::bump_gen();
        crate::events::stop_turn_probe();
        crate::chat_run::sync();

        state::set_conv(None);
        settings::set_s(|s| s.minimal = false);
        crate::plan::close_plan();
        crate::plan::render_plan();
        crate::sp_core::sp_conv_sync();
        let _ = crate::chat_run::refresh_goal_badge().await;

        dom::body_cls("chat", false);
        settings::apply(false);

        let feed = dom::by_id("feed");
        dom::set_timeout(settings::a_ms(600.0) as i32, move || {
            if state::conv().is_none() {
                crate::voice::release_feed_blobs();
                crate::session::discard_fold();
                if let Some(f) = feed {
                    dom::html(&f, "");
                }
            }
        });

        for e in dom::qsa(".rc.on") {
            dom::rm_cls(&e, "on");
        }

        // Revoke pending attachment blob URLs.
        for a in state::atts() {
            let u = vstr(&a, "url");
            if !u.is_empty() {
                let _ = web_sys::Url::revoke_object_url(&u);
            }
        }
        state::set_atts(Vec::new());
        crate::voice::render_atts();

        if let Some(ta) = dom::by_id("ta") {
            dom::set_val(&ta, "");
            dom::focus(&ta);
        }
        crate::chat_queue::q_render();
        crate::chat_run::fit();
        crate::chat_run::sync();
        let _ = crate::stream::greet_anim().await;
    });
}

// ------------------------------------------------------------------- branch

/// Port of `branchChat(sid, at, title)`.
pub async fn branch_chat(sid: &str, at: Option<f64>, title: Option<String>) {
    if sid.is_empty() {
        return;
    }
    let zh = settings::s().lang == "zh";
    let suffix = if zh { " · 分支" } else { " · Branch" };
    let conv_title = state::conv_field("title").as_str().unwrap_or("").to_string();
    let title = title.unwrap_or_else(|| {
        let base = conv_title.trim();
        let base = if base.is_empty() {
            if zh { "未命名对话" } else { "Untitled chat" }
        } else {
            base
        };
        format!("{base}{suffix}")
    });
    let mut body = json!({"session_id": sid, "title": title});
    if let Some(a) = at {
        // /session/fork 的 at 为整数消息下标；f64 序列化成 1.0 会被服务端 serde 拒绝（422）。
        body["at"] = json!(a.round() as u64);
    }

    match api::post("/session/fork", body).await {
        Ok(res) => {
            crate::sidebar::load_sessions(true).await;
            let nid = vstr(&vget(&res, "session"), "id");
            if !nid.is_empty() {
                let _ = crate::session::open_session(&nid, None).await;
            }
            ui_kit::toast(if zh { "已创建分支会话" } else { "Branch created" });
        }
        Err(e) => ui_kit::toast(&e),
    }
}

// ------------------------------------------------------------------- export

/// Port of `exportChat()`.
pub async fn export_chat() {
    let Some(conv) = state::conv() else {
        ui_kit::toast(&i18n::t("export_none"));
        return;
    };
    let title = dom::by_id("ttl")
        .map(|e| dom::get_text(&e))
        .unwrap_or_else(|| "conversation".to_string());
    let mut md = format!("# {title}\n\n");

    let mut from_server = false;
    let id = vstr(&conv, "id");
    if !id.is_empty() {
        if let Ok(r) = api::get(&format!("/sessions/{id}/messages")).await {
            for m in varr(&r, "messages") {
                let txt: Vec<String> = norm_parts(&m)
                    .iter()
                    .filter(|p| vstr(p, "k") == "text")
                    .map(|p| vstr(p, "text"))
                    .collect();
                let txt = txt.join("\n\n").trim().to_string();
                if txt.is_empty() {
                    continue;
                }
                let role = vstr(&m, "role");
                let who = if role == "user" { "You" } else { "Parable" };
                md.push_str(&format!("## {who}\n\n{txt}\n\n"));
                from_server = true;
            }
        }
    }

    if !from_server {
        for el in dom::qsa("#feed .u, #feed .a") {
            if dom::has_cls(&el, "u") {
                let t = dom::qs_in(&el, ".ub")
                    .map(|b| dom::get_text(&b))
                    .unwrap_or_default();
                md.push_str(&format!("## You\n\n{t}\n\n"));
            } else {
                let t = dom::qs_in(&el, ".ab")
                    .map(|b| dom::get_text(&b))
                    .unwrap_or_default();
                md.push_str(&format!("## Parable\n\n{t}\n\n"));
            }
        }
    }

    let parts = js_sys::Array::new();
    parts.push(&JsValue::from_str(&md));
    let blob = match web_sys::Blob::new_with_str_sequence(&parts) {
        Ok(b) => b,
        Err(_) => {
            ui_kit::toast(&i18n::t("exported"));
            return;
        }
    };
    let Ok(url) = web_sys::Url::create_object_url_with_blob(&blob) else {
        ui_kit::toast(&i18n::t("exported"));
        return;
    };
    let fname: String = title
        .chars()
        .map(|c| if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '_' } else { c })
        .collect();
    let fname = format!("{fname}.md");
    let a = dom::create("a");
    dom::attr(&a, "href", &url);
    dom::attr(&a, "download", &fname);
    dom::append(&dom::body(), &a);
    let _ = js_sys::Reflect::get(&a, &JsValue::from_str("click"))
        .and_then(|f| f.dyn_into::<js_sys::Function>().map(|f| f.call0(&a)));
    dom::remove(&a);
    let url2 = url.clone();
    dom::set_timeout(1500, move || {
        let _ = web_sys::Url::revoke_object_url(&url2);
    });
    ui_kit::toast(&i18n::t("exported"));
}

// -------------------------------------------------------------------- init

fn selection_non_collapsed() -> bool {
    let win = dom::win();
    let Ok(Some(sel)) = win.get_selection() else {
        return false;
    };
    if sel.is_collapsed() {
        return false;
    }
    let text = js_sys::Reflect::get(&sel, &JsValue::from_str("toString"))
        .ok()
        .and_then(|f| f.dyn_ref::<js_sys::Function>().map(|f| f.clone()))
        .and_then(|f| f.call0(&sel).ok())
        .and_then(|v| v.as_string())
        .unwrap_or_default();
    !text.trim().is_empty()
}

/// Bind an event listener on `document` (kept alive via `forget`).
fn listen_doc(ev: &str, f: impl Fn(web_sys::Event) + 'static) {
    let cb = Closure::<dyn Fn(web_sys::Event)>::new(f);
    let _ = dom::doc().add_event_listener_with_callback(ev, cb.as_ref().unchecked_ref());
    cb.forget();
}

/// Bind an event listener on `window` (kept alive via `forget`).
fn listen_win(ev: &str, f: impl Fn(web_sys::Event) + 'static) {
    let cb = Closure::<dyn Fn(web_sys::Event)>::new(f);
    let _ = dom::win().add_event_listener_with_callback(ev, cb.as_ref().unchecked_ref());
    cb.forget();
}

/// Legacy top-level wiring: context-menu capture, #cm click dispatch, document
/// click / contextmenu / resize close handlers.
pub fn init() {
    // Global contextmenu: release native menu inside editable fields / when a
    // non-empty selection exists (paste / copy), otherwise block system menu.
    listen_doc("contextmenu", move |ev| {
        let t = dom::target_el(&ev);
        let editable = t
            .as_ref()
            .and_then(|e| dom::closest(e, "input, textarea, [contenteditable]"));
        if editable.is_some() || selection_non_collapsed() {
            return;
        }
        dom::prevent(&ev);
    });

    if let Some(cm) = dom::by_id("cm") {
        dom::delegate(&cm, "[data-cm]", "click", move |item, _ev| {
            let (Some(c), Some(el)) = cm_target() else { return };
            let k = dom::data(&item, "cm");
            let id = vstr(&c, "id");
            match k.as_str() {
                "pin" => {
                    let on = !vbool(&c, "pin", false);
                    let pin_at = if on { dom::now_ms() } else { 0.0 };
                    let mut convs = state::convs();
                    for cc in convs.iter_mut() {
                        if vstr(cc, "id") == id {
                            cc["pin"] = json!(on);
                            cc["pinAt"] = if on { json!(pin_at) } else { Value::Null };
                        }
                    }
                    state::set_convs(convs);
                    crate::sidebar::render_sidebar();
                    let id2 = id.clone();
                    api::spawn(async move {
                        let _ = api::patch(
                            &format!("/sessions/{id2}"),
                            json!({"pinned": on}),
                        )
                        .await;
                    });
                }
                "arch" => {
                    let to_arch = !(vbool(&c, "arch", false) || dom::has_cls(&el, "arch"));
                    close_chat_menu();
                    let path = format!(
                        "/sessions/{id}{}",
                        if to_arch { "/archive" } else { "/unarchive" }
                    );
                    api::spawn(async move {
                        if api::post(&path, json!({})).await.is_ok() {
                            let mut convs = state::convs();
                            for cc in convs.iter_mut() {
                                if vstr(cc, "id") == id {
                                    cc["arch"] = json!(to_arch);
                                    if to_arch {
                                        cc["pin"] = json!(false);
                                    }
                                }
                            }
                            state::set_convs(convs);
                            dom::rm_cls(&el, "in");
                            if to_arch {
                                if let Some(cur) = state::conv() {
                                    if vstr(&cur, "id") == id {
                                        new_chat();
                                    }
                                }
                            }
                            crate::sidebar::render_sidebar();
                            ui_kit::toast(&i18n::t(if to_arch { "arch_done" } else { "unarch_done" }));
                        }
                    });
                }
                "rename" => {
                    close_chat_menu();
                    let c2 = c.clone();
                    let el2 = el.clone();
                    dom::set_timeout(0, move || rename_chat(&c2, &el2));
                }
                "branch" => {
                    close_chat_menu();
                    let base_title = vstr(&c, "t");
                    let base_title = if base_title.is_empty() {
                        vstr(&c, "title")
                    } else {
                        base_title
                    };
                    let fallback = if settings::s().lang == "zh" { "未命名" } else { "Untitled" };
                    let suffix = if settings::s().lang == "zh" { " · 分支" } else { " · Branch" };
                    let base = if base_title.is_empty() {
                        fallback.to_string()
                    } else {
                        base_title
                    };
                    let title = format!("{base}{suffix}");
                    api::spawn(async move {
                        branch_chat(&id, None, Some(title)).await;
                    });
                }
                "delete" => {
                    close_chat_menu();
                    delete_chat(&c, &el);
                }
                "cid" => {
                    let _ = dom::copy_to_clipboard(&id);
                }
                "prompt" => {
                    close_chat_menu();
                    api::spawn(async move {
                        open_session_prompt(&c).await;
                    });
                }
                "rewind" => {
                    close_chat_menu();
                    api::spawn(async move {
                        open_rewind(&c).await;
                    });
                }
                "set" => {
                    close_chat_menu();
                    crate::models_page::open_set("");
                }
                _ => close_chat_menu(),
            }
            close_chat_menu();
        });
    }

    // Click outside the menu closes it.
    listen_doc("click", move |ev| {
        let t = dom::target_el(&ev);
        let in_cm = t.as_ref().and_then(|e| dom::closest(e, "#cm")).is_some();
        if !in_cm {
            close_chat_menu();
        }
    });

    // Right-click outside a `.rc` row closes the session menu; lightbox / side
    // image areas own their own context menu.
    listen_doc("contextmenu", move |ev| {
        let t = dom::target_el(&ev);
        let in_iv = t
            .as_ref()
            .and_then(|e| dom::closest(e, "#iv"))
            .is_some()
            || t.as_ref()
                .and_then(|e| dom::closest(e, ".spimgwrap"))
                .is_some();
        if in_iv {
            return;
        }
        let in_rc = t.as_ref().and_then(|e| dom::closest(e, ".rc")).is_some();
        if !in_rc {
            close_chat_menu();
        }
    });

    listen_win("resize", move |_ev| close_chat_menu());

    // Esc closes the session context menu (outside click already does).
    listen_doc("keydown", move |ev| {
        if let Some(ke) = ev.dyn_ref::<web_sys::KeyboardEvent>() {
            if ke.key() == "Escape" {
                if let Some(cm) = dom::by_id("cm") {
                    if dom::has_cls(&cm, "open") && !dom::has_cls(&cm, "ivmenu") {
                        close_chat_menu();
                    }
                }
            }
        }
    });
}
