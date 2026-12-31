//! Port of legacy-js.txt lines 6128–7284 — tool cards, command-line / roll
//! animations, diff previews, retry line, and delivered-file (`.pfcard`) cards.
//!
//! Cross-module symbols that are still being ported are called by their legacy
//! snake_case names; integration aligns signatures.

use crate::dom;
use crate::icons;
use js_sys::Reflect;
use web_sys::Element;
use crate::i18n;
use crate::settings;
use crate::state;
use crate::ui_kit;
use crate::util::{esc, parse_json, to_str, vbool, vget, vnum, vstr, varr};
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::Event;

// --------------------------------------------------------------------- state

// legacy `REDUCED` — prefers-reduced-motion flag, resolved in init().
crate::gcell!(reduced: bool = false);
// legacy `curRetryEl`.
crate::gcell!(cur_retry_el: Option<Element> = None);
// legacy `toolEls = {}` — callId -> card element.
crate::gcell!(tool_els: HashMap<String, Element> = HashMap::new());

const BODY_CAP_CHARS: usize = 20000;
const BODY_CAP_LINES: usize = 400;
const PF_MAX: usize = 4;
const ROLL_FIRST_MS: i32 = 140;
const ROLL_STEP_MS: i32 = 1000;
const ROLL_MAX_STEPS: usize = 6;

const PF_BINARY_EXTS: [&str; 45] = [
    "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "zip", "rar", "7z", "tar", "gz", "tgz",
    "bz2", "xz", "zst", "exe", "dll", "bin", "iso", "mp3", "mp4", "wav", "flac", "avi", "mkv",
    "mov", "webm", "png", "jpg", "jpeg", "gif", "webp", "bmp", "ico", "ttf", "otf", "woff",
    "woff2", "db", "sqlite", "class", "pyc", "so", "dylib",
];

// --------------------------------------------------------------------- expando

fn expando_get(el: &Element, key: &str) -> Option<JsValue> {
    Reflect::get(el, &JsValue::from_str(key))
        .ok()
        .filter(|v| !v.is_undefined() && !v.is_null())
}

fn expando_set(el: &Element, key: &str, v: &JsValue) {
    let _ = Reflect::set(el, &JsValue::from_str(key), v);
}

fn expando_clear(el: &Element, key: &str) {
    let _ = Reflect::set(el, &JsValue::from_str(key), &JsValue::NULL);
}

fn expando_i32(el: &Element, key: &str) -> Option<i32> {
    expando_get(el, key).and_then(|v| v.as_f64().map(|f| f as i32))
}

fn expando_f64(el: &Element, key: &str) -> Option<f64> {
    expando_get(el, key).and_then(|v| v.as_f64())
}

fn expando_bool(el: &Element, key: &str) -> Option<bool> {
    expando_get(el, key).and_then(|v| v.as_bool())
}

fn expando_string(el: &Element, key: &str) -> Option<String> {
    expando_get(el, key).and_then(|v| v.as_string())
}

fn expando_i32_or(el: &Element, key: &str, def: i32) -> i32 {
    expando_i32(el, key).unwrap_or(def)
}

// --------------------------------------------------------------------- helpers

fn is_cmd(tool: &str) -> bool {
    tool == "bash" || tool == "shell"
}

fn zh() -> bool {
    settings::s().lang == "zh"
}

fn chars_take(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

fn chars_tail(s: &str, n: usize) -> String {
    let all: Vec<char> = s.chars().collect();
    if all.len() <= n {
        return s.to_string();
    }
    all[all.len() - n..].iter().collect()
}

fn qs_in<'a>(root: &'a Element, sel: &str) -> Option<Element> {
    root.query_selector(sel).ok().flatten()
}

/// legacy `runLabel(state, tool)`.
pub fn run_label(state: &str, tool: &str) -> String {
    let cmd = is_cmd(tool);
    let zh = zh();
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

/// legacy `TOOL_ICON[tool] || 'wrench'`.
pub fn tool_icon(tool: &str) -> &'static str {
    match tool {
        "read_file" => "file",
        "write_file" | "edit_file" => "edit",
        "list_dir" => "folder",
        "glob" | "grep" => "search",
        "bash" => "terminal",
        "todo_write" => "plan",
        "ask_user" => "ask",
        "web_fetch" | "web_search" | "deepseek_search" | "browser_screenshot" | "browser_click"
        | "browser_scroll" | "browser_navigate" => "globe",
        "browser_axtree" => "search",
        "browser_type" => "edit",
        "browser_key" => "terminal",
        "spawn_agent" | "agent_list" => "user",
        "agent_wait" => "clock",
        "agent_interrupt" => "stop",
        "team_task_create" | "team_task_list" | "team_task_get" | "team_task_update" => "plan",
        _ => "wrench",
    }
}

// --------------------------------------------------------------------- registry

pub fn tool_el(call_id: &str) -> Option<Element> {
    tool_els().get(call_id).cloned()
}

pub fn set_tool_el(call_id: &str, el: Element) {
    with_tool_els(|m| {
        m.insert(call_id.to_string(), el);
    });
}

pub fn clear_tool_els() {
    with_tool_els(|m| m.clear());
}

/// legacy `_cmdTimer` expando on the card.
pub fn tool_timer(card: &Element) -> Option<i32> {
    expando_i32(card, "_cmdTimer")
}

pub fn set_tool_timer(card: &Element, timer: i32) {
    if timer == 0 {
        expando_clear(card, "_cmdTimer");
    } else {
        expando_set(card, "_cmdTimer", &JsValue::from_f64(timer as f64));
    }
}

// --------------------------------------------------------------------- toolCard

/// legacy `toolCard(host, callId, tool, title)`.
pub fn tool_card(host: &Element, call_id: &str, tool: &str, title: &str) -> Element {
    let e = dom::create("div");
    dom::add_cls(&e, "ec");
    dom::add_cls(&e, "msg");
    dom::add_cls(&e, "collapsed");
    dom::set_data(&e, "call", call_id);
    dom::set_data(&e, "tool", tool);

    let icon = tool_icon(tool);
    let bgbtn = if is_cmd(tool) {
        format!(
            r#"<button class="bgbtn" title="{}">{}</button>"#,
            esc(&i18n::t("bg_put")),
            icons::ic("terminal")
        )
    } else {
        String::new()
    };
    dom::html(
        &e,
        &format!(
            r#"<div class="eh">
  <span class="st-ic">{}</span>
  <span class="st-tx"></span>
  <span class="fi"><b></b></span>
  <span class="diff"></span>
  {}
  <span class="ech">{}</span>
</div>
<div class="dc"><div class="dc-in"></div></div>
<div class="pm"></div>"#,
            icons::ic(icon),
            bgbtn,
            icons::ic("chev")
        ),
    );

    let e2 = e.clone();
    dom::on_click(&e, move |ev: Event| {
        if let Some(t) = dom::target_el(&ev) {
            if dom::closest(&t, ".bgbtn").is_some() {
                return;
            }
        }
        if dom::has_cls(&e2, "collapsed") {
            dom::rm_cls(&e2, "collapsed");
        } else {
            dom::add_cls(&e2, "collapsed");
        }
    });

    if let Some(bg) = qs_in(&e, ".bgbtn") {
        let e3 = e.clone();
        dom::on_click(&bg, move |ev: Event| {
            dom::stop(&ev);
            put_in_background(&e3);
        });
    }

    let desc = if title.is_empty() { tool } else { title };
    dom::set_data(&e, "desc", desc);
    if let Some(b) = qs_in(&e, ".fi b") {
        dom::text(&b, desc);
    }
    if let Some(tx) = qs_in(&e, ".st-tx") {
        dom::text(&tx, &run_label("run", tool));
        dom::add_cls(&tx, "run");
    }
    dom::append(host, &e);
    e
}

/// legacy `putInBackground(card)` — async body spawned from the click handler.
pub fn put_in_background(card: &Element) {
    let card = card.clone();
    crate::api::spawn(async move {
        let st = dom::get_attr(&card, "data-st");
        if st.as_deref() == Some("done") || st.as_deref() == Some("err") {
            ui_kit::toast(&i18n::t("bg_notrunning"));
            return;
        }
        stop_cmd_anim(&card);
        let raw = dom::data(&card, "args");
        let args = parse_json(&raw);
        let cmd = vstr(&args, "command");
        if cmd.trim().is_empty() {
            ui_kit::toast(&i18n::t("bg_nocmd"));
            return;
        }
        let ws = vstr(&state::conv_field("workspace"), "");
        let body = json!({ "command": cmd, "cwd": ws });
        match crate::api::post("/term/start", body).await {
            Ok(r) => {
                let id = vstr(&r, "id");
                ui_kit::toast(&i18n::t("bg_started").replace("{id}", &id));
                if let Some(st) = qs_in(&card, ".st-tx") {
                    dom::rm_cls(&st, "run");
                    dom::text(&st, &i18n::t("bg_moved"));
                }
            }
            Err(e) => ui_kit::toast(&e),
        }
    });
}

/// legacy `showArgsBody(e, mode)`.
pub fn show_args_body(e: &Element, mode: &str) {
    let tool_name = dom::data(e, "tool");
    let raw = dom::data(e, "args");
    if raw.is_empty() || tool_name.starts_with("doc_") {
        return;
    }
    if qs_in(e, ".rawargs, .ecmd").is_some() {
        return;
    }
    if is_cmd(&tool_name) {
        let args = parse_json(&raw);
        let cmd = vstr(&args, "command");
        if !cmd.trim().is_empty() {
            build_cmd_line(e, &cmd, mode);
            return;
        }
    }
    let parsed = parse_json(&raw);
    let pretty = if parsed.is_object() {
        serde_json::to_string_pretty(&parsed).unwrap_or_else(|_| raw.clone())
    } else {
        raw.clone()
    };
    let cut = if pretty.chars().count() > 2000 {
        format!("{}\n…", chars_take(&pretty, 2000))
    } else {
        pretty
    };
    let d = dom::create("div");
    dom::add_cls(&d, "df");
    dom::add_cls(&d, "rawargs");
    dom::text(&d, &format!("{tool_name}({cut})"));
    if let Some(body) = qs_in(e, ".dc-in") {
        dom::append(&body, &d);
    }
}

/// legacy `labelFor(d, tool)`.
pub fn label_for(d: &Value, tool: &str) -> String {
    match tool {
        "web_search" => return i18n::t("searched"),
        "web_fetch" => return i18n::t("fetched"),
        "spawn_agent" => return i18n::t("agent_spawned"),
        "agent_wait" => return i18n::t("agent_waited"),
        "agent_list" => return i18n::t("agent_listed"),
        "agent_interrupt" => return i18n::t("agent_stopped"),
        "team_task_create" => return i18n::t("task_created"),
        "team_task_list" => return i18n::t("task_listed"),
        "team_task_get" => return i18n::t("task_read"),
        "team_task_update" => return i18n::t("task_updated"),
        _ => {}
    }
    match vstr(d, "kind").as_str() {
        "read" => i18n::t("rd"),
        "diff" => i18n::t("ed"),
        "shell" => "shell".to_string(),
        "ask" => i18n::t("ask_label"),
        "todo" => i18n::t("plan_label"),
        _ => i18n::t("done_label"),
    }
}

// --------------------------------------------------------------------- cap

/// legacy `capNoteHtml(total)`.
pub fn cap_note_html(total: usize) -> String {
    format!(
        r#"<div class="caprow"><span>{}</span></div>"#,
        esc(&i18n::t("body_cut_more").replace("{n}", &total.to_string()))
    )
}

/// legacy `capAllBtn(onAll)`.
pub fn cap_all_btn<F: Fn() + 'static>(on_all: F) -> Element {
    let btn = dom::create("button");
    dom::attr(&btn, "type", "button");
    dom::add_cls(&btn, "btn");
    dom::text(&btn, &i18n::t("body_showall"));
    dom::on_click0(&btn, on_all);
    btn
}

/// legacy `capTextInto(el, full)`.
pub fn cap_text_into(el: &Element, full: &Value) {
    let s = to_str(full);
    let lines: Vec<&str> = s.split('\n').collect();
    if s.chars().count() <= BODY_CAP_CHARS && lines.len() <= BODY_CAP_LINES {
        dom::text(el, &s);
        return;
    }
    let head: String = lines.iter().take(120).copied().collect::<Vec<_>>().join("\n");
    let tail: String = lines.iter().rev().take(80).rev().copied().collect::<Vec<_>>().join("\n");
    dom::text(
        el,
        &format!(
            "{}\n{}\n{}",
            head,
            i18n::t("body_cut_more").replace("{n}", &lines.len().to_string()),
            tail
        ),
    );
    let el2 = el.clone();
    let s2 = s.clone();
    dom::append(el, &cap_all_btn(move || dom::text(&el2, &s2)));
}

// --------------------------------------------------------------------- command line anim

/// legacy `stopCmdAnim(e)`.
pub fn stop_cmd_anim(e: &Element) {
    if let Some(t) = expando_i32(e, "_cmdTimer") {
        dom::clear_interval(t);
        expando_clear(e, "_cmdTimer");
    }
}

/// legacy `finishCmdLine(line, withStatus)`.
pub fn finish_cmd_line(line: &Element, with_status: bool) {
    dom::rm_cls(line, "sweep-t");
    if let Some(tx) = qs_in(line, ".ecmd-tx") {
        dom::rm_cls(&tx, "sweep");
        let cmd = dom::data(line, "cmd");
        let txt = if cmd.is_empty() { dom::get_text(&tx) } else { cmd };
        dom::text(&tx, &txt);
    }
    if with_status && qs_in(line, ".ecmd-st").is_none() {
        let st = dom::create("span");
        dom::add_cls(&st, "ecmd-st");
        let t = dom::doc().create_text_node(&i18n::t("exec_run"));
        let _ = st.append_child(&t);
        dom::html(&st, "<i></i><i></i><i></i>");
        dom::append(line, &st);
    }
}

/// legacy `buildCmdLine(e, cmd, mode)`.
pub fn build_cmd_line(e: &Element, cmd: &str, mode: &str) {
    let Some(body) = qs_in(e, ".dc-in") else { return };
    if qs_in(e, ".ecmd").is_some() {
        return;
    }
    let line = dom::create("div");
    dom::add_cls(&line, "ecmd");
    dom::set_data(&line, "cmd", cmd);
    let ps = dom::create("span");
    dom::add_cls(&ps, "ecmd-ps");
    dom::text(&ps, "$");
    let tx = dom::create("span");
    dom::add_cls(&tx, "ecmd-tx");
    dom::text(&tx, cmd);
    dom::attr(&tx, "title", cmd);
    dom::append(&line, &ps);
    dom::append(&line, &tx);
    dom::append(&body, &line);

    let running = qs_in(e, ".st-tx.run").is_some();
    let reduced = reduced();
    if mode == "live" && !reduced && !dom::has_cls(e, "collapsed") {
        // live: type the command out (~40 frames, capped ~650ms) with sweep.
        dom::add_cls(&tx, "sweep");
        dom::text(&tx, "");
        let total = cmd.chars().count();
        let step = (total / 40).max(1);
        let i = Rc::new(Cell::new(0usize));
        let timer_cell: Rc<Cell<Option<i32>>> = Rc::new(Cell::new(None));
        let e2 = e.clone();
        let line2 = line.clone();
        let tx2 = tx.clone();
        let cmd_s = cmd.to_string();
        let tc = timer_cell.clone();
        let id = dom::set_interval(16, move || {
            if !line2.is_connected() {
                if let Some(t) = tc.get() {
                    dom::clear_interval(t);
                }
                return;
            }
            if expando_i32(&e2, "_cmdTimer").is_none() {
                if let Some(t) = tc.get() {
                    dom::clear_interval(t);
                }
                return;
            }
            let cur = i.get().min(total).min(i.get() + step);
            i.set(cur);
            dom::text(&tx2, &chars_take(&cmd_s, cur));
            if cur >= total {
                if let Some(t) = tc.get() {
                    dom::clear_interval(t);
                }
                expando_clear(&e2, "_cmdTimer");
                finish_cmd_line(&line2, true);
            }
        });
        timer_cell.set(Some(id));
        expando_set(e, "_cmdTimer", &JsValue::from_f64(id as f64));
    } else if mode == "ghost" && running && !reduced {
        dom::add_cls(&tx, "sweep");
        finish_cmd_line(&line, true);
    } else {
        finish_cmd_line(&line, mode != "static" && running);
    }
}

// --------------------------------------------------------------------- roll

fn roll_char_cls(ch: &str) -> String {
    let c = ch.chars().next().unwrap_or(' ');
    if c.is_ascii_digit() {
        "dg".to_string()
    } else if c == ':' || c == '.' {
        "dg p".to_string()
    } else {
        "dg o".to_string()
    }
}

fn roll_slot(ch: &str) -> Element {
    let d = dom::create("span");
    dom::attr(&d, "class", &roll_char_cls(ch));
    dom::attr(&d, "aria-hidden", "true");
    let s = dom::create("span");
    dom::add_cls(&s, "rv");
    dom::add_cls(&s, "cur");
    dom::text(&s, ch);
    dom::append(&d, &s);
    d
}

/// legacy `flipRollSlot(d, ch)`.
fn flip_roll_slot(d: &Element, ch: &str) {
    for stale in dom::qsa_in(d, ".rv.out") {
        dom::remove(&stale);
    }
    let out = qs_in(d, ".rv.cur");
    let inc = dom::create("span");
    dom::add_cls(&inc, "rv");
    dom::add_cls(&inc, "in");
    dom::text(&inc, ch);
    dom::append(d, &inc);
    let inc_el: &web_sys::HtmlElement = inc.unchecked_ref();
    let _ = inc_el.offset_width();
    dom::rm_cls(&inc, "in");
    dom::add_cls(&inc, "cur");
    if let Some(out) = out {
        dom::rm_cls(&out, "cur");
        dom::add_cls(&out, "out");
        dom::attr(&out, "aria-hidden", "true");
        let out2 = out.clone();
        dom::set_timeout(360, move || {
            if let Some(parent) = out2.parent_node() {
                let _ = parent.remove_child(&out2);
            }
        });
    }
}

/// legacy `setRollChars(el, str)`.
fn set_roll_chars(el: &Element, s: &str) {
    let mut slots: Vec<Element> = dom::children(el).into_iter().collect();
    for (i, ch) in s.chars().enumerate() {
        let ch = ch.to_string();
        if i >= slots.len() {
            let d = roll_slot("");
            dom::append(el, &d);
            slots.push(d.clone());
            flip_roll_slot(&d, &ch);
            continue;
        }
        let cur = qs_in(&slots[i], ".rv.cur");
        let cur_txt = cur.as_ref().map(|c| dom::get_text(c)).unwrap_or_default();
        if cur.is_none() || cur_txt != ch {
            flip_roll_slot(&slots[i], &ch);
        }
    }
    for i in (s.len()..slots.len()).rev() {
        let d = slots[i].clone();
        for x in dom::qsa_in(&d, ".rv.cur, .rv.in") {
            dom::rm_cls(&x, "cur");
            dom::rm_cls(&x, "in");
            dom::add_cls(&x, "out");
            dom::attr(&x, "aria-hidden", "true");
        }
        dom::set_timeout(360, move || {
            if let Some(parent) = d.parent_node() {
                let _ = parent.remove_child(&d);
            }
        });
    }
    expando_set(el, "_prevStr", &JsValue::from_str(s));
}

/// legacy `setRollStatic(el, v)`.
pub fn set_roll_static(el: &Element, v: f64) {
    if let Some(t) = expando_i32(el, "_rollTimer") {
        dom::clear_timeout(t);
        expando_clear(el, "_rollTimer");
    }
    if let Some(t) = expando_i32(el, "_streamTimer") {
        dom::clear_timeout(t);
        expando_clear(el, "_streamTimer");
    }
    expando_set(el, "_streamRunning", &JsValue::FALSE);
    let v = v.max(0.0).round();
    dom::set_data(el, "v", &v.to_string());
    expando_set(el, "_shown", &JsValue::from_f64(v));
    dom::text(el, "");
    let s = v.to_string();
    for ch in s.chars() {
        dom::append(el, &roll_slot(&ch.to_string()));
    }
    expando_set(el, "_prevStr", &JsValue::from_str(&s));
}

fn dataset_v(el: &Element) -> f64 {
    vnum(&json!({ "v": dom::data(el, "v") }), "v", 0.0)
}

/// legacy `rollNum(el, to, from)`.
pub fn roll_num(el: &Element, to: f64, from: Option<f64>) {
    let to = to.max(0.0).round();
    let cur = expando_f64(el, "_shown").unwrap_or_else(|| dataset_v(el));
    let start = from.unwrap_or(cur).max(0.0).round();
    if let Some(t) = expando_i32(el, "_rollTimer") {
        dom::clear_timeout(t);
        expando_clear(el, "_rollTimer");
    }
    if let Some(t) = expando_i32(el, "_streamTimer") {
        dom::clear_timeout(t);
        expando_clear(el, "_streamTimer");
    }
    expando_set(el, "_streamRunning", &JsValue::FALSE);
    if reduced() || to == start {
        set_roll_static(el, to);
        return;
    }
    dom::set_data(el, "v", &to.to_string());
    expando_set(el, "_shown", &JsValue::from_f64(start));
    dom::text(el, "");
    let start_str = start.to_string();
    expando_set(el, "_prevStr", &JsValue::from_str(&start_str));
    for ch in start_str.chars() {
        dom::append(el, &roll_slot(&ch.to_string()));
    }
    let delta = to - start;
    let steps = if to < start {
        1
    } else {
        ROLL_MAX_STEPS.max(1).min((delta.abs() / 8.0).ceil() as usize).max(1)
    };
    let k = Rc::new(Cell::new(0usize));
    let el2 = el.clone();
    let tick: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
    let tick2 = tick.clone();
    let body = move || {
        expando_clear(&el2, "_rollTimer");
        if !el2.is_connected() {
            return;
        }
        k.set(k.get() + 1);
        let kk = k.get();
        let next = if kk >= steps {
            to
        } else {
            (start + delta * kk as f64 / steps as f64).round()
        };
        set_roll_chars(&el2, &next.to_string());
        expando_set(&el2, "_shown", &JsValue::from_f64(next));
        if kk >= steps {
            return;
        }
        let tick3 = tick2.clone();
        let id = dom::set_timeout(ROLL_STEP_MS, move || {
            if let Some(f) = tick3.borrow().as_ref() {
                f();
            }
        });
        expando_set(&el2, "_rollTimer", &JsValue::from_f64(id as f64));
    };
    *tick.borrow_mut() = Some(Rc::new(body));
    let id = dom::set_timeout(ROLL_FIRST_MS, move || {
        if let Some(f) = tick.borrow().as_ref() {
            f();
        }
    });
    expando_set(el, "_rollTimer", &JsValue::from_f64(id as f64));
}

/// legacy `rollStream(el, to)`.
pub fn roll_stream(el: &Element, to: f64) {
    let to = to.max(0.0).round();
    if reduced() {
        set_roll_static(el, to);
        return;
    }
    if expando_f64(el, "_shown").is_none() {
        expando_set(el, "_shown", &JsValue::from_f64(0.0));
        dom::text(el, "");
        expando_set(el, "_prevStr", &JsValue::from_str("0"));
        dom::append(el, &roll_slot("0"));
    }
    dom::set_data(el, "v", &to.to_string());
    if expando_bool(el, "_streamRunning").unwrap_or(false) {
        return;
    }
    let cur = expando_f64(el, "_shown").unwrap_or(0.0);
    if to == cur {
        return;
    }
    expando_set(el, "_streamRunning", &JsValue::TRUE);
    let first = cur == 0.0;
    let delay = if first { ROLL_FIRST_MS } else { ROLL_STEP_MS };
    let el2 = el.clone();
    let tick: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
    let tick2 = tick.clone();
    let body = move || {
        expando_clear(&el2, "_streamTimer");
        if !el2.is_connected() {
            expando_set(&el2, "_streamRunning", &JsValue::FALSE);
            return;
        }
        let goal = dataset_v(&el2);
        let cur = expando_f64(&el2, "_shown").unwrap_or(0.0);
        if goal != cur {
            set_roll_chars(&el2, &goal.to_string());
            expando_set(&el2, "_shown", &JsValue::from_f64(goal));
            let tick3 = tick2.clone();
            let id = dom::set_timeout(ROLL_STEP_MS, move || {
                if let Some(f) = tick3.borrow().as_ref() {
                    f();
                }
            });
            expando_set(&el2, "_streamTimer", &JsValue::from_f64(id as f64));
        } else {
            expando_set(&el2, "_streamRunning", &JsValue::FALSE);
        }
    };
    *tick.borrow_mut() = Some(Rc::new(body));
    let id = dom::set_timeout(delay, move || {
        if let Some(f) = tick.borrow().as_ref() {
            f();
        }
    });
    expando_set(el, "_streamTimer", &JsValue::from_f64(id as f64));
}

/// legacy `rollSettle(el, to, from)`.
pub fn roll_settle(el: &Element, to: f64, from: Option<f64>) {
    let to = to.max(0.0).round();
    let start = from
        .unwrap_or_else(|| expando_f64(el, "_shown").unwrap_or(to))
        .max(0.0)
        .round();
    if let Some(t) = expando_i32(el, "_rollTimer") {
        dom::clear_timeout(t);
        expando_clear(el, "_rollTimer");
    }
    if let Some(t) = expando_i32(el, "_streamTimer") {
        dom::clear_timeout(t);
        expando_clear(el, "_streamTimer");
    }
    expando_set(el, "_streamRunning", &JsValue::FALSE);
    dom::set_data(el, "v", &to.to_string());
    if reduced() || to == start {
        set_roll_static(el, to);
        return;
    }
    expando_set(el, "_shown", &JsValue::from_f64(start));
    dom::text(el, "");
    let s0 = start.to_string();
    expando_set(el, "_prevStr", &JsValue::from_str(&s0));
    for ch in s0.chars() {
        dom::append(el, &roll_slot(&ch.to_string()));
    }
    let el2 = el.clone();
    dom::set_timeout(ROLL_FIRST_MS, move || {
        expando_clear(&el2, "_rollTimer");
        if !el2.is_connected() {
            return;
        }
        set_roll_chars(&el2, &to.to_string());
        expando_set(&el2, "_shown", &JsValue::from_f64(to));
    });
    expando_set(el, "_rollTimer", &JsValue::from_f64(0.0));
}

/// legacy `settleAllRolls(root)`.
pub fn settle_all_rolls(root: Option<&Element>) {
    let els: Vec<Element> = match root {
        Some(r) => dom::qsa_in(r, ".rolln"),
        None => dom::qsa(".rolln"),
    };
    for el in els {
        if let Some(t) = expando_i32(&el, "_rollTimer") {
            dom::clear_timeout(t);
            expando_clear(&el, "_rollTimer");
        }
        if let Some(t) = expando_i32(&el, "_streamTimer") {
            dom::clear_timeout(t);
            expando_clear(&el, "_streamTimer");
        }
        expando_set(&el, "_streamRunning", &JsValue::FALSE);
        let goal = dataset_v(&el).max(0.0).round();
        let cur = expando_f64(&el, "_shown").map(|v| v.max(0.0).round()).unwrap_or(goal);
        if goal != cur {
            set_roll_chars(&el, &goal.to_string());
            expando_set(&el, "_shown", &JsValue::from_f64(goal));
        }
    }
}

// --------------------------------------------------------------------- diff preview

/// legacy `diffLineCount(s)`.
pub fn diff_line_count(s: &str) -> usize {
    if s.is_empty() {
        return 0;
    }
    let v = s.replace("\r\n", "\n").replace('\r', "\n");
    let n = v.split('\n').count();
    if v.ends_with('\n') {
        n - 1
    } else {
        n
    }
}

fn lines_of(s: &str) -> Vec<String> {
    if s.is_empty() {
        return Vec::new();
    }
    let v = s.replace("\r\n", "\n").replace('\r', "\n");
    let v2 = v.strip_suffix('\n').map(|x| x.to_string()).unwrap_or(v);
    v2.split('\n').map(|s| s.to_string()).collect()
}

/// legacy `editPreviewCounts(oldS, newS)` -> (removed, added).
fn edit_preview_counts(old_s: &str, new_s: &str) -> (usize, usize) {
    let a = lines_of(old_s);
    let b = lines_of(new_s);
    let mut i = 0;
    while i < a.len() && i < b.len() && a[i] == b[i] {
        i += 1;
    }
    let mut ea = a.len();
    let mut eb = b.len();
    while ea > i && eb > i && a[ea - 1] == b[eb - 1] {
        ea -= 1;
        eb -= 1;
    }
    (ea - i, eb - i)
}

fn diff_pill(diff: &Element, cls: &str, sign: &str) -> Option<Element> {
    let p = match qs_in(diff, &format!(".{cls}")) {
        Some(p) => p,
        None => {
            let p = dom::create("span");
            dom::attr(&p, "class", cls);
            dom::html(&p, &format!("{sign}<span class=\"rolln\" data-v=\"0\"></span>"));
            dom::append(diff, &p);
            p
        }
    };
    qs_in(&p, ".rolln")
}

/// legacy `previewDiffAdd(card, args)`.
pub fn preview_diff_add(card: &Element, args: &Value) {
    let Some(diff) = qs_in(card, ".diff") else { return };
    let st = dom::get_attr(card, "data-st");
    if st.as_deref() == Some("done") || st.as_deref() == Some("err") {
        return;
    }
    let tool = dom::data(card, "tool");
    if !args.is_object() {
        return;
    }
    let (add, del) = if tool == "write_file" {
        (diff_line_count(&vstr(args, "content")), 0usize)
    } else if tool == "edit_file" {
        let (removed, added) = edit_preview_counts(&vstr(args, "old_string"), &vstr(args, "new_string"));
        (added, removed)
    } else {
        return;
    };
    if add == 0 && del == 0 {
        return;
    }
    if add > 0 {
        if let Some(ra) = diff_pill(&diff, "add", "+") {
            roll_stream(&ra, add as f64);
        }
    }
    if del > 0 {
        if let Some(rd) = diff_pill(&diff, "del", "-") {
            roll_stream(&rd, del as f64);
        }
    }
}

/// legacy `partialJsonString(raw, key)` -> Some((text, done)).
#[allow(unreachable_code)]
pub fn partial_json_string(raw: &str, key: &str) -> Option<(String, bool)> {
    let needle = format!("\"{key}\"");
    let raw_chars: Vec<char> = raw.chars().collect();
    let needle_len = needle.chars().count();
    let mut from = 0;
    loop {
        let k = raw[from..].find(&needle)?;
        let k = from + k;
        from = k + needle_len;
        let mut i = from;
        while i < raw_chars.len() && raw_chars[i].is_whitespace() {
            i += 1;
        }
        if i >= raw_chars.len() || raw_chars[i] != ':' {
            continue;
        }
        i += 1;
        while i < raw_chars.len() && raw_chars[i].is_whitespace() {
            i += 1;
        }
        if i >= raw_chars.len() || raw_chars[i] != '"' {
            continue;
        }
        i += 1;
        let mut out = String::new();
        while i < raw_chars.len() {
            let ch = raw_chars[i];
            if ch == '"' {
                return Some((out, true));
            }
            if ch == '\\' {
                if i + 1 >= raw_chars.len() {
                    return Some((out, false));
                }
                let nx = raw_chars[i + 1];
                if nx == 'u' {
                    if i + 6 > raw_chars.len() {
                        return Some((out, false));
                    }
                    let hex: String = raw_chars[i + 2..i + 6].iter().collect();
                    if hex.chars().all(|c| c.is_ascii_hexdigit()) {
                        if let Some(code) = u32::from_str_radix(&hex, 16).ok() {
                            if let Some(c) = char::from_u32(code) {
                                out.push(c);
                            }
                        }
                        i += 6;
                        continue;
                    }
                }
                let esc_ch = match nx {
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    'b' => '\u{8}',
                    'f' => '\u{c}',
                    '"' => '"',
                    '\\' => '\\',
                    '/' => '/',
                    _ => nx,
                };
                out.push(esc_ch);
                i += 2;
                continue;
            }
            out.push(ch);
            i += 1;
        }
        return Some((out, false));
    }
}

/// legacy `applyToolArgsDelta(card, delta)`.
pub fn apply_tool_args_delta(card: &Element, delta: &str) {
    if delta.is_empty() {
        return;
    }
    let raw_prev = expando_string(card, "_rawArgs").unwrap_or_default();
    let raw = format!("{raw_prev}{delta}");
    expando_set(card, "_rawArgs", &JsValue::from_str(&raw));
    let tool = dom::data(card, "tool");
    let keys = ["path", "description", "content", "old_string", "new_string"];
    let mut f: HashMap<&str, (String, bool)> = HashMap::new();
    for k in keys {
        if let Some((text, done)) = partial_json_string(&raw, k) {
            f.insert(k, (text, done));
        }
    }
    let pv_path = f.get("path").map(|(t, _)| t.clone()).unwrap_or_default();
    let pv_desc = f.get("description").map(|(t, _)| t.clone()).unwrap_or_default();
    if !pv_path.is_empty() || !pv_desc.is_empty() {
        let pv = json!({ "path": pv_path, "description": pv_desc });
        let d = crate::session_ops::tool_desc(&tool, &pv);
        if !d.is_empty() && d != dom::data(card, "desc") {
            dom::set_data(card, "desc", &d);
            if let Some(b) = qs_in(card, ".fi b") {
                let txt = if d.chars().count() > 120 {
                    format!("{}…", chars_take(&d, 120))
                } else {
                    d.clone()
                };
                dom::text(&b, &txt);
            }
        }
    }
    if tool == "write_file" {
        if let Some((content, _)) = f.get("content") {
            preview_diff_add(card, &json!({ "content": content }));
        }
    } else if tool == "edit_file" {
        let old = f.get("old_string").cloned();
        let new = f.get("new_string").cloned();
        if let (Some((old_t, _)), Some((new_t, true))) = (old, new) {
            preview_diff_add(
                card,
                &json!({ "old_string": old_t, "new_string": new_t }),
            );
        }
    }
}

// --------------------------------------------------------------------- retry line

/// legacy `showRetryLine(ev)`.
pub fn show_retry_line(ev: &Value) {
    let Some(a) = crate::chat_run::cur_a() else { return };
    let line = match cur_retry_el() {
        Some(l) if l.is_connected() => Some(l),
        _ => None,
    };
    let line = match line {
        Some(line) => line,
        None => {
            let line = dom::create("div");
            dom::add_cls(&line, "retryln");
            let glow = dom::create("span");
            dom::add_cls(&glow, "agtext");
            dom::add_cls(&glow, "agtext-subtle");
            let err = dom::create("span");
            dom::add_cls(&err, "retry-err");
            dom::append(&line, &glow);
            dom::append(&line, &err);
            if let Some(ab) = a.query_selector(".ab").ok().flatten() {
                dom::append(&ab, &line);
            }
            set_cur_retry_el(Some(line.clone()));
            line
        }
    };
    let n = vstr(ev, "attempt");
    let max = vstr(ev, "maxRetries");
    let n_disp = if n.is_empty() { "?".to_string() } else { n };
    let max_disp = if max.is_empty() { "10".to_string() } else { max };
    let glow_txt = i18n::t("retry_conn")
        .replace("{n}", &n_disp)
        .replace("{max}", &max_disp);
    if let Some(glow) = qs_in(&line, ".agtext") {
        dom::text(&glow, &glow_txt);
    }
    let err_txt = vstr(ev, "error");
    if let Some(err) = qs_in(&line, ".retry-err") {
        dom::text(&err, &err_txt);
        let status = vstr(ev, "errorStatus");
        let title = if status.is_empty() {
            err_txt.clone()
        } else {
            format!("{err_txt} · HTTP {status}")
        };
        dom::attr(&err, "title", &title);
    }
}

/// legacy `hideRetryLine()`.
pub fn hide_retry_line() {
    if let Some(el) = cur_retry_el() {
        dom::remove(&el);
    }
    set_cur_retry_el(None);
}

// --------------------------------------------------------------------- pf files

#[derive(Clone, Default)]
pub struct PfFile {
    pub rel: String,
    pub abs: String,
    pub root: String,
    pub name: String,
    pub previewable: bool,
    pub label: String,
    pub title: String,
    pub desc: String,
}

impl PfFile {
    fn from_value(v: &Value) -> Self {
        Self {
            rel: vstr(v, "rel"),
            abs: vstr(v, "abs"),
            root: vstr(v, "root"),
            name: vstr(v, "name"),
            previewable: vbool(v, "previewable", false),
            label: vstr(v, "label"),
            title: vstr(v, "title"),
            desc: vstr(v, "desc"),
        }
    }

    fn to_value(&self) -> Value {
        json!({
            "rel": self.rel, "abs": self.abs, "root": self.root, "name": self.name,
            "previewable": self.previewable, "label": self.label,
            "title": self.title, "desc": self.desc,
        })
    }
}

/// legacy `pfExt(name)`.
pub fn pf_ext(name: &str) -> String {
    let s = name.to_lowercase();
    match s.rfind('.') {
        Some(i) => s[i + 1..].to_string(),
        None => String::new(),
    }
}

/// legacy `pfCanPreview(name)`.
pub fn pf_can_preview(name: &str) -> bool {
    !PF_BINARY_EXTS.contains(&pf_ext(name).as_str())
}

/// legacy `pfRoot()`.
pub fn pf_root() -> String {
    let ws = vstr(&state::conv_field("workspace"), "");
    let root = if ws.is_empty() {
        crate::workspace::r2_root()
    } else {
        ws
    };
    root.trim_end_matches(|c: char| c == '\\' || c == '/').to_string()
}

/// legacy `pfOpenNative(abs)`.
pub fn pf_open_native(abs: &str) {
    if abs.is_empty() {
        return;
    }
    let abs = abs.to_string();
    crate::api::spawn(async move {
        match crate::api::post("/files/open", json!({ "path": abs })).await {
            Ok(_) => {}
            Err(e) => ui_kit::toast(&e),
        }
    });
}

/// legacy `parseMdLinkTarget(raw)` -> (href, title).
pub fn parse_md_link_target(raw: &str) -> (String, String) {
    let mut s = raw.trim().to_string();
    if s.starts_with('<') && s.ends_with('>') {
        s = s[1..s.len() - 1].trim().to_string();
    }
    // href = leading non-whitespace run.
    let mut i = 0;
    let chars: Vec<char> = s.chars().collect();
    while i < chars.len() && !chars[i].is_whitespace() {
        i += 1;
    }
    let href: String = chars[..i].iter().collect();
    let rest: String = chars[i..].iter().collect();
    let rest = rest.trim();
    if rest.is_empty() {
        return (href, String::new());
    }
    if let Some(rest) = rest.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            return (href, rest[..end].to_string());
        }
    }
    if let Some(rest) = rest.strip_prefix('\'') {
        if let Some(end) = rest.find('\'') {
            return (href, rest[..end].to_string());
        }
    }
    if let Some(rest) = rest.strip_prefix('(') {
        if let Some(end) = rest.find(')') {
            return (href, rest[..end].to_string());
        }
    }
    (href, String::new())
}

fn decode_uri(s: &str) -> String {
    match js_sys::decode_uri_component(s) {
        Ok(v) => v.as_string().unwrap_or_else(|| s.to_string()),
        Err(_) => s.to_string(),
    }
}

fn is_http_scheme(s: &str) -> bool {
    let l = s.to_lowercase();
    l.starts_with("http:") || l.starts_with("https:")
}

/// legacy `pfLocalLink(href)` -> Option<PfFile>.
pub fn pf_local_link(href: &str) -> Option<PfFile> {
    if href.is_empty() {
        return None;
    }
    let mut s = href.trim().to_string();
    let lower = s.to_lowercase();
    if let Some(rest) = lower.strip_prefix("file://") {
        s = s[7..].to_string();
        let _ = rest;
    }
    // strip extra slash before a Windows drive letter.
    if s.starts_with('/') {
        let tail = s.trim_start_matches('/');
        if tail.len() >= 2 && tail.as_bytes()[1] == b':' {
            s = tail.to_string();
        }
    }
    if s.starts_with('<') && s.ends_with('>') {
        s = s[1..s.len() - 1].trim().to_string();
    }
    let l = s.to_lowercase();
    if l.starts_with("http:")
        || l.starts_with("https:")
        || l.starts_with("mailto:")
        || l.starts_with("tel:")
        || l.starts_with("data:")
        || l.starts_with("javascript:")
        || l.starts_with("vbscript:")
        || l.starts_with("blob:")
    {
        return None;
    }
    if s.starts_with('#') || s.starts_with("//") {
        return None;
    }
    if l.starts_with("/api/") {
        return None;
    }
    // scheme match: letter start, scheme chars, colon.
    if let Some(colon) = s.find(':') {
        let scheme = &s[..colon];
        let scheme_ok = scheme.chars().next().map(|c| c.is_ascii_alphabetic()).unwrap_or(false)
            && scheme.chars().all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '.' || c == '-');
        let is_drive = colon == 1
            && s.as_bytes()[0].is_ascii_alphabetic()
            && s[2..].starts_with('/')
            || (colon == 1 && s.as_bytes()[0].is_ascii_alphabetic() && s.as_bytes()[2] == b'\\');
        if scheme_ok && !is_drive {
            return None;
        }
    }
    s = decode_uri(&s);
    s = s.replace('\\', "/");
    if let Some(q) = s.find(['?', '#']) {
        s = s[..q].to_string();
    }
    s = s.strip_prefix("./").unwrap_or(&s).to_string();
    let is_abs = (s.len() >= 2 && s.as_bytes()[1] == b':' && s.as_bytes()[0].is_ascii_alphabetic())
        || s.starts_with('/');
    if !is_abs {
        while s.contains("//") {
            s = s.replace("//", "/");
        }
    }
    let base = s.rsplit('/').next().unwrap_or("").to_string();
    if base.is_empty() || base == "." || base == ".." {
        return None;
    }
    // extension: dot + 1..10 alnum at end.
    let ext_ok = base.rsplit('.').next().map(|e| e.len() >= 1 && e.len() <= 10 && e.chars().all(|c| c.is_ascii_alphanumeric())).unwrap_or(false);
    if !base.contains('.') || !ext_ok {
        return None;
    }
    let root = pf_root().replace('\\', "/");
    let mut rel = String::new();
    let abs: String;
    if is_abs {
        let rs = s.replace('\\', "/");
        let rl = root.to_lowercase();
        let sl = rs.to_lowercase();
        if !root.is_empty() && (sl == rl || sl.starts_with(&format!("{rl}/"))) {
            rel = rs[root.len() + 1..].to_string();
        }
        abs = rs;
    } else {
        rel = s.trim_start_matches(".").trim_start_matches('/').to_string();
        abs = crate::workspace::r2_abs_path_with(&rel, &root);
    }
    Some(PfFile {
        rel,
        abs,
        root,
        name: base.clone(),
        previewable: pf_can_preview(&base),
        label: String::new(),
        title: String::new(),
        desc: String::new(),
    })
}

/// legacy `pfDesc(f, label, title)` — Value form for md.rs.
pub fn pf_desc(v: &Value, label: &str, title: &str) -> String {
    let t = title.trim();
    if !t.is_empty() {
        return t.to_string();
    }
    let lb = label.trim();
    let name = vstr(v, "name");
    if !lb.is_empty() && lb != name {
        return lb.to_string();
    }
    let ext = pf_ext(&name).to_uppercase();
    if ext.is_empty() {
        i18n::t("pf_file")
    } else {
        ext
    }
}

/// legacy `pfFileCardEl(f, desc)`.
pub fn pf_file_card_el(f: &PfFile, desc: &str) -> Element {
    let can_prev = f.previewable;
    let hint = if can_prev {
        i18n::t("pf_preview")
    } else {
        i18n::t("pf_open_hint")
    };
    let card = dom::create("div");
    dom::add_cls(&card, "pfcard");
    let att = crate::chat_msg::att_icon(&f.name);
    dom::html(
        &card,
        &format!(
            r#"<button type="button" class="pf-hit" title="{}" aria-label="{}"></button>
{}
<div class="pf-body"><div class="pf-det">
  <div class="pf-name">{}</div>
  <div class="pf-sub"><span class="pf-txt">{}</span>
    <span class="pf-hint">{}</span></div>
</div>
<div class="pf-acts">
  <button type="button" class="pf-act" data-act="open" title="{}">{}</button>
  <button type="button" class="pf-act" data-act="reveal" title="{}">{}</button>
</div></div>"#,
            esc(&f.abs),
            esc(&format!("{hint} {}", f.name)),
            att,
            esc(&f.name),
            esc(if desc.is_empty() { &f.desc } else { desc }),
            esc(&hint),
            esc(&i18n::t("pf_open")),
            icons::ic("ext"),
            esc(&i18n::t("pf_reveal")),
            icons::ic("folder")
        ),
    );
    let f2 = f.clone();
    if let Some(hit) = qs_in(&card, ".pf-hit") {
        dom::on_click(&hit, move |_ev: Event| {
            if f2.previewable && !f2.rel.is_empty() {
                if crate::chat_msg::open_in_files_pane(&f2.rel, Some(&f2.root)).is_some() {
                    return;
                }
            }
            pf_open_native(&f2.abs);
        });
    }
    let f3 = f.clone();
    if let Some(open) = qs_in(&card, r#"[data-act="open"]"#) {
        dom::on_click(&open, move |ev: Event| {
            dom::stop(&ev);
            pf_open_native(&f3.abs);
        });
    }
    let f4 = f.clone();
    if let Some(rev) = qs_in(&card, r#"[data-act="reveal"]"#) {
        dom::on_click(&rev, move |ev: Event| {
            dom::stop(&ev);
            crate::chat_msg::reveal_file(&f4.abs);
        });
    }
    card
}

/// legacy `pfCardGrid(files)`.
pub fn pf_card_grid(files: &[Value]) -> Element {
    let wrap = dom::create("div");
    dom::add_cls(&wrap, "pfwrap");
    let expanded = Rc::new(Cell::new(false));
    let files_v: Vec<Value> = files.to_vec();
    let wrap2 = wrap.clone();
    let exp2 = expanded.clone();
    let files3 = files_v.clone();
    let paint_fn = move || {
        let expanded = exp2.get();
        let shown: Vec<&Value> = if files3.len() > PF_MAX && !expanded {
            files3.iter().take(PF_MAX).collect()
        } else {
            files3.iter().collect()
        };
        dom::html(&wrap2, "");
        let grid = dom::create("div");
        let mut gc = "pfgrid".to_string();
        if files3.len() == 1 {
            gc.push_str(" pf-single");
        }
        dom::attr(&grid, "class", &gc);
        for f in shown {
            let pf = PfFile::from_value(f);
            dom::append(&grid, &pf_file_card_el(&pf, &pf.desc));
        }
        dom::append(&wrap2, &grid);
        if files3.len() > PF_MAX {
            let more = dom::create("div");
            dom::add_cls(&more, "pf-more");
            let btn = dom::create("button");
            dom::attr(&btn, "type", "button");
            dom::attr(&btn, "aria-expanded", &expanded.to_string());
            if expanded {
                dom::add_cls(&btn, "pf-open");
            }
            let txt = if expanded {
                i18n::t("pf_collapse")
            } else {
                i18n::t("pf_all").replace("{n}", &files3.len().to_string())
            };
            dom::html(&btn, &format!("<span>{}</span>{}", esc(&txt), icons::ic("chev")));
            let exp3 = exp2.clone();
            let wrap3 = wrap2.clone();
            let files4 = files3.clone();
            dom::on_click0(&btn, move || {
                exp3.set(!exp3.get());
                let expanded = exp3.get();
                let shown: Vec<&Value> = if files4.len() > PF_MAX && !expanded {
                    files4.iter().take(PF_MAX).collect()
                } else {
                    files4.iter().collect()
                };
                dom::html(&wrap3, "");
                let grid = dom::create("div");
                let mut gc = "pfgrid".to_string();
                if files4.len() == 1 {
                    gc.push_str(" pf-single");
                }
                dom::attr(&grid, "class", &gc);
                for f in shown {
                    let pf = PfFile::from_value(f);
                    dom::append(&grid, &pf_file_card_el(&pf, &pf.desc));
                }
                dom::append(&wrap3, &grid);
                if files4.len() > PF_MAX {
                    let more = dom::create("div");
                    dom::add_cls(&more, "pf-more");
                    let btn = dom::create("button");
                    dom::attr(&btn, "type", "button");
                    dom::attr(&btn, "aria-expanded", &expanded.to_string());
                    if expanded {
                        dom::add_cls(&btn, "pf-open");
                    }
                    let txt = if expanded {
                        i18n::t("pf_collapse")
                    } else {
                        i18n::t("pf_all").replace("{n}", &files4.len().to_string())
                    };
                    dom::html(&btn, &format!("<span>{}</span>{}", esc(&txt), icons::ic("chev")));
                    dom::append(&more, &btn);
                    dom::append(&wrap3, &more);
                }
            });
            dom::append(&more, &btn);
            dom::append(&wrap2, &more);
        }
    };
    paint_fn();
    wrap
}

/// scan `\[label](target)` links in body; returns Vec<(label, target, start, end)>.
fn scan_links(body: &str) -> Vec<(String, String, usize, usize, bool)> {
    let mut out = Vec::new();
    let b: Vec<char> = body.chars().collect();
    let mut i = 0;
    while i < b.len() {
        if b[i] == '[' {
            let close = b[i + 1..].iter().position(|c| *c == ']');
            if let Some(rel) = close {
                let label: String = b[i + 1..i + 1 + rel].iter().collect();
                let after = i + 1 + rel;
                if after + 1 < b.len() && b[after + 1] == '(' {
                    let par = b[after + 2..].iter().position(|c| *c == ')');
                    if let Some(rel2) = par {
                        let target: String = b[after + 2..after + 2 + rel2].iter().collect();
                        let start = i;
                        let end = after + 2 + rel2;
                        let img = i > 0 && b[i - 1] == '!';
                        out.push((label, target, start, end, img));
                        i = end;
                        continue;
                    }
                }
            }
        }
        i += 1;
    }
    out
}

fn is_sep_line(s: &str, allow_colon: bool) -> bool {
    let s = s.trim();
    s.chars()
        .all(|c| c.is_whitespace() || "·,，、;；|".contains(c) || (allow_colon && ":：—–-".contains(c)))
}

/// legacy `pfBlockCards(text)`.
pub fn pf_block_cards(text: &str) -> Option<Vec<Value>> {
    let lines: Vec<&str> = text.split('\n').map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
    if lines.is_empty() {
        return None;
    }
    let mut files: Vec<Value> = Vec::new();
    for line in lines {
        // list marker: -, *, +, or digits followed by . or )
        let mut list_marker = false;
        let mut body = line;
        let chars: Vec<char> = line.chars().collect();
        if let Some(space) = chars.iter().position(|c| c.is_whitespace()) {
            let head: String = chars[..space].iter().collect();
            let last = head.chars().last();
            let digit_head = head.len() >= 2
                && head[..head.len() - 1].chars().all(|c| c.is_ascii_digit());
            let is_list = head == "-" || head == "*" || head == "+"
                || (digit_head && (last == Some('.') || last == Some(')')));
            if is_list {
                list_marker = true;
                body = line[space..].trim();
            }
        }
        let links = scan_links(body);
        let has_img = links.iter().any(|l| l.4);
        let real: Vec<_> = links.iter().filter(|l| !l.4).cloned().collect();
        if has_img || real.is_empty() {
            return None;
        }
        if list_marker && real.len() != 1 {
            return None;
        }
        let mut rest = String::new();
        let mut prev = 0usize;
        let mut line_files: Vec<PfFile> = Vec::new();
        for lk in &real {
            let (label, target, start, end, _) = lk;
            rest.push_str(&body[prev..*start]);
            prev = *end;
            let (href, title) = parse_md_link_target(target);
            let Some(mut f) = pf_local_link(&href) else { return None };
            f.label = label.clone();
            f.title = title.clone();
            f.desc = pf_desc(&f.to_value(), &label, &title);
            line_files.push(f);
        }
        rest.push_str(&body[prev..]);
        if list_marker {
            // optional short description after colon / dash.
            if let Some(cap) = line_desc(&rest) {
                if let Some(last) = line_files.last_mut() {
                    if !cap.trim().is_empty() {
                        last.desc = cap.trim().to_string();
                    }
                }
            } else if !rest.trim().is_empty() && !is_sep_line(rest.trim(), true) {
                return None;
            }
        } else if !is_sep_line(rest.trim(), false) {
            return None;
        }
        files.extend(line_files.into_iter().map(|f| f.to_value()));
    }
    Some(files)
}

/// legacy list-item description capture: `^\s*[:：—–-]\s*([^:：\n]{0,40})\s*$`.
fn line_desc(rest: &str) -> Option<String> {
    let t = rest.trim();
    let t = t.strip_prefix(':').or_else(|| t.strip_prefix('：'))?;
    let t = t.strip_prefix('—').or_else(|| t.strip_prefix('–')).or_else(|| t.strip_prefix('-'))?;
    let t = t.trim();
    if t.is_empty() || t.chars().count() > 40 || t.contains(':') || t.contains('：') {
        return None;
    }
    Some(t.to_string())
}

/// legacy `pfHasLocalMdLink(s)`.
pub fn pf_has_local_md_link(s: &str) -> bool {
    let links = scan_links(s);
    for lk in links {
        if lk.4 {
            continue;
        }
        let (_, target, _, _, _) = lk;
        let (href, _) = parse_md_link_target(&target);
        if pf_local_link(&href).is_some() {
            return true;
        }
    }
    false
}

// --------------------------------------------------------------------- fillToolCard

fn paint_read(df: &Element, rows: &[Value]) {
    let html: String = rows.iter().map(read_row_html).collect::<Vec<_>>().join("");
    dom::html(df, &html);
}

fn paint_diff(df: &Element, rows: &[Value]) {
    let html: String = rows.iter().map(diff_row_html).collect::<Vec<_>>().join("");
    dom::html(df, &html);
}

fn read_row_html(l: &Value) -> String {
    let n = vstr(l, "n");
    let text = vstr(l, "text");
    format!(r#"<div><i class="ln">{}</i>{}</div>"#, esc(&n), esc(&text))
}

fn diff_row_html(l: &Value) -> String {
    let sign = vstr(l, "sign");
    let cls = match sign.as_str() {
        "+" => "ad",
        "-" => "rm",
        _ => "",
    };
    let no = if vget(l, "old").is_null() {
        vstr(l, "new")
    } else {
        vstr(l, "old")
    };
    format!(
        r#"<div class="{}"><i class="ln">{}</i>{}</div>"#,
        cls,
        esc(&no),
        esc(&vstr(l, "text"))
    )
}

fn cap_head(s: &str) -> String {
    if s.chars().count() > 120 {
        format!("{}…", chars_take(s, 120))
    } else {
        s.to_string()
    }
}

/// legacy `fillToolCard(e, display, ok, title, animate)`.
pub fn fill_tool_card(e: &Element, display: &Value, ok: bool, title: &str, animate: bool) {
    stop_cmd_anim(e);
    let st_tx = qs_in(e, ".st-tx");
    let diff = qs_in(e, ".diff");
    let body = qs_in(e, ".dc-in");
    let fi = qs_in(e, ".fi b");

    let desc0 = dom::data(e, "desc");
    let desc = if desc0.is_empty() {
        if title.is_empty() {
            String::new()
        } else {
            let t = title.to_string();
            let t = t.strip_prefix("Fetched ").unwrap_or(&t);
            let t = t.strip_prefix("Searched ").unwrap_or(t);
            t.to_string()
        }
    } else {
        desc0
    };
    if !desc.is_empty() {
        if let Some(fi) = &fi {
            dom::text(fi, &cap_head(&desc));
        }
    }
    let tool_name = dom::data(e, "tool");

    if let Some(st) = &st_tx {
        dom::rm_cls(st, "run");
    }
    if !ok {
        if let Some(st) = &st_tx {
            dom::text(st, &run_label("err", &tool_name));
            dom::style(st, "color", "var(--danger-text)");
        }
        dom::add_cls(e, "err");
        dom::attr(e, "data-st", "err");
    } else {
        if let Some(st) = &st_tx {
            dom::text(st, &run_label("done", &tool_name));
            dom::style_rm(st, "color");
        }
        dom::rm_cls(e, "err");
        dom::attr(e, "data-st", "done");
    }

    if let Some(body) = &body {
        dom::html(body, "");
    }

    // Remember currently displayed roll values so authoritative counts roll on.
    let prev_add_el = diff.as_ref().and_then(|d| qs_in(d, ".add .rolln"));
    let prev_del_el = diff.as_ref().and_then(|d| qs_in(d, ".del .rolln"));
    let prev_add = prev_add_el.as_ref().and_then(|el| expando_f64(el, "_shown"));
    let prev_del = prev_del_el.as_ref().and_then(|el| expando_f64(el, "_shown"));
    if let Some(diff) = &diff {
        dom::html(diff, "");
    }

    let kind = vstr(display, "kind");
    let answered = vget(display, "answered");
    if kind == "ask" && answered.is_boolean() {
        if let Some(pm) = qs_in(e, ".pm") {
            dom::html(&pm, "");
        }
        dom::attr(e, "data-st", "");
    }

    if kind.is_empty() {
        return;
    }

    // background bash: restore the `$ command` line when result has no shell body.
    if is_cmd(&tool_name) && kind != "shell" && !dom::data(e, "args").is_empty() {
        let args = parse_json(&dom::data(e, "args"));
        let cmd0 = vstr(&args, "command");
        if !cmd0.trim().is_empty() {
            build_cmd_line(e, &cmd0, "static");
        }
    }

    if kind == "ask" {
        if answered.as_bool() == Some(true) {
            if let Some(st) = &st_tx {
                dom::text(st, &i18n::t("q_answered"));
            }
        } else if answered.as_bool() == Some(false) {
            if let Some(st) = &st_tx {
                dom::text(st, &i18n::t("q_unanswered"));
            }
        } else if let Some(st) = &st_tx {
            dom::text(st, &i18n::t("ask_label"));
        }
        if let Some(st) = &st_tx {
            dom::rm_cls(st, "run");
        }
    }

    // Loud argument preview — skipped for tools whose content is the body itself.
    let args_loud = kind != "shell"
        && kind != "diff"
        && kind != "search"
        && !is_cmd(&tool_name)
        && !tool_name.starts_with("doc_")
        && !dom::data(e, "args").is_empty();
    if args_loud {
        let raw = dom::data(e, "args");
        let parsed = parse_json(&raw);
        let pretty = if parsed.is_object() {
            serde_json::to_string_pretty(&parsed).unwrap_or_else(|_| raw.clone())
        } else {
            raw.clone()
        };
        let cut = if pretty.chars().count() > 4000 {
            format!("{}\n…", chars_take(&pretty, 4000))
        } else {
            pretty
        };
        let raw_el = dom::create("div");
        dom::add_cls(&raw_el, "df");
        dom::add_cls(&raw_el, "rawargs");
        dom::text(&raw_el, &format!("{tool_name}({cut})"));
        if let Some(body) = &body {
            dom::append(body, &raw_el);
        }
    }

    match kind.as_str() {
        "read" => fill_read(e, display, diff.as_ref(), body.as_ref()),
        "diff" => fill_diff(e, display, diff.as_ref(), body.as_ref(), animate, prev_add, prev_del),
        "shell" => fill_shell(e, display, body.as_ref()),
        "ask" => fill_ask(e, display, body.as_ref()),
        "image" => fill_image(e, display, diff.as_ref(), body.as_ref()),
        "todo" => fill_todo(e, display, diff.as_ref(), body.as_ref()),
        "search" => fill_search(e, display, diff.as_ref(), body.as_ref()),
        "presented" => fill_presented(e, display, diff.as_ref(), body.as_ref()),
        _ => {
            let d = dom::create("div");
            dom::add_cls(&d, "df");
            dom::style(&d, "padding", "10px 12px");
            dom::style(&d, "white-space", "pre-wrap");
            cap_text_into(&d, &vget(display, "text"));
            if let Some(body) = &body {
                dom::append(body, &d);
            }
        }
    }
}

fn fill_read(e: &Element, display: &Value, diff: Option<&Element>, body: Option<&Element>) {
    let rows = varr(display, "lines");
    if let Some(diff) = diff {
        let total = vnum(display, "total", 0.0);
        dom::text(diff, &i18n::t("rdn").replace("{n}", &(total as i64).to_string()));
    }
    let df = dom::create("div");
    dom::add_cls(&df, "df");
    if rows.len() > BODY_CAP_LINES {
        paint_read(&df, &rows[..280]);
        dom::html(&df, &format!("{}{}", dom::get_html(&df), cap_note_html(rows.len())));
        let tail: String = rows.iter().rev().take(100).rev().map(read_row_html).collect::<Vec<_>>().join("");
        dom::html(&df, &format!("{}{}", dom::get_html(&df), tail));
        let df2 = df.clone();
        let rows2 = rows.clone();
        dom::append(&df, &cap_all_btn(move || paint_read(&df2, &rows2)));
    } else {
        paint_read(&df, &rows);
    }
    if let Some(body) = body {
        dom::append(body, &df);
    }
    let _ = e;
}

fn fill_diff(
    e: &Element,
    display: &Value,
    diff: Option<&Element>,
    body: Option<&Element>,
    animate: bool,
    prev_add: Option<f64>,
    prev_del: Option<f64>,
) {
    let add_n = vnum(display, "added", 0.0);
    let del_n = vnum(display, "removed", 0.0);
    let stat_html = |cls: &str, sign: &str, n: f64| -> String {
        if n > 0.0 {
            format!(
                r#"<span class="{}">{}<span class="rolln" data-v="0"></span></span>"#,
                cls, sign
            )
        } else {
            String::new()
        }
    };
    if let Some(diff) = diff {
        dom::html(
            diff,
            &format!(
                "{}{}",
                stat_html("add", "+", add_n),
                stat_html("del", "-", del_n)
            ),
        );
        let roll_add = qs_in(diff, ".add .rolln");
        let roll_del = qs_in(diff, ".del .rolln");
        if animate {
            if let Some(r) = roll_add {
                roll_settle(&r, add_n, prev_add);
            }
            if let Some(r) = roll_del {
                roll_settle(&r, del_n, prev_del);
            }
        } else {
            if let Some(r) = roll_add {
                set_roll_static(&r, add_n);
            }
            if let Some(r) = roll_del {
                set_roll_static(&r, del_n);
            }
        }
    }
    let df = dom::create("div");
    dom::add_cls(&df, "df");
    let rows = varr(display, "lines");
    if rows.len() > BODY_CAP_LINES {
        paint_diff(&df, &rows[..280]);
        dom::html(&df, &format!("{}{}", dom::get_html(&df), cap_note_html(rows.len())));
        let tail: String = rows.iter().rev().take(100).rev().map(diff_row_html).collect::<Vec<_>>().join("");
        dom::html(&df, &format!("{}{}", dom::get_html(&df), tail));
        let df2 = df.clone();
        let rows2 = rows.clone();
        dom::append(&df, &cap_all_btn(move || paint_diff(&df2, &rows2)));
    } else {
        paint_diff(&df, &rows);
    }
    if let Some(body) = body {
        dom::append(body, &df);
    }
    let _ = e;
}

fn fill_shell(e: &Element, display: &Value, body: Option<&Element>) {
    let cmd = vstr(display, "command");
    let line = dom::create("div");
    dom::add_cls(&line, "ecmd");
    dom::set_data(&line, "cmd", &cmd);
    dom::html(&line, r#"<span class="ecmd-ps">$</span><span class="ecmd-tx"></span>"#);
    if let Some(tx) = qs_in(&line, ".ecmd-tx") {
        dom::text(&tx, &cmd);
        dom::attr(&tx, "title", &cmd);
    }
    if let Some(body) = body {
        dom::append(body, &line);
    }
    let stdout = vstr(display, "stdout");
    let stderr = vstr(display, "stderr");
    let out = if stderr.is_empty() {
        stdout
    } else {
        format!("{stdout}\n[stderr]\n{stderr}")
    };
    if !out.trim().is_empty() {
        let pre = dom::create("div");
        dom::add_cls(&pre, "df");
        dom::style(&pre, "white-space", "pre-wrap");
        cap_text_into(&pre, &json!(out));
        if let Some(body) = body {
            dom::append(body, &pre);
        }
    }
    let _ = e;
}

fn fill_ask(e: &Element, display: &Value, body: Option<&Element>) {
    let d = dom::create("div");
    dom::add_cls(&d, "df");
    dom::add_cls(&d, "askcard");
    dom::style(&d, "padding", "10px 12px");
    let q = dom::create("div");
    dom::add_cls(&q, "qtext");
    dom::text(&q, &vstr(display, "question"));
    dom::append(&d, &q);
    let opts: Vec<String> = varr(display, "options")
        .iter()
        .map(to_str)
        .filter(|o| !o.trim().is_empty())
        .collect();
    if !opts.is_empty() {
        let row = dom::create("div");
        dom::add_cls(&row, "qopts");
        for (i, o) in opts.iter().enumerate() {
            let chip = dom::create("span");
            dom::add_cls(&chip, "qopt");
            dom::add_cls(&chip, "ro");
            let key = dom::create("span");
            dom::add_cls(&key, "qkey");
            dom::text(&key, &char::from_u32(65 + (i % 26) as u32).unwrap_or('A').to_string());
            dom::append(&chip, &key);
            let t = dom::doc().create_text_node(o);
            let _ = chip.append_child(&t);
            dom::append(&row, &chip);
        }
        dom::append(&d, &row);
    }
    let answered = vget(display, "answered");
    if answered.as_bool() == Some(true) {
        let ans = dom::create("div");
        dom::add_cls(&ans, "qans");
        let b = dom::create("b");
        dom::text(&b, &i18n::t("your_answer"));
        dom::append(&ans, &b);
        let t = dom::doc().create_text_node(&vstr(display, "answer"));
        let _ = ans.append_child(&t);
        dom::append(&d, &ans);
    } else if answered.as_bool() == Some(false) {
        let none = dom::create("div");
        dom::add_cls(&none, "qunans");
        dom::text(&none, &i18n::t("q_unanswered"));
        dom::append(&d, &none);
    }
    if let Some(body) = body {
        dom::append(body, &d);
    }
    let _ = e;
}

fn fill_image(e: &Element, display: &Value, diff: Option<&Element>, body: Option<&Element>) {
    const MT_WHITELIST: [&str; 4] = ["image/png", "image/jpeg", "image/gif", "image/webp"];
    let mt = vstr(display, "media_type").to_lowercase();
    let raw = vstr(display, "data");
    let safe_mt = if MT_WHITELIST.contains(&mt.as_str()) {
        mt
    } else {
        "image/png".to_string()
    };
    let b64: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    let b64_ok = raw.chars().all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '/' || c == '=' || c.is_whitespace());
    if let Some(diff) = diff {
        dom::text(diff, if safe_mt == "image/jpeg" { "jpeg" } else { "png" });
    }
    let d = dom::create("div");
    dom::add_cls(&d, "df");
    dom::style(&d, "padding", "0");
    dom::style(&d, "background", "#000");
    if b64_ok && !b64.is_empty() {
        let data_url = format!("data:{safe_mt};base64,{b64}");
        let img = dom::create("img");
        let img_el: &web_sys::HtmlImageElement = img.unchecked_ref();
        img_el.set_src(&data_url);
        dom::style(&img, "display", "block");
        dom::style(&img, "width", "100%");
        dom::style(&img, "height", "auto");
        dom::style(&img, "max-height", "300px");
        dom::style(&img, "object-fit", "contain");
        dom::style(&img, "margin", "0 auto");
        dom::style(&img, "cursor", "zoom-in");
        dom::attr(&img, "alt", "screenshot");
        let data_url2 = data_url.clone();
        let ext = if safe_mt == "image/jpeg" { "jpg" } else { "png" };
        dom::on_click0(&img, move || {
            crate::image::open_image(
                vec![json!({ "src": data_url2, "name": format!("screenshot.{ext}"), "path": "", "size": 0 })],
                0,
            );
        });
        dom::append(&d, &img);
    } else {
        dom::style(&d, "padding", "10px 12px");
        let msg = if zh() { "媒体类型不受支持" } else { "Unsupported media" };
        dom::text(&d, msg);
    }
    if let Some(body) = body {
        dom::append(body, &d);
    }
    let _ = e;
}

fn fill_todo(e: &Element, display: &Value, diff: Option<&Element>, body: Option<&Element>) {
    let items = varr(display, "todos");
    if let Some(diff) = diff {
        dom::text(diff, &format!("{} items", items.len()));
    }
    let d = dom::create("div");
    dom::add_cls(&d, "df");
    dom::style(&d, "padding", "10px 12px");
    let html: String = items
        .iter()
        .map(|x| {
            let status = vstr(x, "status");
            let mark = match status.as_str() {
                "completed" => "☑",
                "in_progress" => "▶",
                _ => "☐",
            };
            format!("<div>{} {}</div>", mark, esc(&vstr(x, "content")))
        })
        .collect::<Vec<_>>()
        .join("");
    dom::html(&d, &html);
    if let Some(body) = body {
        dom::append(body, &d);
    }
    let _ = e;
}

fn fill_search(e: &Element, display: &Value, diff: Option<&Element>, body: Option<&Element>) {
    let items = varr(display, "items");
    let query = vstr(display, "query").trim().to_string();
    let safe_http = |u: &str| -> String {
        let l = u.to_lowercase();
        if l.starts_with("http://") || l.starts_with("https://") {
            u.to_string()
        } else {
            String::new()
        }
    };
    if let Some(diff) = diff {
        let suffix = if zh() { " 条结果" } else { " results" };
        dom::text(diff, &format!("{}{suffix}", items.len()));
    }
    let wrap = dom::create("div");
    dom::add_cls(&wrap, "srlist");
    dom::add_cls(&wrap, "sr-links");
    let mut html_out = String::new();
    if !query.is_empty() {
        html_out.push_str(&format!(r#"<div class="srq">“{}”</div>"#, esc(&query)));
    }
    if items.is_empty() {
        let msg = if zh() { "没有搜到结果" } else { "No results" };
        html_out.push_str(&format!(r#"<div class="srp-empty">{}</div>"#, esc(msg)));
    } else {
        let lis: String = items
            .iter()
            .map(|it| {
                let u = safe_http(&vstr(it, "url"));
                let title = vstr(it, "title");
                let title = if title.is_empty() { vstr(it, "url") } else { title };
                if u.is_empty() {
                    format!("<li><span>{}</span></li>", esc(&title))
                } else {
                    format!(
                        r#"<li><a href="{}" title="{}">{}</a></li>"#,
                        esc(&u),
                        esc(&u),
                        esc(&title)
                    )
                }
            })
            .collect::<Vec<_>>()
            .join("");
        html_out.push_str(&format!("<ol class=\"srlinks\">{}</ol>", lis));
    }
    dom::html(&wrap, &html_out);
    if let Some(body) = body {
        dom::append(body, &wrap);
    }
    let _ = e;
}

fn fill_presented(e: &Element, display: &Value, diff: Option<&Element>, body: Option<&Element>) {
    let files: Vec<Value> = if vget(display, "files").is_array() {
        varr(display, "files")
    } else {
        Vec::new()
    };
    if let Some(diff) = diff {
        dom::text(diff, &i18n::t("pf_files").replace("{n}", &files.len().to_string()));
    }
    let wrap = dom::create("div");
    dom::add_cls(&wrap, "pfwrap");
    let root = pf_root();
    let expanded = expando_bool(e, "_pfAll").unwrap_or(false);
    let paint = |wrap: &Element, expanded: bool| {
        let root = root.clone();
        let shown: Vec<&Value> = if files.len() > PF_MAX && !expanded {
            files.iter().take(PF_MAX).collect()
        } else {
            files.iter().collect()
        };
        dom::html(wrap, "");
        let grid = dom::create("div");
        let mut gc = "pfgrid".to_string();
        if files.len() == 1 {
            gc.push_str(" pf-single");
        }
        dom::attr(&grid, "class", &gc);
        for f in shown {
            let rel = if !vstr(f, "rel").is_empty() { vstr(f, "rel") } else { vstr(f, "name") };
            let abs = crate::workspace::r2_abs_path_with(&vstr(f, "path").replace(" ", ""), &root);
            let abs = if abs.is_empty() {
                crate::workspace::r2_abs_path_with(&rel, &root)
            } else {
                abs
            };
            let name = if !vstr(f, "name").is_empty() {
                vstr(f, "name")
            } else {
                rel.rsplit('/').next().unwrap_or(&rel).to_string()
            };
            let can_prev = pf_can_preview(&name);
            let ext = pf_ext(&name).to_uppercase();
            let sub_raw = vstr(f, "description");
            let sub = if !sub_raw.trim().is_empty() {
                sub_raw.trim().to_string()
            } else if !ext.is_empty() {
                ext
            } else {
                i18n::t("pf_file")
            };
            let hint = if can_prev {
                i18n::t("pf_preview")
            } else {
                i18n::t("pf_open_hint")
            };
            let card = dom::create("div");
            dom::add_cls(&card, "pfcard");
            let att = crate::chat_msg::att_icon(&name);
            dom::html(
                &card,
                &format!(
                    r#"<button type="button" class="pf-hit" title="{}" aria-label="{}"></button>
{}
<div class="pf-body"><div class="pf-det">
  <div class="pf-name">{}</div>
  <div class="pf-sub"><span class="pf-txt">{}</span>
    <span class="pf-hint">{}</span></div>
</div>
<div class="pf-acts">
  <button type="button" class="pf-act" data-act="open" title="{}">{}</button>
  <button type="button" class="pf-act" data-act="reveal" title="{}">{}</button>
</div></div>"#,
                    esc(&abs),
                    esc(&format!("{hint} {name}")),
                    att,
                    esc(&name),
                    esc(&sub),
                    esc(&hint),
                    esc(&i18n::t("pf_open")),
                    icons::ic("ext"),
                    esc(&i18n::t("pf_reveal")),
                    icons::ic("folder")
                ),
            );
            let rel2 = rel.clone();
            let abs2 = abs.clone();
            let root_hit = root.clone();
            if let Some(hit) = qs_in(&card, ".pf-hit") {
                dom::on_click(&hit, move |_ev: Event| {
                    if can_prev && !rel2.is_empty() {
                        if crate::chat_msg::open_in_files_pane(&rel2, Some(&root_hit)).is_some() {
                            return;
                        }
                    }
                    pf_open_native(&abs2);
                });
            }
            let abs3 = abs.clone();
            if let Some(open) = qs_in(&card, r#"[data-act="open"]"#) {
                dom::on_click(&open, move |ev: Event| {
                    dom::stop(&ev);
                    pf_open_native(&abs3);
                });
            }
            let abs4 = abs.clone();
            if let Some(rev) = qs_in(&card, r#"[data-act="reveal"]"#) {
                dom::on_click(&rev, move |ev: Event| {
                    dom::stop(&ev);
                    crate::chat_msg::reveal_file(&abs4);
                });
            }
            dom::append(&grid, &card);
        }
        dom::append(wrap, &grid);
        if files.len() > PF_MAX {
            let more = dom::create("div");
            dom::add_cls(&more, "pf-more");
            let btn = dom::create("button");
            dom::attr(&btn, "type", "button");
            dom::attr(&btn, "aria-expanded", &expanded.to_string());
            if expanded {
                dom::add_cls(&btn, "pf-open");
            }
            let txt = if expanded {
                i18n::t("pf_collapse")
            } else {
                i18n::t("pf_all").replace("{n}", &files.len().to_string())
            };
            dom::html(&btn, &format!("<span>{}</span>{}", esc(&txt), icons::ic("chev")));
            let e2 = e.clone();
            let wrap2 = wrap.clone();
            let files2 = files.clone();
            let root_b = root.clone();
            dom::on_click0(&btn, move || {
                let root = root_b.clone();
                let now = !expando_bool(&e2, "_pfAll").unwrap_or(false);
                expando_set(&e2, "_pfAll", &JsValue::from_bool(now));
                let shown: Vec<&Value> = if files2.len() > PF_MAX && !now {
                    files2.iter().take(PF_MAX).collect()
                } else {
                    files2.iter().collect()
                };
                dom::html(&wrap2, "");
                let grid = dom::create("div");
                let mut gc = "pfgrid".to_string();
                if files2.len() == 1 {
                    gc.push_str(" pf-single");
                }
                dom::attr(&grid, "class", &gc);
                for f in shown {
                    let rel = if !vstr(f, "rel").is_empty() { vstr(f, "rel") } else { vstr(f, "name") };
                    let abs = crate::workspace::r2_abs_path_with(&vstr(f, "path"), &root);
                    let abs = if abs.is_empty() {
                        crate::workspace::r2_abs_path_with(&rel, &root)
                    } else {
                        abs
                    };
                    let name = if !vstr(f, "name").is_empty() {
                        vstr(f, "name")
                    } else {
                        rel.rsplit('/').next().unwrap_or(&rel).to_string()
                    };
                    let can_prev = pf_can_preview(&name);
                    let ext = pf_ext(&name).to_uppercase();
                    let sub_raw = vstr(f, "description");
                    let sub = if !sub_raw.trim().is_empty() {
                        sub_raw.trim().to_string()
                    } else if !ext.is_empty() {
                        ext
                    } else {
                        i18n::t("pf_file")
                    };
                    let hint = if can_prev {
                        i18n::t("pf_preview")
                    } else {
                        i18n::t("pf_open_hint")
                    };
                    let card = dom::create("div");
                    dom::add_cls(&card, "pfcard");
                    let att = crate::chat_msg::att_icon(&name);
                    dom::html(
                        &card,
                        &format!(
                            r#"<button type="button" class="pf-hit" title="{}" aria-label="{}"></button>
{}
<div class="pf-body"><div class="pf-det">
  <div class="pf-name">{}</div>
  <div class="pf-sub"><span class="pf-txt">{}</span>
    <span class="pf-hint">{}</span></div>
</div>
<div class="pf-acts">
  <button type="button" class="pf-act" data-act="open" title="{}">{}</button>
  <button type="button" class="pf-act" data-act="reveal" title="{}">{}</button>
</div></div>"#,
                            esc(&abs),
                            esc(&format!("{hint} {name}")),
                            att,
                            esc(&name),
                            esc(&sub),
                            esc(&hint),
                            esc(&i18n::t("pf_open")),
                            icons::ic("ext"),
                            esc(&i18n::t("pf_reveal")),
                            icons::ic("folder")
                        ),
                    );
                    let rel2 = rel.clone();
                    let abs2 = abs.clone();
                    let root_hit = root.clone();
                    if let Some(hit) = qs_in(&card, ".pf-hit") {
                        dom::on_click(&hit, move |_ev: Event| {
                            if can_prev && !rel2.is_empty() {
                                if crate::chat_msg::open_in_files_pane(&rel2, Some(&root_hit)).is_some() {
                                    return;
                                }
                            }
                            pf_open_native(&abs2);
                        });
                    }
                    let abs3 = abs.clone();
                    if let Some(open) = qs_in(&card, r#"[data-act="open"]"#) {
                        dom::on_click(&open, move |ev: Event| {
                            dom::stop(&ev);
                            pf_open_native(&abs3);
                        });
                    }
                    let abs4 = abs.clone();
                    if let Some(rev) = qs_in(&card, r#"[data-act="reveal"]"#) {
                        dom::on_click(&rev, move |ev: Event| {
                            dom::stop(&ev);
                            crate::chat_msg::reveal_file(&abs4);
                        });
                    }
                    dom::append(&grid, &card);
                }
                dom::append(&wrap2, &grid);
                if files2.len() > PF_MAX {
                    let more = dom::create("div");
                    dom::add_cls(&more, "pf-more");
                    let btn = dom::create("button");
                    dom::attr(&btn, "type", "button");
                    dom::attr(&btn, "aria-expanded", &now.to_string());
                    if now {
                        dom::add_cls(&btn, "pf-open");
                    }
                    let txt = if now {
                        i18n::t("pf_collapse")
                    } else {
                        i18n::t("pf_all").replace("{n}", &files2.len().to_string())
                    };
                    dom::html(&btn, &format!("<span>{}</span>{}", esc(&txt), icons::ic("chev")));
                    dom::append(&more, &btn);
                    dom::append(&wrap2, &more);
                }
            });
            dom::append(&more, &btn);
            dom::append(wrap, &more);
        }
    };
    paint(&wrap, expanded);
    if let Some(body) = body {
        dom::append(body, &wrap);
    }
    dom::rm_cls(e, "collapsed");
}

// --------------------------------------------------------------------- init

/// Module bootstrap: resolve the prefers-reduced-motion flag.
pub fn init() {
    let reduced = web_sys::window()
        .and_then(|w| w.match_media("(prefers-reduced-motion: reduce)").ok().flatten())
        .map(|m| m.matches())
        .unwrap_or(false);
    set_reduced(reduced);
}
