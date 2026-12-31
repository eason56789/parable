//! Port of legacy-js.txt lines 7284–7522 — ask surface (question queue box)
//! and permission panel on tool cards.
//!
//! Cross-module symbols that are still being ported are called by their legacy
//! snake_case names; integration aligns signatures.

use crate::dom;
use crate::i18n;
use crate::settings;
use crate::ui_kit;
use crate::util::{esc, to_str, vbool, vget, vstr, varr};
use serde_json::{json, Value};
use std::cell::Cell;
use std::rc::Rc;
use wasm_bindgen::JsValue;
use web_sys::Element;

// --------------------------------------------------------------------- state

#[derive(Clone)]
struct AskReq {
    ev: Value,
    card: Option<Element>,
    instant: bool,
}

#[derive(Clone)]
struct QBox {
    active: Option<String>,
    closing: bool,
    timer: i32,
    h0: f64,
    queue: Vec<AskReq>,
}

impl Default for QBox {
    fn default() -> Self {
        QBox {
            active: None,
            closing: false,
            timer: -1,
            h0: 0.0,
            queue: Vec::new(),
        }
    }
}

// legacy `QBOX` — ask-surface state (active callId / closing / timer / h0 / queue).
crate::gcell!(qbox: QBox = QBox::default());

// --------------------------------------------------------------------- expando

fn expando_i32(el: &Element, key: &str) -> Option<i32> {
    js_sys::Reflect::get(el, &JsValue::from_str(key))
        .ok()
        .filter(|v| !v.is_undefined() && !v.is_null())
        .and_then(|v| v.as_f64().map(|f| f as i32))
}

fn expando_set_i32(el: &Element, key: &str, v: i32) {
    let _ = js_sys::Reflect::set(el, &JsValue::from_str(key), &JsValue::from_f64(v as f64));
}

fn expando_clear(el: &Element, key: &str) {
    let _ = js_sys::Reflect::set(el, &JsValue::from_str(key), &JsValue::NULL);
}

fn offset_height(el: &Element) -> f64 {
    js_sys::Reflect::get(el, &JsValue::from_str("offsetHeight"))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0)
}

// --------------------------------------------------------------------- qsReset / qsCloseFor

/// legacy `qsReset(instant)`.
pub fn qs_reset(instant: bool) {
    let Some(box_el) = dom::qs("#comp .box") else { return };
    let Some(surf) = dom::qs("#qsurf") else { return };

    if instant {
        let t = qbox().timer;
        if t >= 0 {
            dom::clear_timeout(t);
        }
        with_qbox(|q| {
            q.active = None;
            q.closing = false;
            q.queue.clear();
            q.timer = -1;
        });
        dom::set_hidden(&surf, true);
        dom::rm_cls(&surf, "show");
        let _ = surf.remove_attribute("style");
        for c in ["qask", "qrestore", "qsnap"] {
            dom::rm_cls(&box_el, c);
        }
        dom::style(&box_el, "height", "");
        return;
    }

    let q = qbox();
    if q.active.is_none() || q.closing {
        return;
    }
    if q.timer >= 0 {
        dom::clear_timeout(q.timer);
    }
    with_qbox(|q| q.closing = true);
    dom::rm_cls(&surf, "show");
    dom::add_cls(&box_el, "qrestore");
    let h0 = if q.h0 > 0.0 { q.h0 } else { offset_height(&box_el) };
    dom::style(&box_el, "height", &format!("{h0}px"));

    // 关闭动画时过渡是 0s，这 500ms 就成了纯等待 —— 用户会感觉「点了没反应」。
    let dur = if settings::s().anim_off { 0 } else { 500 };
    let timer = dom::set_timeout(dur, move || {
        dom::set_hidden(&surf, true);
        let _ = surf.remove_attribute("style");
        for c in ["qask", "qrestore", "qsnap"] {
            dom::rm_cls(&box_el, c);
        }
        dom::style(&box_el, "height", "");
        let next = with_qbox(|q| {
            q.active = None;
            q.closing = false;
            if q.queue.is_empty() {
                None
            } else {
                Some(q.queue.remove(0))
            }
        });
        if let Some(next) = next {
            let t2 = dom::set_timeout(dur, move || {
                open_ask_surface_inner(&next.ev, next.card.clone(), next.instant);
            });
            with_qbox(|q| q.timer = t2);
        }
    });
    with_qbox(|q| q.timer = timer);
}

/// legacy `qsCloseFor(callId, instant)` — close only if this callId is active.
pub fn qs_close_for(call_id: &str) {
    if qbox().active.as_deref() == Some(call_id) {
        qs_reset(false);
    }
}

// --------------------------------------------------------------------- openAskSurface

fn open_ask_surface_inner(ev: &Value, card: Option<Element>, instant: bool) {
    let call_id = vstr(ev, "callId");
    let q = qbox();
    // 同一条问题可能既来自恢复的存储，又来自尚未消费的 question 事件；
    // 已经在显示这一题时直接忽略重复请求，别把它排进下一题队列。
    if q.active.as_deref() == Some(call_id.as_str()) {
        return;
    }
    if q.active.is_some() {
        with_qbox(|q| {
            q.queue.push(AskReq {
                ev: ev.clone(),
                card: card.clone(),
                instant,
            });
        });
        return;
    }

    let Some(box_el) = dom::qs("#comp .box") else { return };
    let Some(surf) = dom::qs("#qsurf") else { return };
    let Some(input) = dom::by_id("qsf-in") else { return };
    let Some(send) = dom::by_id("qsf-send") else { return };
    let Some(opts_el) = dom::by_id("qsf-opts") else { return };
    let snap = instant;

    with_qbox(|q| {
        q.active = Some(call_id.clone());
        q.closing = false;
        q.h0 = offset_height(&box_el);
    });

    let opts: Vec<String> = varr(ev, "options")
        .iter()
        .map(|o| to_str(o).trim().to_string())
        .filter(|o| !o.is_empty())
        .collect();

    dom::text(&dom::by_id_or("qsf-kicker"), &i18n::t("q_wait"));
    dom::text(&dom::by_id_or("qsf-hint"), "");
    dom::text(&dom::by_id_or("qsf-q"), &vstr(ev, "question"));
    dom::html(&opts_el, "");

    let sending = Rc::new(Cell::new(false));
    let ev_question = vstr(ev, "question");

    let do_send: Rc<dyn Fn(Option<String>)> = {
        let call_id2 = call_id.clone();
        let input_c = input.clone();
        let send_c = send.clone();
        let card_c = card.clone();
        let opts_c = opts.clone();
        let ev_q = ev_question.clone();
        Rc::new(move |value: Option<String>| {
            if sending.get() {
                return;
            }
            let raw = value.unwrap_or_else(|| dom::val(&input_c));
            let val = raw.trim().to_string();
            if val.is_empty() {
                ui_kit::toast(&i18n::t("q_need"));
                dom::focus(&input_c);
                return;
            }
            sending.set(true);
            dom::set_disabled(&input_c, true);
            dom::set_disabled(&send_c, true);

            let body = json!({ "call_id": call_id2, "answer": val.clone() });
            let opts2 = opts_c.clone();
            let card2 = card_c.clone();
            let input3 = input_c.clone();
            let send3 = send_c.clone();
            let sending2 = sending.clone();
            let ev_q2 = ev_q.clone();
            crate::api::spawn(async move {
                match crate::api::post("/answer", body).await {
                    Ok(r) => {
                        if !vbool(&r, "answered", false) {
                            qs_reset(false);
                            ui_kit::toast(&i18n::t("q_closed"));
                            if let Some(c) = card2 {
                                if let Some(tx) = c.query_selector(".st-tx").ok().flatten() {
                                    dom::text(&tx, &i18n::t("q_closed"));
                                }
                                dom::add_cls(&c, "collapsed");
                            }
                            return;
                        }
                        qs_reset(false);
                        if let Some(c) = card2 {
                            crate::tools_ui::fill_tool_card(
                                &c,
                                &json!({
                                    "kind": "ask",
                                    "question": ev_q2,
                                    "options": opts2,
                                    "answer": val,
                                    "answered": true,
                                }),
                                true,
                                &ev_q2,
                                true,
                            );
                        }
                        crate::stream::follow();
                    }
                    Err(e) => {
                        sending2.set(false);
                        dom::set_disabled(&input3, false);
                        dom::set_disabled(&send3, false);
                        ui_kit::toast(&e);
                    }
                }
            });
        })
    };

    // 一行一项 + 低透明度字母序号（A/B/C…），不是按钮组。
    opts.iter().enumerate().for_each(|(i, o)| {
        let b = dom::create("button");
        let _ = b.set_attribute("type", "button");
        dom::add_cls(&b, "qopt");
        dom::set_data(&b, "qopt", &i.to_string());
        let key = dom::create("span");
        dom::add_cls(&key, "qkey");
        let letter = char::from_u32(65 + (i % 26) as u32).unwrap_or('A');
        dom::text(&key, &letter.to_string());
        dom::append(&b, &key);
        let tn = dom::doc().create_text_node(o);
        let _ = b.append_child(&tn);
        let o2 = o.clone();
        let ds = do_send.clone();
        dom::on_click(&b, move |ev| {
            ev.stop_propagation();
            ds(Some(o2.clone()));
        });
        dom::append(&opts_el, &b);
    });

    dom::text(&send, &i18n::t("send_answer"));
    dom::set_disabled(&send, false);
    let ds = do_send.clone();
    dom::on_click(&send, move |ev| {
        ev.stop_propagation();
        ds(None);
    });

    dom::set_val(&input, "");
    dom::set_disabled(&input, false);
    let _ = input.set_attribute("placeholder", &i18n::t("q_hint"));
    let ds2 = do_send.clone();
    dom::on_keydown(&input, move |e: web_sys::KeyboardEvent| {
        e.stop_propagation();
        if e.key() == "Enter" {
            e.prevent_default();
            ds2(None);
        }
    });

    let h0 = qbox().h0;
    if snap {
        dom::add_cls(&box_el, "qsnap");
    }
    dom::set_hidden(&surf, false);
    dom::rm_cls(&box_el, "qrestore");
    dom::add_cls(&box_el, "qask");
    dom::style(&box_el, "height", &format!("{h0}px"));
    let _ = offset_height(&box_el); // void box.offsetHeight — force reflow

    let ih = dom::win()
        .inner_height()
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let max_h = 240.0_f64.max(560.0_f64.min((ih * 0.62).round()));
    dom::style(&surf, "max-height", &format!("{}px", max_h - 24.0));
    let target = max_h.min(h0.max(dom::scroll_height(&surf) + 24.0));
    dom::style(&box_el, "height", &format!("{target}px"));

    let call_id3 = call_id.clone();
    let input4 = input.clone();
    if snap {
        dom::add_cls(&surf, "show");
        let cid = call_id3.clone();
        let inp = input4.clone();
        dom::raf(move || {
            dom::raf(move || {
                dom::rm_cls(&box_el, "qsnap");
                let q = qbox();
                if q.active.as_deref() == Some(cid.as_str()) && !q.closing {
                    dom::focus(&inp);
                }
            });
        });
        return;
    }
    let cid = call_id3.clone();
    dom::raf(move || {
        let q = qbox();
        if q.active.as_deref() == Some(cid.as_str()) {
            dom::add_cls(&surf, "show");
        }
    });
    let cid2 = call_id3;
    let inp2 = input4;
    dom::set_timeout(500, move || {
        let q = qbox();
        if q.active.as_deref() == Some(cid2.as_str()) && !q.closing {
            dom::focus(&inp2);
        }
    });
}

/// legacy `openAskSurface(ev, card, instant)` — public call-site wrapper.
pub fn open_ask_surface(ev: &Value, card: &Element) {
    open_ask_surface_inner(ev, Some(card.clone()), false);
}

pub fn qbox_active() -> bool {
    qbox().active.is_some()
}

pub fn qbox_closing() -> bool {
    qbox().closing
}

// --------------------------------------------------------------------- riskChip

/// Risk colour chip: shell/network/destructive red, write amber, readonly grey.
pub fn risk_chip(risk: &Value) -> String {
    let r = to_str(risk).to_lowercase();
    let cls = if r == "destructive" || r == "shell" || r == "network" {
        "hi"
    } else if r == "write" {
        "md"
    } else {
        "lo"
    };
    let label = if r.is_empty() { "readonly".to_string() } else { r };
    format!("<span class=\"riskchip {cls}\">{}</span>", esc(&label))
}

// --------------------------------------------------------------------- permission panel

/// 回收挂起权限卡片上的 300s 倒计时定时器。切会话 / 清场时 feed 被整体清空，
/// detached 节点上的 setInterval 不会自灭，会每秒空转到 300s 超时；这里在
/// resetTurn 路径统一注销。
pub fn clear_perm_timers() {
    let Some(feed) = dom::qs("#feed") else { return };
    for e in dom::qsa_in(&feed, "[data-st='wait']") {
        if let Some(t) = expando_i32(&e, "_ptimer") {
            dom::clear_interval(t);
            expando_clear(&e, "_ptimer");
        }
    }
}

/// legacy `showPermPanel(e, callId, info)` — tool / path / reason / risk /
/// diffPreview, plus a 300s countdown (backend auto-denies after 300s and
/// emits permission.resolved; panel closes on either signal).
pub fn show_perm_panel(e: &Element, call_id: &str, info: &Value) {
    let Some(pm) = e.query_selector(".pm").ok().flatten() else { return };

    let tool = vstr(info, "tool");
    let path = vstr(info, "path");
    let reason = vstr(info, "reason");
    let diff = vstr(info, "diffPreview");

    let mut html = String::from(
        "<div class=\"pmwrap\"><div class=\"pmin\"><div class=\"pmr\"><span class=\"pmk\">tool</span><code>",
    );
    html.push_str(&esc(&tool));
    html.push_str("</code>");
    html.push_str(&risk_chip(&vget(info, "risk")));
    html.push_str("</div>");
    if !path.is_empty() {
        html.push_str(&format!(
            "<div class=\"pmr\"><span class=\"pmk\">path</span><code>{}</code></div>",
            esc(&path)
        ));
    }
    if !reason.is_empty() {
        html.push_str(&format!("<div class=\"preason\">{}</div>", esc(&reason)));
    }
    if !diff.is_empty() {
        html.push_str(&format!("<pre class=\"pmdiff\">{}</pre>", esc(&diff)));
    }
    html.push_str("</div><div><span>");
    html.push_str(&esc(&i18n::t("wp")));
    html.push_str(" · <b class=\"ptimer\">300</b>s</span>");
    html.push_str(&format!("<button data-d=\"once\">{}</button>", i18n::t("a1")));
    html.push_str(&format!("<button data-d=\"always\">{}</button>", i18n::t("aa")));
    html.push_str(&format!("<button data-d=\"deny\">{}</button>", i18n::t("dy")));
    html.push_str("</div></div>");
    dom::html(&pm, &html);

    dom::set_data(e, "st", "wait");
    if let Some(tx) = e.query_selector(".st-tx").ok().flatten() {
        dom::text(&tx, &i18n::t("wt"));
    }
    dom::rm_cls(e, "collapsed");

    // 倒计时：300s 与后端超时一致，到点先本地收起提示超时拒绝。
    if let Some(t) = expando_i32(e, "_ptimer") {
        dom::clear_interval(t);
        expando_clear(e, "_ptimer");
    }
    let left = Rc::new(Cell::new(300_i32));
    let timer_el = pm.query_selector(".ptimer").ok().flatten();
    let e_c = e.clone();
    let pm_c = pm.clone();
    let left_c = left.clone();
    let timer = dom::set_interval(1000, move || {
        let v = left_c.get() - 1;
        left_c.set(v);
        if v <= 0 {
            if let Some(t) = expando_i32(&e_c, "_ptimer") {
                dom::clear_interval(t);
                expando_clear(&e_c, "_ptimer");
            }
            dom::html(&pm_c, "");
            if dom::data(&e_c, "st") == "wait" {
                dom::set_data(&e_c, "st", "");
                if let Some(tx) = e_c.query_selector(".st-tx").ok().flatten() {
                    dom::text(&tx, &i18n::t("perm_timeout"));
                }
            }
        } else if let Some(t) = &timer_el {
            dom::text(t, &v.to_string());
        }
    });
    expando_set_i32(e, "_ptimer", timer);

    for b in dom::qsa_in(e, "button") {
        let d = dom::data(&b, "d");
        let d_always = d == "always";
        let e2 = e.clone();
        let pm2 = pm.clone();
        let call_id2 = call_id.to_string();
        let tool2 = tool.clone();

        let do_post: Rc<dyn Fn()> = Rc::new(move || {
            let d = d.clone();
            let e3 = e2.clone();
            let pm3 = pm2.clone();
            let cid = call_id2.clone();
            crate::api::spawn(async move {
                match crate::api::post(
                    "/permission",
                    json!({ "call_id": cid, "decision": d }),
                )
                .await
                {
                    Ok(_) => {
                        if let Some(t) = expando_i32(&e3, "_ptimer") {
                            dom::clear_interval(t);
                            expando_clear(&e3, "_ptimer");
                        }
                        dom::html(&pm3, "");
                        if let Some(tx) = e3.query_selector(".st-tx").ok().flatten() {
                            let label = if d == "deny" {
                                i18n::t("dnd")
                            } else {
                                i18n::t("perm_run")
                            };
                            dom::text(&tx, &label);
                        }
                    }
                    Err(err) => ui_kit::toast(&err),
                }
            });
        });

        if d_always {
            // 「始终允许」会写入持久放行规则，误点一次以后同工具就不再询问了；
            // 先弹一次确认框说明后果（P2 二次确认）。
            let msg = i18n::tf("perm_always_c", &[("t", &tool2)]);
            let dp = do_post.clone();
            dom::on_click(&b, move |ev| {
                ev.stop_propagation();
                let dp = dp.clone();
                ui_kit::confirm_box(&msg, move |ok| {
                    if ok {
                        dp();
                    }
                });
            });
        } else {
            let dp = do_post.clone();
            dom::on_click(&b, move |ev| {
                ev.stop_propagation();
                dp();
            });
        }
    }
}

// --------------------------------------------------------------------- init

pub fn init() {}
