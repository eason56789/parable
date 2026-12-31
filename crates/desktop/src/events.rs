//! Event state machine + session/network orchestration.
//!
//! `apply_event` is a pure function over `AppState` (unit-testable without any network);
//! the orchestration helpers below it spawn tokio tasks that call the harness REST API and
//! re-enter the state lock when responses arrive.

use crate::net;
use crate::state::*;
use crate::util::*;
use serde_json::{json, Value};

// ------------------------------------------------------------------ stored messages → UI flow

/// Find a tool block by `callId` across the whole flow (latest first).
pub fn find_tool_mut<'a>(items: &'a mut [MsgItem], call_id: &str) -> Option<&'a mut ToolBlock> {
    items.iter_mut().rev().find_map(|it| {
        it.blocks.iter_mut().rev().find_map(|b| match b {
            Block::Tool(t) if t.call_id == call_id => Some(t),
            _ => None,
        })
    })
}

/// Parse `StoredMessage[]` (from `GET /api/sessions/{id}/messages`) into chat flow items.
/// Tool-result messages (`role:"user"` + `{User:[ToolResult]}`) are folded into the matching
/// tool cards of the preceding assistant message; `hidden` messages are skipped.
pub fn parse_stored_messages(msgs: &[Value]) -> Vec<MsgItem> {
    let mut items: Vec<MsgItem> = Vec::new();
    for m in msgs {
        if vbool(m, "hidden") {
            continue;
        }
        let ts = norm_ts(vu64(m, "created_at"));
        let turn = vstr(m, "turn");
        let parts = match m.get("parts") {
            Some(p) if p.is_object() => p,
            _ => continue,
        };
        let displays = varr(m, "displays");
        if let Some(up) = parts.get("User").and_then(|a| a.as_array()) {
            let mut text = String::new();
            let mut atts: Vec<Att> = Vec::new();
            let mut tool_results: Vec<(String, String, bool)> = Vec::new();
            for p in up {
                if let Some(t) = p.get("Text") {
                    if let Some(s) = t.as_str() {
                        if !text.is_empty() {
                            text.push_str("\n\n");
                        }
                        text.push_str(s);
                    }
                } else if let Some(im) = p.get("Image") {
                    let mt = vstr(im, "media_type");
                    atts.push(Att {
                        path: String::new(),
                        name: if mt.is_empty() {
                            "image".into()
                        } else {
                            format!("image/{}", mt)
                        },
                        size: 0,
                        kind: "image".into(),
                    });
                } else if let Some(f) = p.get("File") {
                    atts.push(Att::from_json(f));
                } else if let Some(tr) = p.get("ToolResult") {
                    tool_results.push((vstr(tr, "id"), vstr(tr, "content"), vbool(tr, "is_error")));
                }
            }
            if !text.is_empty() || !atts.is_empty() {
                items.push(MsgItem::user(&text, atts, ts, &turn));
            }
            for (di, (id, content, is_err)) in tool_results.iter().enumerate() {
                let disp = displays.get(di).cloned().unwrap_or(Value::Null);
                let matched = find_tool_mut(&mut items, id);
                if let Some(tb) = matched {
                    tb.status = if *is_err { ToolStatus::Err } else { ToolStatus::Ok };
                    tb.output = content.clone();
                    if !disp.is_null() {
                        tb.display = disp;
                    }
                    tb.perm = None;
                } else {
                    // Orphan result (e.g. the assistant message was compacted away): surface it.
                    let mut tb = ToolBlock::new(id, "", "", Value::Null);
                    tb.title = String::new();
                    tb.status = if *is_err { ToolStatus::Err } else { ToolStatus::Ok };
                    tb.output = content.clone();
                    tb.display = disp;
                    tb.ts = ts;
                    let can_attach = matches!(items.last(), Some(it) if it.role == Role::Assistant);
                    if can_attach {
                        if let Some(last) = items.last_mut() {
                            last.blocks.push(Block::Tool(tb));
                        }
                    } else {
                        let mut it = MsgItem::assistant_stream(ts, "", &turn);
                        it.streaming = false;
                        it.blocks.push(Block::Tool(tb));
                        items.push(it);
                    }
                }
            }
        } else if let Some(ap) = parts.get("Assistant").and_then(|a| a.as_array()) {
            let mut item = MsgItem {
                role: Role::Assistant,
                text: String::new(),
                atts: Vec::new(),
                blocks: Vec::new(),
                ts,
                streaming: false,
                model: String::new(),
                turn: turn.clone(),
                note: String::new(),
            };
            for p in ap {
                if let Some(t) = p.get("Text").and_then(|x| x.as_str()) {
                    if !t.is_empty() {
                        item.push_text(t);
                    }
                } else if let Some(th) = p.get("Thinking") {
                    let text = vstr(th, "text");
                    if text.is_empty() {
                        continue;
                    }
                    item.blocks.push(Block::Thinking {
                        text,
                        ms: vu64(th, "ms"),
                        open: false,
                    });
                } else if let Some(tu) = p.get("ToolUse") {
                    let id = vstr(tu, "id");
                    let name = vstr(tu, "name");
                    let args = tu.get("args").cloned().unwrap_or(Value::Null);
                    let mut tb = ToolBlock::new(&id, &name, &name, args);
                    tb.ts = ts;
                    item.blocks.push(Block::Tool(tb));
                }
            }
            if !item.blocks.is_empty() {
                // Backfill tool titles from any display payload when the stored message
                // carried them inline (`displays` from the API may hold plain text only).
                items.push(item);
            }
        }
    }
    items
}

// ------------------------------------------------------------------ SSE event application

/// Ensure there is a trailing streaming assistant item for the turn, creating one if needed.
fn ensure_asst<'a>(st: &'a mut AppState, ev: &Value) -> &'a mut MsgItem {
    let turn = vstr(ev, "turnId");
    let model = vstr(ev, "model");
    let reuse = matches!(st.items.last(), Some(it) if it.role == Role::Assistant
        && (it.streaming || (!turn.is_empty() && it.turn == turn)));
    if !reuse {
        let mut ts = norm_ts(vu64(ev, "ts"));
        if ts == 0 {
            ts = now_ms();
        }
        if let Some(last) = st.items.last_mut() {
            if last.role == Role::Assistant {
                last.streaming = false;
            }
        }
        st.items.push(MsgItem::assistant_stream(ts, &model, &turn));
    }
    let it = st.items.last_mut().expect("assistant item just ensured");
    it.streaming = true;
    if it.turn.is_empty() && !turn.is_empty() {
        it.turn = turn;
    }
    if it.model.is_empty() && !model.is_empty() {
        it.model = model;
    }
    it
}

/// Apply one SSE event envelope to the state. Pure: no I/O, no locks.
pub fn apply_event(st: &mut AppState, ev: &Value) {
    let kind = vstr(ev, "type");
    if kind.is_empty() {
        return;
    }
    let seq = vu64(ev, "seq");
    if kind == "hello" {
        st.sse_connected = true;
        if seq > st.last_seq {
            st.last_seq = seq;
        }
        return;
    }
    if seq > 0 {
        if seq <= st.last_seq {
            return;
        }
        st.last_seq = seq;
    }

    let sid = vstr(ev, "sessionId");
    // Auto-bind the freshly created session when the first /chat of a new conversation lands.
    if st.current_sid.is_empty()
        && st.expect_sid
        && !sid.is_empty()
        && matches!(kind.as_str(), "session.start" | "turn.start" | "text.delta" | "tool.call")
    {
        st.current_sid = sid.clone();
        st.loaded_sid = sid.clone();
        st.expect_sid = false;
    }
    let is_cur = !st.current_sid.is_empty() && sid == st.current_sid;

    match kind.as_str() {
        "session.start" => {
            if is_cur {
                st.busy = true;
            }
        }
        "turn.start" => {
            if is_cur {
                st.busy = true;
                st.turn_id = vstr(ev, "turnId");
                st.turn_t0 = now_ms() as f64;
                st.ask = None;
                let it = ensure_asst(st, ev);
                it.streaming = true;
                st.scroll_bottom = true;
            }
        }
        "text.delta" => {
            if is_cur {
                let t = vstr(ev, "text");
                if !t.is_empty() {
                    let it = ensure_asst(st, ev);
                    it.push_text(&t);
                    st.scroll_bottom = true;
                }
            }
        }
        "reasoning.delta" => {
            if is_cur {
                let t = vstr(ev, "text");
                if !t.is_empty() {
                    let it = ensure_asst(st, ev);
                    it.push_thinking(&t);
                    st.scroll_bottom = true;
                }
            }
        }
        "text.done" => {
            if is_cur {
                let t = vstr(ev, "text");
                if !t.is_empty() {
                    let has_text = matches!(st.items.last(), Some(it) if it.role == Role::Assistant
                        && it.blocks.iter().any(|b| matches!(b, Block::Text(_))));
                    if !has_text {
                        let it = ensure_asst(st, ev);
                        it.push_text(&t);
                    }
                }
            }
        }
        "tool.call" => {
            if is_cur {
                let call_id = vstr(ev, "callId");
                let tool = vstr(ev, "tool");
                let title = {
                    let t = vstr(ev, "title");
                    if t.is_empty() {
                        tool.clone()
                    } else {
                        t
                    }
                };
                let args = ev.get("args").cloned().unwrap_or(Value::Null);
                let it = ensure_asst(st, ev);
                // Ignore a duplicate call id (replayed backlog).
                let dup = it.blocks.iter().any(
                    |b| matches!(b, Block::Tool(t) if t.call_id == call_id && !call_id.is_empty()),
                );
                if !dup {
                    let mut tb = ToolBlock::new(&call_id, &tool, &title, args);
                    tb.ts = norm_ts(vu64(ev, "ts"));
                    it.blocks.push(Block::Tool(tb));
                }
                st.busy = true;
                st.scroll_bottom = true;
            }
        }
        "tool.result" => {
            if is_cur {
                let call_id = vstr(ev, "callId");
                let ok = vbool(ev, "ok");
                let title = vstr(ev, "title");
                let display = ev.get("display").cloned().unwrap_or(Value::Null);
                let output = {
                    let o = ev.get("output").cloned().unwrap_or(Value::Null);
                    match o {
                        Value::String(s) => s,
                        Value::Null => String::new(),
                        other => other.to_string(),
                    }
                };
                if let Some(tb) = find_tool_mut(&mut st.items, &call_id) {
                    tb.status = if ok { ToolStatus::Ok } else { ToolStatus::Err };
                    if !title.is_empty() {
                        tb.title = title;
                    }
                    tb.display = display;
                    tb.output = output;
                    tb.perm = None;
                } else {
                    let tool = vstr(ev, "tool");
                    let it = ensure_asst(st, ev);
                    let mut tb = ToolBlock::new(&call_id, &tool, &tool, Value::Null);
                    tb.status = if ok { ToolStatus::Ok } else { ToolStatus::Err };
                    if !title.is_empty() {
                        tb.title = title;
                    }
                    tb.display = display;
                    tb.output = output;
                    tb.ts = norm_ts(vu64(ev, "ts"));
                    it.blocks.push(Block::Tool(tb));
                }
                st.scroll_bottom = true;
            }
        }
        "tool.progress" => {
            if is_cur {
                let call_id = vstr(ev, "callId");
                let chunk = vstr(ev, "chunk");
                if let Some(tb) = find_tool_mut(&mut st.items, &call_id) {
                    if !tb.progress.is_empty() && !tb.progress.ends_with('\n') {
                        tb.progress.push('\n');
                    }
                    tb.progress.push_str(&chunk);
                    tb.open = true;
                }
            }
        }
        "permission.request" => {
            let call_id = vstr(ev, "callId");
            let mut p = ev.clone();
            if let Some(o) = p.as_object_mut() {
                o.insert("sessionId".into(), Value::String(sid.clone()));
            }
            let exists = st.perm_asks.iter().any(|x| vstr(x, "callId") == call_id);
            if !exists && !call_id.is_empty() {
                st.perm_asks.push(p.clone());
            }
            if is_cur {
                if let Some(tb) = find_tool_mut(&mut st.items, &call_id) {
                    tb.perm = Some(p);
                    tb.asked = true;
                }
            }
        }
        "permission.resolved" => {
            let id = {
                let a = vstr(ev, "id");
                if a.is_empty() {
                    vstr(ev, "callId")
                } else {
                    a
                }
            };
            let decision = vstr(ev, "decision");
            st.perm_asks.retain(|x| vstr(x, "callId") != id);
            if is_cur {
                if let Some(tb) = find_tool_mut(&mut st.items, &id) {
                    tb.perm = None;
                    if decision == "deny" && tb.status == ToolStatus::Running {
                        tb.status = ToolStatus::Denied;
                    }
                }
            }
        }
        "question" => {
            if is_cur || (st.current_sid.is_empty() && st.expect_sid) {
                let options = varr(ev, "options")
                    .iter()
                    .filter_map(|o| match o {
                        Value::String(s) => Some(s.clone()),
                        Value::Null => None,
                        other => Some(other.to_string()),
                    })
                    .collect();
                st.ask = Some(AskReq {
                    call_id: vstr(ev, "callId"),
                    session: sid.clone(),
                    question: vstr(ev, "question"),
                    options,
                    answer: String::new(),
                });
            }
        }
        "question.resolved" => {
            let call_id = vstr(ev, "callId");
            if let Some(a) = &st.ask {
                if a.call_id == call_id {
                    st.ask = None;
                }
            }
        }
        "plan.update" => {
            if is_cur {
                st.plan = ev.get("plan").cloned().unwrap_or(Value::Null);
            }
        }
        "turn.end" => {
            if is_cur {
                st.busy = false;
                st.turn_id.clear();
                st.ask = None;
                let usage = ev.get("usage").cloned().unwrap_or(Value::Null);
                if usage.is_object() {
                    st.usage.add_usage(&usage);
                    st.last_usage = usage;
                }
                let ms = vnum(ev, "ms");
                if ms > 0.0 {
                    st.last_turn_ms = ms;
                }
                let stop = vstr(ev, "stopReason");
                if let Some(last) = st.items.last_mut() {
                    if last.role == Role::Assistant {
                        last.streaming = false;
                        if stop == "cancelled" && last.note.is_empty() {
                            last.note = if crate::i18n::is_zh() {
                                "已停止".into()
                            } else {
                                "Stopped".into()
                            };
                        } else if stop == "max_steps" && last.note.is_empty() {
                            last.note = if crate::i18n::is_zh() {
                                "已达最大步数".into()
                            } else {
                                "Max steps reached".into()
                            };
                        }
                    }
                }
                st.perm_asks.retain(|p| vstr(p, "sessionId") != sid);
                st.pending.clear();
            }
        }
        "error" => {
            let msg = {
                let m = vstr(ev, "message");
                if m.is_empty() {
                    vstr(ev, "error")
                } else {
                    m
                }
            };
            if is_cur || sid.is_empty() {
                let msg = if msg.is_empty() { "error".to_string() } else { msg };
                st.toast_err(msg.clone());
                if is_cur {
                    if let Some(last) = st.items.last_mut() {
                        if last.role == Role::Assistant {
                            last.note = msg;
                        }
                    }
                }
            }
        }
        "status" => {
            if is_cur && (ev.get("tokens").is_some() || ev.get("turns").is_some()) {
                st.live_stats = ev.clone();
            }
        }
        "compaction" => {
            if is_cur {
                let folded = vu64(ev, "compacted");
                let manual = vbool(ev, "manual");
                let zh = crate::i18n::is_zh();
                let text = if manual {
                    if zh {
                        format!("已手动压缩上下文（折叠 {} 条消息）", folded)
                    } else {
                        format!("Context compacted ({} messages folded)", folded)
                    }
                } else if zh {
                    format!("已自动压缩上下文（折叠 {} 条消息）", folded)
                } else {
                    format!("Auto-compacted context ({} messages folded)", folded)
                };
                st.toast(text);
            }
        }
        "pending.changed" => {
            if is_cur || sid.is_empty() {
                if let Some(arr) = ev.get("pending").and_then(|p| p.as_array()) {
                    st.pending = arr.clone();
                }
            }
        }
        "queue.started" => {
            if is_cur {
                st.busy = true;
            }
        }
        "steer.drained" | "steer.fallback" => {}
        "model.auto" => {
            if is_cur {
                let m = vstr(ev, "model");
                if !m.is_empty() {
                    st.model_sel = m;
                }
            }
        }
        _ => {}
    }
}

// ------------------------------------------------------------------ network orchestration

/// Start the boot sequence: config → SSE pump → models / status / sessions → restore last session.
pub fn boot() {
    let start = with_mut(|st| {
        if st.booting || st.ready {
            return false;
        }
        st.booting = true;
        st.boot_error.clear();
        if st.prefs.is_empty() {
            st.prefs = load_prefs();
        }
        if let Some(v) = st.prefs.get("model_sel").and_then(|v| v.as_str()) {
            if st.model_sel.is_empty() && !v.is_empty() {
                st.model_sel = v.to_string();
            }
        }
        if let Some(v) = st.prefs.get("perm_mode").and_then(|v| v.as_str()) {
            if matches!(v, "ask" | "ws" | "full") {
                st.perm_mode = v.to_string();
            }
        }
        if let Some(v) = st.prefs.get("think_lvl").and_then(|v| v.as_u64()) {
            st.think_lvl = v as u32;
        }
        true
    });
    if !start {
        return;
    }
    net::spawn(async move {
        // 1) config
        match net::get("/api/config").await {
            Ok(v) => {
                with_mut(|st| apply_config(st, &v));
                crate::net::repaint();
            }
            Err(e) => {
                with_mut(|st| {
                    st.booting = false;
                    st.boot_error = format!("GET /api/config: {}", e);
                });
                return;
            }
        }
        // 2) SSE pump (runs forever, reconnects on its own)
        crate::sse::spawn_pump();
        // 3) parallel loads
        let f_models = tokio::spawn(load_models_now());
        let f_status = tokio::spawn(load_status_now());
        let _ = f_models.await;
        let _ = f_status.await;
        // 4) sessions, then restore the last opened session
        refresh_sessions_now().await;
        let last_sid = with(|st| st.prefs.get("last_sid").and_then(|v| v.as_str()).map(|s| s.to_string()));
        let restore = with(|st| {
            last_sid
                .as_deref()
                .map(|sid| st.sessions.iter().any(|s| vstr(s, "id") == sid))
                .unwrap_or(false)
        });
        with_mut(|st| {
            st.booting = false;
            st.ready = true;
        });
        crate::net::repaint();
        if let Some(sid) = last_sid {
            if restore {
                open_session(&sid);
            }
        }
    });
}

/// Merge a fresh `/api/config` payload into the state and derive UI prefs from it.
pub fn apply_config(st: &mut AppState, v: &Value) {
    st.config = v.clone();
    st.config_loaded = true;
    let lang = crate::i18n::resolve_lang(&vstr(v, "lang"));
    if st.lang != lang || crate::i18n::lang() != lang {
        crate::i18n::set_lang(&lang);
        st.lang = lang;
    }
    if st.model_sel.is_empty() {
        let m = vstr(v, "model");
        if !m.is_empty() {
            st.model_sel = m;
        }
    }
    if st.perm_mode.is_empty() {
        st.perm_mode = "ask".into();
    }
    let pm = vstr(v, "permission_mode");
    if matches!(pm.as_str(), "ask" | "ws" | "full") {
        // keep the live composer value; config only seeds it at boot
        let _ = pm;
    }
}

/// Start a fresh conversation. Nothing is created on the server until the first message is
/// sent (`send_current` with an empty session id → harness creates the session and the
/// `session.start` / `turn.start` events auto-bind it via `expect_sid`).
pub fn new_chat() {
    with_mut(|st| {
        st.current_sid.clear();
        st.loaded_sid.clear();
        st.loading_sid.clear();
        st.title.clear();
        st.items.clear();
        st.busy = false;
        st.turn_id.clear();
        st.ask = None;
        st.plan = Value::Null;
        st.pending.clear();
        st.perm_asks.clear();
        st.live_stats = Value::Null;
        st.expect_sid = false;
        st.page = Page::Chat;
        st.scroll_bottom = false;
        st.focus_input = true;
        st.input.clear();
        st.atts.clear();
    });
    net::repaint();
}

pub fn open_session(sid: &str) {
    let sid = sid.trim().to_string();
    if sid.is_empty() {
        return;
    }
    with_mut(|st| {
        if st.current_sid == sid && st.loaded_sid == sid {
            return;
        }
        st.current_sid = sid.clone();
        st.loaded_sid.clear();
        st.loading_sid = sid.clone();
        st.items.clear();
        st.busy = false;
        st.turn_id.clear();
        st.ask = None;
        st.plan = Value::Null;
        st.pending.clear();
        st.perm_asks.clear();
        st.live_stats = Value::Null;
        st.expect_sid = false;
        st.scroll_bottom = true;
        st.title.clear();
        st.workspace.clear();
        if let Some(s) = st.sessions.iter().find(|s| vstr(s, "id") == sid) {
            st.title = vstr(s, "title");
            st.workspace = vstr(s, "workspace");
            let m = vstr(s, "model");
            if !m.is_empty() {
                st.model_sel = m;
            }
            let pm = vstr(s, "permission_mode");
            if matches!(pm.as_str(), "ask" | "ws" | "full") {
                st.perm_mode = pm;
            }
            if s.get("thinking_level").is_some() {
                st.think_lvl = vu64(s, "thinking_level") as u32;
            }
            st.busy = vstr(s, "state") == "running";
        }
        st.set_pref("last_sid", Value::String(sid.clone()));
    });
    net::spawn(open_session_now(sid));
}

pub async fn open_session_now(sid: String) {
    let msgs = net::get(&format!("/api/sessions/{}/messages", sid)).await;
    let plan = net::get(&format!("/api/sessions/{}/plan", sid)).await;
    let pending = net::get(&format!("/api/sessions/{}/pending", sid)).await;
    let mut items = Vec::new();
    let mut plan_v = Value::Null;
    let mut pending_v = Vec::new();
    let mut err: Option<String> = None;
    match msgs {
        Ok(v) => items = parse_stored_messages(varr(&v, "messages")),
        Err(e) => err = Some(e),
    }
    if let Ok(v) = plan {
        if let Some(p) = v.get("plan") {
            if p.is_object() {
                plan_v = p.clone();
            }
        }
    }
    if let Ok(v) = pending {
        if let Some(a) = v.get("pending").and_then(|p| p.as_array()) {
            pending_v = a.clone();
        } else if v.is_array() {
            pending_v = v.as_array().cloned().unwrap_or_default();
        }
    }
    with_mut(|st| {
        if st.current_sid != sid {
            return;
        }
        st.loaded_sid = sid.clone();
        st.loading_sid.clear();
        if let Some(e) = err {
            st.toast_err(format!("messages: {}", e));
        } else {
            st.items = items;
        }
        st.plan = plan_v;
        st.pending = pending_v;
        st.scroll_bottom = true;
    });
    crate::net::repaint();
}

/// Re-read the stored messages of the current session (after `turn.end` or `events.lost`).
pub fn reload_messages(sid: &str) {
    if sid.is_empty() {
        return;
    }
    let sid = sid.to_string();
    net::spawn(async move {
        if let Ok(v) = net::get(&format!("/api/sessions/{}/messages", sid)).await {
            let items = parse_stored_messages(varr(&v, "messages"));
            with_mut(|st| {
                if st.current_sid == sid && st.loaded_sid == sid {
                    // Only swap in stored state once the turn is over (or the stream is gone).
                    if !st.busy {
                        st.items = items;
                    }
                }
            });
        }
        crate::net::repaint();
    });
}

pub fn refresh_sessions() {
    net::spawn(refresh_sessions_now());
}

pub async fn refresh_sessions_now() {
    if let Ok(v) = net::get("/api/sessions").await {
        let list: Vec<Value> = varr(&v, "sessions").to_vec();
        let total = vu64(&v, "total") as usize;
        with_mut(|st| {
            st.sessions = list;
            st.sessions_total = total.max(st.sessions.len());
            if !st.current_sid.is_empty() {
                if let Some(s) = st.sessions.iter().find(|s| vstr(s, "id") == st.current_sid) {
                    st.title = vstr(s, "title");
                    let ws = vstr(s, "workspace");
                    if !ws.is_empty() {
                        st.workspace = ws;
                    }
                }
            }
        });
        crate::net::repaint();
    }
}

pub fn load_models() {
    net::spawn(load_models_now());
}

pub async fn load_models_now() {
    if let Ok(v) = net::get("/api/models").await {
        let list = varr(&v, "models").to_vec();
        let current = vstr(&v, "current");
        with_mut(|st| {
            st.models = list;
            let valid = st.models.iter().any(|m| vstr(m, "value") == st.model_sel);
            if st.model_sel.is_empty() || !valid {
                if !current.is_empty() && st.models.iter().any(|m| vstr(m, "value") == current) {
                    st.model_sel = current;
                } else if let Some(first) = st.models.first() {
                    st.model_sel = vstr(first, "value");
                }
            }
        });
        crate::net::repaint();
    }
}

pub fn load_status() {
    net::spawn(load_status_now());
}

pub async fn load_status_now() {
    if let Ok(v) = net::get("/api/status").await {
        with_mut(|st| st.status = v);
        crate::net::repaint();
    }
}

pub fn load_config() {
    net::spawn(async {
        if let Ok(v) = net::get("/api/config").await {
            with_mut(|st| apply_config(st, &v));
            crate::net::repaint();
        }
    });
}

/// `PATCH /api/config` with a partial JSON object; merges the response back into state.
pub fn patch_config(body: Value) {
    net::spawn(async move {
        match net::patch("/api/config", body).await {
            Ok(v) => {
                with_mut(|st| {
                    if v.is_object() && v.get("providers").is_some() || v.get("lang").is_some() || v.get("theme").is_some() {
                        // The endpoint may answer with the full config; merge field-wise.
                        if v.is_object() {
                            if let (Some(dst), Some(src)) = (st.config.as_object_mut(), v.as_object()) {
                                for (k, val) in src {
                                    dst.insert(k.clone(), val.clone());
                                }
                            }
                            let lang = crate::i18n::resolve_lang(&vstr(&st.config, "lang"));
                            crate::i18n::set_lang(&lang);
                            st.lang = lang;
                        }
                    } else if let Some(obj) = st.config.as_object_mut() {
                        let _ = obj;
                    }
                });
                crate::net::repaint();
            }
            Err(e) => {
                with_mut(|st| st.toast_err(format!("config: {}", e)));
            }
        }
    });
}

/// `PATCH /api/config` and wait for the answer inside a spawned task (for settings forms that
/// want to refresh their own data afterwards).
pub fn patch_config_then(body: Value, then: impl FnOnce(Result<Value, String>) + Send + 'static) {
    net::spawn(async move {
        let res = net::patch("/api/config", body).await;
        if res.is_ok() {
            load_config();
        }
        then(res);
        crate::net::repaint();
    });
}

/// Send the composer content as a new user turn (`POST /api/chat`).
pub fn send_current() {
    let (text, atts, sid, model, perm_mode, think_lvl, plan_mode, was_busy) = with_mut(|st| {
        let text = st.input.trim_end().to_string();
        if text.trim().is_empty() && st.atts.is_empty() {
            return (String::new(), Vec::new(), String::new(), String::new(), String::new(), 0, false, false);
        }
        let text = if text.is_empty() { st.input.trim().to_string() } else { text };
        let atts = st.atts.clone();
        let sid = st.current_sid.clone();
        let was_busy = st.busy;
        // optimistic: clear composer, append user bubble
        st.input.clear();
        st.atts.clear();
        st.focus_input = true;
        let ts = now_ms();
        st.items.push(MsgItem::user(&text, atts.clone(), ts, ""));
        st.scroll_bottom = true;
        if sid.is_empty() {
            st.expect_sid = true;
            st.busy = true;
        } else if !was_busy {
            st.busy = true;
        }
        if !sid.is_empty() {
            st.set_pref("model_sel", Value::String(st.model_sel.clone()));
            st.set_pref("perm_mode", Value::String(st.perm_mode.clone()));
            st.set_pref("think_lvl", json!(st.think_lvl));
        }
        (
            text,
            atts,
            sid,
            st.model_sel.clone(),
            st.perm_mode.clone(),
            st.think_lvl,
            st.plan_mode,
            was_busy,
        )
    });
    if text.trim().is_empty() && atts.is_empty() {
        return;
    }
    let body = json!({
        "session_id": sid,
        "text": text,
        "attachments": atts.iter().map(|a| json!({"path": a.path, "name": a.name, "size": a.size})).collect::<Vec<_>>(),
        "model": model,
        "permission_mode": perm_mode,
        "thinking_level": think_lvl,
        "plan_mode": plan_mode,
        "delivery": if was_busy { "queue" } else { "queue" },
    });
    net::spawn(async move {
        match net::post("/api/chat", body).await {
            Ok(v) => {
                let new_sid = vstr(&v, "sessionId");
                let queued = vbool(&v, "queued");
                if !new_sid.is_empty() {
                    with_mut(|st| {
                        if st.current_sid.is_empty() || st.expect_sid || st.expect_sid {
                            st.current_sid = new_sid.clone();
                            st.loaded_sid = new_sid.clone();
                            st.expect_sid = false;
                            st.set_pref("last_sid", Value::String(new_sid.clone()));
                        }
                        if queued {
                            st.busy = true;
                            st.toast("已加入队列 / queued");
                        }
                    });
                }
                refresh_sessions();
            }
            Err(e) => {
                with_mut(|st| {
                    st.expect_sid = false;
                    // roll back optimistic bubble + restore composer
                    let pop = matches!(st.items.last(), Some(it) if it.role == Role::User && it.text == text);
                    if pop {
                        st.items.pop();
                    }
                    if st.input.trim().is_empty() {
                        st.input = text.clone();
                    }
                    if st.atts.is_empty() {
                        st.atts = atts.clone();
                    }
                    st.busy = st
                        .sessions
                        .iter()
                        .find(|s| vstr(s, "id") == st.current_sid)
                        .map(|s| vstr(s, "state") == "running")
                        .unwrap_or(false);
                    st.toast_err(format!("chat: {}", e));
                });
            }
        }
        crate::net::repaint();
        crate::net::repaint();
    });
}

/// `POST /api/interrupt {session_id}`.
pub fn interrupt() {
    let sid = with(|st| st.current_sid.clone());
    if sid.is_empty() {
        return;
    }
    net::spawn(async move {
        match net::post("/api/interrupt", json!({"session_id": sid})).await {
            Ok(v) => {
                let zh = crate::i18n::is_zh();
                if vbool(&v, "interrupted") {
                    with_mut(|st| st.toast(if zh { "正在停止…" } else { "Stopping…" }));
                }
            }
            Err(e) => {
                with_mut(|st| st.toast_err(format!("interrupt: {}", e)));
            }
        }
        crate::net::repaint();
    });
}

/// `POST /api/permission` — answer a pending tool permission prompt.
pub fn answer_permission(call_id: &str, decision: &str) {
    let call_id = call_id.to_string();
    let decision = decision.to_string();
    // optimistic: clear the prompt immediately
    with_mut(|st| {
        st.perm_asks.retain(|x| vstr(x, "callId") != call_id);
        if let Some(tb) = find_tool_mut(&mut st.items, &call_id) {
            tb.perm = None;
            if decision == "deny" && tb.status == ToolStatus::Running {
                tb.status = ToolStatus::Denied;
            }
        }
    });
    net::spawn(async move {
        let res = net::post("/api/permission", json!({"call_id": call_id, "decision": decision})).await;
        if let Err(e) = res {
            with_mut(|st| st.toast_err(format!("permission: {}", e)));
        }
        crate::net::repaint();
    });
}

/// `POST /api/answer` — answer an `ask_user` question.
pub fn answer_question(call_id: &str, answer: &str) {
    let body = json!({"call_id": call_id, "answer": answer});
    with_mut(|st| {
        st.ask = None;
    });
    net::spawn(async move {
        if let Err(e) = net::post("/api/answer", body).await {
            with_mut(|st| st.toast_err(format!("answer: {}", e)));
        }
        crate::net::repaint();
    });
}

/// Load plan state (`GET /api/sessions/{id}/plan`) for the current session.
pub fn load_plan() {
    let sid = with(|st| st.current_sid.clone());
    if sid.is_empty() {
        return;
    }
    net::spawn(async move {
        if let Ok(v) = net::get(&format!("/api/sessions/{}/plan", sid)).await {
            with_mut(|st| {
                if st.current_sid == sid {
                    st.plan = v.get("plan").cloned().filter(|p| p.is_object()).unwrap_or(Value::Null);
                }
            });
            crate::net::repaint();
        }
    });
}

// ------------------------------------------------------------------ tests

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh() -> AppState {
        let mut st = AppState::default();
        st.current_sid = "s_1".into();
        st.loaded_sid = "s_1".into();
        st
    }

    fn ev(kind: &str, seq: u64, extra: Value) -> Value {
        let mut o = serde_json::Map::new();
        o.insert("type".into(), json!(kind));
        o.insert("sessionId".into(), json!("s_1"));
        o.insert("seq".into(), json!(seq));
        o.insert("ts".into(), json!(1_767_229_200_000u64));
        if let Value::Object(e) = extra {
            for (k, v) in e {
                o.insert(k, v);
            }
        }
        Value::Object(o)
    }

    #[test]
    fn streaming_text_and_tool_lifecycle() {
        let mut st = fresh();
        apply_event(&mut st, &ev("turn.start", 10, json!({"turnId":"t1","model":"p/m","text":"hi"})));
        assert!(st.busy);
        apply_event(&mut st, &ev("reasoning.delta", 11, json!({"turnId":"t1","text":"think "})));
        apply_event(&mut st, &ev("reasoning.delta", 12, json!({"turnId":"t1","text":"more"})));
        apply_event(&mut st, &ev("text.delta", 13, json!({"turnId":"t1","text":"Hel"})));
        apply_event(&mut st, &ev("text.delta", 14, json!({"turnId":"t1","text":"lo"})));
        apply_event(&mut st, &ev("tool.call", 15, json!({"turnId":"t1","callId":"c1","tool":"read_file","title":"read_file","args":{"path":"a.rs"}})));
        apply_event(&mut st, &ev("permission.request", 16, json!({"callId":"c1","tool":"read_file","path":"a.rs","risk":"read","reason":"r","diffPreview":null})));
        apply_event(&mut st, &ev("permission.resolved", 17, json!({"id":"c1","decision":"once"})));
        apply_event(&mut st, &ev("tool.result", 18, json!({"turnId":"t1","callId":"c1","tool":"read_file","ok":true,"title":"Read a.rs · 2 lines","display":{"kind":"read","path":"a.rs","total":2,"lines":[{"n":1,"text":"x"}]},"output":"x"})));
        apply_event(&mut st, &ev("text.delta", 19, json!({"turnId":"t1","text":"Done"})));
        apply_event(&mut st, &ev("turn.end", 20, json!({"turnId":"t1","ms":1234,"usage":{"input_tokens":10,"output_tokens":5,"cache_read_input_tokens":2,"cache_creation_input_tokens":0},"stopReason":"end_turn"})));

        assert!(!st.busy);
        assert_eq!(st.items.len(), 1);
        let it = &st.items[0];
        assert_eq!(it.role, Role::Assistant);
        assert_eq!(it.blocks.len(), 4);
        match &it.blocks[0] {
            Block::Thinking { text, .. } => assert_eq!(text, "think more"),
            _ => panic!("expected thinking first"),
        }
        match &it.blocks[1] {
            Block::Text(t) => assert_eq!(t, "Hello"),
            _ => panic!("expected text"),
        }
        match &it.blocks[2] {
            Block::Tool(t) => {
                assert_eq!(t.call_id, "c1");
                assert_eq!(t.status, ToolStatus::Ok);
                assert_eq!(t.title, "Read a.rs · 2 lines");
                assert!(t.perm.is_none());
                assert!(t.asked);
                assert_eq!(vstr(&t.display, "kind"), "read");
            }
            _ => panic!("expected tool"),
        }
        match &it.blocks[3] {
            Block::Text(t) => assert_eq!(t, "Done"),
            _ => panic!("expected trailing text"),
        }
        assert!(st.perm_asks.is_empty());
        assert_eq!(st.usage.input, 10);
        assert_eq!(st.usage.output, 5);
        assert_eq!(st.usage.cache_read, 2);
        assert_eq!(st.usage.turns, 1);
        assert!((st.last_turn_ms - 1234.0).abs() < 1e-6);
    }

    #[test]
    fn seq_dedupe_drops_replayed_events() {
        let mut st = fresh();
        apply_event(&mut st, &ev("turn.start", 100, json!({"turnId":"t1"})));
        apply_event(&mut st, &ev("text.delta", 101, json!({"turnId":"t1","text":"a"})));
        // replay of seq 101 and an older seq must be ignored
        apply_event(&mut st, &ev("text.delta", 101, json!({"turnId":"t1","text":"a"})));
        apply_event(&mut st, &ev("text.delta", 99, json!({"turnId":"t1","text":"zzz"})));
        let txt = match &st.items[0].blocks[0] {
            Block::Text(t) => t.clone(),
            _ => String::new(),
        };
        assert_eq!(txt, "a");
        assert_eq!(st.last_seq, 101);
    }

    #[test]
    fn other_session_events_do_not_touch_current_flow() {
        let mut st = fresh();
        let mut e = ev("text.delta", 5, json!({"turnId":"t9","text":"nope"}));
        e["sessionId"] = json!("s_other");
        apply_event(&mut st, &e);
        assert!(st.items.is_empty());
        // global last_seq still advances
        assert_eq!(st.last_seq, 5);
    }

    #[test]
    fn expect_sid_autobinds_new_session() {
        let mut st = AppState::default();
        st.expect_sid = true;
        let mut e = ev("turn.start", 1, json!({"turnId":"t1","model":"p/m","text":"hi"}));
        e["sessionId"] = json!("s_new");
        apply_event(&mut st, &e);
        assert_eq!(st.current_sid, "s_new");
        assert!(!st.expect_sid);
        assert_eq!(st.items.len(), 1);
    }

    #[test]
    fn permission_request_is_tracked_and_cleared() {
        let mut st = fresh();
        apply_event(&mut st, &ev("turn.start", 1, json!({"turnId":"t1"})));
        apply_event(&mut st, &ev("tool.call", 2, json!({"turnId":"t1","callId":"c9","tool":"bash","title":"bash","args":{"command":"rm -rf x"}})));
        apply_event(&mut st, &ev("permission.request", 3, json!({"callId":"c9","tool":"bash","path":"/","risk":"shell","reason":"danger","diffPreview":null})));
        assert_eq!(st.perm_asks.len(), 1);
        match &st.items[0].blocks[0] {
            Block::Tool(t) => {
                assert!(t.perm.is_some());
                assert!(t.asked);
            }
            _ => panic!(),
        }
        apply_event(&mut st, &ev("permission.resolved", 4, json!({"id":"c9","decision":"deny"})));
        assert!(st.perm_asks.is_empty());
        match &st.items[0].blocks[0] {
            Block::Tool(t) => {
                assert!(t.perm.is_none());
                assert_eq!(t.status, ToolStatus::Denied);
            }
            _ => panic!(),
        }
    }

    #[test]
    fn question_and_plan_events() {
        let mut st = fresh();
        apply_event(&mut st, &ev("question", 1, json!({"callId":"q1","question":"Which?","options":["A","B"]})));
        let a = st.ask.clone().expect("ask set");
        assert_eq!(a.call_id, "q1");
        assert_eq!(a.options, vec!["A".to_string(), "B".to_string()]);
        apply_event(&mut st, &ev("question.resolved", 2, json!({"callId":"q1","answer":"A","auto":true})));
        assert!(st.ask.is_none());

        apply_event(&mut st, &ev("plan.update", 3, json!({"plan":{"active":true,"current":1,"versions":[{"version":1,"markdown":"# Plan","status":"pending","feedback":"","created_at":1,"updated_at":1}]}})));
        assert_eq!(vbool(&st.plan, "active"), true);
        assert_eq!(varr(&st.plan, "versions").len(), 1);
    }

    #[test]
    fn cancelled_turn_gets_note() {
        let mut st = fresh();
        apply_event(&mut st, &ev("turn.start", 1, json!({"turnId":"t1"})));
        apply_event(&mut st, &ev("text.delta", 2, json!({"turnId":"t1","text":"partial"})));
        apply_event(&mut st, &ev("turn.end", 3, json!({"turnId":"t1","ms":10,"usage":{},"stopReason":"cancelled"})));
        assert!(!st.busy);
        assert!(!st.items[0].note.is_empty());
    }

    #[test]
    fn live_status_and_error_events() {
        let mut st = fresh();
        apply_event(&mut st, &ev("status", 1, json!({"turns":2,"steps":3,"tps":40,"tokens":{"total":120,"cacheHit":50,"uncached":60,"cacheRead":60,"output":0},"context":{"used":1000,"limit":128000}})));
        assert_eq!(vu64(&st.live_stats, "steps"), 3);
        assert_eq!(vu64(st.live_stats.get("tokens").unwrap(), "total"), 120);
        // note-only status must not clobber the counters
        apply_event(&mut st, &ev("status", 2, json!({"note":"compacted"})));
        assert_eq!(vu64(&st.live_stats, "steps"), 3);
        apply_event(&mut st, &ev("error", 3, json!({"message":"boom"})));
        assert!(st.toasts.iter().any(|t| t.text == "boom" && t.kind == ToastKind::Err));
    }

    #[test]
    fn parse_stored_messages_folds_tool_results() {
        let msgs = vec![
            json!({"role":"user","parts":{"User":[{"Text":"read a.rs"},{"File":{"name":"x.txt","path":"/tmp/x.txt","size":3}}]},"displays":[],"turn":"t1","hidden":false,"created_at":1767229200000u64}),
            json!({"role":"assistant","parts":{"Assistant":[{"Thinking":{"text":"hmm","signature":null,"ms":12}},{"ToolUse":{"id":"c1","name":"read_file","args":{"path":"a.rs"}}}]},"displays":[],"turn":"t1","hidden":false,"created_at":1767229201000u64}),
            json!({"role":"user","parts":{"User":[{"ToolResult":{"id":"c1","content":"hello","is_error":false}}]},"displays":[{"kind":"read","path":"a.rs","total":1,"lines":[{"n":1,"text":"hello"}]}],"turn":"t1","hidden":false,"created_at":1767229202000u64}),
            json!({"role":"assistant","parts":{"Assistant":[{"Text":"done"}]},"displays":[],"turn":"t1","hidden":false,"created_at":1767229203000u64}),
            json!({"role":"assistant","parts":{"Assistant":[{"Text":"hidden"}]},"displays":[],"turn":"t1","hidden":true,"created_at":1767229204000u64}),
        ];
        let items = parse_stored_messages(&msgs);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].role, Role::User);
        assert_eq!(items[0].text, "read a.rs");
        assert_eq!(items[0].atts.len(), 1);
        assert_eq!(items[0].atts[0].name, "x.txt");
        assert_eq!(items[1].role, Role::Assistant);
        assert_eq!(items[1].blocks.len(), 2);
        match &items[1].blocks[1] {
            Block::Tool(t) => {
                assert_eq!(t.call_id, "c1");
                assert_eq!(t.status, ToolStatus::Ok);
                assert_eq!(t.output, "hello");
                assert_eq!(vstr(&t.display, "kind"), "read");
            }
            _ => panic!("tool expected"),
        }
        assert_eq!(items[2].plain_text(), "done");
    }
}