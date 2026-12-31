//! Port of legacy-js.txt lines 13557–14005:
//! slash command menu (`sl*`), @ file reference popover (`at*`), command palette
//! (`cmdActions` / `renderCmd` / `cmdPaint` / `openCmd` / `closeCmd`), message
//! search (`cmdSearchMessages` / `markExcerpt`) and the keyboard shortcuts panel
//! (`openKbd`).

use crate::api;
use crate::dom;
use crate::i18n;
use crate::icons;
use crate::settings;
use crate::state;
use crate::ui_kit;
use crate::util::{esc, vbool, vnum, vstr, varr};
use serde_json::Value;
use std::rc::Rc;
use wasm_bindgen::JsCast;
use web_sys::HtmlTextAreaElement;

// --------------------------------------------------------------------------
// Top-level state (legacy SL / slItems / slIdx / SLOPEN / AT / atItems / ...)
// --------------------------------------------------------------------------

crate::gcell!(pub skill_cmds: Vec<Value> = Vec::new());
crate::gcell!(pub plugin_cmds: Vec<Value> = Vec::new());

crate::gcell!(sl_items: Vec<SlashCmd> = Vec::new());
crate::gcell!(sl_idx: usize = 0);
crate::gcell!(pub sl_open: bool = false);

crate::gcell!(at_items: Vec<Value> = Vec::new());
crate::gcell!(at_idx: usize = 0);
crate::gcell!(pub at_open: bool = false);
crate::gcell!(at_req: u32 = 0);
crate::gcell!(at_timer: i32 = 0);
crate::gcell!(at_ime: bool = false);

crate::gcell!(cmd_items: Vec<Rc<dyn Fn()>> = Vec::new());
crate::gcell!(cmd_idx: usize = 0);
crate::gcell!(cmd_hits: Vec<Value> = Vec::new());
crate::gcell!(cmd_hit_timer: i32 = 0);
crate::gcell!(cmd_hit_seq: u32 = 0);

const PK: [&str; 3] = ["ask", "ws", "full"];

/// A slash / palette command entry.
#[derive(Clone)]
struct SlashCmd {
    k: String,
    ic: String,
    t: String,
    s: String,
    run: Rc<dyn Fn()>,
}

fn ta_el() -> Option<HtmlTextAreaElement> {
    dom::by_id("ta").and_then(|e| e.dyn_ref::<HtmlTextAreaElement>().cloned())
}

// ==========================================================================
// Slash menu
// ==========================================================================

/// Legacy `slashList()`: built-in commands first, then skill / plugin commands.
fn slash_list() -> Vec<SlashCmd> {
    let s = settings::s();
    let z = s.lang == "zh";
    let mut out: Vec<SlashCmd> = Vec::new();

    let push = |out: &mut Vec<SlashCmd>, k: &str, ic: &str, t: &str, run: Rc<dyn Fn()>| {
        out.push(SlashCmd {
            k: k.to_string(),
            ic: ic.to_string(),
            t: t.to_string(),
            s: String::new(),
            run,
        });
    };

    push(&mut out, "new", "plus", if z { "新对话" } else { "New chat" },
        Rc::new(|| crate::session_ops::new_chat()));
    push(&mut out, "clear", "trash", if z { "清空当前对话" } else { "Clear conversation" },
        Rc::new(|| api::spawn(async move { let _ = crate::chat_run::clear_conv().await; })));
    push(&mut out, "status", "clock", if z { "查看服务状态" } else { "Server status" },
        Rc::new(|| api::spawn(async move { let _ = crate::chat_run::run_status().await; })));
    push(&mut out, "export", "dl", if z { "导出为 Markdown" } else { "Export as Markdown" },
        Rc::new(|| api::spawn(async move { let _ = crate::session_ops::export_chat().await; })));
    push(&mut out, "theme", "art", if z { "切换浅色 / 深色" } else { "Toggle light / dark" },
        Rc::new(|| {
            settings::set_s(|s| {
                s.theme = if s.theme == "dark" { "light" } else { "dark" }.to_string();
            });
            settings::apply(true);
        }));
    push(&mut out, "model", "tune", if z { "切换模型" } else { "Cycle model" },
        Rc::new(|| crate::settings_core::cycle_model()));
    push(&mut out, "think", "tune", if z { "调整思考强度" } else { "Cycle thinking effort" },
        Rc::new(|| {
            settings::set_s(|s| {
                let n = crate::settings_core::lvl_count();
                s.lvl = (s.lvl as i32 + 1).rem_euclid(n) as f64;
            });
            settings::apply(true);
            let lvl = settings::s().lvl as i32;
            ui_kit::toast(&format!("{} · {}", i18n::t("lvlT"), crate::settings_core::lvl_name(lvl)));
        }));
    push(&mut out, "perm", "tune", if z { "切换权限模式" } else { "Cycle permission mode" },
        Rc::new(|| {
            settings::set_s(|s| {
                let idx = PK.iter().position(|p| *p == s.perm).unwrap_or(0);
                s.perm = PK[(idx + 1) % 3].to_string();
            });
            settings::apply(true);
            let perm = settings::s().perm;
            ui_kit::toast(&format!("{} · {}", i18n::t("permT"), i18n::t(&format!("p_{perm}"))));
        }));
    push(&mut out, "set", "tune", if z { "打开设置" } else { "Open settings" },
        Rc::new(|| crate::models_page::open_set("")));
    push(&mut out, "compact", "plan", if z { "压缩上下文" } else { "Compact context" },
        Rc::new(|| api::spawn(async move { let _ = crate::chat_run::run_compact().await; })));
    push(&mut out, "goal", "plan", if z { "设置持久目标" } else { "Set persistent goal" },
        Rc::new(|| {
            if let Some(ta) = ta_el() {
                ta.set_value("/goal ");
                crate::chat_run::fit();
                crate::chat_run::sync();
                dom::focus(&ta);
            }
        }));
    push(&mut out, "side", "panel", if z { "开启侧边聊天" } else { "Open side chat" },
        Rc::new(|| { let _ = crate::sp_core::sp_open("sidechat", None); }));
    push(&mut out, "help", "help", if z { "键盘快捷键" } else { "Keyboard shortcuts" },
        Rc::new(|| open_kbd()));

    // Reserved: built-in keys + plugin command names (lowercase). Built-in /
    // plugin commands win over skills of the same name.
    let mut reserved: std::collections::HashSet<String> = std::collections::HashSet::new();
    for c in &out {
        reserved.insert(c.k.to_lowercase());
    }
    for c in plugin_cmds() {
        reserved.insert(vstr(&c, "name").to_lowercase());
    }

    for c in skill_cmds() {
        let id = vstr(&c, "id");
        if reserved.contains(&id.to_lowercase()) {
            continue;
        }
        let name = if vstr(&c, "name").is_empty() { id.clone() } else { vstr(&c, "name") };
        let desc = vstr(&c, "description");
        let desc_part = if desc.is_empty() { String::new() } else {
            let d = if desc.chars().count() > 38 {
                desc.chars().take(38).collect::<String>() + "…"
            } else { desc };
            format!(" — {d}")
        };
        let t = if z {
            format!("技能 · {name}{desc_part}")
        } else {
            format!("Skill · {name}{desc_part}")
        };
        let s = format!("{id} {name} {} {}", vstr(&c, "description"), vstr(&c, "scope")).to_lowercase();
        let id2 = id.clone();
        out.push(SlashCmd {
            k: id,
            ic: "wand".to_string(),
            t,
            s,
            run: Rc::new(move || {
                if let Some(ta) = ta_el() {
                    ta.set_value(&format!("/{id2} "));
                    crate::chat_run::fit();
                    crate::chat_run::sync();
                    dom::focus(&ta);
                }
            }),
        });
    }

    for c in plugin_cmds() {
        let name = vstr(&c, "name");
        let desc = vstr(&c, "description");
        let t = if desc.is_empty() { name.clone() } else { desc };
        let name2 = name.clone();
        out.push(SlashCmd {
            k: name,
            ic: "plug".to_string(),
            t,
            s: String::new(),
            run: Rc::new(move || {
                if let Some(ta) = ta_el() {
                    ta.set_value(&format!("/{name2} "));
                    crate::chat_run::fit();
                    crate::chat_run::sync();
                    dom::focus(&ta);
                }
            }),
        });
    }

    out
}

/// Legacy `slRender()`.
pub fn sl_render() {
    let Some(ta) = ta_el() else { return };
    let v = ta.value();
    if !v.starts_with('/') || v.chars().any(|c| c.is_whitespace()) {
        sl_close();
        return;
    }
    let q = v[1..].to_lowercase();
    let all: Vec<SlashCmd> = slash_list()
        .into_iter()
        .filter(|x| {
            q.is_empty()
                || x.k.to_lowercase().contains(&q)
                || x.t.to_lowercase().contains(&q)
                || x.s.contains(&q)
        })
        .collect();
    if all.is_empty() {
        sl_close();
        return;
    }
    let idx = if sl_idx() < all.len() { sl_idx() } else { 0 };
    set_sl_idx(idx);
    set_sl_items(all);
    set_sl_open(true);

    let Some(sl) = dom::by_id("sl") else { return };
    let html = sl_items()
        .iter()
        .enumerate()
        .map(|(i, x)| {
            format!(
                r#"<div class="cmdi{}" data-si="{}"><span class="ic2">{}</span><span class="tx2">{}</span><span class="kb">/{}</span></div>"#,
                if i == sl_idx() { " on" } else { "" },
                i,
                icons::ic(&x.ic),
                esc(&x.t),
                esc(&x.k)
            )
        })
        .collect::<Vec<_>>()
        .join("");
    dom::html(&sl, &html);
    dom::add_cls(&sl, "open");
}

/// Legacy `slPaint()`.
pub fn sl_paint() {
    let Some(sl) = dom::by_id("sl") else { return };
    for el in dom::qsa_in(&sl, ".cmdi") {
        let on = dom::data(&el, "si").parse::<usize>().unwrap_or(0) == sl_idx();
        dom::cls(&el, "on", on);
    }
    if let Some(el) = dom::qs_in(&sl, ".cmdi.on") {
        dom::scroll_into_view(&el, "nearest");
    }
}

/// Legacy `slClose()`.
pub fn sl_close() {
    set_sl_open(false);
    if let Some(sl) = dom::by_id("sl") {
        dom::rm_cls(&sl, "open");
    }
}

/// Legacy `slPick(it)`.
pub fn sl_pick(it: Option<SlashCmd>) {
    let Some(it) = it else { return };
    sl_close();
    if let Some(ta) = ta_el() {
        ta.set_value("");
        crate::chat_run::fit();
        crate::chat_run::sync();
    }
    (it.run)();
}


/// Keyboard navigation for the @ file-reference overlay (legacy inline block in
/// `ta.addEventListener('keydown', ...)`).
pub fn at_key(e: &web_sys::KeyboardEvent) {
    let k = e.key();
    let items = at_items();
    match k.as_str() {
        "ArrowDown" => {
            e.prevent_default();
            if !items.is_empty() {
                set_at_idx((at_idx() + 1) % items.len());
                at_paint();
            }
        }
        "ArrowUp" => {
            e.prevent_default();
            if !items.is_empty() {
                let n = items.len();
                set_at_idx((at_idx() + n - 1) % n);
                at_paint();
            }
        }
        "Tab" => {
            e.prevent_default();
            if !items.is_empty() {
                let i = at_idx().min(items.len() - 1);
                at_pick(items[i].clone());
            } else {
                at_close();
            }
        }
        "Enter" => {
            if !e.shift_key() && !e.is_composing() {
                e.prevent_default();
                if !items.is_empty() {
                    let i = at_idx().min(items.len() - 1);
                    at_pick(items[i].clone());
                } else {
                    at_close();
                }
            }
        }
        "Escape" => {
            e.prevent_default();
            at_close();
        }
        _ => {}
    }
}

/// Keyboard navigation for the slash-command overlay (legacy inline block).
pub fn sl_key(e: &web_sys::KeyboardEvent) {
    let k = e.key();
    let items = sl_items();
    match k.as_str() {
        "ArrowDown" => {
            e.prevent_default();
            if !items.is_empty() {
                set_sl_idx((sl_idx() + 1) % items.len());
                sl_paint();
            }
        }
        "ArrowUp" => {
            e.prevent_default();
            if !items.is_empty() {
                let n = items.len();
                set_sl_idx((sl_idx() + n - 1) % n);
                sl_paint();
            }
        }
        "Tab" => {
            e.prevent_default();
            if !items.is_empty() {
                let i = sl_idx().min(items.len() - 1);
                sl_pick(Some(items[i].clone()));
            }
        }
        "Enter" => {
            if !e.shift_key() && !e.is_composing() {
                e.prevent_default();
                if !items.is_empty() {
                    let i = sl_idx().min(items.len() - 1);
                    sl_pick(Some(items[i].clone()));
                }
            }
        }
        "Escape" => {
            e.prevent_default();
            sl_close();
        }
        _ => {}
    }
}

// ==========================================================================
// @ file reference popover
// ==========================================================================

/// Extract the @ token at the caret: `@` preceded by line start or a normal
/// char; token contains no whitespace / `@` / backslash. Returns (token, len).
fn at_tok_match(upto: &str) -> Option<(String, usize)> {
    let chars: Vec<char> = upto.chars().collect();
    let at = chars.iter().rposition(|&c| c == '@')?;
    if at > 0 && chars[at - 1] == '\\' {
        return None;
    }
    let tail: String = chars[at + 1..].iter().collect();
    if tail.chars().any(|c| c.is_whitespace() || c == '@' || c == '\\') {
        return None;
    }
    Some((tail.clone(), tail.len()))
}

/// Legacy `atTok(v, caret)`.
pub fn at_tok(v: &str, caret: usize) -> Option<String> {
    let upto: String = v.chars().take(caret).collect();
    at_tok_match(&upto).map(|(t, _)| t)
}

/// Legacy `atClose()`.
pub fn at_close() {
    set_at_open(false);
    set_at_items(Vec::new());
    if let Some(at) = dom::by_id("atref") {
        dom::rm_cls(&at, "open");
    }
}

/// Legacy `atPaint()`.
pub fn at_paint() {
    let Some(at) = dom::by_id("atref") else { return };
    for el in dom::qsa_in(&at, ".cmdi") {
        let on = dom::data(&el, "ai").parse::<usize>().unwrap_or(0) == at_idx();
        dom::cls(&el, "on", on);
    }
    if let Some(el) = dom::qs_in(&at, ".cmdi.on") {
        dom::scroll_into_view(&el, "nearest");
    }
}

/// Legacy `atRender(q)` (async; debounce + race token in `atUpdate`).
pub async fn at_render(q: String) {
    let my = with_at_req(|r| {
        *r += 1;
        *r
    });
    let mut rows: Vec<Value> = Vec::new();
    let url = format!("/fs/search?q={}", js_sys::encode_uri_component(&q));
    if let Ok(res) = api::get(&url).await {
        rows = varr(&res, "matches")
            .into_iter()
            .filter(|m| !vbool(m, "is_dir", false))
            .take(8)
            .collect();
    }
    if my != at_req() || !at_open() {
        return;
    }
    set_at_items(rows);
    let idx = if at_idx() < at_items().len() { at_idx() } else { 0 };
    set_at_idx(idx);

    let Some(at) = dom::by_id("atref") else { return };
    let body = if at_items().is_empty() {
        format!("<div class=\"cmdempty\">{}</div>", esc(&i18n::t("at_none")))
    } else {
        at_items()
            .iter()
            .enumerate()
            .map(|(i, m)| {
                format!(
                    r#"<div class="cmdi{}" role="option" data-ai="{}"><span class="ic2">{}</span><span class="tx2">{}</span></div>"#,
                    if i == at_idx() { " on" } else { "" },
                    i,
                    icons::ic("file"),
                    esc(&vstr(m, "path"))
                )
            })
            .collect::<Vec<_>>()
            .join("")
    };
    let html = format!(
        "<div class=\"atref-h\">{}</div>{}",
        esc(&i18n::t("at_title")),
        body
    );
    dom::html(&at, &html);

    let items = at_items();
    for el in dom::qsa_in(&at, "[data-ai]") {
        let items = items.clone();
        dom::on_event(&el, "mousedown", move |ev| {
            let Some(e) = dom::target_el(&ev) else { return };
            let Some(x) = dom::closest(&e, "[data-ai]") else { return };
            let idx = dom::data(&x, "ai").parse::<usize>().unwrap_or(0);
            dom::prevent(&ev);
            if let Some(it) = items.get(idx) {
                at_pick(it.clone());
            }
        });
    }
}

/// Legacy `atUpdate()`: open the popover on an @token, debounce the search;
/// close when the token disappears.
pub fn at_update() {
    if at_ime() {
        return;
    }
    let Some(ta) = ta_el() else { return };
    let caret = ta
        .selection_start()
        .ok()
        .flatten()
        .unwrap_or_else(|| ta.value().len() as u32) as usize;
    let tok = at_tok(&ta.value(), caret);
    let Some(tok) = tok else {
        if at_open() {
            at_close();
        }
        return;
    };
    if !at_open() {
        set_at_open(true);
        set_at_idx(0);
        if let Some(at) = dom::by_id("atref") {
            dom::add_cls(&at, "open");
        }
    }
    if at_timer() != 0 {
        dom::clear_timeout(at_timer());
    }
    let q = tok.trim().to_string();
    let t = dom::set_timeout(160, move || {
        api::spawn(async move { at_render(q).await });
    });
    set_at_timer(t);
}

/// Legacy `atPick(it)`: replace the @token with `@relative-path `.
pub fn at_pick(it: Value) {
    let Some(ta) = ta_el() else { return };
    let caret = ta
        .selection_start()
        .ok()
        .flatten()
        .unwrap_or_else(|| ta.value().len() as u32) as usize;
    let v = ta.value();
    let upto: String = v.chars().take(caret).collect();
    let Some((_token, token_len)) = at_tok_match(&upto) else {
        at_close();
        return;
    };
    let start = upto.chars().count() - token_len - 1;
    let ins = format!("@{} ", vstr(&it, "path"));
    let np = start + ins.chars().count();
    let before: String = v.chars().take(start).collect();
    let after: String = v.chars().skip(caret).collect();
    ta.set_value(&format!("{before}{ins}{after}"));
    let _ = ta.set_selection_start(Some(np as u32));
    let _ = ta.set_selection_end(Some(np as u32));
    crate::chat_run::fit();
    crate::chat_run::sync();
    at_close();
    dom::focus(&ta);
}

// ==========================================================================
// Command palette
// ==========================================================================

#[derive(Clone)]
struct PaletteAct {
    id: String,
    icon: String,
    t: String,
    k: String,
    run: Rc<dyn Fn()>,
}

/// Legacy `cmdActions()`.
fn cmd_actions() -> Vec<PaletteAct> {
    let s = settings::s();
    let z = s.lang == "zh";
    let mut out: Vec<PaletteAct> = Vec::new();
    let push = |out: &mut Vec<PaletteAct>, id: &str, icon: &str, t: &str, k: &str, run: Rc<dyn Fn()>| {
        out.push(PaletteAct {
            id: id.to_string(),
            icon: icon.to_string(),
            t: t.to_string(),
            k: k.to_string(),
            run,
        });
    };

    push(&mut out, "new", "plus", if z { "新建对话" } else { "New chat" }, "Ctrl ⇧ O",
        Rc::new(|| crate::session_ops::new_chat()));
    push(&mut out, "set", "tune", if z { "打开设置" } else { "Open settings" }, "Ctrl ,",
        Rc::new(|| crate::models_page::open_set("")));
    push(&mut out, "theme", "art",
        &format!("{}{}", if z { "切换配色模式 · 当前 " } else { "Toggle theme · " }, i18n::t(&s.theme)),
        "",
        Rc::new(|| {
            settings::set_s(|s| {
                s.theme = if s.theme == "dark" {
                    "light"
                } else if s.theme == "light" {
                    "auto"
                } else {
                    "dark"
                }.to_string();
            });
            settings::apply(true);
            render_cmd();
        }));
    push(&mut out, "think", "tune",
        &format!("{}{}", if z { "思考强度 · " } else { "Thinking · " },
            crate::settings_core::lvl_name(settings::s().lvl as i32)),
        "",
        Rc::new(|| {
            settings::set_s(|s| {
                let n = crate::settings_core::lvl_count();
                s.lvl = (s.lvl as i32 + 1).rem_euclid(n) as f64;
            });
            settings::apply(true);
            render_cmd();
        }));
    push(&mut out, "perm", "check",
        &format!("{}{}", if z { "权限模式 · " } else { "Permission · " },
            i18n::t(&format!("p_{}", settings::s().perm))),
        "",
        Rc::new(|| {
            settings::set_s(|s| {
                let idx = PK.iter().position(|p| *p == s.perm).unwrap_or(0);
                s.perm = PK[(idx + 1) % 3].to_string();
            });
            settings::apply(true);
            render_cmd();
        }));
    push(&mut out, "model", "tune",
        &format!("{}{}", if z { "切换模型 · " } else { "Model · " }, crate::models_page::model_label()),
        "",
        Rc::new(|| {
            crate::settings_core::cycle_model();
            render_cmd();
        }));
    push(&mut out, "export", "dl", if z { "导出当前对话" } else { "Export conversation" },
        "",
        Rc::new(|| api::spawn(async move { let _ = crate::session_ops::export_chat().await; })));
    push(&mut out, "kbd", "help", if z { "键盘快捷键" } else { "Keyboard shortcuts" }, "Ctrl /",
        Rc::new(|| open_kbd()));

    out
}

/// Legacy `markExcerpt(s)`: hit segments are wrapped by the server in `\u0001`.
pub fn mark_excerpt(s: &str) -> String {
    s.split('\u{1}')
        .enumerate()
        .map(|(i, p)| {
            if i % 2 == 1 {
                format!("<mark>{}</mark>", esc(p))
            } else {
                esc(p)
            }
        })
        .collect::<Vec<_>>()
        .join("")
}

/// Legacy `cmdSearchMessages(q)`: debounced server-side message search with a
/// race token that drops stale results.
pub fn cmd_search_messages(q: String) {
    let seq = with_cmd_hit_seq(|r| {
        *r += 1;
        *r
    });
    if cmd_hit_timer() != 0 {
        dom::clear_timeout(cmd_hit_timer());
    }
    if q.is_empty() {
        set_cmd_hits(Vec::new());
        render_cmd();
        return;
    }
    let t = dom::set_timeout(180, move || {
        api::spawn(async move {
            let url = format!("/search/messages?q={}", js_sys::encode_uri_component(&q));
            match api::get(&url).await {
                Ok(r) => {
                    if seq == cmd_hit_seq() {
                        set_cmd_hits(varr(&r, "hits"));
                    }
                }
                Err(_) => {
                    if seq == cmd_hit_seq() {
                        set_cmd_hits(Vec::new());
                    }
                }
            }
            render_cmd();
        });
    });
    set_cmd_hit_timer(t);
}

/// Legacy `renderCmd()`.
pub fn render_cmd() {
    let q = dom::by_id("cmdin").map(|e| dom::val(&e)).unwrap_or_default();
    let q = q.trim().to_string();
    let ql = q.to_lowercase();

    let acts: Vec<PaletteAct> = cmd_actions()
        .into_iter()
        .filter(|a| ql.is_empty() || a.t.to_lowercase().contains(&ql) || a.id.to_lowercase().contains(&ql))
        .collect();
    let cs: Vec<Value> = state::convs()
        .into_iter()
        .filter(|c| {
            !vbool(c, "arch", false)
                && (ql.is_empty() || vstr(c, "t").to_lowercase().contains(&ql))
        })
        .take(12)
        .collect();

    let mut html = String::new();
    let mut items: Vec<Rc<dyn Fn()>> = Vec::new();

    if !acts.is_empty() {
        html.push_str(&format!("<div class=\"cmdg\">{}</div>", i18n::t("actions")));
        for a in acts {
            items.push(a.run.clone());
            let kb = if a.k.is_empty() {
                String::new()
            } else {
                format!("<span class=\"kb\">{}</span>", a.k)
            };
            html.push_str(&format!(
                r#"<div class="cmdi" data-ci="{}"><span class="ic2">{}</span><span class="tx2">{}</span>{}</div>"#,
                items.len() - 1,
                icons::ic(&a.icon),
                esc(&a.t),
                kb
            ));
        }
    }

    if !cs.is_empty() {
        html.push_str(&format!("<div class=\"cmdg\">{}</div>", i18n::t("rec")));
        for c in &cs {
            let id = vstr(c, "id");
            items.push(Rc::new(move || {
                let id = id.clone();
                api::spawn(async move { let _ = crate::session::open_session(&id, None).await; });
            }));
            html.push_str(&format!(
                r#"<div class="cmdi" data-ci="{}"><span class="ic2">{}</span><span class="tx2">{}</span><span class="kb">{}</span></div>"#,
                items.len() - 1,
                icons::ic("chat"),
                esc(&vstr(c, "t")),
                crate::sidebar::fmt_ago(vnum(c, "ts", 0.0))
            ));
        }
    }

    if !ql.is_empty() && !cmd_hits().is_empty() {
        html.push_str(&format!("<div class=\"cmdg\">{}</div>", i18n::t("in_msgs")));
        for h in cmd_hits().iter().take(20) {
            let sid = vstr(h, "session_id");
            let idx = vstr(h, "index");
            items.push(Rc::new(move || {
                let sid = sid.clone();
                let idx = idx.clone();
                api::spawn(async move { let _ = crate::session::open_session(&sid, Some(idx)).await; });
            }));
            let icon = if vstr(h, "role") == "user" { "search" } else { "chat" };
            html.push_str(&format!(
                r#"<div class="cmdi" data-ci="{}"><span class="ic2">{}</span><span class="tx2"><span class="cmi">{}</span><span class="cmdsub">{}</span></span></div>"#,
                items.len() - 1,
                icons::ic(icon),
                mark_excerpt(&vstr(h, "excerpt")),
                esc(&vstr(h, "session_title"))
            ));
        }
    }

    if items.is_empty() {
        html = format!("<div class=\"cmdempty\">{}</div>", i18n::t("noresult"));
    }
    set_cmd_items(items);
    set_cmd_idx(0);

    if let Some(cmdl) = dom::by_id("cmdl") {
        dom::html(&cmdl, &html);
    }
    cmd_paint();
}

/// Legacy `cmdPaint()`.
pub fn cmd_paint() {
    let Some(cmdl) = dom::by_id("cmdl") else { return };
    for el in dom::qsa_in(&cmdl, ".cmdi") {
        let on = dom::data(&el, "ci").parse::<usize>().unwrap_or(0) == cmd_idx();
        dom::cls(&el, "on", on);
    }
    if let Some(el) = dom::qs_in(&cmdl, ".cmdi.on") {
        dom::scroll_into_view(&el, "nearest");
    }
}

/// Legacy `openCmd()`.
pub fn open_cmd() {
    if let Some(k) = dom::by_id("cmdk") {
        dom::add_cls(&k, "open");
    }
    if let Some(inp) = dom::by_id("cmdin") {
        dom::set_val(&inp, "");
        dom::focus(&inp);
    }
    render_cmd();
}

/// Legacy `closeCmd()`.
pub fn close_cmd() {
    if let Some(k) = dom::by_id("cmdk") {
        dom::rm_cls(&k, "open");
    }
    if let Some(inp) = dom::by_id("cmdin") {
        dom::blur(&inp);
    }
}

// ==========================================================================
// Keyboard shortcuts panel
// ==========================================================================

/// Legacy `openKbd()`.
pub fn open_kbd() {
    let z = settings::s().lang == "zh";
    let rows: [(&str, &str); 8] = [
        ("Ctrl / ⌘ + K", if z { "打开命令面板" } else { "Command palette" }),
        ("Ctrl / ⌘ + ,", if z { "打开设置" } else { "Open settings" }),
        ("Ctrl / ⌘ + ⇧ + O", if z { "新建对话" } else { "New chat" }),
        ("Ctrl / ⌘ + /", if z { "键盘快捷键" } else { "Keyboard shortcuts" }),
        ("/", if z { "斜杠指令" } else { "Slash commands" }),
        ("Enter", if z { "发送消息" } else { "Send message" }),
        ("Shift + Enter", if z { "换行" } else { "New line" }),
        ("Esc", if z { "停止生成 / 关闭面板" } else { "Stop / close panel" }),
    ];
    let rows_html = rows
        .map(|(k, d)| format!("<div class=\"kbr\"><span>{}</span><kbd>{}</kbd></div>", esc(d), k))
        .join("");
    let html = format!(
        "<h2>{}</h2><p>{}</p>{}<button class=\"btn\" id=\"kbdclose\">{}</button>",
        i18n::t("kbd"),
        i18n::t("kbd_h"),
        rows_html,
        i18n::t("close")
    );
    if let Some(c) = dom::by_id("kbdc") {
        dom::html(&c, &html);
    }
    if let Some(k) = dom::by_id("kbd") {
        dom::add_cls(&k, "open");
    }
    if let Some(btn) = dom::by_id("kbdclose") {
        dom::on_click0(&btn, || {
            if let Some(k) = dom::by_id("kbd") {
                dom::rm_cls(&k, "open");
            }
        });
    }
}

// ==========================================================================
// init: top-level listeners (legacy 13687–13692, 13703–13704, 13879–13899, 13999–14000)
// ==========================================================================

pub fn init() {
    // Slash menu: mousedown picks a command (preventDefault keeps focus in ta).
    if let Some(sl) = dom::by_id("sl") {
        dom::on_event(&sl, "mousedown", |ev| {
            let Some(e) = dom::target_el(&ev) else { return };
            let Some(x) = dom::closest(&e, "[data-si]") else { return };
            dom::prevent(&ev);
            let idx = dom::data(&x, "si").parse::<usize>().unwrap_or(0);
            let it = sl_items().get(idx).cloned();
            sl_pick(it);
        });
    }

    // IME composition must not open/refresh the @ popover.
    if let Some(ta) = ta_el() {
        dom::on_event(&ta, "compositionstart", |_| {
            set_at_ime(true);
            at_close();
        });
        dom::on_event(&ta, "compositionend", |_| {
            set_at_ime(false);
            at_update();
        });
    }

    // Command palette input / keyboard / click wiring.
    if let Some(inp) = dom::by_id("cmdin") {
        dom::on_input(&inp, |v| {
            render_cmd();
            cmd_search_messages(v.trim().to_string());
        });
        dom::on_keydown(&inp, |e| {
            match e.key().as_str() {
                "ArrowDown" => {
                    dom::prevent(&e);
                    let n = cmd_items().len();
                    if n > 0 {
                        set_cmd_idx((cmd_idx() + 1) % n);
                        cmd_paint();
                    }
                }
                "ArrowUp" => {
                    dom::prevent(&e);
                    let n = cmd_items().len();
                    if n > 0 {
                        set_cmd_idx((cmd_idx() - 1 + n) % n);
                        cmd_paint();
                    }
                }
                "Enter" => {
                    dom::prevent(&e);
                    let it = cmd_items().get(cmd_idx()).cloned();
                    close_cmd();
                    if let Some(it) = it {
                        it();
                    }
                }
                "Escape" => {
                    dom::prevent(&e);
                    close_cmd();
                }
                _ => {}
            }
        });
    }
    if let Some(cmdl) = dom::by_id("cmdl") {
        dom::delegate(&cmdl, "[data-ci]", "click", |el, ev| {
            dom::prevent(&ev);
            let idx = dom::data(&el, "ci").parse::<usize>().unwrap_or(0);
            let it = cmd_items().get(idx).cloned();
            close_cmd();
            if let Some(it) = it {
                it();
            }
        });
    }
    if let Some(cmdk) = dom::by_id("cmdk") {
        dom::on_event(&cmdk, "click", move |ev| {
            let Some(t) = dom::target_el(&ev) else { return };
            if dom::get_attr(&t, "id").as_deref() == Some("cmdk") {
                close_cmd();
            }
        });
    }
    if let Some(btn) = dom::by_id("cmdbtn") {
        dom::on_click0(&btn, open_cmd);
    }
    if let Some(btn) = dom::by_id("navsearch") {
        dom::on_click0(&btn, open_cmd);
    }
    if let Some(btn) = dom::by_id("setnav") {
        dom::on_click0(&btn, || crate::models_page::open_set(""));
    }

    // Keyboard shortcuts panel: click on backdrop closes it.
    if let Some(k) = dom::by_id("kbd") {
        dom::on_event(&k.clone(), "click", move |ev| {
            let Some(t) = dom::target_el(&ev) else { return };
            if dom::get_attr(&t, "id").as_deref() == Some("kbd") {
                dom::rm_cls(&k, "open");
            }
        });
    }
}
