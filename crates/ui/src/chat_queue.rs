//! Port of legacy-js.txt 7568–8159: pending queue / steering state machine,
//! turn reset / start, thinking block render, shadow replay buffer, and the
//! per-frame text batching queue (`qText` / `flushText` / `dropText`).
//!
//! Cross-module turn-state globals (`curA`, `curStream`, `curThinkEl`, `thinkStart`,
//! `turnSawTool`, `sig`, …) are owned by `chat_run` / `tools_ui`; this module only
//! keeps the queue list (`PENDING` / `QEDIT` / `QAUTO`), the shadow buffer and the
//! text batch locally.

use crate::api;
use crate::dom::{self, El};
use crate::i18n;
use crate::icons;
use crate::settings;
use crate::stream;
use crate::ui_kit;
use crate::util::{esc, vbool, vget, vnum, varr, vstr};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use wasm_bindgen::JsCast;
use web_sys::HtmlTextAreaElement;

// ------------------------------------------------------------------ legacy PENDING / QEDIT / QAUTO

// Legacy `PENDING` — queued / steered messages not yet sent.
crate::gcell!(pending_list: Vec<Value> = Vec::new());
// Legacy `QEDIT` — id of the row currently edited in the composer.
crate::gcell!(qedit_val: Option<String> = None);
// Legacy `QAUTO` — auto-drain the queue when a turn finishes.
crate::gcell!(qauto_val: bool = true);

pub fn pending() -> Vec<Value> {
    pending_list()
}
pub fn set_pending(v: Vec<Value>) {
    set_pending_list(v);
}
pub fn qauto() -> bool {
    qauto_val()
}
pub fn set_qauto(v: bool) {
    set_qauto_val(v);
}
pub fn qedit() -> Option<String> {
    qedit_val()
}
pub fn set_qedit(v: Option<String>) {
    set_qedit_val(v);
}
/// Legacy `PENDING.filter(pred)` keep-closure (used after `steer.drained`).
pub fn retain_pending<F: Fn(&Value) -> bool>(f: F) {
    with_pending_list(|p| p.retain(f));
}

// ------------------------------------------------------------------ shadow replay buffer

/// Legacy `SHADOW[sid]` — in-flight reasoning / tool events + unsaved text.
#[derive(Clone, Default)]
pub struct ShadowBuf {
    pub text: String,
    pub events: Vec<Value>,
    pub ended: bool,
    pub persisted: bool,
}

/// Legacy `SHADOW_ENDED_MAX = 6`.
const SHADOW_ENDED_MAX: usize = 6;

thread_local! {
    static SHADOW: RefCell<HashMap<String, ShadowBuf>> = RefCell::new(HashMap::new());
}

fn with_shadow<F: FnOnce(&mut HashMap<String, ShadowBuf>) -> R, R>(f: F) -> R {
    SHADOW.with(|m| f(&mut m.borrow_mut()))
}

pub fn shadow_get(sid: &str) -> Option<ShadowBuf> {
    with_shadow(|m| m.get(sid).cloned())
}
pub fn shadow_has(sid: &str) -> bool {
    with_shadow(|m| m.contains_key(sid))
}
pub fn shadow_text(sid: &str) -> String {
    with_shadow(|m| m.get(sid).map(|v| v.text.clone()).unwrap_or_default())
}
pub fn shadow_events(sid: &str) -> Vec<Value> {
    with_shadow(|m| m.get(sid).map(|v| v.events.clone()).unwrap_or_default())
}
pub fn shadow_is_ended(sid: &str) -> bool {
    with_shadow(|m| m.get(sid).map(|v| v.ended).unwrap_or(false))
}
/// Session-side accessor: serialize the in-flight shadow as a JSON object
/// (`text` / `events` / `ended` / `persisted`), matching legacy `SHADOW[sid]`.
pub fn shadow(id: &str) -> Option<Value> {
    with_shadow(|m| {
        m.get(id).map(|sh| {
            json!({
                "text": sh.text,
                "events": sh.events,
                "ended": sh.ended,
                "persisted": sh.persisted,
            })
        })
    })
}
/// Legacy `delete SHADOW[sid]` (current session ended).
pub fn shadow_del(sid: &str) {
    with_shadow(|m| {
        m.remove(sid);
    });
}

/// Legacy `text.delta` — append to the shadow text accumulator.
pub fn shadow_text_add(sid: &str, text: &str) {
    if text.is_empty() {
        return;
    }
 with_shadow(|m| {
        let sh = m.entry(sid.to_string()).or_default();
        sh.text.push_str(text);
    });
}

/// Legacy `shadowPush(sid, ev)` — fold an in-flight event into the replay sequence.
pub fn shadow_push(sid: &str, ev: &Value) {
    let ev_type = vstr(ev, "type");
    // text.delta never enters the event sequence (kept in `sh.text`).
    if ev_type == "text.delta" {
        return;
    }
    with_shadow(|m| {
        let sh = m.entry(sid.to_string()).or_default();
        if ev_type == "step.persisted" {
            // Whole step just hit storage: keep the buffer only for unsaved bits.
            sh.events.clear();
            sh.text = String::new();
            sh.persisted = true;
            return;
        }
        // Tool results land with the persisted batch; replaying them duplicates.
        if ev_type == "tool.result" {
            return;
        }
        // Transient reconnect status: skip the replay sequence.
        if ev_type == "model.retry" {
            return;
        }
        if ev_type == "reasoning.delta" {
            if let Some(last) = sh.events.last_mut() {
                if vstr(last, "type") == "reasoning.delta" {
                    // Single reasoning block: keep only the last 12000 chars.
                    let merged = format!("{}{}", vstr(last, "text"), vstr(ev, "text"));
                    let cut: String = merged.chars().rev().take(12000).collect::<String>().chars().rev().collect();
                    last["text"] = Value::String(cut);
                    return;
                }
            }
            sh.events
                .push(json!({ "type": "reasoning.delta", "text": vstr(ev, "text") }));
            return;
        }
        if ev_type == "tool.progress" {
            let call_id = vstr(ev, "callId");
            if let Some(i) = sh
                .events
                .iter()
                .position(|e| vstr(e, "type") == "tool.progress" && vstr(e, "callId") == call_id)
            {
                sh.events.remove(i);
            }
            sh.events.push(ev.clone());
            return;
        }
        if ev_type == "tool.args" {
            if let Some(last) = sh.events.last_mut() {
                if vstr(last, "type") == "tool.args" && vstr(last, "callId") == vstr(ev, "callId") {
                    last["delta"] = Value::String(format!(
                        "{}{}",
                        vstr(last, "delta"),
                        vstr(ev, "delta")
                    ));
                    return;
                }
            }
            sh.events.push(json!({
                "type": "tool.args",
                "sessionId": vstr(ev, "sessionId"),
                "callId": vstr(ev, "callId"),
                "delta": vstr(ev, "delta"),
            }));
            return;
        }
        sh.events.push(ev.clone());
    });
}

/// Legacy turn.end shadow handling for a background session: mark ended, then
/// prune the ended buffer beyond `SHADOW_ENDED_MAX`.
pub fn shadow_mark_ended(sid: &str) {
    with_shadow(|m| {
        if let Some(sh) = m.get_mut(sid) {
            sh.ended = true;
        }
        let mut ended: Vec<String> = m.iter().filter(|(_, v)| v.ended).map(|(k, _)| k.clone()).collect();
        ended.sort();
        let excess = ended.len().saturating_sub(SHADOW_ENDED_MAX);
        for k in ended.into_iter().take(excess) {
            m.remove(&k);
        }
    });
}

// ------------------------------------------------------------------ pending queue UI

fn enc(s: &str) -> String {
    js_sys::encode_uri_component(s).as_string().unwrap_or_default()
}

/// Legacy `qFallbackHint(p, z)` — human-readable reason a steer fell back to queue.
pub fn q_fallback_hint(p: &Value, z: bool) -> String {
    let reason = vstr(p, "fallback_reason");
    if reason.is_empty() {
        return String::new();
    }
    match reason.as_str() {
        "guide.attachments" => {
            if z { "带附件，自动改为排队" } else { "Queued (attachments)" }.to_string()
        }
        "guide.turnInterrupted" => {
            if z { "本轮已中断，引导已转入队列" } else { "Turn interrupted; moved to queue" }.to_string()
        }
        "guide.turnFailed" => {
            if z { "本轮出错，引导已转入队列" } else { "Turn failed; moved to queue" }.to_string()
        }
        "guide.turnEnded" => {
            if z { "本轮已结束，引导已转入队列" } else { "Turn ended; moved to queue" }.to_string()
        }
        _ => {
            if z { "引导未赶上步骤，已转入队列" } else { "Guidance fell back to queue" }.to_string()
        }
    }
}

/// Legacy `qLoad()` — fetch the server-side pending list for the current session.
pub async fn q_load() {
    let sid = crate::state::conv_id();
    if sid.is_empty() {
        set_pending(Vec::new());
 set_qauto(true);
        set_qedit(None);
        q_render();
        return;
    }
    match api::get(&format!("/sessions/{}/pending", sid)).await {
        Ok(r) => {
            if crate::state::conv_id() != sid {
                return;
            }
            set_pending(varr(&r, "pending"));
            set_qauto(vget(&r, "autoDrain").as_bool().unwrap_or(true));
            if let Some(qe) = qedit() {
                let still = pending().iter().any(|p| vstr(p, "id") == qe);
                if !still {
                    set_qedit(None);
                }
            }
            q_render();
        }
        Err(_) => {}
    }
}

/// Legacy `qRender()` — paint the queue dock.
pub fn q_render() {
    let Some(dock) = dom::by_id("qdock") else { return };
    let Some(list) = dom::by_id("qlist") else { return };
    let sid = crate::state::conv_id();
    let pending = pending();
    if sid.is_empty() || pending.is_empty() {
        dom::set_hidden(&dock, true);
        dom::cls(&dock, "paused", false);
        dom::html(&list, "");
        return;
    }
    dom::set_hidden(&dock, false);
    dom::cls(&dock, "paused", !qauto());
    let z = settings::s().lang == "zh";
    let queued = pending.iter().filter(|p| vstr(p, "kind") != "steer").count();
    let steered = pending.iter().filter(|p| vstr(p, "kind") == "steer").count();

    if let Some(t) = dom::by_id("qtitle") {
        dom::text(
            &t,
            &format!("{}{}", if z { "待发送 · " } else { "Pending · " }, pending.len()),
        );
    }
    if let Some(mode) = dom::by_id("qmode") {
        dom::cls(&mode, "paused", !qauto());
        let txt = if !qauto() {
            if z { "队列已暂停" } else { "Queue paused" }
        } else if queued > 0 && steered > 0 {
            if z { "排队 + 引导" } else { "Queue + steer" }
        } else if steered > 0 {
            if z { "引导" } else { "Steer" }
        } else {
            if z { "排队" } else { "Queue" }
        };
        dom::text(&mode, txt);
    }
    if let Some(resume) = dom::by_id("qresume") {
        dom::set_hidden(&resume, qauto());
        dom::text(&resume, if z { "恢复自动发送" } else { "Resume queue" });
    }

    // Editing row: don't blow away a live textarea with innerHTML.
    if let Some(qe) = qedit() {
        let erow = dom::qsa_in(&list, ".qrow").into_iter().find(|el| dom::data(el, "pid") == qe);
        if let Some(erow) = erow {
            if erow.query_selector("textarea").ok().flatten().is_some() {
                return;
            }
        }
        set_qedit(None);
    }

    let mut html = String::new();
    for p in &pending {
        let kind = if vstr(p, "kind") == "steer" { "steer" } else { "queue" };
        let tag = if kind == "steer" {
            if z { "引导" } else { "Steer" }
        } else {
            if z { "排队" } else { "Queue" }
        };
        let fallback = q_fallback_hint(p, z);
        let hint = if kind == "steer" {
            (if z { "等当前步骤结束后发送" } else { "Sent after the current step" }).to_string()
        } else if !fallback.is_empty() {
            fallback.clone()
        } else if !qauto() {
            (if z { "队列已暂停，恢复后发送" } else { "Queue paused" }).to_string()
        } else {
            (if z { "当前轮结束后自动发送" } else { "Sent after this turn" }).to_string()
        };
        let text = vstr(p, "text");
        let atts = varr(p, "attachments");
        let body = if text.trim().is_empty() {
            if !atts.is_empty() {
                format!("{} {}", if z { "附件 · " } else { "Attachments · " }, atts.len())
            } else {
                String::new()
            }
        } else {
            text.trim().to_string()
        };
        let same: Vec<&Value> = pending
            .iter()
            .filter(|x| (vstr(x, "kind") == "steer") == (kind == "steer"))
            .collect();
        let pid = vstr(p, "id");
        let si = same.iter().position(|x| vstr(x, "id") == pid).unwrap_or(0);

        let mut acts = String::new();
        if si > 0 {
            acts.push_str(&format!(
                "<button class=\"qact qmove\" data-qup title=\"{}\">↑</button>",
                if z { "上移" } else { "Move up" }
            ));
        }
        if si < same.len() - 1 {
            acts.push_str(&format!(
                "<button class=\"qact qmove\" data-qdown title=\"{}\">↓</button>",
                if z { "下移" } else { "Move down" }
            ));
        }
        if kind == "queue" {
            acts.push_str(&format!(
                "<button class=\"qact qsend\" data-qsend title=\"{}\">{}</button>",
                if z { "立即发送（会中断当前轮）" } else { "Send now (interrupts current turn)" },
                if z { "立即" } else { "Now" }
            ));
        }
        acts.push_str(&format!(
            "<button class=\"qact\" data-qedit title=\"{}\">{}</button>",
            if z { "编辑" } else { "Edit" },
            icons::ic("edit")
        ));
        acts.push_str(&format!(
            "<button class=\"qact\" data-qdel title=\"{}\">{}</button>",
            if z { "删除" } else { "Delete" },
            icons::ic("x")
        ));
        html.push_str(&format!(
            "<div class=\"qrow\" data-pid=\"{}\"><span class=\"qtag {}\">{}</span><div class=\"qbody\"><div class=\"qtext\">{}</div><div class=\"qhint\">{}</div></div>{}</div>",
            esc(&pid),
            kind,
 esc(tag),
            esc(&body),
            esc(&hint),
            acts
        ));
    }
    dom::html(&list, &html);
}

/// Legacy `qUnlock()` — release the edit lock on the current pending row.
pub fn q_unlock() {
    let sid = crate::state::conv_id();
    if sid.is_empty() {
        return;
    }
    let sid2 = sid.clone();
    api::spawn(async move {
        let path = format!("/sessions/{}/pending/-/unlock", sid2);
        let _ = api::post(&path, serde_json::json!({})).await;
    });
}

/// Legacy `qEditRow(pid)` — turn a row into an inline editor.
pub fn q_edit_row(pid: &str) {
    let p = pending().into_iter().find(|x| vstr(x, "id") == pid);
    let row = dom::qsa(".qrow").into_iter().find(|el| dom::data(el, "pid") == pid);
    let (Some(p), Some(row)) = (p, row) else { return };
    let sid = crate::state::conv_id();
    if sid.is_empty() {
        return;
    }
    set_qedit(Some(pid.to_string()));
    let sid2 = sid.clone();
    let pid2 = pid.to_string();
    api::spawn(async move {
        let path = format!("/sessions/{}/pending/{}/lock", sid2, enc(&pid2));
        let _ = api::post(&path, serde_json::json!({})).await;
    });

    let z = settings::s().lang == "zh";
    let kind = if vstr(&p, "kind") == "steer" { "steer" } else { "queue" };
    dom::html(
        &row,
        &format!(
            "<span class=\"qtag {}\">{}</span><div class=\"qeditwrap\"><textarea spellcheck=\"false\"></textarea><div class=\"qeditact\"><button data-qsave>{}</button><button data-qcancel>{}</button></div></div>",
            kind,
            if kind == "steer" { if z { "引导" } else { "Steer" } } else { if z { "排队" } else { "Queue" } },
            if z { "保存" } else { "Save" },
            if z { "取消" } else { "Cancel" }
        ),
    );
    let Some(ta) = row
        .query_selector("textarea")
        .ok()
        .flatten()
        .and_then(|t| t.dyn_into::<HtmlTextAreaElement>().ok())
    else {
        return;
    };
    ta.set_value(&vstr(&p, "text"));
    dom::focus(ta.as_ref());
    let len = ta.value().len() as u32;
    let _ = ta.set_selection_range(len, len);
    let row2 = row.clone();
    dom::on_keydown(&ta, move |ev| {
 let key = ev.key();
        if key == "Enter" && !ev.shift_key() && !ev.is_composing() {
            ev.prevent_default();
            if let Some(s) = row2.query_selector("[data-qsave]").ok().flatten() {
                if let Some(h) = s.dyn_into::<web_sys::HtmlElement>().ok() { h.click(); }
            }
        }
        if key == "Escape" {
            ev.prevent_default();
            set_qedit(None);
            q_unlock();
            q_render();
        }
    });
}

/// Legacy `qBind()` — wire resume + list row actions.
pub fn q_bind() {
    let Some(list) = dom::by_id("qlist") else { return };
    if let Some(resume) = dom::by_id("qresume") {
        dom::on_click(&resume, move |_ev| {
            let sid = crate::state::conv_id();
            if sid.is_empty() {
                return;
            }
            let sid2 = sid.clone();
            api::spawn(async move {
                match api::post(
                    &format!("/sessions/{}/pending/auto-drain", sid2),
                    serde_json::json!({ "autoDrain": true }),
                )
                .await
                {
                    Ok(_) => q_load().await,
                    Err(e) => ui_kit::toast(&e),
                }
            });
        });
    }

    dom::on_event(&list, "click", move |ev| {
        let Some(target) = dom::target_el(&ev) else { return };
        let Some(row) = dom::closest(&target, ".qrow") else { return };
        let sid = crate::state::conv_id();
        if sid.is_empty() {
            return;
        }
        let pid = dom::data(&row, "pid");
        let z = settings::s().lang == "zh";

        if dom::closest(&target, "[data-qup]").is_some() || dom::closest(&target, "[data-qdown]").is_some() {
            let Some(p) = pending().into_iter().find(|x| vstr(x, "id") == pid) else { return };
            let kind = if vstr(&p, "kind") == "steer" { "steer" } else { "queue" };
            let same: Vec<Value> = pending()
                .into_iter()
                .filter(|x| (vstr(x, "kind") == "steer") == (kind == "steer"))
                .collect();
            let Some(i) = same.iter().position(|x| vstr(x, "id") == pid) else { return };
            let up = dom::closest(&target, "[data-qup]").is_some();
            let before_id = if up {
                if i > 0 { vget(&same[i - 1], "id") } else { Value::Null }
            } else if i + 2 < same.len() {
                vget(&same[i + 2], "id")
            } else {
                Value::Null
            };
            if up && i <= 0 {
                return;
            }
            if !up && i >= same.len() - 1 {
                return;
            }
            let sid2 = sid.clone();
            let pid2 = pid.clone();
            api::spawn(async move {
                let path = format!("/sessions/{}/pending/{}/reorder", sid2, enc(&pid2));
                match api::post(&path, serde_json::json!({ "beforeId": before_id })).await {
                    Ok(_) => q_load().await,
                    Err(e) => ui_kit::toast(&e),
                }
            });
            return;
        }

        if dom::closest(&target, "[data-qsend]").is_some() {
            let sid2 = sid.clone();
            let pid2 = pid.clone();
            api::spawn(async move {
                let path = format!("/sessions/{}/pending/{}/send", sid2, enc(&pid2));
                match api::post(&path, serde_json::json!({})).await {
                    Ok(r) => {
                        let promoting = r.get("status").and_then(|v| v.as_str()) == Some("promoting");
                        ui_kit::toast(if promoting {
                            if z { "正在中断当前轮并立即发送…" } else { "Interrupting current turn to send now…" }
                        } else {
                            if z { "已立即发送" } else { "Sent now" }
                        });
                        q_load().await;
                    }
                    Err(e) => ui_kit::toast(&e),
                }
            });
            return;
        }

        if dom::closest(&target, "[data-qedit]").is_some() {
            q_edit_row(&pid);
            return;
        }
        if dom::closest(&target, "[data-qcancel]").is_some() {
            set_qedit(None);
            q_unlock();
            q_render();
            return;
        }
        if dom::closest(&target, "[data-qsave]").is_some() {
            let val = row
                .query_selector("textarea")
                .ok()
                .flatten()
                .and_then(|t| t.dyn_into::<HtmlTextAreaElement>().ok())
                .map(|t| t.value())
                .unwrap_or_default();
            if val.trim().is_empty() {
                return;
            }
            let sid2 = sid.clone();
            let pid2 = pid.clone();
            let val2 = val.trim().to_string();
            api::spawn(async move {
                let path = format!("/sessions/{}/pending/{}", sid2, enc(&pid2));
                match api::patch(&path, serde_json::json!({ "text": val2 })).await {
                    Ok(r) => {
                        if let Some(upd) = r.get("pending") {
                            let pid3 = pid2.clone();
                            with_pending_list(|list| {
                                for p in list.iter_mut() {
                                    if vstr(p, "id") == pid3 {
                                        *p = upd.clone();
                                    }
                                }
                            });
                        }
                        set_qedit(None);
                        q_unlock();
                        q_render();
                    }
                    Err(e) => ui_kit::toast(&e),
                }
            });
            return;
        }
        if dom::closest(&target, "[data-qdel]").is_some() {
            let sid2 = sid.clone();
            let pid2 = pid.clone();
            api::spawn(async move {
                let path = format!("/sessions/{}/pending/{}", sid2, enc(&pid2));
                match api::delete(&path).await {
                    Ok(_) => q_load().await,
                    Err(e) => ui_kit::toast(&e),
                }
            });
        }
    });
}

/// Legacy `sendPending(q, atts, mode)` — queue / steer a message while a turn runs.
pub async fn send_pending(q: &str, atts: &[Value], mode: &str) {
    let sid = crate::state::conv_id();
    let z = settings::s().lang == "zh";
    if sid.is_empty() {
        ui_kit::toast(if z {
            "首条消息还在建立会话，等它开始后再补充"
        } else {
            "Wait for the first turn to create the session"
        });
        return;
    }
    let s = settings::s();
    let body = serde_json::json!({
        "session_id": sid,
        "text": q,
        "attachments": atts
            .iter()
            .filter(|a| !vstr(a, "path").is_empty())
            .map(|a| json!({ "path": vstr(a, "path"), "name": vstr(a, "name"), "size": vnum(a, "size", 0.0) }))
            .collect::<Vec<_>>(),
        "model": s.model,
        "permission_mode": s.perm,
        "thinking_level": crate::settings_core::clamp_lvl(),
        "plan_mode": s.plan,
        "minimal_mode": s.minimal,
        "delivery": mode,
    });
    match api::post("/chat", body).await {
        Ok(res) => {
            if crate::state::conv_id() != sid {
                return;
            }
            // Only now remove the accepted draft; anything typed during the request survives.
            let paths: HashSet<String> = atts
                .iter()
                .filter(|a| !vstr(a, "path").is_empty())
                .map(|a| vstr(a, "path"))
                .collect();
            let kept = crate::state::atts()
                .into_iter()
                .filter(|a| !paths.contains(&vstr(a, "path")))
                .collect();
            crate::state::set_atts(kept);
            crate::voice::render_atts();
            if let Some(ta) = dom::by_id("ta") {
                if dom::val(&ta).trim() == q {
                    dom::set_val(&ta, "");
                }
            }
            crate::chat_run::sync();
            let steer = res.get("mode").and_then(|v| v.as_str()) == Some("steer");
            let fb = res.get("fallbackReason").map(|r| {
                q_fallback_hint(&json!({ "fallback_reason": to_str_fallback(r) }), z)
            });
            if steer {
                ui_kit::toast(if z {
                    "已发送，等当前步骤结束后送达"
                } else {
                    "Sent — delivered after the current step"
                });
            } else if let Some(fb) = fb {
                if !fb.is_empty() {
                    ui_kit::toast(&fb);
                } else {
                    ui_kit::toast(if z {
                        "已加入队列，当前轮结束后自动发送"
                    } else {
                        "Added to the queue for the next turn"
                    });
                }
            } else {
                ui_kit::toast(if z {
                    "已加入队列，当前轮结束后自动发送"
                } else {
                    "Added to the queue for the next turn"
                });
            }
            q_load().await;
        }
        Err(e) => ui_kit::toast(&e),
    }
}

fn to_str_fallback(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

/// Legacy `qHeldChoice(count)` — callback-style modal: clear queue / keep queue / cancel.
/// Resolves with `"keep"`, `"clear"`, or `None` (cancel / backdrop / Escape).
pub fn q_held_choice<F: Fn(Option<String>) + 'static>(count: i32, cb: F) {
    let Some(wrap) = dom::by_id("qcm") else { cb(Some("keep".to_string())); return };
    let Some(box_el) = wrap.query_selector(".cfmb").ok().flatten() else {
        cb(Some("keep".to_string()));
        return;
    };
    let z = settings::s().lang == "zh";
    let t_el = dom::by_id("qcm-t");
    let d_el = dom::by_id("qcm-d");
    if let Some(t) = &t_el {
        dom::text(
            t,
            &format!(
                "{}",
                if z {
                    format!("队列中还有 {} 条待发送消息", count)
                } else {
                    format!("{} queued message{} waiting", count, if count == 1 { "" } else { "s" })
                }
            ),
        );
    }
    if let Some(d) = &d_el {
        dom::text(
            d,
            if z {
                "队列当前已暂停。直接发送这条消息前，要清空队列还是保留队列？"
            } else {
                "Queue is paused. Send this message now and clear the queue, or keep the queue as it is?"
            },
        );
    }
    let btns: Vec<El> = box_el
        .query_selector_all("[data-qc]")
        .ok()
        .map(|n| {
            (0..n.length())
                .filter_map(|i| n.item(i).and_then(|e| e.dyn_into::<El>().ok()))
                .collect()
        })
        .unwrap_or_default();
    let mut cancel: Option<El> = None;
    let mut keep: Option<El> = None;
    let mut clear: Option<El> = None;
    for b in &btns {
        match dom::data(b, "qc").as_str() {
            "cancel" => cancel = Some(b.clone()),
            "keep" => keep = Some(b.clone()),
            "clear" => clear = Some(b.clone()),
            _ => {}
        }
    }
    if let Some(b) = &cancel {
        dom::text(b, if z { "取消" } else { "Cancel" });
    }
    if let Some(b) = &keep {
        dom::text(b, if z { "保留队列并发送" } else { "Keep queue & send" });
    }
    if let Some(b) = &clear {
        dom::text(b, if z { "清空队列并发送" } else { "Clear queue & send" });
    }

    let done = Rc::new(RefCell::new(false));
    let prev = dom::active_element();
    let wrap2 = wrap.clone();
    let btns2 = btns.clone();
    let finish = Rc::new(move |v: Option<String>| {
        let mut d = done.borrow_mut();
        if *d {
            return;
        }
        *d = true;
 dom::cls(&wrap2, "open", false);
        dom::body_cls("modal-open", false);
        for b in &btns2 {
            dom::clear_click(b);
        }
        if let Some(p) = prev.clone() {
            dom::focus(&p);
        }
        cb(v);
    });

    let finish_c = finish.clone();
    if let Some(b) = &cancel {
        dom::on_click(b, move |_ev| (&*finish_c)(Some("cancel".to_string())));
    }
    let finish_k = finish.clone();
    if let Some(b) = &keep {
        dom::on_click(b, move |_ev| (&*finish_k)(Some("keep".to_string())));
    }
    let finish_x = finish.clone();
    if let Some(b) = &clear {
        dom::on_click(b, move |_ev| (&*finish_x)(Some("clear".to_string())));
    }
    let finish_b = finish.clone();
    let wrap3 = wrap.clone();
    let wrap3_c = wrap3.clone();
    dom::on_event(&wrap3, "click", move |ev| {
        if dom::target_el(&ev).as_ref() == Some(&wrap3_c) {
            (&*finish_b)(None);
        }
    });

    // Escape / Enter / Tab keys mirror the legacy dialog trap.
    let finish_kd = finish.clone();
    let wrap4 = wrap.clone();
    dom::on_event(&wrap4, "keydown", move |ev| {
        let kev = ev.dyn_ref::<web_sys::KeyboardEvent>();
        let k = kev.as_ref().map(|e| e.key()).unwrap_or_default();
        let shift = kev.as_ref().map(|e| e.shift_key()).unwrap_or(false);
        if k == "Escape" {
            ev.prevent_default();
            dom::stop(&ev);
            (&*finish_kd)(None);
        } else if k == "Enter" {
            if let Some(cur) = dom::active_element() {
                if btns.iter().any(|b| b == &cur) {
                    ev.prevent_default();
                    dom::stop(&ev);
                    (&*finish_kd)(Some(dom::data(&cur, "qc")));
                }
            }
        } else if k == "Tab" {
            ev.prevent_default();
            let i = btns.iter().position(|b| Some(b) == dom::active_element().as_ref()).unwrap_or(btns.len());
            let n = if shift {
                if i <= 0 { btns.len() - 1 } else { i - 1 }
            } else if i >= btns.len().saturating_sub(1) {
                0
            } else {
                i + 1
            };
            if let Some(b) = btns.get(n) {
                dom::focus(b);
            }
        }
    });

    dom::body_cls("modal-open", true);
    dom::cls(&wrap, "open", true);
    if let Some(k) = &keep {
        let k2 = k.clone();
        dom::set_timeout(60, move || dom::focus(&k2));
    }
}

// ------------------------------------------------------------------ turn lifecycle

/// Legacy `resetTurn()` — drop buffered text, clear turn-scoped state.
pub fn reset_turn() {
    drop_text();
    // clearPermTimers() lives in chat_perm (still a stub).
    crate::chat_run::set_cur_a(None);
    crate::chat_run::set_turn_saw_error(false);
    crate::chat_run::set_cur_stream(None);
    crate::chat_run::set_cur_think_el(None);
    crate::chat_run::set_cur_text("".to_string());
    crate::tools_ui::clear_tool_els();
    crate::chat_run::set_turn_saw_tool(false);
    crate::chat_run::sig_disarm_stop();
    crate::chat_run::set_think_start(0.0);
}

/// Legacy `startTurnUI()` — build the in-flight assistant bubble and reset turn state.
pub fn start_turn_ui() {
    let a = crate::chat_msg::a_msg(None, true, dom::now_ms());
    crate::chat_run::set_cur_a(Some(a.clone()));
    crate::chat_msg::wk_start_(&a);
    crate::chat_run::set_cur_text("".to_string());
    crate::chat_run::set_cur_stream(None);
    crate::chat_run::set_cur_think_el(None);
    crate::tools_ui::clear_tool_els();
    crate::chat_run::set_turn_saw_tool(false);
    crate::chat_run::set_turn_t0(dom::now_ms());
    crate::chat_run::sync_jump();
    stream::follow();
    crate::sidebar::tidy_turn_footers();
}

// ------------------------------------------------------------------ thinking block

/// Legacy `fitThink(el)` — cap the thinking body to 8 rows, stick to the bottom.
pub fn fit_think(el: &El) {
    let Some(body) = el.query_selector(".thbody").ok().flatten() else { return };
    let el2 = el.clone();
    dom::raf(move || {
        let cs = dom::win().get_computed_style(&body).ok().flatten();
        let max_h = cs.as_ref().and_then(|c| c.get_property_value("max-height").ok()).unwrap_or_default();
        let max_h: f64 = max_h.parse().unwrap_or(0.0);
        let clipped = max_h > 0.0 && dom::scroll_height(&body) > max_h + 1.0;
        dom::cls(&el2, "clipped", clipped);
        if clipped && dom::has_cls(&el2, "open") {
            dom::set_scroll_top(&body, dom::scroll_height(&body));
        }
        dom::cls(&el2, "top", dom::scroll_top(&body) <= 1.0);
    });
}

/// Legacy `bindThink(el)` — header click toggles open; scroll updates top fade.
pub fn bind_think(el: &El) {
    let Some(head) = el.query_selector(".thh").ok().flatten() else { return };
    let el2 = el.clone();
    dom::on_click(&head, move |_ev| {
        dom::set_data(&el2, "user", "1");
        dom::cls(&el2, "open", !dom::has_cls(&el2, "open"));
        fit_think(&el2);
    });
    if let Some(body) = el.query_selector(".thbody").ok().flatten() {
        let el3 = el.clone();
        let body2 = body.clone();
        dom::on_event(&body, "scroll", move |_ev| {
            dom::cls(&el3, "top", dom::scroll_top(&body2) <= 1.0);
        });
    }
}

/// Legacy `renderReasoning(text)` — append reasoning to the current think block.
pub fn render_reasoning(text: &str) {
    if crate::chat_run::cur_a().is_none() {
        return;
    }
    let s = settings::s();
    // Reasoning disabled: drop the provider's reasoning_content here too (replay parity).
    if s.lvl == 0.0 || !s.think {
        return;
    }
    // Reasoning between tool calls stays hidden unless toolThink is on.
    if !s.tool_think && crate::chat_run::turn_saw_tool() {
        return;
    }
    let think_el = match crate::chat_run::cur_think_el() {
        Some(el) => el,
        None => {
            let el = dom::create("div");
            dom::attr(&el, "class", "th open");
            let head = icons::think_head_html(&format!("<span class=\"shim\">{}</span>", i18n::t("thinking")));
            dom::html(&el, &format!(
                "{head}<div class=\"thb\"><div class=\"thbody\"></div></div>"
            ));
            if let Some(shim) = el.query_selector(".shim").ok().flatten() {
                crate::chat_msg::shim_sync(&shim);
            }
            bind_think(&el);
            let host = crate::chat_run::cur_a().and_then(|a| a.query_selector(".ab").ok().flatten());
            if let Some(host) = host {
                dom::append(&host, &el);
            }
            if crate::chat_run::think_start() == 0.0 {
                crate::chat_run::set_think_start(dom::now_ms());
            }
            crate::chat_run::set_cur_think_el(Some(el.clone()));
            el
        }
    };
    let Some(body) = think_el.query_selector(".thbody").ok().flatten() else { return };
    let mut acc = format!("{}{}", dom::get_text(&body), text);
    const CAP: usize = 65536;
    if acc.chars().count() > CAP {
        let tail: String = acc.chars().rev().take(CAP).collect::<String>().chars().rev().collect();
        acc = format!("…{tail}");
    }
    dom::text(&body, &acc);
    fit_think(&think_el);
    stream::follow();
}

/// Legacy `replayEvent(ev)` — re-apply one stored shadow event on session reopen.
/// Rebuilds the view only; it does NOT re-record into the shadow buffer.
pub fn replay_event(ev: &Value) {
    if crate::chat_run::cur_a().is_none() {
        return;
    }
    match vstr(ev, "type").as_str() {
        "reasoning.delta" => render_reasoning(&vstr(ev, "text")),
        "tool.call" => {
            crate::chat_run::set_turn_saw_tool(true);
            if let Some(think) = crate::chat_run::cur_think_el() {
                crate::chat_msg::finish_think(&think);
            }
            crate::chat_run::set_cur_think_el(None);
            crate::chat_run::set_think_start(0.0);
            crate::chat_run::set_cur_stream(None);
            let ev_args = vget(ev, "args");
            let has_args = ev_args.is_object() && !ev_args.as_object().unwrap().is_empty();
            let call_id = vstr(ev, "callId");
            let mut card = crate::tools_ui::tool_el(&call_id);
            if card.is_none() || card.as_ref().map(|c| c.is_connected()).unwrap_or(false) == false {
                let desc0 = crate::session_ops::tool_desc(&vstr(ev, "tool"), &ev_args)
                    .trim()
                    .to_string();
                let desc0 = if desc0.is_empty() { vstr(ev, "tool") } else { desc0 };
                let Some(host) = crate::chat_run::cur_a().and_then(|a| a.query_selector(".ab").ok().flatten()) else { return };
                let c = crate::tools_ui::tool_card(&host, &call_id, &vstr(ev, "tool"), &desc0);
 dom::set_data(&c, "args", &serde_json::to_string(&ev_args).unwrap_or_default());
                crate::tools_ui::set_tool_el(&call_id, c.clone());
                card = Some(c);
            }
            if has_args {
                if let Some(card) = card {
                    dom::set_data(&card, "args", &serde_json::to_string(&ev_args).unwrap_or_default());
                    let d = if vget(ev, "desc").is_null() {
                        crate::session_ops::tool_desc(&vstr(ev, "tool"), &ev_args)
                    } else {
                        vstr(ev, "desc")
                    };
                    if !d.is_empty() {
                        dom::set_data(&card, "desc", &d);
                        if let Some(b) = card.query_selector(".fi b").ok().flatten() {
                            let txt = if d.len() > 120 {
                                format!("{}…", &d[..120])
                            } else {
                                d.clone()
                            };
                            dom::text(&b, &txt);
                        }
                    }
                    crate::tools_ui::show_args_body(&card, "ghost");
                    crate::tools_ui::preview_diff_add(&card, &ev_args);
                }
            }
        }
        "tool.args" => {
            let call_id = vstr(ev, "callId");
            if let Some(card) = crate::tools_ui::tool_el(&call_id) {
                if !vstr(ev, "delta").is_empty() {
                    crate::tools_ui::apply_tool_args_delta(&card, &vstr(ev, "delta"));
                }
            }
        }
        "tool.result" => {
            let call_id = vstr(ev, "callId");
            if let Some(card) = crate::tools_ui::tool_el(&call_id) {
                crate::tools_ui::fill_tool_card(
                    &card,
                    &vget(ev, "display"),
                    vbool(ev, "ok", false),
                    &vstr(ev, "title"),
                    true,
                );
            }
        }
        "tool.progress" => {
            let call_id = vstr(ev, "callId");
            let chunk = vstr(ev, "chunk");
            if !chunk.is_empty() {
                if let Some(card) = crate::tools_ui::tool_el(&call_id) {
                    let mut pre = card.query_selector(".prog").ok().flatten();
                    if pre.is_none() {
                        if let Some(dc) = card.query_selector(".dc-in").ok().flatten() {
                            let p = dom::create("pre");
                            dom::attr(&p, "class", "prog");
                            dom::append(&dc, &p);
                            pre = Some(p);
                        }
                    }
                    if let Some(pre) = pre {
                        dom::text(&pre, &format!("{}{}", dom::get_text(&pre), chunk));
                    }
                }
            }
        }
        _ => {}
    }
}

// ------------------------------------------------------------------ per-frame text queue

// Legacy `TXQ` / `TXRAF` — coalesce text deltas to one write per animation frame.
crate::gcell!(txq: String = String::new());
crate::gcell!(tx_raf: i32 = 0);

fn raf_once<F: FnOnce() + 'static>(f: F) -> i32 {
    let cb = wasm_bindgen::closure::Closure::once_into_js(f);
    dom::win()
        .request_animation_frame(cb.unchecked_ref())
        .unwrap_or(0)
}

/// Legacy `qText(chunk)` — buffer a chunk, schedule one flush.
pub fn q_text(chunk: &str) {
    if chunk.is_empty() {
        return;
    }
    with_txq(|q| q.push_str(chunk));
    if tx_raf() == 0 {
        let id = raf_once(|| flush_text());
        set_tx_raf(id);
    }
}

/// Legacy `flushText()` — write the buffered text into the current stream.
pub fn flush_text() {
    if tx_raf() != 0 {
 dom::win().cancel_animation_frame(tx_raf());
        set_tx_raf(0);
    }
    let b = txq();
    set_txq(String::new());
    if b.is_empty() {
        return;
    }
    if crate::chat_run::cur_a().is_none() {
        start_turn_ui();
    }
    let stream_rc = match crate::chat_run::cur_stream() {
        Some(s) => s,
        None => {
            let Some(a) = crate::chat_run::cur_a() else { return };
            let Some(host) = a.query_selector(".ab").ok().flatten() else { return };
            let p = dom::create("p");
            dom::append(&host, &p);
            let rc = stream::mk_stream(&p);
            crate::chat_run::set_cur_stream(Some(rc.clone()));
            rc
        }
    };
    stream::swrite(&stream_rc, &b, crate::chat_run::sig().as_deref());
    stream::follow();
}

/// Legacy `dropText()` — discard the buffered text batch (turn/session switch).
pub fn drop_text() {
    set_txq(String::new());
    if tx_raf() != 0 {
        dom::win().cancel_animation_frame(tx_raf());
        set_tx_raf(0);
    }
}

/// Legacy `finishAllThink(root)` — close every thinking block in the bubble.
pub fn finish_all_think(root: Option<&El>) {
    let host = root.cloned().or_else(|| crate::chat_run::cur_a());
    if let Some(host) = host {
        for el in dom::qsa_in(&host, ".th") {
            crate::chat_msg::finish_think(&el);
        }
    }
    crate::chat_run::set_cur_think_el(None);
    crate::chat_run::set_think_start(0.0);
}

// ------------------------------------------------------------------ init

/// Legacy top-level wiring: `qBind()`.
pub fn init() {
    q_bind();
}
