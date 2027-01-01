//! Port of legacy-js.txt 12200–13016:
//! `openSession` `restamp` `foldEarlyTurns` `expandFolded` `discardFold`
//! `reconcileTail` `sliceAfterNormalizedPrefix` `normParts`.

use crate::api;
use crate::dom::{self, El};
use crate::icons;
use crate::i18n::{self, tf};
use crate::state;
use crate::ui_kit;
use crate::util::{esc, no_emoji, truthy, vbool, vget, vnum, vstr, varr};
use serde_json::Value;
use wasm_bindgen::JsCast;
use wasm_bindgen::JsValue;
use std::collections::{HashMap, HashSet};

// ---------------------------------------------------------------------------
// normParts
// ---------------------------------------------------------------------------

/// Normalized message part (legacy `{k, text, id, name, args, ms, error, ...}`).
#[derive(Clone, Debug, Default)]
pub struct Part {
    pub k: String,
    pub text: String,
    pub id: String,
    pub name: String,
    pub args: Value,
    pub ms: f64,
    pub error: bool,
    pub size: f64,
    pub path: String,
}

/// Neutral Msg JSON -> ordered list of parts (legacy `normParts`).
pub fn norm_parts(v: &Value) -> Vec<Part> {
    let mut out: Vec<Part> = Vec::new();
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
    for p in varr(v, key) {
        if let Some(s) = p.as_str() {
            out.push(Part { k: "text".into(), text: s.into(), ..Default::default() });
            continue;
        }
        if p.get("Text").is_some() {
            out.push(Part { k: "text".into(), text: vstr(&p, "Text"), ..Default::default() });
        } else if p.get("Thinking").is_some() {
            let th = &p["Thinking"];
            let text = if let Some(s) = th.as_str() { s.to_string() } else { vstr(th, "text") };
            let ms = vnum(th, "ms", 0.0);
            out.push(Part { k: "think".into(), text, ms, ..Default::default() });
        } else if p.get("ToolUse").is_some() {
            let tu = &p["ToolUse"];
            out.push(Part {
                k: "tool".into(),
                id: vstr(tu, "id"),
                name: vstr(tu, "name"),
                args: tu.get("args").cloned().unwrap_or(Value::Null),
                ..Default::default()
            });
        } else if p.get("ToolResult").is_some() {
            let tr = &p["ToolResult"];
            out.push(Part {
                k: "result".into(),
                id: vstr(tr, "id"),
                text: vstr(tr, "content"),
                error: vbool(tr, "is_error", false),
                ..Default::default()
            });
        } else if p.get("File").is_some() {
            let f = &p["File"];
            out.push(Part {
                k: "file".into(),
                name: vstr(f, "name"),
                path: vstr(f, "path"),
                size: vnum(f, "size", 0.0),
                ..Default::default()
            });
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Local fold state (legacy `FOLD`)
// ---------------------------------------------------------------------------

const FOLD_KEEP_TURNS: usize = 30;

#[derive(Clone, Debug, Default)]
struct FoldItem {
    el: Option<El>,
    a: Option<El>,
    folded: bool,
}

#[derive(Clone, Debug, Default)]
struct FoldState {
    box_el: Option<El>,
    hidden: Vec<El>,
    items: Vec<FoldItem>,
    msg_end: f64,
}

crate::gcell!(fold: Option<FoldState> = None);
crate::gcell!(open_tok: u32 = 0);

// ---------------------------------------------------------------------------
// DOM helpers
// ---------------------------------------------------------------------------

fn feed() -> Option<El> { dom::by_id("feed") }
fn chat_el() -> Option<El> { dom::by_id("chat") }

fn insert_before(parent: &El, child: &El, anchor: Option<&El>) {
    let p: &web_sys::Node = parent.unchecked_ref();
    let c: &web_sys::Node = child.unchecked_ref();
    let a = anchor.map(|x| x.unchecked_ref::<web_sys::Node>());
    let _ = p.insert_before(c, a.as_deref());
}

fn parts_text(parts: &[Part], k: &str) -> String {
    parts.iter().filter(|p| p.k == k).map(|p| p.text.as_str()).collect::<Vec<_>>().join("\n\n")
}

fn feed_body() -> El { feed().unwrap_or_else(dom::body) }

// ---------------------------------------------------------------------------
// openSession
// ---------------------------------------------------------------------------

struct PendingAsk {
    call_id: String,
    question: String,
    options: Value,
    card: El,
}

/// `await openSession(id, focusMsg)` — reopen a persisted conversation.
pub async fn open_session(id: &str, focus_msg: Option<String>) -> Result<(), String> {
    let my = with_open_tok(|t| { *t += 1; *t });
    let gen = state::gen_now();
    let _ = state::bump_gen();

    // 本会话正在跑的那一轮 id（在途检查点要过滤，见 legacy 12212–12216）。
    let running_turn0 = crate::chat_run::inflight_turn_get(id).unwrap_or_default();

    crate::chat_perm::qs_reset(true);
    crate::events::stop_turn_probe();
    crate::chat_run::set_expect_bubble(false);
    crate::chat_run::set_awaiting_session(false);
    crate::chat_run::set_pending_sid("");

    let res = match api::get(&format!("/sessions/{}/messages?ui=1", id)).await {
        Ok(v) => v,
        Err(e) => {
            // 加载失败：还原代际 / 待发送编辑 / busy（legacy catch 12738–12746）。
            if state::gen_now() == gen + 1 { /* state 未暴露代际回滚 setter，见汇报缺口 */ }
            crate::msg_edit::restore_pending_edit();
            if state::busy() && !crate::chat_run::inflight(&state::conv_id()) {
                state::set_busy(false);
                crate::chat_run::sync();
            }
            crate::events::stop_turn_probe();
            ui_kit::toast(&e);
            return Err(e);
        }
    };
    if my != open_tok() { return Ok(()); }

    ui_kit::go(None, false).await;
    if state::busy() && crate::chat_run::sig_exists() { crate::chat_run::sig_disarm_stop(); }
    state::set_busy(false);
    crate::chat_run::set_pending_interrupt(false);
    crate::chat_run::sync();

    // 切换对话不再等 300ms 淡出动画：历史消息 DOM 由下面直接重建，
    // 等待只是把整个加载链路平白拖慢 300ms（在频繁切会话时尤其明显）。
    if dom::body_has_cls("chat") {
        if let Some(f) = feed() { dom::add_cls(&f, "fo"); }
        if let Some(t) = dom::by_id("ttl") { dom::add_cls(&t, "fo"); }
    }

    let cv = state::convs().into_iter().find(|c| vstr(c, "id") == id).unwrap_or(Value::Null);
    let conv_val = serde_json::json!({
        "id": id,
        "title": vstr(&cv, "t"),
        "workspace": vget(&res, "workspace").as_str().map(|s| s.to_string()).unwrap_or_else(|| vstr(&cv, "ws")),
    });
    state::set_conv(Some(conv_val.clone()));

    let minimal = vbool(&res, "minimalMode", vbool(&cv, "mn", false));
    crate::settings::set_s(|s| s.minimal = minimal);
    // 本会话的 minimalMode 只是视图状态，不要触发 300ms 防抖后的 PATCH /api/config
    crate::settings::apply(false);

    // 计划模式草稿/版本刷新（plan.rs 仍是 stub，缺口见汇报）；侧边栏绑定到对话、
    // 状态栏回填（sp_core.rs / workspace.rs 仍是 stub，缺口见汇报）。
    crate::events::reset_status();
    crate::sidebar::consume_dot(id);
    crate::sidebar::refresh_dots();
    state::set_ignore_sid("");
    crate::msg_edit::clear_pending_edit();
    crate::voice::release_feed_blobs();
    discard_fold();

    if let Some(f) = feed() { dom::html(&f, ""); }
    crate::chat_queue::reset_turn();
    dom::body_cls("chat", true);
    if let Some(t) = dom::by_id("ttl") {
        dom::text(&t, &no_emoji(&vstr(&conv_val, "title")));
    }
    for e in dom::qsa(".rc.on") { dom::rm_cls(&e, "on"); }
    if let Some(el) = dom::qsa(".rc").into_iter().find(|e| dom::data(e, "id") == id) {
        dom::add_cls(&el, "on");
    }

    let msgs = varr(&res, "messages");
    let turn_stats = vget(&res, "turnStats");
    let compactions = varr(&res, "compactions");

    // 检查点与压缩归档互不依赖：并行发起，避免 2 个 RTT 串行叠加。
    let id_owned = id.to_string();
    let id_ar = id.to_string();
    let cv_owned = Value::Array(compactions.clone());
    let ck_fut = async move { api::get(&format!("/sessions/{}/checkpoints", id_owned)).await.unwrap_or(Value::Null) };
    let ar_fut = async move { crate::sidebar::fetch_compaction_archives(id_ar, &cv_owned).await };
    let (ckr, archives) = crate::api::join2_value(ck_fut, ar_fut).await;

    // 检查点（只留有实际改动的回合），按 turn 精确挂载 + 时间范围兜底。
    let mut ck_by_turn: HashMap<String, Value> = HashMap::new();
    let mut ck_fallback: Vec<Value> = Vec::new();
    if !ckr.is_null() {
        for c in varr(&ckr, "checkpoints") {
            let files: Vec<Value> = varr(&c, "files").into_iter()
                .filter(|f| { let st = vstr(f, "status"); st != "unchanged" && st != "gone" })
                .collect();
            if files.is_empty() { continue; }
            let mut c2 = c.clone();
            c2["files"] = Value::Array(files);
            let turn = vstr(&c2, "turn");
            if !turn.is_empty() { ck_by_turn.insert(turn.clone(), c2.clone()); }
            ck_fallback.push(c2);
        }
    }
    if my != open_tok() || state::gen_now() != gen + 1 { return Ok(()); }
    if state::conv_id() != id { return Ok(()); }

    let cmp_ctx = serde_json::json!({
        "sid": id,
        "compactions": Value::Array(compactions.clone()),
        "archives": archives,
    });

    ck_fallback.sort_by(|a, b| vnum(b, "ts", 0.0).partial_cmp(&vnum(a, "ts", 0.0)).unwrap_or(std::cmp::Ordering::Equal));
    let mut ck_placed: HashSet<String> = HashSet::new();

    let card_by_id: HashMap<String, El> = HashMap::new();
    let mut pending_ask: Option<PendingAsk> = None;

    // 当前助手气泡状态（legacy a / ab / aHasTool / aTurns / aTsMin / aTsMax）。
    let mut a: Option<El> = None;
    let mut ab: Option<El> = None;
    let mut a_ts: f64 = 0.0;
    let mut a_has_tool = false;
    let mut a_turns: Vec<String> = Vec::new();
    let mut a_ts_min: f64 = f64::INFINITY;
    let mut a_ts_max: f64 = 0.0;
    let mut cur_turn_ts: f64 = 0.0;

    let ensure_a = |a: &mut Option<El>, ab: &mut Option<El>, a_ts: f64,
                    a_has_tool: &mut bool, a_turns: &mut Vec<String>,
                    a_ts_min: &mut f64, a_ts_max: &mut f64| -> Option<El> {
        if a.is_none() {
            let el = crate::chat_msg::a_msg(None, false, a_ts);
            *a_has_tool = false;
            *a_turns = Vec::new();
            *a_ts_min = f64::INFINITY;
            *a_ts_max = 0.0;
            *ab = dom::qs_in(&el, ".ab");
            *a = Some(el);
        }
        ab.clone()
    };

    let close_a = |a: &mut Option<El>, ab: &mut Option<El>, a_has_tool: &mut bool,
                   a_turns: &[String],
                   ck_by_turn: &HashMap<String, Value>, ck_placed: &mut HashSet<String>,
                   turn_stats: &Value, a_ts_min: f64, a_ts_max: f64,
                   cur_turn_ts: f64, running_turn0: &str| {
        let Some(ael) = a.clone() else { return };
        let ck = a_turns.iter().rev().map(|t| {
            if t == running_turn0 { None } else { ck_by_turn.get(t).cloned() }
        }).find(|x| x.is_some()).flatten();
        if let Some(ck) = ck {
            ck_placed.insert(vstr(&ck, "turn"));
            if let Some(bar) = crate::chat_msg::build_change_bar(&ck, &state::conv_id()) {
                if let Some(ab) = ab { dom::append(ab, &bar); }
            }
        }
        let _ = ael.set_attribute("data-tsmin", &a_ts_min.to_string());
        let _ = ael.set_attribute("data-tsmax", &a_ts_max.to_string());
        if cur_turn_ts > 0.0 {
            let _ = ael.set_attribute("data-turnts", &cur_turn_ts.to_string());
        }
        if !a_turns.is_empty() {
            let _ = ael.set_attribute("data-turns", &a_turns.join(","));
        }
        let st = a_turns.iter().rev().map(|x| vget(turn_stats, x)).find(|x| truthy(x));
        if let Some(st) = st { crate::chat_msg::attach_turn_stats(&ael, &st); }
        crate::chat_msg::set_acts(&ael, true);
        *a = None; *ab = None; *a_has_tool = false;
    };

    for m in &msgs {
        let role = vstr(m, "role");
        let hidden = vbool(m, "hidden", false);
        let created = vnum(m, "created_at", a_ts);
        if a_ts == 0.0 { a_ts = created; }

        if hidden {
            let parts = norm_parts(m.get("parts").unwrap_or(&Value::Null));
            let tx0 = parts_text(&parts, "text");
            let first = tx0.split('\n').next().unwrap_or("");
            let line = first.replace('`', "").replace('*', "").trim_end_matches('。').trim().to_string();
            a = None; ab = None; a_has_tool = false;

            if tx0.contains("<task-notification>") {
                let exit = extract_exit_code(&tx0).unwrap_or(0.0);
                let dur = extract_after_dur(&tx0).unwrap_or_default();
                let wl = dom::create("div");
                dom::add_cls(&wl, "sysnote");
                dom::text(&wl, &crate::chat_msg::bg_note_text(exit, &dur));
                if let Some(f) = feed() { dom::append(&f, &wl); }
                continue;
            }
            if line.contains("已完成工作") {
                let wl = dom::create("div");
                dom::add_cls(&wl, "wakeline");
                let text = if line.is_empty() {
                    if crate::settings::s().lang == "zh" { "子代理已完成工作".to_string() } else { "Subagent finished".to_string() }
                } else { line.clone() };
                dom::text(&wl, &text);
                if let Some(f) = feed() { dom::append(&f, &wl); }
            }
            continue;
        }

        let parts = norm_parts(m.get("parts").unwrap_or(&Value::Null));
        let results: Vec<&Part> = parts.iter().filter(|p| p.k == "result").collect();
        let texts: Vec<&Part> = parts.iter().filter(|p| p.k == "text").collect();

        if role == "user" {
            let files: Vec<Value> = parts.iter().filter(|p| p.k == "file").map(|f| {
                let name = f.name.clone();
                let rel = f.path.clone();
                let is_img = img_ext_re_test(&name) || img_ext_re_test(&rel);
                let url = if is_img && !rel.is_empty() {
                    Some(format!("/api/fs/raw?path={}", encode_uri(&rel)))
                } else { None };
                serde_json::json!({
                    "name": name, "path": f.path, "size": f.size, "url": url,
                    "kind": if is_img { "image" } else { "file" },
                })
            }).collect();
            let shown: Vec<String> = texts.iter().map(|p| p.text.clone())
                .filter(|t| !t.trim_start().starts_with("The user attached the following files:"))
                .collect();

            if files.is_empty() && shown.len() == 1 && shown[0].trim_start().starts_with("[context compacted") {
                close_a(&mut a, &mut ab, &mut a_has_tool, &a_turns, &ck_by_turn, &mut ck_placed, &turn_stats,
                    a_ts_min, a_ts_max, cur_turn_ts, &running_turn0);
                let raw = shown[0].trim().to_string();
                let first_line = raw.split('\n').next().unwrap_or("").to_string();
                let mg = older_msg_count(&first_line);
                let cmp_text = if crate::settings::s().lang == "zh" {
                    let n = mg.map(|n| format!("{} 条较早消息", n)).unwrap_or_else(|| "历史".into());
                    format!("上下文已压缩 · {}已折叠为摘要", n)
                } else {
                    first_line.trim_matches(|c: char| c == '[' || c == ']').to_string()
                };
                let cmeta = compactions.iter()
                    .find(|c| vstr(c, "created_at") == vstr(m, "created_at"))
                    .cloned().unwrap_or(Value::Null);
                let body = raw.split('\n').skip(1).collect::<Vec<_>>().join("\n")
                    .replace(&suffix_after_summary(), "")
                    .replace(&suffix_continue(), "")
                    .trim().to_string();
                let entry = crate::sidebar::cmp_entry_el(&cmp_text, Some(&cmeta), id, &cmp_ctx);
                dom::text(&entry.body, &body);
                if let Some(g) = entry.group { dom::append(&feed_body(), &g); }
                dom::append(&feed_body(), &entry.det);
                continue;
            }

            if !shown.is_empty() || !files.is_empty() {
                close_a(&mut a, &mut ab, &mut a_has_tool, &a_turns, &ck_by_turn, &mut ck_placed, &turn_stats,
                    a_ts_min, a_ts_max, cur_turn_ts, &running_turn0);
                if created > 0.0 { cur_turn_ts = created; }
                let q = shown.join("\n\n");
                crate::chat_msg::u_msg(&q, None, &files, None, false);
            }

            let displays = varr(m, "displays");
            for (i, r) in results.iter().enumerate() {
                let display = displays.get(i).cloned()
                    .unwrap_or_else(|| serde_json::json!({"kind": "plain", "text": r.text}));
                let mut card = card_by_id.get(&r.id).cloned();
                if card.is_none() {
                    let host = ensure_a(&mut a, &mut ab, a_ts, &mut a_has_tool, &mut a_turns, &mut a_ts_min, &mut a_ts_max).unwrap_or_else(feed_body);
                    card = Some(crate::tools_ui::tool_card(&host, &r.id, "tool", ""));
                    if let Some(c) = &card { crate::tools_ui::set_tool_el(&r.id, c.clone()); }
                }
                if let Some(card) = &card {
                    let title = dom::qs_in(card, ".fi b").map(|b| dom::get_text(&b)).unwrap_or_default();
                    crate::tools_ui::fill_tool_card(card, &display, !r.error, &title, false);
                    if let Some(pa) = &pending_ask { if pa.call_id == r.id { pending_ask = None; } }
                }
            }
            if !results.is_empty() && a.is_some() {
                let t = if created > 0.0 { created } else { a_ts };
                a_ts_min = a_ts_min.min(t);
                a_ts_max = a_ts_max.max(t);
            }
            continue;
        }

        let t = if created > 0.0 { created } else { a_ts };
        a_ts_min = a_ts_min.min(t);
        a_ts_max = a_ts_max.max(t);

        let s = crate::settings::s();
        for p in &parts {
            if p.k == "think" {
                if !s.think { continue; }
                if !s.tool_think && a_has_tool { continue; }
                let th = dom::create("div");
                dom::add_cls(&th, "th");
                dom::html(&th, &format!("{}{}",
                    icons::think_head_html("<span class=\"tht\"></span>"),
                    "<div class=\"thb\"><div class=\"thbody\"></div></div>"));
                crate::chat_queue::bind_think(&th);
                if let Some(h) = dom::qs_in(&th, ".thh .tht") {
                    dom::text(&h, &crate::chat_msg::think_label(p.ms));
                }
                if let Some(b) = dom::qs_in(&th, ".thbody") { dom::text(&b, &p.text); }
                crate::chat_queue::fit_think(&th);
                if let Some(host) = ensure_a(&mut a, &mut ab, a_ts, &mut a_has_tool, &mut a_turns, &mut a_ts_min, &mut a_ts_max) { dom::append(&host, &th); }
            } else if p.k == "tool" {
                a_has_tool = true;
                let host = ensure_a(&mut a, &mut ab, a_ts, &mut a_has_tool, &mut a_turns, &mut a_ts_min, &mut a_ts_max).unwrap_or_else(feed_body);
                let title = crate::session_ops::tool_desc(&p.name, &p.args);
                let card = crate::tools_ui::tool_card(&host, &p.id, &p.name, &title);
                let _ = card.set_attribute("data-args", &p.args.to_string());
                crate::tools_ui::show_args_body(&card, "");
                crate::tools_ui::set_tool_el(&p.id, card.clone());

                if p.name == "ask_user" {
                    let q = vstr(&p.args, "question").trim().to_string();
                    if !q.is_empty() {
                        let opts = p.args.get("options").cloned().unwrap_or(Value::Array(vec![]));
                        let ask_display = serde_json::json!({"kind": "ask", "question": q, "options": opts});
                        crate::tools_ui::fill_tool_card(&card, &ask_display, true,
                            &crate::session_ops::tool_desc("ask_user", &p.args), false);
                        dom::add_cls(&card, "collapsed");
                        if let Some(tx) = dom::qs_in(&card, ".st-tx") {
                            dom::text(&tx, &i18n::t("q_wait"));
                        }
                        pending_ask = Some(PendingAsk { call_id: p.id.clone(), question: q, options: opts, card });
                    }
                }
            } else if p.k == "text" {
                if let Some(host) = ensure_a(&mut a, &mut ab, a_ts, &mut a_has_tool, &mut a_turns, &mut a_ts_min, &mut a_ts_max) {
                    crate::md::render_blocks(&host, &p.text);
                }
            }
        }

        let turn = m.get("turn").cloned().unwrap_or(Value::Null);
        if !turn.is_null() {
            let t = crate::util::to_str(&turn);
            if !t.is_empty() { a_turns.push(t); }
        }
    }

    close_a(&mut a, &mut ab, &mut a_has_tool, &a_turns, &ck_by_turn, &mut ck_placed, &turn_stats,
        a_ts_min, a_ts_max, cur_turn_ts, &running_turn0);

    // 已完成轮次盖「已工作 x 秒」并折叠过程；最后一轮若还在跑留给 running 分支。
    let r_early = crate::chat_run::inflight(id)
        || matches!(crate::chat_queue::shadow_get(id), Some(sh) if !sh.ended);
    let bubs: Vec<El> = dom::qsa_in(&feed_body(), ":scope > .a");
    for (i, b) in bubs.iter().enumerate() {
        if i == bubs.len() - 1 && r_early { continue; }
        crate::sidebar::finish_turn_bubble(b, None);
    }

    // 旧数据兜底：按气泡消息时间范围挂载检查点摘要条。
    for ck in &ck_fallback {
        let turn = vstr(ck, "turn");
        if ck_placed.contains(&turn) || turn.is_empty() || turn == running_turn0 { continue; }
        let tol = 1000.0;
        let ts = vnum(ck, "ts", 0.0);
        let bub = dom::children(&feed_body()).into_iter().rev().find(|el| {
            dom::has_cls(el, "a") && vnum_attr(el, "tsmin") - tol <= ts && ts <= vnum_attr(el, "tsmax") + tol
        });
        if let Some(bub) = bub {
            ck_placed.insert(turn);
            if let Some(bar) = crate::chat_msg::build_change_bar(ck, &state::conv_id()) {
                if let Some(ab) = dom::qs_in(&bub, ".ab") { dom::append(&ab, &bar); }
            }
        }
    }

    // 已落库工具卡登记到全局映射（legacy 12517）。
    crate::tools_ui::clear_tool_els();
    for (k, v) in card_by_id { crate::tools_ui::set_tool_el(&k, v); }

    // 别的会话里跑完、现在才切回来：补定格计时条与隐藏时间戳。
    if !crate::chat_run::inflight(id) {
        if let Some(done) = crate::chat_run::done_turns_get(id) {
            let bubbles = dom::qsa_in(&feed_body(), ":scope > .a");
            let hit = bubbles.last().cloned();
            if let Some(hit) = hit {
                let turns: Vec<String> = dom::data(&hit, "turns").split(',')
                    .filter(|s| !s.is_empty()).map(|s| s.to_string()).collect();
                let done_tid = vstr(&done, "turnId");
                if done_tid.is_empty() || turns.is_empty() || turns.contains(&done_tid) {
                    crate::sidebar::apply_done_turn(&hit, &done);
                }
            }
        }
    }

    if let Some(f) = feed() { dom::rm_cls(&f, "fo"); }
    if let Some(t) = dom::by_id("ttl") { dom::rm_cls(&t, "fo"); }
    if let Some(c) = chat_el() { dom::set_scroll_top(&c, dom::scroll_height(&c)); }
    crate::settings::apply(true);
    let _ = crate::chat_run::refresh_goal_badge().await;

    restamp().await;
    // 历史会话遥测回填底部状态栏（workspace.rs 仍是 stub，缺口见汇报）。
    fold_early_turns();

    // restamp 之后还有多次 await 与 DOM 写入：再验一次代际（legacy 12553–12555）。
    if my != open_tok() || state::gen_now() != gen + 1 { return Ok(()); }

    // 从搜索结果跳进来：滚动到命中消息并高亮。
    if let Some(focus) = focus_msg {
        let by_mi = || dom::qsa("[data-mi]").into_iter().find(|n| dom::data(n, "mi") == focus);
        let mut hit = by_mi();
        if hit.is_none() && matches!(fold(), Some(f) if f.box_el.as_ref().map(|b| b.is_connected()).unwrap_or(false)) {
            expand_folded();
            hit = by_mi();
        }
        if let Some(hit) = hit {
            dom::scroll_into_view(&hit, "center");
            dom::add_cls(&hit, "flash");
            let h = hit.clone();
            dom::set_timeout(1600, move || { dom::rm_cls(&h, "flash"); });
        }
    }

    let sh = crate::chat_queue::shadow_get(id);
    if let Some(sh) = &sh {
        let mut sh_val = serde_json::json!({
            "text": sh.text, "events": sh.events, "ended": sh.ended, "persisted": sh.persisted,
        });
        crate::sidebar::drop_persisted_shadow(&Value::Array(msgs.clone()), &mut sh_val);
    }
    let running = crate::chat_run::inflight(id)
        || matches!(&sh, Some(s) if !s.ended);

    if running {
        state::set_busy(true);
        crate::chat_run::sig_arm();
        crate::chat_run::sync();

        let as_run = dom::qsa_in(&feed_body(), ":scope > .a");
        let last_a = as_run.last().cloned();
        let last = msgs.last().cloned().unwrap_or(Value::Null);
        let last_parts = norm_parts(last.get("parts").unwrap_or(&Value::Null));
        let last_new_user = vstr(&last, "role") == "user" && last_parts.iter().any(|p| p.k == "text");
        let saw_stored = !last_new_user
            && last_a.as_ref().map(|a| dom::qs_in(a, ".ec").is_some()).unwrap_or(false);
        crate::chat_run::set_turn_saw_tool(saw_stored);
        let live = matches!(&sh, Some(s) if !s.events.is_empty() || !s.text.trim().is_empty());
        let last_asst_or_result = vstr(&last, "role") == "assistant"
            || (vstr(&last, "role") == "user" && last_parts.iter().any(|p| p.k == "result"));
        let last_turn = vstr(&last, "turn");
        let bubble_turns: Vec<String> = last_a.as_ref()
            .map(|a| dom::data(a, "turns").split(',').filter(|s| !s.is_empty()).map(|s| s.to_string()).collect())
            .unwrap_or_default();
        let same_inflight_turn = running_turn0.is_empty() || last_turn.is_empty()
            || last_turn == running_turn0 || bubble_turns.contains(&running_turn0);
        let can_reuse = last_a.is_some() && !last.is_null() && last_asst_or_result && (!live || same_inflight_turn);

        if can_reuse {
            let cur_a = last_a.clone().unwrap();
            crate::chat_run::set_cur_a(Some(cur_a.clone()));
            crate::chat_run::set_cur_text("");
            crate::chat_run::set_cur_stream(None);
            crate::chat_run::set_cur_think_el(None);
            crate::chat_run::turn_t0_set(id, dom::now_ms());
            crate::sidebar::ensure_work_bar(&cur_a);
            crate::chat_msg::wk_resume_(&cur_a);
            crate::chat_msg::set_acts(&cur_a, false);
            if let Some(ts) = dom::qs_in(&cur_a, ".ts") { dom::add_cls(&ts, "hide"); }
        } else {
            crate::chat_queue::start_turn_ui();
            if let Some(cur_a) = crate::chat_run::cur_a() { crate::chat_msg::wk_resume_(&cur_a); }
            crate::chat_run::set_turn_saw_tool(saw_stored);
            if as_run.len() > 1 {
                if let Some(prev) = as_run.get(as_run.len() - 2) { crate::chat_msg::set_acts(prev, false); }
            }
        }

        // 先按序重放在途事件：思考块与工具卡必须回到原位。
        if let Some(sh) = &sh {
            for e in &sh.events { crate::events::replay_event(e.clone()); }
        }

        // 在途正文作为已提交块直接渲染（不逐字动画）。
        let need = match &sh { Some(s) => s.text.trim().to_string(), None => String::new() };
        if !need.is_empty() {
            if let Ok(msgs2) = api::get(&format!("/sessions/{}/messages?ui=1", id)).await {
                if my != open_tok() || state::gen_now() != gen + 1 { return Ok(()); }
                let flat = varr(&msgs2, "messages").iter()
                    .filter(|m| vstr(m, "role") == "assistant")
                    .map(|m| parts_text(&norm_parts(m.get("parts").unwrap_or(&Value::Null)), "text"))
                    .collect::<Vec<_>>().join("\n\n").replace(char::is_whitespace, " ");
                let need_norm = need.trim().replace(char::is_whitespace, " ");
                let mut need2 = need.clone();
                if !need_norm.is_empty() && flat.contains(&need_norm) {
                    need2 = String::new();
                } else if !need_norm.is_empty() {
                    let mut k = flat.len().min(need_norm.len());
                    while k > 0 && !flat.ends_with(&need_norm[..k]) { k -= 1; }
                    if k > 0 { need2 = slice_after_normalized_prefix(&need, k); }
                }
                if !need2.trim().is_empty() {
                    if my != open_tok() || state::gen_now() != gen + 1 { return Ok(()); }
                    if let Some(cur_a) = crate::chat_run::cur_a() {
                        crate::chat_run::set_cur_stream(None);
                        if let Some(ab) = dom::qs_in(&cur_a, ".ab") {
                            crate::md::render_blocks(&ab, &need2);
                        }
                        let cur_text = crate::chat_run::cur_text();
                        crate::chat_run::set_cur_text(&format!("{}{}", cur_text, need2));
                        crate::stream::follow();
                    }
                }
            }
        }
        crate::chat_queue::shadow_del(id);
        crate::events::start_turn_probe();

        // 切回来时 ask_user 还在等回答：重新接管到底部输入框（open_ask_surface 内部按 callId 去重）。
        if let Some(pa) = pending_ask {
            let call = serde_json::json!({
                "callId": pa.call_id, "question": pa.question, "options": pa.options,
            });
            crate::chat_perm::open_ask_surface(&call, &pa.card);
        }
    } else if let Some(sh) = &sh {
        // 后台已收尾：只补没落库的尾巴，不恢复停止键与计时条。
        let mut need = sh.text.trim().to_string();
        if !need.is_empty() {
            if let Ok(msgs) = api::get(&format!("/sessions/{}/messages?ui=1", id)).await {
                if my != open_tok() || state::gen_now() != gen + 1 { return Ok(()); }
                let flat = varr(&msgs, "messages").iter()
                    .filter(|m| vstr(m, "role") == "assistant")
                    .map(|m| parts_text(&norm_parts(m.get("parts").unwrap_or(&Value::Null)), "text"))
                    .collect::<Vec<_>>().join("\n\n").replace(char::is_whitespace, " ");
                let need_norm = need.trim().replace(char::is_whitespace, " ");
                if !need_norm.is_empty() && flat.contains(&need_norm) { need = String::new(); }
            }
        }
        if !need.is_empty() {
            if my != open_tok() || state::gen_now() != gen + 1 { return Ok(()); }
            let as_done = dom::qsa_in(&feed_body(), ":scope > .a");
            if let Some(a_done) = as_done.last() {
                if let Some(ab) = dom::qs_in(a_done, ".ab") { crate::md::render_blocks(&ab, &need); }
            }
        }
        crate::chat_queue::shadow_del(id);
    }

    // 兜底：openSession 期间轮次恰好收尾，上面按「在途」跳过的气泡补定格/折叠。
    if !running && !crate::chat_run::inflight(id) {
        let bubs2 = dom::qsa_in(&feed_body(), ":scope > .a");
        let cur_a = crate::chat_run::cur_a();
        let dn = crate::chat_run::done_turns_get(id);
        for b in &bubs2 {
            if let Some(ca) = &cur_a { if b == ca { continue; } }
            let done_cls = dom::qs_in(b, ".wktop.done").is_some();
            if !done_cls {
                let ms = dn.as_ref().and_then(|d| d.get("ms").and_then(|x| x.as_f64()));
                crate::sidebar::finish_turn_bubble(b, ms);
            }
        }
    }

    // 上面按在途跳过的那一轮若已收尾，补挂变更条（turnId 精确定位）。
    let dn2 = crate::chat_run::done_turns_get(id);
    if !running_turn0.is_empty() {
        if let Some(dn2) = &dn2 {
            let tid = vstr(dn2, "turnId");
            if tid == running_turn0 {
                let exists = dom::qsa(".chgbar").iter().any(|b| dom::data(b, "turn") == tid);
                if !exists {
                    let bubs3 = dom::qsa_in(&feed_body(), ":scope > .a");
                    if let Some(last_b) = bubs3.last() {
                        let turns: Vec<String> = dom::data(last_b, "turns").split(',')
                            .filter(|s| !s.is_empty()).map(|s| s.to_string()).collect();
                        if turns.contains(&tid) {
                            crate::chat_msg::attach_change_bar(last_b, &state::conv_id(), state::gen_now(), &tid);
                        }
                    }
                }
            }
        }
    }

    // 队列与全局待办互不依赖，并行拉取。
    crate::api::join_unit(
        crate::chat_queue::q_load(),
        crate::events::restore_pending(),
    ).await;
    Ok(())
}

// ---------------------------------------------------------------------------
// restamp
// ---------------------------------------------------------------------------

/// Re-derive store indices of every rendered message (legacy `restamp`).
pub async fn restamp() {
    let Some(cv) = state::conv() else { return };
    let sid = vstr(&cv, "id");
    if sid.is_empty() { return; }
    let gen = state::gen_now();
    let msgs = match api::get(&format!("/sessions/{}/messages", sid)).await {
        Ok(v) => v, Err(_) => return,
    };
    if state::gen_now() != gen { return; }
    let still = match state::conv() { Some(c) => vstr(&c, "id") == sid, None => false };
    if !still { return; }
    let Some(f) = feed() else { return };

    let nodes: Vec<El> = dom::children(&f)
        .into_iter().filter(|n| dom::has_cls(n, "u") || dom::has_cls(n, "a")).collect();
    for n in &nodes {
        for k in ["mi", "miEnd", "raw"] {
            dom::rm_attr(n, &format!("data-{}", k));
        }
    }
    let light = |n: &El| {
        for b in dom::qsa_in(n, ".ib.off") { dom::rm_cls(&b, "off"); }
    };

    let i_start = match fold() {
        Some(f) if f.box_el.as_ref().map(|b| b.is_connected()).unwrap_or(false) => f.msg_end as usize,
        _ => 0,
    };

    let arr = varr(&msgs, "messages");
    let mut ni = 0usize;
    for i in i_start..arr.len() {
        if ni >= nodes.len() { break; }
        let m = &arr[i];
        if vbool(m, "hidden", false) { continue; }
        let parts = norm_parts(m.get("parts").unwrap_or(&Value::Null));
        let parts_v: Value = Value::Array(parts.iter()
            .map(|p| serde_json::json!({"k": p.k, "text": p.text})).collect());
        if vstr(m, "role") == "user" && crate::sidebar::is_compact_summary_parts(&parts_v) { continue; }
        let tx: Vec<&Part> = parts.iter().filter(|p| p.k == "text").collect();

        if vstr(m, "role") == "user" && !tx.is_empty() {
            while ni < nodes.len() && !dom::has_cls(&nodes[ni], "u") { ni += 1; }
            if ni >= nodes.len() { break; }
            let node = &nodes[ni];
            dom::set_data(node, "mi", &i.to_string());
            dom::set_data(node, "miEnd", &(i + 1).to_string());
            let raw = tx.iter().map(|p| p.text.clone())
                .filter(|t| !t.trim_start().starts_with("The user attached the following files:"))
                .collect::<Vec<_>>().join("\n\n");
            dom::set_data(node, "raw", &raw);
            light(node);
            ni += 1;
        } else {
            let Some(node) = nodes.get(ni) else { break };
            if !dom::has_cls(node, "a") { break; }
            if dom::data(node, "mi").is_empty() {
                dom::set_data(node, "mi", &i.to_string());
                dom::set_data(node, "raw", "");
            }
            dom::set_data(node, "miEnd", &(i + 1).to_string());
            light(node);
            if vstr(m, "role") == "assistant" && !tx.is_empty() {
                let add = tx.iter().map(|p| p.text.as_str()).collect::<Vec<_>>().join("\n\n");
                let raw = dom::data(node, "raw");
                let raw = if raw.is_empty() { add } else { format!("{}\n\n{}", raw, add) };
                dom::set_data(node, "raw", &raw);
            }
        }
    }

    // 折叠前缀与存储脱节：展开全量重新配对一次（只在一个节点都没配上时触发）。
    if i_start > 0
        && matches!(fold(), Some(f) if f.box_el.as_ref().map(|b| b.is_connected()).unwrap_or(false))
        && !nodes.is_empty()
        && !nodes.iter().any(|n| !dom::data(n, "mi").is_empty())
    {
        expand_folded();
        let _ = Box::pin(restamp()).await;
        return;
    }

    for n in &nodes {
        if dom::data(n, "mi").is_empty() { continue; }
        if let Some(ac) = dom::qs_in(n, ".acts") { dom::add_cls(&ac, "show"); }
        for b in dom::qsa_in(n, ".acts .ib.off") { dom::rm_cls(&b, "off"); }
    }
    crate::sidebar::tidy_turn_footers();
}

// ---------------------------------------------------------------------------
// foldEarlyTurns / expandFolded / discardFold
// ---------------------------------------------------------------------------

/// 长会话折叠：只保留最近 FOLD_KEEP_TURNS 轮，更早的收进占位条（legacy `foldEarlyTurns`）。
pub fn fold_early_turns() {
    let Some(f) = feed() else { return };
    if matches!(fold(), Some(f) if f.box_el.as_ref().map(|b| b.is_connected()).unwrap_or(false)) { return; }
    let kids = dom::children(&f);
    let user_idx: Vec<usize> = kids.iter().enumerate()
        .filter(|(_, n)| dom::has_cls(n, "u")).map(|(i, _)| i).collect();
    if user_idx.len() <= FOLD_KEEP_TURNS { return; }
    let cut = user_idx[user_idx.len() - FOLD_KEEP_TURNS];
    if cut <= 0 { return; }
    let hidden: Vec<El> = kids[..cut].to_vec();
    if hidden.is_empty() { return; }
    let est: f64 = hidden.iter().map(|n| offset_height(n)).sum();

    let mut items: Vec<FoldItem> = Vec::new();
    for u in &hidden {
        if !dom::has_cls(u, "u") { continue; }
        let mut a: Option<El> = None;
        let mut n2 = dom::next_sibling(u);
        while let Some(cur) = n2 {
            if dom::has_cls(&cur, "u") { break; }
            if dom::has_cls(&cur, "a") { a = Some(cur.clone()); }
            n2 = dom::next_sibling(&cur);
        }
        items.push(FoldItem { el: Some(u.clone()), a, folded: true });
    }

    let box_el = dom::create("div");
    dom::add_cls(&box_el, "foldsent");
    let n = user_idx.len() - FOLD_KEEP_TURNS;
    let label = tf("fold_early", &[("n", &n.to_string())]);
    dom::html(&box_el, &format!("<button class=\"btn\">{}</button>", esc(&label)));
    if est > 0.0 {
        dom::style(&box_el, "min-height", &format!("{}px", est.min(240.0) as i32));
    }
    if let Some(first) = hidden.first() { insert_before(&f, &box_el, Some(first)); }
    for n2 in &hidden { dom::remove(n2); }
    if let Some(btn) = dom::qs_in(&box_el, "button") {
        let btn = btn.clone();
        dom::on_click0(&btn, move || { expand_folded(); });
    }
    let msg_end = hidden.iter().map(|n| vnum_attr(n, "miend")).fold(0.0f64, f64::max);
    set_fold(Some(FoldState { box_el: Some(box_el), hidden, items, msg_end }));
    crate::tnav::tnav_schedule();
}

/// 展开折叠：按原序插回早期轮次，重压工具运行组并重建轨道（legacy `expandFolded`）。
pub fn expand_folded() -> bool {
    let Some(f) = fold() else { set_fold(None); return false; };
    let connected = f.box_el.as_ref().map(|b| b.is_connected()).unwrap_or(false);
    if !connected { set_fold(None); return false; }
    let box_el = f.box_el.clone().unwrap();
    let hidden = f.hidden.clone();
    set_fold(None);
    for n2 in &hidden { insert_before(&box_el, n2, None); }
    dom::remove(&box_el);
    for n2 in &hidden {
        if dom::has_cls(n2, "a") {
            if let Some(ab) = dom::qs_in(n2, ".ab") { let _ = crate::chat_msg::compact_tool_runs(&ab); }
        }
    }
    crate::sidebar::tidy_turn_footers();
    crate::tnav::tnav_schedule();
    true
}

/// 丢弃折叠持有的节点引用：切走会话 / 清空对话时调用（legacy `discardFold`）。
pub fn discard_fold() { set_fold(None); }

// ---------------------------------------------------------------------------
// reconcileTail
// ---------------------------------------------------------------------------

/// turn.end 兜底：以存储为准重渲染最后一个助手气泡缺失的尾巴（legacy `reconcileTail`）。
pub async fn reconcile_tail() {
    let Some(cv) = state::conv() else { return };
    let sid = vstr(&cv, "id");
    if sid.is_empty() { return; }
    let gen = state::gen_now();
    let msgs = match api::get(&format!("/sessions/{}/messages", sid)).await {
        Ok(v) => v, Err(_) => return,
    };
    if state::gen_now() != gen { return; }
    let still = match state::conv() { Some(c) => vstr(&c, "id") == sid, None => false };
    if !still { return; }

    let mut txts: Vec<String> = Vec::new();
    for m in varr(&msgs, "messages").iter().rev() {
        let parts = norm_parts(m.get("parts").unwrap_or(&Value::Null));
        if vstr(m, "role") == "user" {
            if parts.iter().any(|p| p.k == "text") { break; }
            continue;
        }
        let t = parts_text(&parts, "text");
        if t.trim().is_empty() { continue; }
        txts.insert(0, t);
    }
    let want = txts.join("\n\n");
    let Some(f) = feed() else { return };
    let as_ = dom::qsa_in(&f, ":scope > .a");
    let Some(last_a) = as_.last() else { return };
    if want.trim().is_empty() { return; }
    let Some(ab) = dom::qs_in(last_a, ".ab") else { return };

    let is_proc = |k: &El| {
        dom::has_cls(k, "ec") || dom::has_cls(k, "th") || dom::has_cls(k, "tgrp")
            || dom::has_cls(k, "tfold") || dom::has_cls(k, "chgbar") || inline_color(k)
    };
    let body_nodes: Vec<El> = dom::children(&ab).into_iter().filter(|k| !is_proc(k)).collect();

    let norm = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let shown_raw = body_nodes.iter().map(|k| dom::get_text(k)).collect::<Vec<_>>().join("\n\n");
    let shown = norm(&shown_raw);
    let ideal = norm(&want);

    if shown.is_empty() {
        let tf = dom::qs_in(&ab, ":scope > .tfold");
        if let Some(tf) = &tf {
            if norm(&dom::get_text(tf)).contains(&ideal) { return; }
        }
        crate::md::render_blocks(&ab, &want);
        return;
    }
    if shown == ideal { return; }
    if !ideal.starts_with(&shown) { return; }
    let tail = slice_after_normalized_prefix(&want, shown.len()).trim().to_string();
    if tail.is_empty() { return; }
    let holder = dom::create("div");
    dom::add_cls(&holder, "mblk");
    crate::md::render_blocks(&holder, &tail);
    let anchor = body_nodes.last().cloned();
    if let Some(anchor) = anchor {
        let parent = anchor.parent_element();
        if parent.as_ref() == Some(&ab) {
            let mut n = anchor;
            while let Some(moved) = dom::first_child(&holder) {
                if let Some(p) = n.parent_node() { let _ = p.insert_before(&moved, Some(&n)); }
                n = moved;
            }
        } else {
            crate::md::render_blocks(&ab, &tail);
        }
    }
}

// ---------------------------------------------------------------------------
// sliceAfterNormalizedPrefix
// ---------------------------------------------------------------------------

/// 在 `raw` 里找到「按空白归一化后长度为 n」的位置，返回其后的原始文本（legacy `sliceAfterNormalizedPrefix`）。
pub fn slice_after_normalized_prefix(raw: &str, n: usize) -> String {
    let chars: Vec<char> = raw.chars().collect();
    let mut count = 0usize;
    let mut i = 0usize;
    while i < chars.len() && chars[i].is_whitespace() { i += 1; }
    while i < chars.len() && count < n {
        if chars[i].is_whitespace() {
            while i < chars.len() && chars[i].is_whitespace() { i += 1; }
            count += 1;
        } else {
            i += 1;
            count += 1;
        }
    }
    chars[i..].iter().collect()
}

// ---------------------------------------------------------------------------
// small helpers
// ---------------------------------------------------------------------------

fn offset_height(el: &El) -> f64 {
    js_sys::Reflect::get(el, &JsValue::from_str("offsetHeight"))
        .ok().and_then(|v| v.as_f64()).unwrap_or(0.0)
}

fn vnum_attr(el: &El, key: &str) -> f64 {
    dom::data(el, key).parse::<f64>().unwrap_or(0.0)
}

fn inline_color(el: &El) -> bool {
    el.get_attribute("style").map(|s| s.contains("color:")).unwrap_or(false)
}

fn encode_uri(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            'A'..='Z' | 'a'..='z' | '0'..='9' | '-' | '_' | '.' | '~' => out.push(c),
            _ => out.push_str(&format!("%{:02X}", c as u8)),
        }
    }
    out
}

fn img_ext_re_test(name: &str) -> bool {
    let lower = name.to_lowercase();
    let exts = ["png", "jpeg", "jpg", "gif", "webp", "bmp", "avif", "ico", "svg"];
    exts.iter().any(|e| lower.rsplit_once('.').map(|(_, x)| x == *e).unwrap_or(false))
}

fn extract_exit_code(text: &str) -> Option<f64> {
    let idx = text.find("exit code")?;
    let rest = &text[idx + "exit code".len()..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '-').collect();
    digits.parse::<f64>().ok()
}

fn extract_after_dur(text: &str) -> Option<String> {
    let idx = text.find("after ")?;
    let rest = &text[idx + "after ".len()..];
    let end = rest.find('s').unwrap_or(rest.len());
    Some(rest[..end + 1].to_string())
}

fn older_msg_count(line: &str) -> Option<usize> {
    let idx = line.find("the ")?;
    let rest = &line[idx + 4..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<usize>().ok()
}

fn suffix_after_summary() -> String {
    "\n\nThe messages after this summary are the most recent messages".to_string()
}

fn suffix_continue() -> String {
    "\n\nContinue the conversation from where it left off".to_string()
}

pub fn init() {}

