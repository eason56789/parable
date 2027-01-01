//! SSE event dispatch, status bar, event-stream connection & self-healing.
//!
//! Port of legacy-js.txt:
//!   - 8159–9032  `dispatch` / `fmtMs` / `dshRoundedPercentUnits` /
//!     `dshDisplayPercentUnits` / `fmtCacheHitPct` / `tokenBucketsHitText` /
//!     `applyStatus` / `resetStatus` (+ panel-toggle / link-routing listeners)
//!   - 18693–18816 `escStopPress` / `disarmBusyWatchdog` / `stopTurnProbe` /
//!     `startTurnProbe` / `onEventsLost`
//!   - 19166–19418 `createEventStream` / `connectEvents` / `ensureEvents` /
//!     `restorePending` / `loadServerStatus`
//!
//! The legacy manual `fetch + ReadableStream` event stream is replaced by the
//! native `EventSource` helpers in `crate::api` (open_sse / es_on_message /
//! es_on_error / es_on_open / close_sse). Reconnect backoff, seq watermark and
//! watchdog/self-healing logic are preserved.

use crate::api;
use crate::dom;
use crate::i18n;
use crate::settings;
use crate::state;
use crate::ui_kit;
use crate::util::{no_emoji, to_str, truthy, vbool, vget, vnum, vstr, varr};
use serde_json::Value;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::JsCast;
use wasm_bindgen::JsValue;
use web_sys::{Element, EventSource};

// ---------------------------------------------------------------------------
// Module-local globals (legacy top-level `let`/`const`).
// `lastSeq` lives in `state::last_seq`; everything else that belongs to this
// module is kept here in `gcell!` thread-locals.
// ---------------------------------------------------------------------------

crate::gcell!(es: Option<EventSource> = None);
crate::gcell!(busy_watchdog: i32 = 0);
crate::gcell!(turn_probe_timer: i32 = 0);
crate::gcell!(turn_probe_busy: bool = false);
crate::gcell!(es_retry: i32 = 0);
crate::gcell!(sse_warned: bool = false);
crate::gcell!(bad_warned: bool = false);
crate::gcell!(reconnect_timer: i32 = 0);
crate::gcell!(bad_run: i32 = 0);
crate::gcell!(esc_stop_n: i32 = 0);
crate::gcell!(esc_stop_at: f64 = 0.0);
crate::gcell!(sess_refresh_at: f64 = 0.0);
crate::gcell!(takeover_active: bool = false);
crate::gcell!(pub app_ver: String = String::new());

const ESC_STOP_GAP: f64 = 1600.0;

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

fn is_connected(el: &Element) -> bool {
    el.dyn_ref::<web_sys::Node>()
        .map(|n| n.is_connected())
        .unwrap_or(false)
}

/// `kfmt(v)` — compact number for the status bar (950 → "950", 12_400 → "12.4K").
fn kfmt(v: f64) -> String {
    let v = if v.is_nan() { 0.0 } else { v };
    if v < 1000.0 {
        format!("{}", v as i64)
    } else if v < 10000.0 {
        format!("{:.1}K", v / 1000.0)
    } else {
        format!("{:.0}K", v / 1000.0)
    }
}

/// `Number.prototype.toLocaleString()` — comma-grouped integer text.
fn fmt_int(v: f64) -> String {
    let s = format!("{}", v as i64);
    let neg = s.starts_with('-');
    let digits = if neg { &s[1..] } else { s.as_str() };
    let mut out = String::new();
    let chars: Vec<char> = digits.chars().collect();
    let n = chars.len();
    for (i, c) in chars.iter().enumerate() {
        out.push(*c);
        let from_end = n - i - 1;
        if from_end > 0 && from_end % 3 == 0 {
            out.push(',');
        }
    }
    if neg {
        format!("-{out}")
    } else {
        out
    }
}

/// `fmtMs(ms)` — ms → human readable duration (ms / s / m:ss / h m s).
pub fn fmt_ms(ms: f64) -> String {
    let ms = if ms.is_nan() { 0.0 } else { ms };
    if ms <= 0.0 {
        return i18n::tf("dur_s", &[("n", "0")]);
    }
    if ms < 1000.0 {
        return format!("{} {}", ms as i64, i18n::t("u_ms"));
    }
    let s = ms / 1000.0;
    if s < 60.0 {
        let r = (s * 10.0).round() / 10.0;
        return i18n::tf("dur_s", &[("n", &format!("{r}"))]);
    }
    let total = s.round() as i64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let r = total % 60;
    let mut parts: Vec<String> = Vec::new();
    if h > 0 {
        parts.push(i18n::tf("dur_h", &[("n", &format!("{h}"))]));
    }
    if h > 0 || m > 0 {
        parts.push(i18n::tf("dur_m", &[("n", &format!("{m}"))]));
    }
    parts.push(i18n::tf("dur_s", &[("n", &format!("{r}"))]));
    parts.join(" ")
}

// ---- cache hit ratio (ported line-by-line from the DeepSeek harness) ----

fn dsh_rounded_percent_units(cache_read: f64, denominator: f64, decimal_places: i32) -> f64 {
    let units_per_percent = if decimal_places == 0 { 1.0 } else { 10.0 };
    let scale = units_per_percent * 100.0;
    let doubled_scale = scale * 2.0;
    let denominator_quotient = (denominator / doubled_scale).floor();
    let denominator_remainder = denominator % doubled_scale;
    let mut lower = 0.0_f64;
    let mut upper = scale;
    while lower < upper {
        let candidate = ((lower + upper + 1.0) / 2.0).floor();
        let factor = candidate * 2.0 - 1.0;
        let threshold = factor * denominator_quotient
            + (factor * denominator_remainder / doubled_scale).ceil();
        if cache_read >= threshold {
            lower = candidate;
        } else {
            upper = candidate - 1.0;
        }
    }
    lower
}

fn dsh_display_percent_units(units: f64, decimal_places: i32) -> String {
    if decimal_places == 0 {
        return format!("{}", units as i64);
    }
    let whole = (units / 10.0).floor();
    let tenths = (units % 10.0) as i64;
    if tenths == 0 {
        format!("{}", whole as i64)
    } else {
        format!("{whole}.{tenths}")
    }
}

/// `fmtCacheHitPct` — returns `None` when promptTokens ≤ 0 (caller shows "—").
pub fn fmt_cache_hit_pct(cache_read_tokens: f64, prompt_tokens: f64, decimal_places: i32) -> Option<String> {
    let dp = if decimal_places == 1 { 1 } else { 0 };
    let mut read = (cache_read_tokens.max(0.0)).round();
    let prompt = prompt_tokens.round();
    if prompt <= 0.0 {
        return None;
    }
    if read > prompt {
        read = prompt;
    }
    let missed = prompt - read;
    if missed == 0.0 {
        return Some("100".to_string());
    }
    let rounded_units = dsh_rounded_percent_units(read, prompt, dp);
    let full_hit_units = if dp == 0 { 100.0 } else { 1000.0 };
    if rounded_units < full_hit_units {
        return Some(dsh_display_percent_units(rounded_units, dp));
    }
    let mut distinguishing_places = 1_i32;
    let mut scaled_double_gap = missed * 200.0;
    let denominator_tens = (prompt / 10.0).floor();
    while scaled_double_gap <= denominator_tens {
        scaled_double_gap *= 10.0;
        distinguishing_places += 1;
    }
    let denominator_ones = prompt % 10.0;
    let mut rounded_loss = 5_i64;
    for loss in 1..5 {
        let factor = (loss * 2 + 1) as f64;
        let threshold =
            factor * denominator_tens + (factor * denominator_ones / 10.0).floor();
        if scaled_double_gap <= threshold {
            rounded_loss = loss;
            break;
        }
    }
    let nines = "9".repeat((distinguishing_places - 1).max(0) as usize);
    Some(format!("99.{nines}{}", 10 - rounded_loss as i64))
}

/// `tokenBucketsHitText(tk, decimalPlaces)` — hit% text from the three buckets.
pub fn token_buckets_hit_text(tk: &Value, decimal_places: i32) -> String {
    let read = vnum(tk, "cacheRead", 0.0);
    let unc = vnum(tk, "uncached", 0.0);
    let write = vnum(tk, "cacheWrite", 0.0);
    match fmt_cache_hit_pct(read, unc + read + write, decimal_places) {
        None => "—".to_string(),
        Some(s) => format!("{s}%"),
    }
}

// ---------------------------------------------------------------------------
// Status bar
// ---------------------------------------------------------------------------

fn set_text(id: &str, text: &str) {
    if let Some(el) = dom::by_id(id) {
        dom::text(&el, text);
    }
}

/// `applyStatus(ev)` — refresh the three-bar status strip + the three popovers.
pub fn apply_status(ev: &Value) {
    let turns = vnum(ev, "turns", 0.0);
    let steps = vnum(ev, "steps", 0.0);
    let tps_raw = vget(ev, "tps");
    let tps_num = if tps_raw.is_null() || tps_raw.as_str() == Some("") {
        f64::NAN
    } else {
        tps_raw.as_f64().unwrap_or(f64::NAN)
    };
    let tps_tx = if tps_num.is_finite() && tps_num > 0.0 {
        format!("{:.1} tok/s", tps_num)
    } else {
        "—".to_string()
    };

    set_text(
        "sb-stats-tx",
        &format!(
            "{} {} {} {} · {tps_tx}",
            turns as i64,
            i18n::t("u_turns"),
            steps as i64,
            i18n::t("u_steps")
        ),
    );
    set_text(
        "p-stats-top",
        &format!(
            "{} {} {} {}",
            turns as i64,
            i18n::t("u_turns"),
            steps as i64,
            i18n::t("u_steps")
        ),
    );
    set_text("p-tps", &tps_tx);

    set_text("p-model-ms", &fmt_ms(vnum(ev, "modelMs", 0.0)));
    set_text("p-tool-ms", &fmt_ms(vnum(ev, "toolMs", 0.0)));
    set_text("p-ttft", &fmt_ms(vnum(ev, "ttftMs", 0.0)));

    let tk = vget(ev, "tokens");
    let total = vnum(&tk, "total", 0.0);
    let hit_tx = token_buckets_hit_text(&tk, 0);
    set_text(
        "sb-token-tx",
        &format!("{} tok · {} {hit_tx}", kfmt(total), i18n::t("cache_hit")),
    );
    set_text("p-token-top", &format!("{} tok", fmt_int(total)));
    set_text("p-cache-hit", &hit_tx);
    set_text(
        "p-uncached",
        &format!("{} tok", fmt_int(vnum(&tk, "uncached", 0.0))),
    );
    set_text(
        "p-cache-read",
        &format!("{} tok", fmt_int(vnum(&tk, "cacheRead", 0.0))),
    );
    if dom::by_id("p-cache-write").is_some() {
        set_text(
            "p-cache-write",
            &format!("{} tok", fmt_int(vnum(&tk, "cacheWrite", 0.0))),
        );
    }
    set_text(
        "p-output",
        &format!("{} tok", fmt_int(vnum(&tk, "output", 0.0))),
    );

    let cx = vget(ev, "context");
    let used = vnum(&cx, "used", 0.0);
    let limit = vnum(&cx, "limit", 128000.0);
    let pct = if limit > 0.0 {
        ((used / limit) * 100.0).round() as i64
    } else {
        0
    };
    set_text("sb-ctx-tx", &format!("{pct}%"));
    // Context warn colour (settings → Agent behaviour → warn threshold).
    if let Some(el) = dom::by_id("sb-ctx-tx") {
        let warn = settings::s().ctx_warn_pct.max(0.0);
        let color = if pct as f64 >= warn + 10.0 {
            "var(--danger-text)"
        } else if pct as f64 >= warn {
            "#e0a03c"
        } else {
            ""
        };
        dom::style(&el, "color", color);
    }
    set_text("p-ctx-pct", &format!("{pct}%"));
    set_text("p-ctx-val", &format!("~{} / {}", kfmt(used), kfmt(limit)));

    let denom = if used > 0.0 { used } else { 1.0 };
    let sys = vnum(&cx, "system", 0.0);
    let tools = vnum(&cx, "tools", 0.0);
    let msgs = vnum(&cx, "messages", 0.0);
    if let Some(el) = dom::by_id("p-bar-sys") {
        dom::style(&el, "width", &format!("{}%", (sys / denom * 100.0).round()));
    }
    if let Some(el) = dom::by_id("p-bar-tools") {
        dom::style(&el, "width", &format!("{}%", (tools / denom * 100.0).round()));
    }
    if let Some(el) = dom::by_id("p-bar-msgs") {
        dom::style(&el, "width", &format!("{}%", (msgs / denom * 100.0).round()));
    }
    set_text("p-sys", &format!("~{}", kfmt(sys)));
    set_text("p-tools", &format!("~{}", kfmt(tools)));
    set_text("p-msgs", &format!("~{}", kfmt(msgs)));
}

/// `resetStatus()` — zero the status bar (markup ships placeholder numbers).
pub fn reset_status() {
    apply_status(&serde_json::json!({
        "turns": 0, "steps": 0, "tps": 0, "tokens": {}, "context": {}
    }));
}

// ---------------------------------------------------------------------------
// Event dispatch
// ---------------------------------------------------------------------------

/// `dispatch(ev)` — route an SSE event by `ev.type` (see docs/ARCHITECTURE.md §1).
pub fn dispatch(ev: Value) {
    if !truthy(&ev) || vget(&ev, "type").is_null() {
        return;
    }
    // Seq de-dup: hello has seq=0 (falsy) and always passes; on reconnect the
    // watermark is NOT cleared (the replay events are de-duped by it).
    let seq = vnum(&ev, "seq", 0.0);
    if seq > 0.0 && seq <= state::last_seq() {
        return;
    }
    if seq > 0.0 {
        state::set_last_seq(seq);
    }

    // Sidebar (side chat) events are filtered before the main-conversation
    // isolation: its auxiliary conversation is independent.
    crate::sp_agent::sp_on_event(&ev);

    let sid = vstr(&ev, "sessionId");
    if !state::ignore_sid().is_empty() && sid == state::ignore_sid() {
        return;
    }

    let ev_type = vstr(&ev, "type");

    // Per-turn inflight bookkeeping (must run before the session guard).
    if ev_type == "turn.start" {
        crate::chat_run::turn_t0_set(&sid, dom::now_ms());
        crate::chat_run::wk_start_del(&sid);
        crate::chat_run::done_turns_del(&sid);
        crate::chat_run::inflight_turn_set(&sid, vstr(&ev, "turnId"));
    }
    if ev_type == "turn.start" || ev_type == "turn.end" {
        let now = dom::now_ms();
        if now - sess_refresh_at() >= 3000.0 {
            set_sess_refresh_at(now);
            crate::sidebar::load_sessions(true);
        }
        crate::sidebar::refresh_dots();
    }

    if ev_type == "turn.end" {
        crate::tools_ui::settle_all_rolls(None);
        crate::chat_run::set_inflight(&sid, false);
        crate::workspace::pb_refresh();
        crate::chat_run::inflight_turn_del(&sid);
        crate::chat_run::done_turns_set(
            &sid,
            vstr(&ev, "turnId"),
            vget(&ev, "ms").as_f64(),
        );
        let cid = state::conv_id();
        if !cid.is_empty() && cid == sid {
            crate::sidebar::consume_dot(&sid);
        }
        crate::chat_run::turn_t0_del(&sid);
        crate::chat_run::wk_start_del(&sid);
        if !cid.is_empty() && cid == sid {
            crate::chat_queue::shadow_del(&sid);
        } else {
            crate::chat_queue::shadow_mark_ended(&sid);
        }
    }

    // In-flight recordings must land before the session filter: background
    // conversation deltas still go into the SHADOW buffer for replay on return.
    if ev_type == "text.delta" {
        crate::chat_queue::shadow_text_add(&sid, &vstr(&ev, "text"));
    } else if ev_type == "reasoning.delta"
        || ev_type == "tool.call"
        || ev_type == "tool.result"
        || ev_type == "tool.progress"
        || ev_type == "tool.args"
        || ev_type == "step.persisted"
    {
        crate::chat_queue::shadow_push(&sid, &ev);
    }

    // Session ownership guard: with no bound session only claimable control
    // events (session.start / turn.start) are allowed through.
    let cur_sid = state::conv_id();
    let pg = crate::ui_kit::page_now().unwrap_or_default();
    let tm_pass = pg == "team"
        && matches!(
            ev_type.as_str(),
            "team.mindmap" | "team.task" | "team.mode" | "subagent.start" | "subagent.end"
        );
    if !sid.is_empty() && sid != cur_sid && !tm_pass {
        if cur_sid.is_empty() {
            let claimable = ev_type == "session.start" || ev_type == "turn.start";
            let known = crate::chat_run::expect_bubble()
                && !crate::chat_run::pending_sid().is_empty()
                && sid == crate::chat_run::pending_sid();
            if !claimable && !known {
                if ev_type == "turn.end" {
                    crate::chat_run::set_inflight(&sid, false);
                }
                return;
            }
        } else {
            if ev_type == "turn.start" || ev_type == "turn.end" {
                if ev_type == "turn.start" {
                    crate::chat_run::set_inflight(&sid, true);
                }
                let now = dom::now_ms();
                if now - sess_refresh_at() >= 3000.0 {
                    set_sess_refresh_at(now);
                    crate::sidebar::load_sessions(true);
                }
            }
            return;
        }
    }

    // Dock (floating terminal) events carry no sessionId; route separately.
    if ev_type == "term.start" || ev_type == "term.end" {
        crate::dk_panel::dk_event(&ev);
    } else if !cur_sid.is_empty() && sid == cur_sid {
        crate::dk_panel::dk_event(&ev);
    }

    // Mind-map module live sync (out of scope for this crate; best-effort hook).
    mm_on_sse(&ev);

    match ev_type.as_str() {
        "hello" => {
            // Server restarted seq from 1: reset the watermark when the hello
            // `latest` field says so (replayed events are still de-duped).
            let latest = vget(&ev, "latest");
            if !latest.is_null() && latest.as_f64().unwrap_or(0.0) < state::last_seq() {
                state::set_last_seq(0.0);
            }
        }

        "session.start" => {
            // Side chat's own session: list only, main view untouched.
            if vbool(&ev, "side", false) {
                crate::sidebar::load_sessions(true);
                return;
            }
            let conv = state::conv();
            let same = conv.as_ref().map(|c| vstr(c, "id")) == Some(sid.clone());
            if same {
                // Already current: backfill title only.
                if vget(conv.as_ref().unwrap(), "title").is_null() && !vstr(&ev, "title").is_empty() {
                    if let Some(c) = state::conv() {
                        let mut c = c;
                        c["title"] = Value::String(vstr(&ev, "title"));
                        state::set_conv(Some(c));
                    }
                    if let Some(el) = dom::by_id("ttl") {
                        dom::text(&el, &no_emoji(&vstr(&ev, "title")));
                    }
                }
                return;
            }
            // Claim only when this end just sent the first message and is still
            // waiting for the session binding.
            let mine = crate::chat_run::awaiting_session()
                && state::conv_id().is_empty()
                && (crate::chat_run::pending_sid().is_empty() || sid == crate::chat_run::pending_sid())
                && sid != state::ignore_sid();
            if !mine {
                crate::sidebar::load_sessions(true);
                return;
            }
            let prev_title = to_str(&state::conv_field("title"));
            let prev_ws = to_str(&state::conv_field("workspace"));
            let new_conv = serde_json::json!({
                "id": sid,
                "title": prev_title.non_empty_or(&vstr(&ev, "title")),
                "workspace": prev_ws.non_empty_or(&vstr(&ev, "workspace")),
            });
            state::set_conv(Some(new_conv));
            crate::sp_core::sp_conv_adopt(&sid);
            state::set_ignore_sid("");
            crate::chat_run::set_awaiting_session(false);
            crate::chat_run::set_pending_sid("");
            if let Some(el) = dom::by_id("ttl") {
                dom::text(&el, &no_emoji(&to_str(&state::conv_field("title"))));
            }
            crate::sidebar::add_rc(&serde_json::json!({
                "id": sid,
                "t": to_str(&state::conv_field("title")),
                "ts": dom::now_ms(),
            }));
            dom::body_cls("chat", true);
            crate::sidebar::load_sessions(true);
            settings::apply(true);
        }

        "term.end" => {
            if vstr(&ev, "origin") == "agent"
                && vbool(&ev, "notifyAgent", false)
                && !state::conv_id().is_empty()
                && sid == state::conv_id()
            {
                crate::chat_msg::bg_sys_note(&ev);
            }
        }

        "turn.start" => {
            crate::chat_run::set_inflight(&sid, true);
            if state::conv_id() != sid {
                crate::chat_run::done_turns_del(&sid);
            }
            if state::conv_id() == sid {
                crate::chat_run::set_turn_saw_tool(false);
                // Stop pressed while this turn was still being created (before
                // `turn.start` reached us)? `run()` already set busy + mute;
                // do not re-arm/clear the token here — nudge the backend again
                // now that the turn is registered so the stop is not lost.
                let stop_pending = crate::chat_run::sig_mute() && state::busy();
                state::set_busy(true);
                crate::tools_ui::hide_retry_line();
                if stop_pending {
                    let sid_c = sid.clone();
                    api::spawn(async move {
                        crate::chat_run::interrupt_retry(&sid_c).await;
                    });
                } else {
                    crate::chat_run::sig_arm();
                    crate::chat_run::sig_disarm_stop();
                }
                crate::chat_run::sync();
                crate::chat_queue::q_load();
            } else if state::conv_id().is_empty() {
                // Fallback binding when session.start was lost (reconnect /
                // out-of-order). Only claim a turn whose text matches our pending
                // text; otherwise mark ignoreSid for later events.
                let pending_text = crate::chat_run::pending_text();
                let mine = crate::chat_run::awaiting_session()
                    && state::conv_id().is_empty()
                    && !vstr(&ev, "text").trim().is_empty()
                    && vstr(&ev, "text") == pending_text;
                if mine {
                    if let Some(mut c) = state::conv() {
                        c["id"] = Value::String(sid.clone());
                        state::set_conv(Some(c));
                    }
                    state::set_ignore_sid("");
                    crate::chat_run::set_awaiting_session(false);
                    crate::chat_run::set_pending_sid("");
                    let stop_pending = crate::chat_run::sig_mute()
                        && crate::chat_run::pending_interrupt();
                    state::set_busy(true);
                    if stop_pending {
                        // Stop was pressed before the session id was known:
                        // keep the token armed and interrupt once registered.
                        let sid_c = sid.clone();
                        api::spawn(async move {
                            crate::chat_run::interrupt_retry(&sid_c).await;
                        });
                    } else {
                        crate::chat_run::sig_arm();
                    }
                    crate::sidebar::add_rc(&serde_json::json!({
                        "id": sid,
                        "t": to_str(&state::conv_field("title")),
                        "ts": dom::now_ms(),
                    }));
                    crate::sidebar::load_sessions(true);
                    crate::chat_run::sync();
                } else if !crate::chat_run::awaiting_session() {
                    state::set_ignore_sid(&sid);
                    let now = dom::now_ms();
                    if now - sess_refresh_at() >= 3000.0 {
                        set_sess_refresh_at(now);
                        crate::sidebar::load_sessions(true);
                    }
                    return;
                }
            } else {
                return;
            }
            // Non-local turns (scheduled delivery, retry) get their user bubble
            // from the event text; retries have empty text and draw no bubble.
            if !crate::chat_run::expect_bubble() && !vstr(&ev, "text").trim().is_empty() {
                crate::chat_msg::u_msg(&vstr(&ev, "text"), None, &[], None, false);
            }
            crate::chat_run::set_expect_bubble(false);
            if crate::chat_run::cur_a().is_none() {
                crate::chat_queue::start_turn_ui();
            }
            start_turn_probe();
        }

        "events.lost" => {
            let ev2 = ev.clone();
            api::spawn(async move { on_events_lost(ev2).await });
        }

        "model.retry" => {
            if crate::chat_run::cur_a().is_none() {
                crate::chat_queue::start_turn_ui();
            }
            crate::tools_ui::show_retry_line(&ev);
            crate::stream::follow();
        }

        "reasoning.delta" => {
            if crate::chat_run::sig_mute() {
                return;
            }
            // Reasoning disabled: the provider may still stream reasoning_content;
            // drop it rather than build an empty, unopenable think block.
            if settings::s().lvl == 0.0 {
                crate::tools_ui::hide_retry_line();
                return;
            }
            crate::tools_ui::hide_retry_line();
            crate::chat_queue::render_reasoning(&vstr(&ev, "text"));
        }

        "text.delta" => {
            if crate::chat_run::sig_mute() {
                return;
            }
            crate::tools_ui::hide_retry_line();
            // Text start = reasoning end: close any open think block here.
            if let Some(think_el) = crate::chat_run::cur_think_el() {
                crate::chat_msg::finish_think(&think_el);
                crate::chat_run::set_cur_think_el(None);
                crate::chat_run::set_think_start(0.0);
            }
            crate::chat_run::push_cur_text(&vstr(&ev, "text"));
            crate::chat_queue::q_text(&vstr(&ev, "text"));
        }

        "tool.call" => {
            if crate::chat_run::cur_a().is_none() {
                crate::chat_queue::start_turn_ui();
            }
            crate::tools_ui::hide_retry_line();
            crate::chat_run::set_turn_saw_tool(true);
            let ev_args = vget(&ev, "args");
            let has_args = ev_args.is_object() && !ev_args.as_object().unwrap().is_empty();
            let call_id = vstr(&ev, "callId");
            let prior = crate::tools_ui::tool_el(&call_id);
            if let Some(prior) = prior {
                if is_connected(&prior) {
                    // Card already created at call start (streaming): refresh the
                    // args / summary / preview in place, never duplicate the card.
                    if has_args {
                        dom::set_data(&prior, "args", &serde_json::to_string(&ev_args).unwrap_or_default());
                        let d = if vget(&ev, "desc").is_null() {
                            crate::session_ops::tool_desc(&vstr(&ev, "tool"), &ev_args)
                        } else {
                            vstr(&ev, "desc")
                        };
                        if !d.is_empty() {
                            dom::set_data(&prior, "desc", &d);
                            if let Some(b) = prior.query_selector(".fi b").ok().flatten() {
                                let txt = if d.len() > 120 {
                                    format!("{}…", &d[..120])
                                } else {
                                    d.clone()
                                };
                                dom::text(&b, &txt);
                            }
                        }
                        crate::tools_ui::preview_diff_add(&prior, &ev_args);
                        if prior.query_selector(".rawargs, .ecmd, .prog").ok().flatten().is_none() {
                            crate::tools_ui::show_args_body(&prior, "static");
                        }
                    }
                    return;
                }
            }
            // Close the current reasoning/text run so the next delta starts a
            // fresh block after this card.
            crate::chat_queue::flush_text();
            if let Some(think_el) = crate::chat_run::cur_think_el() {
                crate::chat_msg::finish_think(&think_el);
            }
            crate::chat_run::set_think_start(0.0);
            crate::chat_run::set_cur_think_el(None);
            crate::chat_run::set_cur_stream(None);
            let desc = vstr(&ev, "desc")
                .non_empty_or(&crate::session_ops::tool_desc(&vstr(&ev, "tool"), &ev_args))
                .non_empty_or(&vstr(&ev, "tool"))
                .trim()
                .to_string();
            let host = crate::chat_run::cur_a().and_then(|a| a.query_selector(".ab").ok().flatten());
            let Some(host) = host else { return };
            let card = crate::tools_ui::tool_card(&host, &call_id, &vstr(&ev, "tool"), &desc);
            dom::set_data(&card, "args", &serde_json::to_string(&ev_args).unwrap_or_default());
            if has_args {
                crate::tools_ui::show_args_body(&card, "live");
                crate::tools_ui::preview_diff_add(&card, &ev_args);
            }
            crate::tools_ui::set_tool_el(&call_id, card);
            crate::stream::follow();
        }

        "tool.args" => {
            let call_id = vstr(&ev, "callId");
            if let Some(card) = crate::tools_ui::tool_el(&call_id) {
                if !vstr(&ev, "delta").is_empty() {
                    crate::tools_ui::apply_tool_args_delta(&card, &vstr(&ev, "delta"));
                }
            }
        }

        "tool.result" => {
            let call_id = vstr(&ev, "callId");
            if vget(&vget(&ev, "display"), "kind").as_str() == Some("ask") {
                crate::chat_perm::qs_close_for(&call_id);
            }
            let card = crate::tools_ui::tool_el(&call_id);
            if let Some(card) = card {
                crate::tools_ui::fill_tool_card(
                    &card,
                    &vget(&ev, "display"),
                    vbool(&ev, "ok", false),
                    &vstr(&ev, "title"),
                    true,
                );
            }
            crate::stream::follow();
        }

        "tool.progress" => {
            let call_id = vstr(&ev, "callId");
            let chunk = vget(&ev, "chunk");
            if chunk.is_null() || chunk.as_str() == Some("") {
                return;
            }
            let Some(card) = crate::tools_ui::tool_el(&call_id) else { return };
            let chunk_txt = chunk.as_str().unwrap_or_default();
            let pre = match card.query_selector(".prog").ok().flatten() {
                Some(pre) => pre,
                None => {
                    let pre = dom::create("div");
                    dom::cls(&pre, "df", true);
                    dom::cls(&pre, "prog", true);
                    dom::style(&pre, "white-space", "pre-wrap");
                    dom::style(&pre, "max-height", "240px");
                    dom::style(&pre, "overflow", "auto");
                    if let Some(host) = card.query_selector(".dc-in").ok().flatten() {
                        dom::append(&host, &pre);
                    }
                    pre
                }
            };
            let existing = dom::get_text(&pre);
            let tail = if chunk_txt.ends_with('\n') {
                chunk_txt.to_string()
            } else {
                format!("{chunk_txt}\n")
            };
            let mut merged = format!("{existing}{tail}");
            if merged.len() > 65536 {
                merged = format!("…{}", &merged[merged.len() - 65536..]);
            }
            dom::text(&pre, &merged);
            dom::set_scroll_top(&pre, pre.scroll_height() as f64);
            crate::stream::follow();
        }

        "permission.request" => {
            let call_id = vstr(&ev, "callId");
            let mut card = crate::tools_ui::tool_el(&call_id);
            if card.is_none() {
                if let Some(a) = crate::chat_run::cur_a() {
                    if let Some(host) = a.query_selector(".ab").ok().flatten() {
                        let c = crate::tools_ui::tool_card(
                            &host,
                            &call_id,
                            &vstr(&ev, "tool"),
                            &crate::session_ops::tool_desc(&vstr(&ev, "tool"), &serde_json::json!({})),
                        );
                        crate::tools_ui::set_tool_el(&call_id, c.clone());
                        card = Some(c);
                    }
                }
            }
            if let Some(card) = card {
                crate::chat_perm::show_perm_panel(&card, &call_id, &ev);
            }
            crate::stream::follow();
        }

        "permission.resolved" => {
            let id = vstr(&ev, "id");
            if let Some(card) = crate::tools_ui::tool_el(&id) {
                if let Some(timer) = crate::tools_ui::tool_timer(&card) {
                    dom::clear_interval(timer);
                    crate::tools_ui::set_tool_timer(&card, 0);
                }
                if let Some(pm) = card.query_selector(".pm").ok().flatten() {
                    dom::html(&pm, "");
                }
                if dom::get_attr(&card, "data-st").as_deref() == Some("wait") {
                    dom::attr(&card, "data-st", "");
                    if let Some(tx) = card.query_selector(".st-tx").ok().flatten() {
                        let label = if vstr(&ev, "decision") == "deny" {
                            i18n::t("dnd")
                        } else {
                            i18n::t("perm_run")
                        };
                        dom::text(&tx, &label);
                    }
                }
            }
        }

        "takeover.request" => {
            ui_kit::tk_open(&vstr(&ev, "callId"));
        }

        "takeover.active" => {
            set_takeover_active(vbool(&ev, "active", false));
        }

        "question" => {
            let call_id = vstr(&ev, "callId");
            let mut card = crate::tools_ui::tool_el(&call_id);
            if card.is_none() {
                if let Some(a) = crate::chat_run::cur_a() {
                    if let Some(host) = a.query_selector(".ab").ok().flatten() {
                        let c = crate::tools_ui::tool_card(
                            &host,
                            &call_id,
                            "ask_user",
                            &vstr(&ev, "question"),
                        );
                        crate::tools_ui::set_tool_el(&call_id, c.clone());
                        card = Some(c);
                    }
                }
            }
            if let Some(card) = card {
                let opts: Vec<String> = varr(&ev, "options")
                    .iter()
                    .map(|o| to_str(o).trim().to_string())
                    .filter(|o| !o.is_empty())
                    .collect();
                crate::tools_ui::fill_tool_card(
                    &card,
                    &serde_json::json!({
                        "kind": "ask",
                        "question": vstr(&ev, "question"),
                        "options": opts,
                    }),
                    true,
                    &vstr(&ev, "question"),
                    true,
                );
                dom::cls(&card, "collapsed", true);
                if let Some(tx) = card.query_selector(".st-tx").ok().flatten() {
                    dom::text(&tx, &i18n::t("q_wait"));
                }
                crate::chat_perm::open_ask_surface(&ev, &card);
            }
            crate::stream::follow();
        }

        "status" => {
            apply_status(&ev);
        }

        "compaction" => {
            let archive_id = vstr(&ev, "archiveId");
            let cid = state::conv_id();
            if !archive_id.is_empty() && !cid.is_empty() {
                crate::chat_queue::flush_text();
                // Only re-laid-out while a turn is in flight (auto compaction);
                // idle manual /compact re-opens the session itself.
                if state::busy() {
                    let sid = cid;
                    api::spawn(async move {
                        let _ = crate::session::open_session(&sid, None).await;
                    });
                }
            } else {
                let n = vnum(&ev, "compacted", 0.0) as i64;
                let note = dom::create("p");
                dom::style(&note, "font", "12px var(--sans)");
                dom::style(&note, "color", "var(--fg2)");
                dom::style(&note, "margin", "0 0 8px");
                dom::style(&note, "opacity", ".75");
                dom::text(
                    &note,
                    &i18n::tf("compacted", &[("n", &format!("{n}"))]),
                );
                if let Some(a) = crate::chat_run::cur_a() {
                    if let Some(ab) = a.query_selector(".ab").ok().flatten() {
                        dom::append(&ab, &note);
                    }
                }
            }
        }

        "goal" => {
            crate::chat_run::refresh_goal_badge();
        }

        "plan.update" => {
            if !vget(&ev, "plan").is_null() {
                crate::plan::set_plan(vget(&ev, "plan"));
            }
            crate::plan::set_plan_ver(None);
            crate::plan::render_plan();
            let cur = crate::plan::plan_current();
            if let Some(cur) = cur {
                if vstr(&cur, "status") == "pending" && !crate::plan::plan_open() {
                    crate::plan::open_plan();
                }
            }
        }

        "team.task" | "team.mode" | "subagent.start" | "subagent.end" => {
            if pg == "team" {
                mm_refresh_team();
            }
        }

        "team.mindmap" => {
            // Handled by the MM.app.onSse hook above; no full page repaint here.
        }

        "subagent.result" => {
            if !state::conv_id().is_empty() && sid == state::conv_id() && !state::busy() {
                let wl = dom::create("div");
                dom::cls(&wl, "wakeline", true);
                let label = if settings::s().lang == "zh" {
                    format!("「{}」智能体已完成工作", vstr(&ev, "name").non_empty_or("子代理"))
                } else {
                    format!(
                        "Subagent \"{}\" has finished",
                        vstr(&ev, "name").non_empty_or("agent")
                    )
                };
                dom::text(&wl, &label);
                if let Some(feed) = dom::qs("#feed") {
                    dom::append(&feed, &wl);
                }
                crate::stream::follow();
            }
        }

        "pending.changed" => {
            if !state::conv_id().is_empty() && sid == state::conv_id() {
                crate::chat_queue::set_pending(varr(&ev, "pending"));
                if let Some(auto) = ev.get("autoDrain") {
                    if auto.is_boolean() {
                        crate::chat_queue::set_qauto(auto.as_bool().unwrap_or(true));
                    }
                }
                if let Some(qedit) = crate::chat_queue::qedit() {
                    let still = crate::chat_queue::pending()
                        .iter()
                        .any(|p| vstr(p, "id") == qedit);
                    if !still {
                        crate::chat_queue::set_qedit(None);
                    }
                }
                crate::chat_queue::q_render();
            }
        }

        "pending.queued" => {
            crate::chat_queue::q_load();
        }

        "queue.started" => {
            crate::chat_queue::q_load();
        }

        "steer.drained" => {
            let pid = vstr(&ev, "pendingId");
            crate::chat_queue::retain_pending(|p| vstr(p, "id") != pid);
            crate::chat_queue::q_render();
            let text = vstr(&ev, "text");
            if !text.is_empty() {
                crate::chat_queue::flush_text();
                if let Some(a) = crate::chat_run::cur_a() {
                    if let Some(stream) = crate::chat_run::cur_stream() {
                        crate::stream::sflush(&stream);
                    }
                    crate::chat_msg::finish_all_think(&a);
                    let has = a
                        .query_selector(".ab")
                        .ok()
                        .flatten()
                        .map(|ab| {
                            !dom::get_text(&ab).trim().is_empty()
                                || ab.query_selector(".ec, .th, .errblk").ok().flatten().is_some()
                        })
                        .unwrap_or(false);
                    if has {
                        crate::chat_msg::settle_bubble_flat(&a);
                    } else {
                        dom::remove(&a);
                    }
                }
                crate::chat_run::set_cur_a(None);
                crate::chat_msg::u_msg(&text, None, &[], None, false);
                if state::busy() {
                    let a = crate::chat_msg::a_msg(None, true, dom::now_ms());
                    crate::chat_run::set_cur_a(Some(a));
                    crate::chat_run::set_cur_text("");
                    crate::chat_run::set_cur_stream(None);
                    crate::chat_run::set_cur_think_el(None);
                    crate::tools_ui::clear_tool_els();
                    crate::chat_run::set_turn_saw_tool(false);
                    let cur = crate::chat_run::cur_a().unwrap();
                    crate::chat_msg::wk_resume(&cur);
                }
                crate::stream::follow();
            }
        }

        "steer.fallback" => {
            crate::chat_queue::q_load();
            if !varr(&ev, "items").is_empty() {
                let z = settings::s().lang == "zh";
                let reason = vstr(&ev, "reason");
                let why = match reason.as_str() {
                    "guide.turnInterrupted" => {
                        if z { "本轮已中断，引导已转入队列" } else { "Turn interrupted; guidance moved to the queue" }
                    }
                    "guide.turnFailed" => {
                        if z { "本轮出错，引导已转入队列" } else { "Turn failed; guidance moved to the queue" }
                    }
                    _ => {
                        if z { "当前轮已结束，引导已转入队列" } else { "Turn ended; guidance moved to the queue" }
                    }
                };
                ui_kit::toast(why);
            }
        }

        "queue.error" => {
            crate::chat_queue::q_load();
            let msg = vstr(&ev, "message");
            if !msg.is_empty() {
                ui_kit::toast(&msg);
            }
        }

        "turn.end" => {
            crate::chat_queue::flush_text();
            if let Some(stream) = crate::chat_run::cur_stream() {
                crate::stream::sflush(&stream);
            }
            if let Some(a) = crate::chat_run::cur_a() {
                crate::chat_msg::finish_all_think(&a);
            }
            stop_turn_probe();
            crate::tools_ui::hide_retry_line();

            if let Some(a) = crate::chat_run::cur_a() {
                crate::chat_msg::stop_spin(&a, vget(&ev, "ms").as_f64());
                if let Some(stats) = ev.get("turnStats") {
                    crate::chat_msg::attach_turn_stats(&a, stats);
                }
                crate::chat_msg::set_acts(&a, true);
                // Snapshot bubble / session / generation before resetTurn clears curA.
                let a0 = a.clone();
                let sid0 = state::conv_id();
                let gen0 = state::gen_now();
                let tid0 = vstr(&ev, "turnId");
                let fold = crate::chat_msg::fold_safe(&a);
                api::spawn(async move {
                    if fold {
                        let _ = crate::session::reconcile_tail().await;
                    }
                    crate::chat_msg::attach_change_bar(&a0, &sid0, gen0, &tid0);
                });
                // Empty-turn fallback: only add the note when the bubble truly
                // has no content and no error line, and the user did not stop it.
                let ab_empty = a.query_selector(".ab").ok().flatten();
                let empty = ab_empty
                    .as_ref()
                    .map(|ab| {
                        dom::get_text(ab).trim().is_empty()
                            && ab.query_selector(".ec, .th").ok().flatten().is_none()
                    })
                    .unwrap_or(false);
                if empty
                    && !crate::chat_run::turn_saw_error()
                    && !crate::chat_run::sig_mute()
                {
                    let p = dom::create("p");
                    dom::style(&p, "opacity", ".55");
                    let txt = if settings::s().lang == "zh" {
                        "（本轮模型没有返回内容——可能是上游异常，可点右下角重新生成重跑）"
                    } else {
                        "(The model returned no content this turn — click regenerate to retry)"
                    };
                    dom::text(&p, txt);
                    if let Some(ab) = ab_empty {
                        dom::append(&ab, &p);
                    }
                }
            }

            state::set_busy(false);
            crate::chat_run::set_expect_bubble(false);
            crate::chat_run::sync();
            crate::sidebar::tidy_turn_footers();
            if crate::chat_perm::qbox_active() && !crate::chat_perm::qbox_closing() {
                crate::chat_perm::qs_reset(true);
            }

            // Desktop notification when the page is hidden.
            if settings::s().notify && dom::doc().hidden() {
                maybe_notify(
                    &to_str(&state::conv_field("title")),
                    if settings::s().lang == "zh" { "本轮已完成" } else { "Turn finished" },
                    !settings::s().notify_sound,
                );
                if settings::s().notify_sound {
                    settings::beep();
                }
            }

            crate::chat_queue::reset_turn();
            dom::set_timeout(400, || {
                mm_gc();
                crate::shell_init::arm_idle_trim();
            });
            crate::session::restamp();
            crate::chat_run::load_plugin_cmds();
            crate::chat_queue::q_load();
        }

        "error" => {
            crate::chat_run::set_turn_saw_error(true);
            let msg = vstr(&ev, "message");
            if !msg.is_empty() {
                if vbool(&ev, "fatal", false) {
                    ui_kit::toast(&msg);
                    crate::tools_ui::hide_retry_line();
                    let box_el = crate::chat_run::cur_a().and_then(|a| a.query_selector(".ab").ok().flatten());
                    if let Some(box_el) = box_el {
                        let last = box_el.query_selector(".errblk:last-of-type").ok().flatten();
                        let dup = last
                            .as_ref()
                            .map(|l| dom::get_text(l) == format!("✕ {msg}"))
                            .unwrap_or(false);
                        if !dup {
                            let p = dom::create("p");
                            dom::cls(&p, "errblk", true);
                            dom::style(&p, "color", "var(--danger-text)");
                            dom::text(&p, &format!("✕ {msg}"));
                            dom::append(&box_el, &p);
                        }
                    }
                } else {
                    let p = dom::create("p");
                    dom::style(&p, "color", "var(--danger-text)");
                    dom::text(&p, &format!("⚠ {msg}"));
                    if let Some(a) = crate::chat_run::cur_a() {
                        if let Some(ab) = a.query_selector(".ab").ok().flatten() {
                            dom::append(&ab, &p);
                        }
                    }
                }
            }
            if vbool(&ev, "fatal", false) {
                if let Some(a) = crate::chat_run::cur_a() {
                    crate::chat_msg::stop_spin(&a, None);
                }
                state::set_busy(false);
                crate::chat_run::set_expect_bubble(false);
                crate::chat_run::sync();
            }
        }

        _ => {}
    }
}

/// `replayEvent(ev)` — re-apply a stored shadow event on session reopen.
pub fn replay_event(ev: Value) {
    if crate::chat_run::cur_a().is_none() {
        return;
    }
    match vstr(&ev, "type").as_str() {
        "reasoning.delta" => {
            crate::chat_queue::render_reasoning(&vstr(&ev, "text"));
        }
        "tool.call" => {
            crate::chat_run::set_turn_saw_tool(true);
            if let Some(think_el) = crate::chat_run::cur_think_el() {
                crate::chat_msg::finish_think(&think_el);
            }
            crate::chat_run::set_cur_think_el(None);
            crate::chat_run::set_think_start(0.0);
            crate::chat_run::set_cur_stream(None);
            let ev_args = vget(&ev, "args");
            let has_args = ev_args.is_object() && !ev_args.as_object().unwrap().is_empty();
            let call_id = vstr(&ev, "callId");
            let mut card = crate::tools_ui::tool_el(&call_id);
            if card.is_none() || !is_connected(card.as_ref().unwrap()) {
                let desc0 = crate::session_ops::tool_desc(&vstr(&ev, "tool"), &ev_args)
                    .non_empty_or(&vstr(&ev, "tool"))
                    .trim()
                    .to_string();
                let host = crate::chat_run::cur_a().and_then(|a| a.query_selector(".ab").ok().flatten());
                let Some(host) = host else { return };
                let c = crate::tools_ui::tool_card(&host, &call_id, &vstr(&ev, "tool"), &desc0);
                dom::set_data(&c, "args", &serde_json::to_string(&ev_args).unwrap_or_default());
                crate::tools_ui::set_tool_el(&call_id, c.clone());
                card = Some(c);
            }
            if has_args {
                if let Some(card) = card {
                    dom::set_data(&card, "args", &serde_json::to_string(&ev_args).unwrap_or_default());
                    let d = if vget(&ev, "desc").is_null() {
                        crate::session_ops::tool_desc(&vstr(&ev, "tool"), &ev_args)
                    } else {
                        vstr(&ev, "desc")
                    };
                    if !d.is_empty() {
                        dom::set_data(&card, "desc", &d);
                        if let Some(b) = card.query_selector(".fi b").ok().flatten() {
                            let txt = if d.len() > 120 { format!("{}…", &d[..120]) } else { d.clone() };
                            dom::text(&b, &txt);
                        }
                    }
                    crate::tools_ui::show_args_body(&card, "ghost");
                    crate::tools_ui::preview_diff_add(&card, &ev_args);
                }
            }
        }
        "tool.args" => {
            let call_id = vstr(&ev, "callId");
            if let Some(card) = crate::tools_ui::tool_el(&call_id) {
                if !vstr(&ev, "delta").is_empty() {
                    crate::tools_ui::apply_tool_args_delta(&card, &vstr(&ev, "delta"));
                }
            }
        }
        "tool.result" => {
            let call_id = vstr(&ev, "callId");
            if let Some(card) = crate::tools_ui::tool_el(&call_id) {
                crate::tools_ui::fill_tool_card(
                    &card,
                    &vget(&ev, "display"),
                    vbool(&ev, "ok", false),
                    &vstr(&ev, "title"),
                    true,
                );
            }
        }
        "tool.progress" => {
            let call_id = vstr(&ev, "callId");
            let chunk = vget(&ev, "chunk");
            if chunk.is_null() || chunk.as_str() == Some("") {
                return;
            }
            let Some(card) = crate::tools_ui::tool_el(&call_id) else { return };
            let pre = match card.query_selector(".prog").ok().flatten() {
                Some(pre) => pre,
                None => {
                    let pre = dom::create("pre");
                    dom::cls(&pre, "prog", true);
                    if let Some(host) = card.query_selector(".dc-in").ok().flatten() {
                        dom::append(&host, &pre);
                    }
                    pre
                }
            };
            let existing = dom::get_text(&pre);
            dom::text(&pre, &format!("{existing}{}", chunk.as_str().unwrap_or_default()));
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Stop probe / busy watchdog / events-lost self-healing
// ---------------------------------------------------------------------------

/// `disarmBusyWatchdog()` — cancel the post-reconnect 15s busy watchdog.
pub fn disarm_busy_watchdog() {
    if busy_watchdog() != 0 {
        dom::clear_timeout(busy_watchdog());
        set_busy_watchdog(0);
    }
}

/// `stopTurnProbe()` — stop the `/turn/running` polling interval.
pub fn stop_turn_probe() {
    if turn_probe_timer() != 0 {
        dom::clear_interval(turn_probe_timer());
        set_turn_probe_timer(0);
    }
}

/// `startTurnProbe()` — poll the server to reconcile a missing turn.end.
pub fn start_turn_probe() {
    stop_turn_probe();
    let sid = state::conv_id();
    let gen = state::gen_now();
    if sid.is_empty() {
        return;
    }
    let timer = dom::set_interval(3000, move || {
        if turn_probe_busy() {
            return;
        }
        if !state::busy() || state::conv_id() != sid || state::gen_now() != gen {
            stop_turn_probe();
            return;
        }
        set_turn_probe_busy(true);
        let sid2 = sid.clone();
        let gen2 = gen;
        api::spawn(async move {
            let url = format!(
                "/turn/running?session={}",
                js_sys::encode_uri_component(&sid2)
            );
            match api::get(&url).await {
                Ok(r) => {
                    if state::gen_now() != gen2 || state::conv_id() != sid2 {
                        stop_turn_probe();
                        return;
                    }
                    if vget(&r, "running").as_bool() == Some(false) {
                        if state::busy() {
                            state::set_busy(false);
                            crate::chat_run::set_expect_bubble(false);
                            if let Some(stream) = crate::chat_run::cur_stream() {
                                crate::stream::sflush(&stream);
                            }
                            if let Some(think_el) = crate::chat_run::cur_think_el() {
                                crate::chat_msg::finish_think(&think_el);
                            }
                            crate::chat_run::set_cur_think_el(None);
                            crate::chat_run::set_think_start(0.0);
                            if let Some(a) = crate::chat_run::cur_a() {
                                crate::chat_msg::stop_spin(&a, None);
                                if crate::chat_msg::fold_safe(&a) {
                                    let _ = crate::session::reconcile_tail().await;
                                }
                            }
                            crate::chat_run::sync();
                            crate::chat_queue::reset_turn();
                            crate::session::restamp();
                        }
                        stop_turn_probe();
                    }
                }
                Err(_) => {
                    // Server unreachable: wait for the next poll.
                }
            }
            set_turn_probe_busy(false);
        });
    });
    set_turn_probe_timer(timer);
}

/// `onEventsLost(ev)` — server admitted dropped events; re-sync from storage.
pub async fn on_events_lost(ev: Value) {
    ui_kit::toast(&i18n::t("conn_lost"));
    let cid = state::conv_id();
    if cid.is_empty() {
        return;
    }
    // Only reconcile the event's own conversation.
    if !vstr(&ev, "sessionId").is_empty() && vstr(&ev, "sessionId") != cid {
        return;
    }
    let _ = crate::session::reconcile_tail().await;
}

// ---------------------------------------------------------------------------
// SSE connection
// ---------------------------------------------------------------------------

/// Build the SSE URL (token + optional `since=` watermark).
fn events_url() -> String {
    let mut url = format!("/api/events?token={}", api::token());
    if state::last_seq() > 0.0 {
        url.push_str(&format!("&since={}", state::last_seq()));
    }
    url
}

/// `connectEvents()` — open (or rebuild) the event stream with backoff reconnect.
pub fn connect_events() {
    if let Some(old) = es() {
        api::close_sse(old);
    }
    let Some(es_handle) = api::open_sse(&events_url()) else { return };

    // Message: disarm the busy watchdog, then dispatch (guarded).
    api::es_on_message(&es_handle, move |data: String| {
        disarm_busy_watchdog();
        let ev = api::parse_event(&data);
        if ev.is_null() {
            // B-02: bad frames are no longer swallowed silently; five in a row
            // raise one reconnect warning.
            let n = bad_run() + 1;
            set_bad_run(n);
            if n >= 5 {
                onbad();
            }
            return;
        }
        set_bad_run(0);
        dispatch(ev);
    });

    api::es_on_open(&es_handle, || {
        // Do NOT clear the seq watermark here: replay events are de-duped by it.
        // A server restart (seq back to 1) is detected via hello.latest.
        set_es_retry(0);
        set_sse_warned(false);
        api::spawn(async move {
            load_server_status().await;
            restore_pending().await;
        });
        if state::busy() && !state::conv_id().is_empty() {
            let cid = state::conv_id();
            if !crate::chat_run::inflight(&cid) {
                state::set_busy(false);
                if let Some(a) = crate::chat_run::cur_a() {
                    crate::chat_msg::stop_spin(&a, None);
                }
                crate::chat_run::sync();
                let _ = crate::session::reconcile_tail();
            } else {
                disarm_busy_watchdog();
                let wd = dom::set_timeout(15000, || {
                    set_busy_watchdog(0);
                    if state::busy() {
                        state::set_busy(false);
                        if let Some(a) = crate::chat_run::cur_a() {
                            crate::chat_msg::stop_spin(&a, None);
                        }
                        crate::chat_run::sync();
                        let _ = crate::session::reconcile_tail();
                    }
                });
                set_busy_watchdog(wd);
            }
        }
    });

    api::es_on_error(&es_handle, || {
        if !sse_warned() {
            set_sse_warned(true);
            ui_kit::toast(&i18n::t("conn_lost"));
        }
        dom::set_timeout(4000, || {
            set_sse_warned(false);
            set_bad_warned(false);
        });
        if let Some(old) = es() {
            api::close_sse(old);
        }
        set_es_retry((es_retry() + 1).min(6));
        if reconnect_timer() != 0 {
            dom::clear_timeout(reconnect_timer());
        }
        let delay = 1000 * es_retry().max(1);
        let timer = dom::set_timeout(delay, || connect_events());
        set_reconnect_timer(timer);
    });

    set_es(Some(es_handle));
}

/// Reconnect-warning for unparseable frames (once per burst).
fn onbad() {
    if !bad_warned() {
        set_bad_warned(true);
        let zh = dom::root_el().get_attribute("lang").as_deref() == Some("zh-CN");
        ui_kit::toast(if zh { "收到无法解析的事件，正在重连" } else { "Unparseable events received, reconnecting" });
    }
}

/// `ensureEvents()` — when the page returns to focus, rebuild a closed stream.
pub fn ensure_events() {
    if reconnect_timer() != 0 {
        dom::clear_timeout(reconnect_timer());
        set_reconnect_timer(0);
    }
    let closed = es().as_ref().map(|e| e.ready_state() == EventSource::CLOSED).unwrap_or(true);
    if !closed {
        return;
    }
    set_es_retry(0);
    connect_events();
}

/// `restorePending()` — re-open suspended permission / takeover panels after reconnect.
pub async fn restore_pending() {
    let r = match api::get("/pending").await {
        Ok(r) => r,
        Err(_) => return,
    };
    let takeover = varr(&r, "takeover");
    for tk in &takeover {
        let id = vstr(tk, "id");
        if !id.is_empty() {
            ui_kit::tk_open(&id);
        }
    }
    let list = varr(&r, "permissions");
    for p in &list {
        let call_id = vstr(p, "id").non_empty_or(&vstr(p, "callId"));
        if call_id.is_empty() || crate::tools_ui::tool_el(&call_id).is_some() {
            continue;
        }
        // Global pending list: requests outside the current conversation must not
        // be rendered into its timeline.
        if !vstr(p, "sessionId").is_empty()
            && !state::conv_id().is_empty()
            && vstr(p, "sessionId") != state::conv_id()
        {
            continue;
        }
        if crate::chat_run::cur_a().is_none() {
            crate::chat_queue::start_turn_ui();
        }
        let host = crate::chat_run::cur_a().and_then(|a| a.query_selector(".ab").ok().flatten());
        let Some(host) = host else { continue };
        let card = crate::tools_ui::tool_card(
            &host,
            &call_id,
            &vstr(p, "tool"),
            &vstr(p, "tool"),
        );
        crate::tools_ui::set_tool_el(&call_id, card.clone());
        crate::chat_perm::show_perm_panel(&card, &call_id, p);
    }
    if !list.is_empty() {
        crate::stream::follow();
    }
}

/// `loadServerStatus()` — pull server-driven config (version, workspace, model/perm/thinking).
pub async fn load_server_status() {
    let r = match api::get("/status").await {
        Ok(r) => r,
        Err(_) => return, // unreachable: keep local values
    };
    if let Some(ver) = r.get("version") {
        let ver_s = to_str(ver);
        set_app_ver(ver_s.clone());
        for el in dom::qsa(".abt-ver") {
            dom::text(&el, &format!("v{ver_s}"));
        }
    }
    crate::workspace::set_workspace(vstr(&r, "workspace"));
    crate::workspace::set_ready(true);
    if !vstr(&r, "workspace").is_empty() && crate::workspace::explicit_none() {
        crate::workspace::ws_none(false);
    }
    crate::workspace::ws_refresh().await;
    crate::workspace::ws_paint();
    crate::workspace::pb_refresh();

    let mut dirty = false;
    let s = settings::s();
    let mut model = s.model.clone();
    let mut perm = s.perm.clone();
    let mut lvl = s.lvl;
    if !vstr(&r, "model").is_empty() && vstr(&r, "model") != model {
        model = vstr(&r, "model");
        dirty = true;
    }
    if !vstr(&r, "permissionMode").is_empty() && vstr(&r, "permissionMode") != perm {
        perm = vstr(&r, "permissionMode");
        dirty = true;
    }
    if let Some(th) = r.get("thinkingLevel") {
        let th_n = th.as_f64().unwrap_or(0.0);
        if th_n != lvl {
            lvl = th_n;
            dirty = true;
        }
    }
    if dirty {
        settings::set_s(|st| {
            st.model = model;
            st.perm = perm;
            st.lvl = lvl;
        });
        settings::apply(false);
    }
}

// ---------------------------------------------------------------------------
// Esc-to-stop triple press
// ---------------------------------------------------------------------------

/// `escStopPress()` — count three quick Esc presses before stopping the turn.
pub fn esc_stop_press() {
    let now = dom::now_ms();
    if now - esc_stop_at() > ESC_STOP_GAP {
        set_esc_stop_n(0);
    }
    set_esc_stop_n(esc_stop_n() + 1);
    set_esc_stop_at(now);
    if esc_stop_n() >= 3 {
        set_esc_stop_n(0);
        set_esc_stop_at(0.0);
        crate::chat_run::stop_turn();
        return;
    }
    let left = 3 - esc_stop_n();
    let zh = settings::s().lang == "zh";
    let msg = if zh {
        format!("再按 {left} 次 Esc 停止")
    } else {
        format!(
            "Press Esc {left} more time{} to stop",
            if left > 1 { "s" } else { "" }
        )
    };
    ui_kit::toast(&msg);
}

// ---------------------------------------------------------------------------
// MM (mind-map) global hooks — best-effort reflection; MM module is elsewhere.
// ---------------------------------------------------------------------------

fn mm_app() -> Option<JsValue> {
    let global = js_sys::global();
    let mm = js_sys::Reflect::get(&global, &JsValue::from_str("MM")).ok()?;
    let app = js_sys::Reflect::get(&mm, &JsValue::from_str("app")).ok()?;
    if app.is_undefined() {
        return None;
    }
    Some(app)
}

fn mm_get_fn(app: &JsValue, name: &str) -> Option<JsValue> {
    let f = js_sys::Reflect::get(app, &JsValue::from_str(name)).ok()?;
    if f.is_function() {
        Some(f)
    } else {
        None
    }
}

fn mm_call(app: &JsValue, name: &str, args: &js_sys::Array) {
    let Some(f) = mm_get_fn(app, name) else { return };
    let _ = js_sys::Reflect::apply(f.unchecked_ref::<js_sys::Function>(), app, args);
}

fn mm_on_sse(ev: &Value) {
    let Some(app) = mm_app() else { return };
    let mounted = mm_get_fn(&app, "isMounted")
        .and_then(|f| {
            js_sys::Reflect::apply(f.unchecked_ref::<js_sys::Function>(), &app, &js_sys::Array::new()).ok()
        })
        .map(|v| v.as_bool().unwrap_or(false))
        .unwrap_or(false);
    if !mounted {
        return;
    }
    let args = js_sys::Array::new();
    args.push(&JsValue::from_str(&ev.to_string()));
    mm_call(&app, "onSse", &args);
}

fn mm_refresh_team() {
    let Some(app) = mm_app() else { return };
    mm_call(&app, "refreshTeam", &js_sys::Array::new());
}

fn mm_gc() {
    let global = js_sys::global();
    if let Some(gc) = mm_get_fn(&global, "gc") {
        let _ = js_sys::Reflect::apply(gc.unchecked_ref::<js_sys::Function>(), &global, &js_sys::Array::new());
    }
}

// ---------------------------------------------------------------------------
// System notification (reflection; web-sys `Notification` feature not enabled)
// ---------------------------------------------------------------------------

fn maybe_notify(title: &str, body: &str, silent: bool) {
    let global = js_sys::global();
    let Some(nt) = js_sys::Reflect::get(&global, &JsValue::from_str("Notification")).ok() else { return };
    if nt.is_undefined() {
        return;
    }
    let perm = js_sys::Reflect::get(&nt, &JsValue::from_str("permission"))
        .ok()
        .and_then(|p| p.as_string())
        .unwrap_or_default();
    if perm != "granted" {
        return;
    }
    let opts = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&opts, &JsValue::from_str("body"), &JsValue::from_str(body));
    let _ = js_sys::Reflect::set(&opts, &JsValue::from_str("tag"), &JsValue::from_str("parable-turn"));
    let _ = js_sys::Reflect::set(&opts, &JsValue::from_str("silent"), &JsValue::from_bool(silent));
    let args = js_sys::Array::new();
    args.push(&JsValue::from_str(title));
    args.push(&opts);
    let _ = js_sys::Reflect::construct(nt.unchecked_ref::<js_sys::Function>(), &args);
}

// ---------------------------------------------------------------------------
// init() — top-level legacy statements: panel toggles, link routing, global keys.
// ---------------------------------------------------------------------------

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

pub fn init() {
    // Status-bar panel toggle.
    if let Some(sbar) = dom::by_id("sbar") {
        dom::on_event(&sbar, "click", move |ev: web_sys::Event| {
            let Some(btn) = dom::target_el(&ev).and_then(|t| dom::closest(&t, ".sbtn")) else { return };
            if dom::target_el(&ev).and_then(|t| dom::closest(&t, ".spanel")).is_some() {
                return;
            }
            let active = dom::has_cls(&btn, "active");
            for b in dom::qsa(".sbtn") {
                dom::cls(&b, "active", false);
            }
            if !active {
                dom::cls(&btn, "active", true);
            }
        });
    }

    // Close open cost-popover on outside click.
    listen_doc("click", move |ev: web_sys::Event| {
        let inside = dom::target_el(&ev).and_then(|t| dom::closest(&t, ".costwrap")).is_some();
        if !inside {
            for x in dom::qsa(".costwrap.open") {
                dom::cls(&x, "open", false);
            }
        }
    });
    listen_doc("keydown", move |ev: web_sys::Event| {
        if dom::key_of(&ev) == "Escape" {
            for x in dom::qsa(".costwrap.open") {
                dom::cls(&x, "open", false);
            }
        }
    });
    listen_doc("click", move |ev: web_sys::Event| {
        let in_bar = dom::target_el(&ev).and_then(|t| dom::closest(&t, "#sbar")).is_some();
        if !in_bar {
            for b in dom::qsa(".sbtn") {
                dom::cls(&b, "active", false);
            }
        }
    });

    // Inline file links (a.pffile): preview in the file panel when possible,
    // otherwise hand off to the system default app. Capture phase.
    listen_doc("click", move |ev: web_sys::Event| {
        let Some(a) = dom::target_el(&ev).and_then(|t| dom::closest(&t, "a.pffile")) else { return };
        dom::prevent(&ev);
        dom::stop(&ev);
        let rel = dom::data(&a, "rel");
        let abs = dom::data(&a, "abs");
        let name = dom::data(&a, "name");
        if crate::workspace::pf_can_preview(&name) && !rel.is_empty() {
            let root = dom::get_attr(&a, "data-root").unwrap_or_else(crate::workspace::pf_root);
            let _ = crate::workspace::open_in_files_pane(&rel, &root);
        }
        crate::workspace::pf_open_native(&abs);
    });

    // External links: whitelist http/https only, route everything to the system
    // browser. Capture phase (markdown links / about buttons / model-page keys).
    listen_doc("click", route_external_link);
    listen_doc("auxclick", route_external_link);

    // Global keyboard shortcuts.
    listen_doc("keydown", move |ev: web_sys::Event| {
        if dom::body_has_cls("modal-open") {
            return;
        }
        let Some(kb) = dom::kbd(&ev) else { return };
        let m = kb.ctrl_key() || kb.meta_key();
        let key = kb.key();
        if key == "Escape" {
            if dom::by_id("cmdk").map(|e| dom::has_cls(&e, "open")).unwrap_or(false) {
                crate::cmdk::close_cmd();
                return;
            }
            if let Some(k) = dom::by_id("kbd") {
                if dom::has_cls(&k, "open") {
                    dom::cls(&k, "open", false);
                    return;
                }
            }
            if crate::voice::at_open() {
                crate::voice::at_close();
                return;
            }
            if crate::voice::sl_open() {
                crate::voice::sl_close();
                return;
            }
            // 下拉框（selx）展开时，Esc 只收起下拉，不连带关闭整个设置页。
            if dom::qs(".selx-pop.open").is_some() {
                return;
            }
            if dom::by_id("modal").map(|e| dom::has_cls(&e, "open")).unwrap_or(false) {
                crate::models_page::close_set();
                return;
            }
            if state::busy() && crate::chat_run::sig_exists() {
                if kb.repeat() {
                    return;
                }
                esc_stop_press();
            } else {
                set_esc_stop_n(0);
            }
            return;
        }
        if m && key.to_lowercase() == "k" {
            dom::prevent(&ev);
            let open = dom::by_id("cmdk").map(|e| dom::has_cls(&e, "open")).unwrap_or(false);
            if open {
                crate::cmdk::close_cmd();
            } else {
                crate::cmdk::open_cmd();
            }
        }
        if m && key == "/" {
            dom::prevent(&ev);
            crate::cmdk::open_kbd();
        }
        if m && key == "," {
            dom::prevent(&ev);
            crate::models_page::open_set("");
        }
        if m && kb.shift_key() && key.to_lowercase() == "o" {
            dom::prevent(&ev);
            crate::session_ops::new_chat();
        }
    });

    // Reconnect / refresh on return to foreground.
    listen_doc("visibilitychange", move |_ev: web_sys::Event| {
        if !dom::doc().hidden() {
            ensure_events();
        }
    });
    listen_win("focus", move |_ev: web_sys::Event| {
        ensure_events();
    });
    listen_win("focus", move |_ev: web_sys::Event| {
        crate::workspace::pb_refresh();
    });
    listen_doc("visibilitychange", move |_ev: web_sys::Event| {
        if !dom::doc().hidden() {
            crate::workspace::pb_refresh();
        }
    });
}

/// External-link routing: whitelist http/https, hand everything else to the
/// system browser; non-web schemes are blocked.
fn route_external_link(ev: web_sys::Event) {
    let Some(a) = dom::target_el(&ev).and_then(|t| dom::closest(&t, "a[href]")) else { return };
    let href = dom::get_attr(&a, "href").unwrap_or_default();
    if href.is_empty() || href.starts_with('#') {
        return;
    }
    let abs = dom::get_attr(&a, "href").unwrap_or(href);
    let origin = dom::win().location().origin().unwrap_or_default();
    let proto = match web_sys::Url::new_with_base(&abs, &origin) {
        Ok(u) => u.protocol().to_lowercase(),
        Err(_) => {
            dom::prevent(&ev);
            return;
        }
    };
    if proto != "http:" && proto != "https:" {
        dom::prevent(&ev);
        return;
    }
    dom::prevent(&ev);
    crate::sp_core::open_external(&abs);
}

// ---------------------------------------------------------------------------
// Tiny string helper: `a || b` for non-empty strings.
// ---------------------------------------------------------------------------

trait NonEmpty {
    fn non_empty_or(&self, other: &str) -> String;
}
impl NonEmpty for str {
    fn non_empty_or(&self, other: &str) -> String {
        if self.is_empty() {
            other.to_string()
        } else {
            self.to_string()
        }
    }
}
