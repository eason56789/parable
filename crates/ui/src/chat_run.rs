//! Chat run / send / stop chain plus `/compact` `/goal` `/status` commands,
//! plugin / skill command registries, clipboard copy and follow-scroll state.
//!
//! Port of legacy-js.txt 9032–9754:
//! `sync` `restorePendingEdit` `run` `syncSkillCmds` `loadSkillCmds`
//! `applyPluginStyles` `loadPluginCmds` `runCompact` `clearConv` `runStatus`
//! `goalStatusLabel` `runGoal` `refreshGoalBadge` `stopTurn` `freezeStream`
//! `send` `copyText` `collapseGone` (follow-scroll `stick`/`follow` migrated
//! here because `stream::follow()` delegates back to this module).

use crate::api;
use crate::dom::{self, El};
use crate::i18n;
use crate::settings;
use crate::state;
use crate::stream::{self, StreamRc};
use crate::ui_kit;
use crate::util::{no_emoji, to_str, vbool, vget, vnum, vstr, varr};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

// ---------------------------------------------------------------------------
// Module-local state (legacy top-level `let`).
// ---------------------------------------------------------------------------

crate::gcell!(pub cur_a: Option<El> = None);
crate::gcell!(pub cur_stream: Option<StreamRc> = None);
crate::gcell!(pub cur_think_el: Option<El> = None);
crate::gcell!(pub think_start: f64 = 0.0);
crate::gcell!(pub cur_text_v: String = String::new());
crate::gcell!(pub turn_saw_tool: bool = false);
crate::gcell!(pub turn_saw_error: bool = false);
crate::gcell!(pub expect_bubble: bool = false);
crate::gcell!(pub awaiting_session: bool = false);
crate::gcell!(pub pending_sid_v: String = String::new());
crate::gcell!(pub sig: Option<Rc<stream::Sig>> = None);
crate::gcell!(pub sig_mute: bool = false);
crate::gcell!(pub pending_interrupt: bool = false);
/// Bumped by every `sig_arm()` (i.e. every new turn); lets a `/interrupt`
/// retry loop notice that a *different* turn has started in the meantime.
crate::gcell!(pub interrupt_epoch: u32 = 0);
crate::gcell!(pub run_starting: bool = false);
crate::gcell!(pub plugin_cmds: Vec<Value> = Vec::new());
crate::gcell!(pub skill_cmds: Vec<Value> = Vec::new());
crate::gcell!(pub compacting: bool = false);
crate::gcell!(pub goal_busy: bool = false);
crate::gcell!(pub stick: bool = true);
crate::gcell!(pub follow_pending: bool = false);
crate::gcell!(pub qheld: bool = false);
crate::gcell!(pub pending_edit: Option<PendingEdit> = None);
crate::gcell!(pub inflight_map: HashMap<String, bool> = HashMap::new());
crate::gcell!(pub inflight_turn: HashMap<String, String> = HashMap::new());
crate::gcell!(pub done_turns: HashMap<String, Value> = HashMap::new());
crate::gcell!(pub turn_t0: f64 = 0.0);
crate::gcell!(pub turn_t0_map: HashMap<String, f64> = HashMap::new());
crate::gcell!(pub wk_start: HashMap<String, f64> = HashMap::new());
crate::gcell!(pub touch_y: f64 = 0.0);

/// A user message that was detached locally for editing; the real DELETE
/// happens at send time (legacy `pendingEdit = { sid, gen, from, nodes, parent, anchor }`).
#[derive(Clone)]
pub struct PendingEdit {
    pub sid: String,
    pub gen: u32,
    pub from: Value,
    pub nodes: Vec<El>,
    pub parent: Option<El>,
    pub anchor: Option<El>,
}

// ---------------------------------------------------------------------------
// Accessors used by events.rs / msg_edit.rs / tnav.rs
// ---------------------------------------------------------------------------

/// Legacy `conv.pendingText` — text the first in-flight message holds for the
/// fallback binding on a lost `session.start`/`turn.start`.
pub fn pending_text() -> String {
    to_str(&state::conv_field("pendingText"))
}

pub fn cur_text() -> String {
    cur_text_v()
}
pub fn set_cur_text(v: impl Into<String>) {
    set_cur_text_v(v.into());
}
pub fn pending_sid() -> String {
    pending_sid_v()
}
pub fn set_pending_sid(v: &str) {
    set_pending_sid_v(v.to_string());
}
pub fn clear_pending_edit() {
    set_pending_edit(None);
}

pub fn push_cur_text(chunk: &str) {
    with_cur_text_v(|t| t.push_str(chunk));
}

// --- per-turn inflight bookkeeping maps ---

pub fn inflight(sid: &str) -> bool {
    inflight_map().get(sid).copied().unwrap_or(false)
}
pub fn set_inflight(sid: &str, v: bool) {
    with_inflight_map(|m| {
        m.insert(sid.to_string(), v);
    });
}
pub fn inflight_turn_set(sid: &str, v: String) {
    with_inflight_turn(|m| {
        m.insert(sid.to_string(), v);
    });
}
pub fn inflight_turn_get(sid: &str) -> Option<String> {
    inflight_turn().get(sid).cloned()
}
pub fn inflight_turn_del(sid: &str) {
    with_inflight_turn(|m| {
        m.remove(sid);
    });
}
pub fn done_turns_set(sid: &str, turn_id: String, ms: Option<f64>) {
    with_done_turns(|m| {
        m.insert(
            sid.to_string(),
            json!({ "turnId": turn_id, "ms": ms }),
        );
    });
}
pub fn done_turns_get(sid: &str) -> Option<Value> {
    done_turns().get(sid).cloned()
}
pub fn done_turns_del(sid: &str) {
    with_done_turns(|m| {
        m.remove(sid);
    });
}
pub fn turn_t0_set(sid: &str, v: f64) {
    with_turn_t0_map(|m| {
        m.insert(sid.to_string(), v);
    });
}
pub fn turn_t0_get(sid: &str) -> Option<f64> {
    turn_t0_map().get(sid).copied()
}
pub fn turn_t0_del(sid: &str) {
    with_turn_t0_map(|m| {
        m.remove(sid);
    });
}
pub fn wk_start_set(sid: &str, v: f64) {
    with_wk_start(|m| {
        m.insert(sid.to_string(), v);
    });
}
pub fn wk_start_get(sid: &str) -> Option<f64> {
    wk_start().get(sid).copied()
}
pub fn wk_start_del(sid: &str) {
    with_wk_start(|m| {
        m.remove(sid);
    });
}

// --- cancellation token ---

pub fn sig_arm() {
    with_interrupt_epoch(|e| *e = e.wrapping_add(1));
    if sig().is_none() {
        set_sig(Some(stream::Sig::new()));
    }
    with_sig(|s| {
        if let Some(s) = s {
            s.stop.set(false);
        }
    });
    set_sig_mute(false);
}

/// Ask the backend to cancel the running turn for `sid`.
///
/// The click can land before the harness has registered the turn in its
/// `running` table (e.g. while `POST /api/chat` is still validating the model),
/// in which case `/interrupt` answers `{interrupted:false}` and the turn would
/// keep generating behind a frozen "正在停止…" button. So retry a few times
/// (250 ms apart, ≤2 s) until the backend acknowledges, the turn is no longer
/// busy on our side, or a new turn has been armed.
pub async fn interrupt_retry(sid: &str) {
    let ep = interrupt_epoch();
    for attempt in 0..8u32 {
        if !state::busy() || interrupt_epoch() != ep {
            return;
        }
        if let Ok(r) = api::post("/interrupt", json!({ "session_id": sid })).await {
            if vget(&r, "interrupted").as_bool() == Some(true) {
                return;
            }
        }
        if attempt < 7 {
            crate::util::sleep(250).await;
        }
    }
}
pub fn sig_disarm_stop() {
    with_sig(|s| {
        if let Some(s) = s {
            s.stop.set(false);
        }
    });
}
pub fn sig_exists() -> bool {
    sig().is_some()
}
pub fn sig_stop() {
    with_sig(|s| {
        if let Some(s) = s {
            s.stop.set(true);
        }
    });
    set_sig_mute(true);
}

// ---------------------------------------------------------------------------
// Composer helpers
// ---------------------------------------------------------------------------

/// Re-sync the send/stop button from the current composer state.
pub fn sync() {
    let Some(sd) = dom::by_id("sd") else { return };
    let val = dom::by_id("ta")
        .map(|t| dom::val(&t).trim().to_string())
        .unwrap_or_default();
    let has = !val.is_empty() || !state::atts().is_empty();
    let stopping = state::busy() && sig_exists() && sig_mute();
    let stop = state::busy() && !has;
    dom::html(&sd, &crate::icons::ic(if stop { "stop" } else { "send" }));
    dom::cls(&sd, "stopping", stopping);
    let loading = state::atts().iter().any(|a| vbool(a, "loading", false));
    dom::set_disabled(&sd, (!stop && !has) || loading);
    let z = settings::s().lang == "zh";
    let title = if stopping {
        if z { "正在停止…" } else { "Stopping…" }
    } else if stop {
        if z { "终止本轮" } else { "Stop this turn" }
    } else {
        if z { "发送" } else { "Send" }
    };
    dom::attr(&sd, "title", title);
}

/// Auto-grow the composer textarea (legacy `fit()`).
pub fn fit() {
    let Some(ta) = dom::by_id("ta") else { return };
    dom::style(&ta, "height", "24px");
    let h = dom::scroll_height(&ta).min(200.0);
    dom::style(&ta, "height", &format!("{h}px"));
}

// ---------------------------------------------------------------------------
// Init: composer listeners + deferred skill/plugin command loads
// ---------------------------------------------------------------------------

pub fn init() {
    if let Some(ta) = dom::by_id("ta") {
        let t1 = ta.clone();
        dom::on_input(&ta, move |_v| {
            fit();
            sync();
            crate::cmdk::sl_render();
            crate::cmdk::at_update();
        });
        let t2 = ta.clone();
        dom::on_keydown(&ta, move |e| {
            // @ file reference overlay (voice module owns the state).
            if crate::cmdk::at_open() {
                crate::cmdk::at_key(&e);
                return;
            }
            // slash command overlay.
            if crate::cmdk::sl_open() {
                crate::cmdk::sl_key(&e);
                return;
            }
            if e.key() == "Escape" && pending_edit().is_some() {
                dom::prevent(&e);
                restore_pending_edit();
                if let Some(t) = dom::by_id("ta") {
                    dom::set_val(&t, "");
                }
                fit();
                sync();
                return;
            }
            if e.key() == "Enter" && !e.is_composing() {
                if settings::s().enter_mode == "ctrl" {
                    if (e.ctrl_key() || e.meta_key()) && !e.shift_key() {
                        dom::prevent(&e);
                        api::spawn(async move {
                            send("").await;
                        });
                    }
                    return;
                }
                if !e.shift_key() {
                    dom::prevent(&e);
                    let force = if e.ctrl_key() || e.meta_key() { "toggle" } else { "" };
                    api::spawn(async move {
                        send(force).await;
                    });
                }
            }
        });
    }
    if let Some(sd) = dom::by_id("sd") {
        dom::on_click0(&sd, || {
            api::spawn(async move {
                send("").await;
            });
        });
    }

    // --- follow-scroll listeners on #chat (legacy 3651–3718) ---
    if let Some(chat) = dom::by_id("chat") {
        let c1 = chat.clone();
        dom::on_event(&chat, "wheel", move |ev| {
            let w: &web_sys::WheelEvent = ev.unchecked_ref();
            if w.delta_y() < 0.0 {
                release_follow();
            }
        });
        let c2 = chat.clone();
        dom::on_event(&chat, "touchstart", move |ev| {
            let t: &web_sys::TouchEvent = ev.unchecked_ref();
            if let Some(t0) = t.touches().item(0) {
                store_touch_y(t0.client_y() as f64);
            }
        });
        let c3 = chat.clone();
        dom::on_event(&chat, "touchmove", move |ev| {
            let t: &web_sys::TouchEvent = ev.unchecked_ref();
            let Some(t0) = t.touches().item(0) else { return };
            let y = t0.client_y() as f64;
            if let Some(prev) = take_touch_y() {
                if y - prev > 6.0 {
                    release_follow();
                }
            }
            store_touch_y(y);
        });
        let c4 = chat.clone();
        dom::on_event(&chat, "mousedown", move |ev| {
            let _me: &web_sys::MouseEvent = ev.unchecked_ref();
            let target = crate::dom::target_el(&ev);
            if let Some(t) = target {
                let off_x = js_sys::Reflect::get(&t, &JsValue::from_str("offsetX"))
                    .ok()
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0);
                let w = js_sys::Reflect::get(&c4, &JsValue::from_str("clientWidth"))
                    .ok()
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0);
                if off_x >= w {
                    release_follow();
                }
            }
        });
        let c5 = chat.clone();
        dom::on_event(&chat, "keydown", move |ev| {
            let k = crate::dom::key_of(&ev);
            if k == "PageUp" || k == "Home" || k == "ArrowUp" {
                release_follow();
            }
        });
        dom::on_event(&chat, "scroll", move |_ev| {
            if follow_pending() {
                return;
            }
            set_follow_pending(true);
            dom::raf(move || {
                set_follow_pending(false);
                if let Some(c) = dom::by_id("chat") {
                    let gap = dom::scroll_height(&c) - dom::scroll_top(&c) - dom::client_height(&c);
                    set_stick(gap <= 12.0);
                    sync_jump();
                }
            });
        });
    }
    if let Some(j) = dom::by_id("jump") {
        dom::on_click0(&j, || {
            set_stick(true);
            if let Some(c) = dom::by_id("chat") {
                dom::set_scroll_top(&c, dom::scroll_height(&c));
            }
            sync_jump();
        });
    }

    api::spawn(async move {
        load_skill_cmds().await;
    });
    api::spawn(async move {
        load_plugin_cmds().await;
    });
}

pub fn sync_jump() {
    if let Some(j) = dom::by_id("jump") {
        dom::cls(&j, "on", !stick() && dom::body_has_cls("chat"));
    }
}
fn release_follow() {
    if !stick() {
        return;
    }
    set_stick(false);
    sync_jump();
}

fn store_touch_y(v: f64) {
    set_touch_y(v);
}
fn take_touch_y() -> Option<f64> {
    let y = touch_y();
    if y == 0.0 {
        None
    } else {
        Some(y)
    }
}

/// Follow-scroll: merge to the next frame (legacy `follow()`).
pub fn follow() {
    if !stick() || follow_pending() {
        return;
    }
    set_follow_pending(true);
    dom::raf(|| {
        set_follow_pending(false);
        if stick() {
            if let Some(c) = dom::by_id("chat") {
                dom::set_scroll_top(&c, dom::scroll_height(&c));
            }
        }
    });
}

// ---------------------------------------------------------------------------
// Pending-edit restoration
// ---------------------------------------------------------------------------

/** Put the detached message nodes back where they were before editing. */
pub fn restore_pending_edit() {
    let Some(pe) = pending_edit() else { return };
    set_pending_edit(None);
    let Some(parent) = pe.parent else { return };
    if pe.nodes.is_empty() {
        return;
    }
    let anchor_ok = pe
        .anchor
        .as_ref()
        .map(|a| dom::parent(a) == Some(parent.clone()))
        .unwrap_or(false);
    let ref_node = if anchor_ok {
        dom::next_sibling(pe.anchor.as_ref().unwrap())
    } else {
        dom::first_child(&parent)
    };
    let pnode: &web_sys::Node = parent.unchecked_ref();
    for n in pe.nodes {
        let _ = pnode.insert_before(n.unchecked_ref(), ref_node.as_ref().map(|v| &**v));
    }
}

// ---------------------------------------------------------------------------
// Skill commands (slash menu completion)
// ---------------------------------------------------------------------------

pub fn sync_skill_cmds(list: &[Value]) {
    let mut seen: HashSet<String> = HashSet::new();
    let mut ordered: Vec<&Value> = list.iter().collect();
    // User skills take precedence over project skills on id collision.
    ordered.sort_by(|a, b| {
        let ra = if vstr(a, "scope") == "user" { 0 } else { 1 };
        let rb = if vstr(b, "scope") == "user" { 0 } else { 1 };
        ra.cmp(&rb)
    });
    let mut out: Vec<Value> = Vec::new();
    for s in ordered {
        if !vbool(s, "enabled", false) {
            continue;
        }
        let id = vstr(s, "id").trim().to_string();
        if id.is_empty() || !seen.insert(id.clone()) {
            continue;
        }
        out.push(json!({
            "id": id,
            "name": vstr(s, "name"),
            "description": vstr(s, "description"),
            "scope": vstr(s, "scope"),
            "path": vstr(s, "path"),
        }));
    }
    set_skill_cmds(out);
}

pub async fn load_skill_cmds() {
    match api::get("/skills").await {
        Ok(r) => sync_skill_cmds(&varr(&r, "skills")),
        Err(_) => set_skill_cmds(Vec::new()),
    }
}

// ---------------------------------------------------------------------------
// Plugin commands + injected styles
// ---------------------------------------------------------------------------

pub fn apply_plugin_styles(plugins: &[Value]) {
    let mut alive: HashSet<String> = HashSet::new();
    for p in plugins {
        if !vbool(p, "enabled", false) || vstr(p, "styles").is_empty() {
            continue;
        }
        let id = vstr(p, "id");
        alive.insert(id.clone());
        let existing = dom::qsa("style[data-plugin]").into_iter().find(|el| {
            dom::get_attr(el, "data-plugin").unwrap_or_default() == id
        });
        let el = match existing {
            Some(e) => e,
            None => {
                let e = dom::create("style");
                dom::attr(&e, "data-plugin", &id);
                let doc = dom::doc();
                let head = js_sys::Reflect::get(&doc, &JsValue::from_str("head"))
                    .ok()
                    .and_then(|v| v.dyn_ref::<web_sys::Element>().cloned());
                if let Some(head) = head {
                    dom::append(&head, &e);
                }
                e
            }
        };
        let styles = vstr(p, "styles");
        if dom::get_text(&el) != styles {
            dom::text(&el, &styles);
        }
    }
    for el in dom::qsa("style[data-plugin]") {
        if !alive.contains(&dom::get_attr(&el, "data-plugin").unwrap_or_default()) {
            dom::remove(&el);
        }
    }
}

pub async fn load_plugin_cmds() {
    match api::get("/plugins").await {
        Ok(r) => {
            let list = varr(&r, "plugins");
            let mut cmds: Vec<Value> = Vec::new();
            for p in &list {
                if !vbool(p, "enabled", false) {
                    continue;
                }
                for c in varr(p, "commands") {
                    if !vstr(&c, "template").is_empty() {
                        cmds.push(c.clone());
                    }
                }
            }
            set_plugin_cmds(cmds);
            apply_plugin_styles(&list);
        }
        Err(_) => set_plugin_cmds(Vec::new()),
    }
}

// ---------------------------------------------------------------------------
// Main send chain: run(q)
// ---------------------------------------------------------------------------

pub async fn run(q: Option<&str>) {
    if state::busy() || run_starting() {
        return;
    }
    if !crate::settings_core::model_ok() {
        ui_kit::toast(&i18n::t("select_model"));
        for p in dom::qsa(".pop.open") {
            dom::rm_cls(&p, "open");
        }
        crate::settings_core::render_mm();
        if let Some(mm) = dom::by_id("mm") {
            dom::add_cls(&mm, "open");
        }
        return;
    }
    if state::atts().iter().any(|a| vbool(a, "loading", false)) {
        ui_kit::toast(&i18n::t("att_uploading"));
        return;
    }

    let conv_now = state::conv();
    let is_new = conv_now
        .as_ref()
        .map(|c| vstr(c, "id").is_empty())
        .unwrap_or(true);
    if is_new && !crate::workspace::ws_gate().await {
        if let Some(t) = dom::by_id("ta") {
            dom::set_val(&t, q.unwrap_or_default());
        }
        fit();
        sync();
        ui_kit::toast(&i18n::t("wsGate"));
        return;
    }

    // Editing an earlier user message: the real DELETE fires here; on failure
    // the detached nodes and the draft are both restored.
    if let Some(pe) = pending_edit() {
        let gen = state::gen_now();
        let conv_id = state::conv_id();
        if conv_id.is_empty() || pe.sid != conv_id || pe.gen != gen {
            restore_pending_edit();
        } else {
            set_run_starting(true);
            let del = api::delete_body(
                &format!("/sessions/{}/messages", pe.sid),
                json!({ "from": pe.from.clone() }),
            )
            .await;
            match del {
                Ok(_) => set_pending_edit(None),
                Err(e) => {
                    restore_pending_edit();
                    if let Some(t) = dom::by_id("ta") {
                        dom::set_val(&t, q.unwrap_or_default());
                    }
                    fit();
                    sync();
                    ui_kit::toast(&e);
                    set_run_starting(false);
                    return;
                }
            }
            set_run_starting(false);
        }
    }

    let atts = state::atts();
    state::set_atts(Vec::new());
    crate::voice::render_atts();
    crate::chat_queue::reset_turn();
    set_pending_interrupt(false);

    let q = q.map(|s| s.to_string());
    let title: String = match &q {
        Some(q) => q.chars().take(28).collect(),
        None => atts
            .first()
            .map(|a| vstr(a, "name"))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "附件".to_string()),
    };
    let conv_id = state::conv_id();
    let mut conv_val = state::conv();
    match &mut conv_val {
        None => {
            let ws = crate::workspace::workspace();
            conv_val = Some(json!({
                "id": Value::Null,
                "title": title,
                "workspace": ws,
                "pendingText": q.clone().unwrap_or_default(),
            }));
        }
        Some(c) => {
            if vstr(c, "id").is_empty() {
                c["pendingText"] = json!(q.clone().unwrap_or_default());
            }
        }
    }
    state::set_conv(conv_val);
    dom::body_cls("chat", true);
    if let Some(t) = dom::by_id("ttl") {
        dom::text(&t, &no_emoji(&title));
    }
    settings::apply(false);

    let user_node = crate::chat_msg::u_msg(q.as_deref().unwrap_or(""), None, &atts, None, false);
    crate::workspace::pb_render();

    let gen = state::gen_now();
    let my_sid = if conv_id.is_empty() { None } else { Some(conv_id) };
    set_awaiting_session(true);
    set_pending_sid_v(my_sid.clone().unwrap_or_default());
    set_expect_bubble(true);
    state::set_busy(true);
    sig_arm();
    sync();
    crate::events::start_turn_probe();

    let body = json!({
        "session_id": my_sid.clone().unwrap_or_default(),
        "text": q,
        "attachments": atts
            .iter()
            .filter(|a| !vstr(a, "path").is_empty())
            .map(|a| json!({
                "path": vstr(a, "path"),
                "name": vstr(a, "name"),
                "size": vnum(a, "size", 0.0),
            }))
            .collect::<Vec<_>>(),
        "model": settings::s().model,
        "permission_mode": settings::s().perm,
        "thinking_level": crate::settings_core::clamp_lvl(),
        "plan_mode": settings::s().plan,
        "minimal_mode": settings::s().minimal,
    });

    match api::post("/chat", body).await {
        Ok(res) => {
            if gen != state::gen_now() || state::conv().is_none() {
                return;
            }
            let new_sid = vstr(&res, "sessionId");
            if !new_sid.is_empty() {
                let cid = state::conv_id();
                if cid.is_empty() {
                    if let Some(mut c) = state::conv() {
                        c["id"] = json!(new_sid.clone());
                        c["title"] = json!(title.clone());
                        state::set_conv(Some(c));
                    }
                    if let Some(t) = dom::by_id("ttl") {
                        dom::text(&t, &no_emoji(&title));
                    }
                    crate::sidebar::add_rc(&json!({
                        "id": new_sid,
                        "t": title,
                        "ts": dom::now_ms(),
                    }));
                    crate::sidebar::load_sessions(true).await;
                    refresh_goal_badge().await;

                    // Replay the shadow buffer that arrived before the session
                    // id was known; only when this turn has painted nothing yet.
                    if cur_a().is_none() {
                        let sh_text = crate::chat_queue::shadow_text(&new_sid);
                        let sh_events = crate::chat_queue::shadow_events(&new_sid);
                        if !sh_events.is_empty() || !sh_text.trim().is_empty() {
                            crate::chat_queue::start_turn_ui();
                            for ev in sh_events {
                                crate::chat_queue::replay_event(&ev);
                            }
                            if !sh_text.trim().is_empty() {
                                set_cur_stream(None);
                                if let Some(a) = cur_a() {
                                    if let Some(ab) = a.query_selector(".ab").ok().flatten() {
                                        crate::md::render_blocks(&ab, &sh_text);
                                    }
                                }
                                push_cur_text(&sh_text);
                                follow();
                            }
                            crate::chat_queue::shadow_del(&new_sid);
                        }
                    }
                } else if cid != new_sid {
                    if let Some(mut c) = state::conv() {
                        c["id"] = json!(new_sid.clone());
                        state::set_conv(Some(c));
                    }
                    state::set_ignore_sid("");
                    crate::sidebar::add_rc(&json!({
                        "id": new_sid,
                        "t": to_str(&state::conv_field("title")),
                        "ts": dom::now_ms(),
                    }));
                    crate::sidebar::load_sessions(true).await;
                    refresh_goal_badge().await;
                }
                if state::ignore_sid() == new_sid {
                    state::set_ignore_sid("");
                }
                if pending_interrupt() {
                    set_pending_interrupt(false);
                    let sid = my_sid.unwrap_or(new_sid);
                    interrupt_retry(&sid).await;
                }
                crate::events::start_turn_probe();
            }
        }
        Err(e) => {
            if gen != state::gen_now() || state::conv().is_none() {
                return;
            }
            state::set_busy(false);
            set_expect_bubble(false);
            if let Some(a) = cur_a() {
                crate::chat_msg::stop_spin(&a, None);
            }
            sync();
            let started = cur_a().is_some()
                || (!state::conv_id().is_empty() && inflight(&state::conv_id()));
            if !started {
                if user_node.is_connected() {
                    dom::remove(&user_node);
                }
                state::set_atts(atts);
                crate::voice::render_atts();
                if dom::by_id("ta")
                    .map(|t| dom::val(&t).trim().is_empty())
                    .unwrap_or(true)
                {
                    if let Some(t) = dom::by_id("ta") {
                        dom::set_val(&t, q.as_deref().unwrap_or_default());
                    }
                    fit();
                }
                crate::chat_queue::reset_turn();
                set_awaiting_session(false);
                set_pending_sid("");
                ui_kit::toast(&e);
                follow();
            } else {
                ui_kit::toast(&e);
                if cur_a().is_none() {
                    set_cur_a(Some(crate::chat_msg::a_msg(None, false, dom::now_ms())));
                }
                if let Some(a) = cur_a() {
                    if let Some(ab) = a.query_selector(".ab").ok().flatten() {
                        let p = dom::create("p");
                        dom::style(&p, "color", "var(--danger-text)");
                        dom::set_data(&p, "err", "1");
                        dom::text(&p, &format!("⚠ {}", e));
                        dom::append(&ab, &p);
                    }
                }
                follow();
            }
        }
    }

    if !state::conv_id().is_empty() {
        set_awaiting_session(false);
        set_pending_sid("");
    } else {
        dom::set_timeout(15000, move || {
            if gen == state::gen_now() && !state::busy() && state::conv_id().is_empty() {
                set_awaiting_session(false);
                set_pending_sid("");
            }
        });
    }
}

// ---------------------------------------------------------------------------
// /compact
// ---------------------------------------------------------------------------

pub async fn run_compact() {
    let z = settings::s().lang == "zh";
    if compacting() {
        return;
    }
    let cid = state::conv_id();
    if cid.is_empty() {
        ui_kit::toast(if z {
            "先发一条消息建立会话"
        } else {
            "Start a chat first"
        });
        return;
    }
    set_compacting(true);
    let note = dom::create("div");
    dom::attr(&note, "class", "cnote");
    dom::html(&note, "<i class=\"sp\"></i><span class=\"cntx\"></span>");
    let t0 = dom::now_ms();
    let note_ref = note.clone();
    let paint = move || {
        if let Some(el) = note_ref.query_selector(".cntx").ok().flatten() {
            let secs = ((dom::now_ms() - t0) / 1000.0).round() as i64;
            dom::text(
                &el,
                &format!(
                    "{} {}s",
                    if z { "正在压缩上下文… " } else { "Compacting context… " },
                    secs
                ),
            );
        }
    };
    paint();
    if let Some(f) = dom::by_id("feed") {
        dom::append(&f, &note);
    }
    if let Some(c) = dom::by_id("chat") {
        dom::set_scroll_top(&c, dom::scroll_height(&c));
    }
    let tick = dom::set_interval(1000, paint);

    let result = api::post(&format!("/sessions/{}/compact", cid), json!({})).await;
    dom::clear_interval(tick);
    dom::remove(&note);
    match result {
        Ok(r) => {
            let folded = vnum(&r, "folded", 0.0);
            if folded <= 0.0 {
                ui_kit::toast(if z {
                    "没有可压缩的早期消息（保留最近几条）"
                } else {
                    "Nothing to compact yet (recent turns kept)"
                });
            } else {
                crate::session::open_session(&cid, None).await;
            }
        }
        Err(e) => ui_kit::toast(&e),
    }
    set_compacting(false);
}

// ---------------------------------------------------------------------------
// /clear
// ---------------------------------------------------------------------------

pub async fn clear_conv() {
    if state::busy() {
        ui_kit::toast(if settings::s().lang == "zh" {
            "生成中无法清空对话"
        } else {
            "Cannot clear while a turn is running"
        });
        return;
    }
    let cid = state::conv_id();
    if !cid.is_empty() {
        let _ = api::delete_body(
            &format!("/sessions/{}/messages", cid),
            json!({ "from": 0 }),
        )
        .await;
    }
    crate::voice::release_feed_blobs();
    crate::session::discard_fold();
    if let Some(f) = dom::by_id("feed") {
        dom::html(&f, "");
    }
    crate::chat_queue::reset_turn();
    set_pending_edit(None);
    set_expect_bubble(false);
    set_awaiting_session(false);
    set_pending_sid("");
    crate::events::stop_turn_probe();
    ui_kit::toast(&i18n::t("clear"));
}

// ---------------------------------------------------------------------------
// /status
// ---------------------------------------------------------------------------

pub async fn run_status() {
    let z = settings::s().lang == "zh";
    let r = match api::get("/status").await {
        Ok(v) => v,
        Err(e) => {
            ui_kit::toast(&e);
            return;
        }
    };
    let model = vstr(&r, "model");
    let model = if model.is_empty() { settings::s().model } else { model };
    let lvl = vnum(&r, "thinkingLevel", 2.0);
    let perm = vstr(&r, "permissionMode");
    let perm_key = if perm.is_empty() { "ask" } else { &perm };
    let ws = vstr(&r, "workspace");
    let txt = format!(
        "{}· {}: {}\n· {}: {}\n· {}: {}\n· {}: {}\n· {}: {}",
        if z { "服务状态\n" } else { "Server status\n" },
        if z { "运行时长" } else { "uptime" },
        crate::chat_msg::fmt_dur(vnum(&r, "uptimeMs", 0.0)),
        if z { "当前模型" } else { "model" },
        model,
        if z { "权限模式" } else { "permission" },
        i18n::t(&format!("p_{}", perm_key)),
        if z { "思考强度" } else { "thinking" },
        crate::settings_core::lvl_name_model(lvl as i32, &model),
        if z { "工作区" } else { "workspace" },
        if ws.is_empty() { "-".to_string() } else { ws },
    );
    dom::body_cls("chat", true);
    let a = crate::chat_msg::a_msg(None, false, dom::now_ms());
    if let Some(ab) = a.query_selector(".ab").ok().flatten() {
        let p = dom::create("p");
        dom::style(&p, "white-space", "pre-wrap");
        dom::style(&p, "font", "13px/1.7 var(--mono)");
        dom::text(&p, &txt);
        dom::append(&ab, &p);
    }
    crate::chat_msg::set_acts(&a, true);
    follow();
}

// ---------------------------------------------------------------------------
// /goal
// ---------------------------------------------------------------------------

pub fn goal_status_label(s: &str) -> String {
    let z = settings::s().lang == "zh";
    match s {
        "paused" => {
            if z { "已暂停".to_string() } else { "paused".to_string() }
        }
        "complete" => {
            if z { "已完成".to_string() } else { "complete".to_string() }
        }
        _ => {
            if z { "进行中".to_string() } else { "active".to_string() }
        }
    }
}

pub async fn run_goal(arg: &str) {
    let has_conv = !state::conv_id().is_empty();
    if !has_conv {
        if arg.is_empty() {
            ui_kit::toast(&i18n::t("goalUsage"));
            refresh_goal_badge().await;
            return;
        }
        let low = arg.to_lowercase();
        if ["pause", "resume", "clear"].contains(&low.as_str()) {
            ui_kit::toast(&i18n::t("goalNoneSet"));
            return;
        }
    }
    if goal_busy() {
        return;
    }
    if !has_conv {
        set_goal_busy(true);
    }
    let mut sid = state::conv_id();
    let result: Result<(), String> = async {
        if !has_conv {
            if !crate::workspace::ws_gate().await {
                ui_kit::toast(&i18n::t("wsGate"));
                return Ok(());
            }
            let title: String = if arg.is_empty() {
                i18n::t("goalNewTitle")
            } else {
                arg.chars().take(28).collect()
            };
            let res = api::post(
                "/session/new",
                json!({ "title": title, "workspace": crate::workspace::workspace() }),
            )
            .await?;
            let meta = vget(&res, "session");
            if meta.is_null() {
                return Err(i18n::t("goalCreateFailed"));
            }
            sid = vstr(&meta, "id");
            let ws = vstr(&meta, "workspace");
            let meta_title = vstr(&meta, "title");
            let conv = json!({
                "id": sid,
                "title": if meta_title.is_empty() { title.clone() } else { meta_title },
                "workspace": if ws.is_empty() { crate::workspace::workspace() } else { ws },
                "pendingText": "",
            });
            state::set_conv(Some(conv));
            dom::body_cls("chat", true);
            if let Some(t) = dom::by_id("ttl") {
                dom::text(&t, &no_emoji(&title));
            }
            settings::apply(false);
            crate::sidebar::add_rc(&json!({
                "id": sid,
                "t": title,
                "ts": dom::now_ms(),
            }));
            crate::sidebar::load_sessions(true).await;
            refresh_goal_badge().await;
        }
        if arg.is_empty() {
            let r = api::get(&format!("/sessions/{}/goal", sid)).await?;
            let g = vget(&r, "goal");
            if g.is_null() {
                ui_kit::toast(&i18n::t("goalNone"));
            } else {
                let obj = vstr(&g, "objective");
                let rounds = vnum(&g, "rounds", 0.0) as i64;
                let maxr = vnum(&g, "max_rounds", 0.0) as i64;
                ui_kit::toast(&format!(
                    "◎ {} · {} · 第 {}/{} 轮",
                    goal_status_label(&vstr(&g, "status")),
                    obj.chars().take(60).collect::<String>(),
                    rounds + 1,
                    maxr
                ));
            }
            refresh_goal_badge().await;
            return Ok(());
        }
        let action = if ["pause", "resume", "clear"].contains(&arg.to_lowercase().as_str()) {
            arg.to_string()
        } else {
            "set".to_string()
        };
        let body = if action == "set" {
            json!({ "action": "set", "objective": arg })
        } else {
            json!({ "action": action })
        };
        api::post(&format!("/sessions/{}/goal", sid), body).await?;
        let key = match action.as_str() {
            "clear" => "goalCleared",
            "pause" => "goalPaused",
            "resume" => "goalResumed",
            _ => "goalSet",
        };
        ui_kit::toast(&i18n::t(key));
        refresh_goal_badge().await;
        Ok(())
    }
    .await;
    if let Err(e) = result {
        ui_kit::toast(&e);
    }
    set_goal_busy(false);
}

/// Refresh the persistent-goal badge above the composer.
pub async fn refresh_goal_badge() {
    let Some(el) = dom::by_id("goalbar") else { return };
    let cid = state::conv_id();
    if cid.is_empty() {
        dom::attr(&el, "class", "");
        dom::html(&el, "");
        return;
    }
    let sid = cid.clone();
    let gen = state::gen_now();
    match api::get(&format!("/sessions/{}/goal", sid)).await {
        Ok(r) => {
            if gen != state::gen_now() || state::conv_id() != sid {
                return;
            }
            let g = vget(&r, "goal");
            if g.is_null() {
                dom::attr(&el, "class", "");
                dom::html(&el, "");
                return;
            }
            let z = settings::s().lang == "zh";
            let status = vstr(&g, "status");
            let mut cls = String::from("on");
            if status != "active" {
                cls.push(' ');
                cls.push_str(&status);
            }
            dom::attr(&el, "class", &cls);
            let label = goal_status_label(&status);
            let mut html = format!(
                "<span class=\"gdot\"></span><b>{} · {}</b><span class=\"gt\"></span>",
                if z { "目标" } else { "Goal" },
                label
            );
            let btn = if status == "active" {
                format!("<button data-g=\"pause\">{}</button>", if z { "暂停" } else { "Pause" })
            } else if status == "paused" {
                format!("<button data-g=\"resume\">{}</button>", if z { "继续" } else { "Resume" })
            } else {
                String::new()
            };
            html.push_str(&btn);
            html.push_str(&format!(
                "<button data-g=\"clear\">{}</button>",
                if z { "清除" } else { "Clear" }
            ));
            dom::html(&el, &html);

            let obj = vstr(&g, "objective");
            let maxr = vnum(&g, "max_rounds", 0.0);
            let rounds = vnum(&g, "rounds", 0.0);
            let mut txt = obj;
            if maxr > 0.0 {
                txt = format!("{} · 第 {}/{} 轮", txt, rounds as i64 + 1, maxr as i64);
            }
            if let Some(gt) = dom::qs_in(&el, ".gt") {
                dom::text(&gt, &txt);
            }
            for b in dom::qsa_in(&el, "button") {
                let b2 = b.clone();
                let sid2 = sid.clone();
                dom::on_click(&b, move |_ev| {
                    if gen != state::gen_now() || state::conv_id() != sid2 {
                        return;
                    }
                    let g = dom::data(&b2, "g");
                    api::spawn(async move {
                        run_goal(&g).await;
                    });
                });
            }
        }
        Err(_) => {}
    }
}

// ---------------------------------------------------------------------------
// Stop the in-flight turn
// ---------------------------------------------------------------------------

pub fn stop_turn() {
    sig_stop();
    crate::chat_queue::drop_text();
    freeze_stream();
    if let Some(a) = cur_a() {
        let ms = wk_start_get(&state::conv_id())
            .map(|w| dom::now_ms() - w)
            .unwrap_or(0.0);
        crate::chat_msg::stop_spin(&a, Some(ms));
    }
    sync();
    let cid = state::conv_id();
    if !cid.is_empty() {
        api::spawn(async move {
            interrupt_retry(&cid).await;
        });
    } else {
        set_pending_interrupt(true);
    }
}

/// Freeze the current streaming block: drop pending rebuilds, keep what is on
/// screen.
pub fn freeze_stream() {
    if let Some(st) = cur_stream() {
        let mut s = st.borrow_mut();
        if s.timer != 0 {
            dom::clear_timeout(s.timer);
            s.timer = 0;
        }
        s.dirty = false;
    }
}

// ---------------------------------------------------------------------------
// send() — composer entry point
// ---------------------------------------------------------------------------

pub async fn send(force: &str) {
    let q = dom::by_id("ta")
        .map(|t| dom::val(&t).trim().to_string())
        .unwrap_or_default();
    if run_starting() {
        ui_kit::toast(if settings::s().lang == "zh" {
            "正在提交上一条编辑，请稍候"
        } else {
            "Committing your previous edit…"
        });
        return;
    }
    if state::busy() {
        if q.is_empty() && state::atts().is_empty() {
            stop_turn();
            return;
        }
        if state::conv_id().is_empty() {
            ui_kit::toast(if settings::s().lang == "zh" {
                "首条消息还在建立会话，等它开始后再补充"
            } else {
                "Wait for the first turn to create the session"
            });
            return;
        }
        if state::atts().iter().any(|a| vbool(a, "loading", false)) {
            ui_kit::toast(&i18n::t("att_uploading"));
            return;
        }
        let mut mode = if settings::s().followup_mode == "steer" {
            "steer"
        } else {
            "queue"
        };
        if force == "toggle" {
            mode = if mode == "steer" { "queue" } else { "steer" };
        }
        if mode == "steer" && !state::atts().is_empty() {
            mode = "queue";
            ui_kit::toast(if settings::s().lang == "zh" {
                "引导暂不支持附件，已改为排队"
            } else {
                "Steer cannot carry attachments; queued instead"
            });
        }
        crate::chat_queue::send_pending(&q, &state::atts(), mode).await;
        return;
    }
    if q.is_empty() && state::atts().is_empty() {
        return;
    }
    if state::atts().iter().any(|a| vbool(a, "loading", false)) {
        ui_kit::toast(&i18n::t("att_uploading"));
        return;
    }

    // Plugin commands: /name <arg> → expand template and send as prompt.
    for pc in plugin_cmds() {
        let name = vstr(&pc, "name");
        if name.is_empty() || !state::atts().is_empty() {
            continue;
        }
        let prefix = format!("/{}", name);
        if let Some(after) = q.strip_prefix(&prefix) {
            if after.is_empty() || after.starts_with(char::is_whitespace) {
                let arg = after.trim().to_string();
                let tpl = vstr(&pc, "template");
                let expanded = tpl.replace("{{input}}", &arg);
                if let Some(t) = dom::by_id("ta") {
                    dom::set_val(&t, "");
                }
                fit();
                crate::cmdk::sl_close();
                run(Some(&expanded)).await;
                return;
            }
        }
    }

    // Built-in slash commands do not reach the model. Anything else (an
    // ordinary message, an attachments-only send, or unrecognised `/…` text)
    // falls through to the normal turn below.
    let builtin: Option<(String, String)> = q.strip_prefix('/').and_then(|after| {
        let mut it = after.splitn(2, char::is_whitespace);
        let k = it.next().unwrap_or_default().to_lowercase();
        let arg = it.next().unwrap_or_default().trim().to_string();
        if ["compact", "goal", "status"].contains(&k.as_str()) {
            Some((k, arg))
        } else {
            None
        }
    });

    // 普通消息 / 仅附件：清空输入框与浮层后直接开一轮。
    let Some((k, arg)) = builtin else {
        if let Some(t) = dom::by_id("ta") {
            dom::set_val(&t, "");
        }
        fit();
        crate::cmdk::sl_close();
        let qq = if q.is_empty() { None } else { Some(q.as_str()) };
        run(qq).await;
        return;
    };
    if !state::atts().is_empty() {
        return;
    }

    // Paused queue still has pending items: ask clear / keep / cancel first.
    if !state::conv_id().is_empty()
        && !crate::chat_queue::qauto()
        && crate::chat_queue::pending().iter().any(|p| vstr(p, "kind") != "steer")
    {
        if qheld() {
            return;
        }
        let held_sid = state::conv_id();
        let held_count = crate::chat_queue::pending()
            .iter()
            .filter(|p| vstr(p, "kind") != "steer")
            .count();
        set_qheld(true);
        crate::chat_queue::q_held_choice(held_count as i32, move |choice: Option<String>| {
            set_qheld(false);
            if state::conv_id() != held_sid {
                return;
            }
            let Some(choice) = choice else { return };
            if choice == "clear" {
                let sid = held_sid.clone();
                api::spawn(async move {
                    if let Err(e) =
                        api::post(&format!("/sessions/{}/pending/clear", sid), json!({}))
                            .await
                    {
                        ui_kit::toast(&e);
                        return;
                    }
                    if state::conv_id() != sid {
                        return;
                    }
                    crate::chat_queue::retain_pending(|p| vstr(p, "kind") == "steer");
                    crate::chat_queue::set_qedit(None);
                    crate::chat_queue::q_render();
                    let cur_q = dom::by_id("ta")
                        .map(|t| dom::val(&t).trim().to_string())
                        .unwrap_or_default();
                    if cur_q.is_empty() && state::atts().is_empty() {
                        return;
                    }
                    api::spawn(async move {
                        run(Some(&cur_q)).await;
                    });
                });
                return;
            }
            let cur_q = dom::by_id("ta")
                .map(|t| dom::val(&t).trim().to_string())
                .unwrap_or_default();
            if cur_q.is_empty() && state::atts().is_empty() {
                return;
            }
            api::spawn(async move {
                run(Some(&cur_q)).await;
            });
        });
        return;
    }

    if let Some(t) = dom::by_id("ta") {
        dom::set_val(&t, "");
    }
    fit();
    crate::cmdk::sl_close();
    match k.as_str() {
        "compact" => run_compact().await,
        "status" => run_status().await,
        _ => run_goal(&arg).await,
    }
}

// ---------------------------------------------------------------------------
// Clipboard + collapse animation
// ---------------------------------------------------------------------------

/** Copy text to the clipboard; resolves true on success, false on failure. */
pub async fn copy_text(s: &str, silent: bool) -> bool {
    let ok = JsFuture::from(dom::copy_to_clipboard(s)).await.is_ok();
    if ok {
        if !silent {
            ui_kit::toast(&i18n::t("copied"));
        }
        return true;
    }
    // Legacy fallback: hidden textarea + execCommand('copy').
    let doc = dom::doc();
    let ta = dom::create("textarea");
    dom::attr(&ta, "style", "position:fixed;opacity:0");
    dom::set_val(&ta, s);
    if let Some(body) = doc.body() {
        dom::append(&body, &ta);
    }
    dom::select_all(&ta);
    let done = js_sys::Reflect::get(&doc, &JsValue::from_str("execCommand"))
        .and_then(|f| {
            let args = js_sys::Array::new();
            args.push(&JsValue::from_str("copy"));
            js_sys::Reflect::apply(f.unchecked_ref::<js_sys::Function>(), &doc, &args)
        })
        .map(|v: JsValue| v.as_bool().unwrap_or(false))
        .unwrap_or(false);
    dom::remove(&ta);
    if done {
        if !silent {
            ui_kit::toast(&i18n::t("copied"));
        }
    } else {
        ui_kit::toast(&i18n::t("copy_fail"));
    }
    done
}

/** Collapse `el` to zero height and remove it after the transition. */
pub fn collapse_gone(el: &El, done: Option<Box<dyn FnOnce() + 'static>>) {
    let el2 = el.clone();
    let h = js_sys::Reflect::get(el, &JsValue::from_str("offsetHeight"))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    dom::style(el, "overflow", "hidden");
    dom::style(el, "height", &format!("{h}px"));
    // force reflow
    let _ = js_sys::Reflect::get(el, &JsValue::from_str("offsetHeight"));
    dom::style(
        el,
        "transition",
        "height .32s cubic-bezier(.4,0,.2,1),opacity .26s,margin .32s,padding .32s",
    );
    dom::style(el, "height", "0px");
    dom::style(el, "opacity", "0");
    dom::style(el, "margin", "0");
    dom::style(el, "padding", "0");
    dom::set_timeout(330, move || {
        dom::remove(&el2);
        if let Some(d) = done {
            d();
        }
    });
}
