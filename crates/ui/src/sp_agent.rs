//! 侧栏 Agent 对话面板 + 侧聊消息操作 + 侧栏 SSE 钩子。
//!
//! 移植自 legacy-js.txt 23166–23875：`openAgentChat` `spAgentFetch` `spRenderAgent`
//! `spAgentChrome` `spAgentBind` `spAgentAtts` `spAgentAddFiles` `spAgentSend`
//! `spAgentTranscript` `spSideIdx` `spSideText` `spSideRemap` `spSideRegen`
//! `spSideEdit` `spSideDel` `spSideStats` `spSidePending` `spOnEvent`。
//!
//! 标签对象复用 `crate::sp_sidechat::SpTab`（`st: Rc<RefCell<Value>>`）。全局标签
//! 列表（tabs/active/seq）暂存于本模块 gcell；sp_core 落地后统一上移到 sp_core，
//! 仅需替换下面的访问器。

use crate::api;
use crate::chat_msg;
use crate::chat_perm;
use crate::chat_queue;
use crate::dom::{self, El};
use crate::i18n;
use crate::icons;
use crate::md;
use crate::models_page;
use crate::session_ops;
use crate::settings;
use crate::settings_core;
use crate::sp_sidechat::SpTab;
use crate::tools_ui;
use crate::ui_kit;
use crate::util;
use serde_json::{json, Value};
use std::cell::Ref;
use std::rc::Rc;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;
use web_sys::{File, HtmlInputElement, RequestInit, Response};

// ------------------------------------------------------------------ 顶层状态

crate::gcell!(tabs: Vec<SpTab> = vec![]);
crate::gcell!(active: String = String::new());
crate::gcell!(seq: i32 = 0);

// ------------------------------------------------------------------ 访问器

/// 当前标签列表（legacy `SP.tabs`）。
pub fn sp_tabs() -> Vec<SpTab> {
    tabs()
}

/// 当前激活标签 id（legacy `SP.active`）。
pub fn sp_active() -> String {
    active()
}

pub fn sp_tab_by_id(id: &str) -> Option<SpTab> {
    tabs().into_iter().find(|t| t.id == id)
}

pub fn sp_active_tab() -> Option<SpTab> {
    let id = active();
    if id.is_empty() {
        return None;
    }
    sp_tab_by_id(&id)
}

fn st_read(tab: &SpTab) -> Ref<'_, Value> {
    tab.st.borrow()
}

fn is_active(tab: &SpTab) -> bool {
    active() == tab.id
}

// ------------------------------------------------------------------ openAgentChat

/// 打开（或复用）某个子智能体的对话标签。
pub fn open_agent_chat(a: &Value) {
    let sid = {
        let s = util::vstr(a, "sessionId");
        if s.is_empty() { util::vstr(a, "session_id") } else { s }
    };
    if sid.is_empty() {
        return;
    }
    dom::body_cls("sp0", false);

    let name = {
        let n = util::vstr(a, "name");
        if n.is_empty() { util::vstr(a, "id") } else { n }
    };
    let task = {
        let l = util::vstr(a, "label");
        if l.is_empty() { util::vstr(a, "task") } else { l }
    };
    let status = util::vstr(a, "status");

    let existing = tabs().into_iter().find(|t| {
        t.kind == "agent" && util::vstr(&t.st.borrow(), "sid") == sid
    });

    let new_id = if let Some(tab) = existing {
        {
            let mut st = tab.st.borrow_mut();
            if !name.is_empty() {
                st["name"] = Value::from(name.clone());
            }
            if !task.is_empty() {
                st["task"] = Value::from(task.clone());
            }
            if !status.is_empty() {
                st["status"] = Value::from(status.clone());
            }
            st["msgs"] = Value::Null;
        }
        let tid = tab.id.clone();
        let title = if name.is_empty() { tab.title.clone() } else { name.clone() };
        with_tabs(|tabs| {
            if let Some(i) = tabs.iter().position(|t| t.id == tid) {
                tabs[i].title = title;
            }
        });
        tid
    } else {
        let next = seq() + 1;
        set_seq(next);
        let tid = format!("t{next}");
        let title = if name.is_empty() { i18n::t("sp_agent") } else { name.clone() };
        let st = json!({ "sid": sid, "name": name, "task": task, "status": status });
        let tab = SpTab::new(&tid, "agent", &title, st);
        with_tabs(|tabs| tabs.push(tab));
        tid
    };

    set_active(new_id);
    // sp_core 负责按 kind 分发到各渲染器；当前为并行移植缺口。
    crate::sp_core::sp_render();

    // 收起悬浮窗：它正好压在侧栏上方。
    if let Some(dk) = dom::by_id("dkpanel") {
        dom::set_hidden(&dk, true);
    }
    for x in dom::qsa(".dpill") {
        dom::rm_cls(&x, "on");
    }
}

// ------------------------------------------------------------------ spAgentFetch

/// 拉一次该智能体的消息并重绘（保持滚动位置，贴底时继续贴底）。
pub async fn sp_agent_fetch(tab: &SpTab) {
    let st0 = st_read(tab);
    let sid = util::vstr(&st0, "sid");
    if sid.is_empty() || util::vbool(&st0, "busy", false) {
        return;
    }
    drop(st0);
    tab.st.borrow_mut()["busy"] = Value::Bool(true);

    let mut msgs: Value = Value::Null;
    let mut err = String::new();
    match api::get(&format!("/sessions/{}/messages", js_encode(&sid))).await {
        Ok(res) => msgs = res.get("messages").cloned().unwrap_or(Value::Null),
        Err(e) => err = e,
    }
    {
        let mut st = tab.st.borrow_mut();
        st["busy"] = Value::Bool(false);
        if msgs.is_array() {
            st["msgs"] = msgs.clone();
        }
        st["err"] = Value::from(err.clone());
    }

    match sp_active_tab() {
        Some(c) if c.id == tab.id => {}
        _ => return,
    }
    let host = match dom::by_id("spbody") {
        Some(h) => h,
        None => return,
    };
    if let Some(rl) = dom::qs_in(&host, ".spag .rl") {
        dom::text(&rl, &util::vstr(&st_read(tab), "status"));
    }
    let body = match dom::qs_in(&host, ".spagm") {
        Some(b) => b,
        None => return,
    };

    let at_bottom = dom::scroll_top(&body) + dom::client_height(&body) >= dom::scroll_height(&body) - 40.0;
    let keep = dom::scroll_top(&body);

    let st2 = st_read(tab);
    let have_msgs = st2.get("msgs").map(|m| m.is_array()).unwrap_or(false);
    if !err.is_empty() && !have_msgs {
        dom::html(&body, &format!("<div class=\"spempty\">{}</div>", util::esc(&err)));
    } else {
        let msgs = st2.get("msgs").cloned().unwrap_or(json!([]));
        sp_agent_transcript(&body, &msgs);
    }
    if at_bottom {
        dom::set_scroll_top(&body, dom::scroll_height(&body));
    } else {
        dom::set_scroll_top(&body, keep);
    }
}

// ------------------------------------------------------------------ spRenderAgent

/// 侧栏里的智能体对话：头部信息 + 消息流 + 输入框。
pub fn sp_render_agent(host: &El, tab: &SpTab) {
    let st = st_read(tab);
    let sid = util::vstr(&st, "sid");
    let name = util::vstr(&st, "name");
    let task = util::vstr(&st, "task");
    let status = util::vstr(&st, "status");

    let s = settings::s();
    let placeholder = format!(
        "{} {}…",
        if s.lang == "zh" { "回复 " } else { "Reply to " },
        if name.is_empty() { "agent" } else { &name }
    );
    let att_title = if s.lang == "zh" { "添加附件" } else { "Add attachment" };

    let html = format!(
        "<div class=\"spag\"><div class=\"spagh\">\
<span class=\"nm\"></span><span class=\"rl\"></span><div class=\"tk\"></div></div>\
<div class=\"spagm\"></div>\
<div class=\"box spag-box\">\
<div id=\"spa-atts\"></div>\
<textarea id=\"spa-in\" rows=\"1\" placeholder=\"{ph}\"></textarea>\
<div class=\"tools\">\
<button class=\"ib\" id=\"spa-att\" title=\"{at}\">{ic_clip}</button>\
<button class=\"ms\" id=\"spa-pm\">{ic_tune}<span id=\"spa-pml\"></span></button>\
<span class=\"fl\"></span>\
<button class=\"ms\" id=\"spa-lv\"><span id=\"spa-lvl\"></span>{ic_chev}</button>\
<button class=\"ms\" id=\"spa-ml\"><span id=\"spa-mltx\"></span>{ic_chev}</button>\
<button class=\"send\" id=\"spa-send\"></button>\
</div></div></div>",
        ph = util::esc(&placeholder),
        at = util::esc(att_title),
        ic_clip = icons::ic("clip"),
        ic_tune = icons::ic("tune"),
        ic_chev = icons::ic("chev"),
    );
    dom::html(host, &html);

    if let Some(nm) = dom::qs_in(host, ".spag .nm") {
        dom::text(&nm, &if name.is_empty() { sid.clone() } else { name.clone() });
    }
    if let Some(rl) = dom::qs_in(host, ".spag .rl") {
        dom::text(&rl, &status);
    }
    if let Some(tk) = dom::qs_in(host, ".spag .tk") {
        dom::text(&tk, &task);
    }

    let body = match dom::qs_in(host, ".spagm") {
        Some(b) => b,
        None => return,
    };
    match st.get("msgs") {
        Some(Value::Array(msgs)) => {
            sp_agent_transcript(&body, &Value::Array(msgs.clone()));
            dom::set_scroll_top(&body, dom::scroll_height(&body));
        }
        _ => {
            let err = util::vstr(&st, "err");
            let empty = if err.is_empty() { i18n::t("sp_agent_empty") } else { err };
            dom::html(&body, &format!("<div class=\"spempty\">{}</div>", util::esc(&empty)));
            let tab = tab.clone();
            api::spawn(async move { sp_agent_fetch(&tab).await });
        }
    }
    drop(st);

    sp_agent_bind(host, tab);
    sp_agent_chrome(host, tab);
    sp_agent_atts(host, tab);
}

// ------------------------------------------------------------------ spAgentChrome

/// 输入区状态同步：模型 / 权限 / 思考档位 / 发送态。
pub fn sp_agent_chrome(host: &El, tab: &SpTab) {
    if host.id() == "spbody" && !is_active(tab) {
        return;
    }
    let st = st_read(tab);

    if let Some(pml) = dom::qs_in(host, "#spa-pml") {
        dom::text(&pml, &i18n::t(&format!("p_{}", settings::s().perm)));
    }
    if let Some(mtx) = dom::qs_in(host, "#spa-mltx") {
        dom::text(&mtx, &models_page::model_label());
        let todo = !settings_core::model_ok();
        if let Some(parent) = mtx.parent_element() {
            dom::cls(&parent, "todo", todo);
        }
    }
    if let Some(lvx) = dom::qs_in(host, "#spa-lvl") {
        let s = settings::s();
        dom::text(&lvx, &settings_core::lvl_name(s.lvl as i32));
    }
    if let (Some(sd), Some(inp)) = (dom::qs_in(host, "#spa-send"), dom::qs_in(host, "#spa-in")) {
        let sending = util::vbool(&st, "sending", false);
        dom::html(&sd, &icons::ic(if sending { "stop" } else { "send" }));
        let atts = util::varr(&st, "atts");
        let empty_text = dom::val(&inp).trim().is_empty();
        dom::set_disabled(&sd, !sending && empty_text && atts.is_empty());
    }
}

// ------------------------------------------------------------------ spAgentBind

/// 输入区绑定：自适应高度 / Enter 发送 / 模型与档位菜单 / 附件上传。
pub fn sp_agent_bind(host: &El, tab: &SpTab) {
    let inp = match dom::qs_in(host, "#spa-in") {
        Some(i) => i,
        None => return,
    };
    let host_c = host.clone();
    let tab_c = tab.clone();

    let fit = {
        let inp = inp.clone();
        move || {
            dom::style(&inp, "height", "0px");
            let sh = dom::scroll_height(&inp);
            let h = f64::max(24.0, f64::min(112.0, sh));
            dom::style(&inp, "height", &format!("{h}px"));
        }
    };
    let fit_c = fit.clone();
    dom::on_input(&inp, move |_v| {
        fit_c();
        sp_agent_chrome(&host_c, &tab_c);
    });

    // 面板首次挂载时量到的高度是被拉伸过的，这一帧之后归位。
    let inp_r = inp.clone();
    let fit_r = fit.clone();
    dom::raf(move || {
        if dom::val(&inp_r).trim().is_empty() {
            dom::style(&inp_r, "height", "24px");
        } else {
            fit_r();
        }
    });

    let host_k = host.clone();
    let tab_k = tab.clone();
    let inp_k = inp.clone();
    dom::on_keydown(&inp_k, move |ev: web_sys::KeyboardEvent| {
        if ev.key() == "Enter" && !ev.shift_key() && !ev.is_composing() {
            dom::prevent(&ev);
            sp_agent_send(&host_k, &tab_k);
        }
    });

    let host_s = host.clone();
    let tab_s = tab.clone();
    if let Some(sd) = dom::qs_in(host, "#spa-send") {
        dom::on_click0(&sd, move || sp_agent_send(&host_s, &tab_s));
    }

    // 模型分组下拉（与辅助对话同一套浮动菜单）。
    let host_m = host.clone();
    if let Some(ml) = dom::qs_in(host, "#spa-ml") {
        dom::on_click(&ml, move |ev: web_sys::Event| {
            dom::stop(&ev);
            let anchor = dom::current_target_el(&ev).unwrap_or(host_m.clone());
            let menu = crate::sp_sidechat::float_menu(&anchor);
            pk_render_into_gap(&menu);
        });
    }

    // 权限模式菜单。
    let host_p = host.clone();
    let tab_p = tab.clone();
    if let Some(pm) = dom::qs_in(host, "#spa-pm") {
        dom::on_click(&pm, move |ev: web_sys::Event| {
            dom::stop(&ev);
            let anchor = dom::current_target_el(&ev).unwrap_or(host_p.clone());
            perm_menu_gap(&anchor, &host_p, &tab_p);
        });
    }

    // 思考档位菜单。
    let host_l = host.clone();
    let tab_l = tab.clone();
    if let Some(lv) = dom::qs_in(host, "#spa-lv") {
        dom::on_click(&lv, move |ev: web_sys::Event| {
            dom::stop(&ev);
            let anchor = dom::current_target_el(&ev).unwrap_or(host_l.clone());
            lvl_menu_gap(&anchor, &host_l, &tab_l);
        });
    }

    // 附件走与主输入框同一个上传接口，落在本标签自己的 st.atts 里。
    let fi = dom::create("input");
    fi.set_attribute("type", "file").unwrap_or(());
    fi.set_attribute("multiple", "").unwrap_or(());
    fi.set_attribute("style", "display:none").unwrap_or(());
    dom::append(host, &fi);
    let fi_c = fi.clone();
    let fi_d = fi.clone();
    let host_a = host.clone();
    let tab_a = tab.clone();
    if let Some(att) = dom::qs_in(host, "#spa-att") {
        dom::on_click0(&att, move || {
            let _ = fi_c.dyn_ref::<HtmlInputElement>().map(|f| f.click());
        });
    }
    dom::on_event(&fi, "change", move |_ev: web_sys::Event| {
        if let Some(f) = fi_d.dyn_ref::<HtmlInputElement>() {
            let files = f.files().map(|fs| JsValue::from(fs));
            if let Some(files) = files {
                sp_agent_add_files(&host_a, &tab_a, files);
            }
            f.set_value("");
        }
    });

    fit();
}

// ------------------------------------------------------------------ spAgentAtts

fn atts_of(tab: &SpTab) -> Vec<Value> {
    util::varr(&st_read(tab), "atts")
}

/// 渲染本标签自己的附件芯片。
pub fn sp_agent_atts(host: &El, tab: &SpTab) {
    if host.id() == "spbody" && !is_active(tab) {
        return;
    }
    let el = match dom::qs_in(host, "#spa-atts") {
        Some(e) => e,
        None => return,
    };
    let atts = atts_of(tab);

    let mut parts: Vec<String> = Vec::new();
    for (i, a) in atts.iter().enumerate() {
        let loading = util::vbool(a, "loading", false);
        let cls = if loading { "att upl" } else { "att" };
        let upl = if loading { "<span class=\"upltxt\">…</span>" } else { "" };
        parts.push(format!(
            "<span class=\"{cls}\">{ic_file}<b>{nm}</b>{upl}<span class=\"x\" data-sx=\"{i}\">×</span></span>",
            cls = cls,
            ic_file = icons::ic("file"),
            nm = util::esc(&util::vstr(a, "name")),
            upl = upl,
            i = i
        ));
    }
    dom::html(&el, &parts.join(""));

    let host_c = host.clone();
    let tab_c = tab.clone();
    dom::delegate(&el, "[data-sx]", "click", move |x, _ev| {
        let idx = dom::data(&x, "sx").parse::<usize>().unwrap_or(0);
        let mut st = tab_c.st.borrow_mut();
        let mut list = util::varr(&st, "atts");
        if idx < list.len() {
            list.remove(idx);
            st["atts"] = Value::Array(list);
        }
        drop(st);
        sp_agent_atts(&host_c, &tab_c);
        sp_agent_chrome(&host_c, &tab_c);
    });
}

// ------------------------------------------------------------------ spAgentAddFiles

/// 上传附件：循环本标签待传文件，最多 6 个。
pub fn sp_agent_add_files(host: &El, tab: &SpTab, files: JsValue) {
    let list = files_from_list(files);
    if list.is_empty() {
        return;
    }
    let host_c = host.clone();
    let tab_c = tab.clone();
    api::spawn(async move {
        for f in list {
            let atts = atts_of(&tab_c);
            if atts.len() >= 6 {
                break;
            }
            let name = file_name(&f);
            let size = file_size(&f);
            {
                let mut st = tab_c.st.borrow_mut();
                let mut list = util::varr(&st, "atts");
                list.push(json!({ "name": name, "size": size, "path": "", "loading": true }));
                st["atts"] = Value::Array(list);
            }
            sp_agent_atts(&host_c, &tab_c);

            let qname = js_sys::encode_uri_component(&name);
            let url = format!("/api/attachments?name={qname}");
            let init = RequestInit::new();
            init.set_method("POST");
            let headers = web_sys::Headers::new().unwrap();
            let _ = headers.set("X-Parable-Token", &api::token());
            init.set_headers(&headers);
            init.set_body(&JsValue::from(f));

            let upload = async {
                match JsFuture::from(dom::win().fetch_with_str_and_init(&url, &init)).await {
                    Ok(r) => {
                        let res: Response = r.dyn_into().unwrap();
                        let ok = res.ok();
                        let status = res.status();
                        let tx = JsFuture::from(res.text().unwrap())
                            .await
                            .ok()
                            .and_then(|t| t.as_string())
                            .unwrap_or_default();
                        let d: Value = serde_json::from_str(&tx).unwrap_or(Value::Null);
                        let path = util::vstr(&d, "path");
                        if !ok || path.is_empty() {
                            let e = util::vstr(&d, "error");
                            Err(if e.is_empty() { format!("{status}") } else { e })
                        } else {
                            Ok(path)
                        }
                    }
                    Err(e) => Err(js_err(e)),
                }
            }
            .await;

            match upload {
                Ok(path) => {
                    let mut st = tab_c.st.borrow_mut();
                    let mut list = util::varr(&st, "atts");
                    if let Some(last) = list.last_mut() {
                        if util::vstr(last, "name") == name {
                            last["path"] = Value::from(path);
                            last["loading"] = Value::Bool(false);
                            last["error"] = Value::Null;
                        }
                    }
                    st["atts"] = Value::Array(list);
                }
                Err(e) => {
                    let mut st = tab_c.st.borrow_mut();
                    let mut list = util::varr(&st, "atts");
                    if let Some(last) = list.last_mut() {
                        if util::vstr(last, "name") == name {
                            last["loading"] = Value::Bool(false);
                            last["error"] = Value::from(e);
                        }
                    }
                    st["atts"] = Value::Array(list);
                }
            }
            sp_agent_atts(&host_c, &tab_c);
            sp_agent_chrome(&host_c, &tab_c);
        }
    });
}

// ------------------------------------------------------------------ spAgentSend

/// 发消息：/agents/{session}/say —— 运行中=steer 注入，已收尾=续开新轮。
pub fn sp_agent_send(host: &El, tab: &SpTab) {
    let st = st_read(tab);
    if !settings_core::model_ok() {
        ui_kit::toast(&i18n::t("select_model"));
        sp_agent_chrome(host, tab);
        return;
    }
    let inp = match dom::qs_in(host, "#spa-in") {
        Some(i) => i,
        None => return,
    };
    let text = dom::val(&inp).trim().to_string();
    if util::vbool(&st, "sending", false) {
        return;
    }
    let atts = atts_of(tab);
    if text.is_empty() && atts.is_empty() {
        return;
    }
    drop(st);

    dom::set_val(&inp, "");
    dom::style(&inp, "height", "24px");

    let payload_atts: Vec<Value> = atts
        .iter()
        .filter(|a| !util::vstr(a, "path").is_empty())
        .map(|a| json!({
            "path": util::vstr(a, "path"),
            "name": util::vstr(a, "name"),
            "size": util::vnum(a, "size", 0.0)
        }))
        .collect();
    {
        let mut st = tab.st.borrow_mut();
        st["atts"] = Value::Array(vec![]);
        st["sending"] = Value::Bool(true);
    }
    sp_agent_atts(host, tab);
    sp_agent_chrome(host, tab);

    let sid = util::vstr(&st_read(tab), "sid");
    let s = settings::s();
    let body = json!({
        "text": text,
        "attachments": payload_atts,
        "model": s.model,
        "permission_mode": s.perm,
        "thinking_level": settings_core::clamp_lvl()
    });

    let host_c = host.clone();
    let tab_c = tab.clone();
    let inp_c = inp.clone();
    let text_c = text.clone();
    let atts_c = atts;
    api::spawn(async move {
        match api::post(&format!("/agents/{}/say", js_encode(&sid)), body).await {
            Ok(r) => {
                if util::vstr(&r, "delivered") == "steer" {
                    let msg = if settings::s().lang == "zh" {
                        "已注入引导，子代理下一步生效"
                    } else {
                        "Guidance injected — applies at the next step"
                    };
                    ui_kit::toast(msg);
                }
                tab_c.st.borrow_mut()["msgs"] = Value::Null;
                sp_agent_fetch(&tab_c).await;
            }
            Err(e) => {
                {
                    let mut st = tab_c.st.borrow_mut();
                    st["atts"] = Value::Array(atts_c);
                }
                dom::set_val(&inp_c, &text_c);
                if let Ok(ev) = web_sys::Event::new("input") {
                    let _ = inp_c.dispatch_event(&ev);
                }
                ui_kit::toast(&e);
            }
        }
        {
            let mut st = tab_c.st.borrow_mut();
            st["sending"] = Value::Bool(false);
        }
        sp_agent_atts(&host_c, &tab_c);
        sp_agent_chrome(&host_c, &tab_c);
        dom::focus(&inp_c);
    });
}

// ------------------------------------------------------------------ spAgentTranscript

/// 把消息数组铺成主对话那套 DOM：用户气泡 / 思考块 / 工具卡片 / markdown 正文。
pub fn sp_agent_transcript(host: &El, msgs: &Value) {
    dom::html(host, "");
    let mut card_by_id: std::collections::HashMap<String, El> = std::collections::HashMap::new();
    let ab: std::cell::RefCell<Option<El>> = std::cell::RefCell::new(None);
    let a: std::cell::RefCell<Option<El>> = std::cell::RefCell::new(None);

    let ensure_a = |host: &El, ab: &std::cell::RefCell<Option<El>>, a: &std::cell::RefCell<Option<El>>| -> El {
        if ab.borrow().is_none() {
            let card = dom::create("div");
            card.set_class_name("a msg");
            dom::html(&card, "<div class=\"ab\"></div>");
            dom::append(host, &card);
            let ab_el = dom::qs_in(&card, ".ab").unwrap();
            *ab.borrow_mut() = Some(ab_el.clone());
            *a.borrow_mut() = Some(card);
        }
        ab.borrow().clone().unwrap()
    };

    let list = util::varr(msgs, "");
    for m in list.iter() {
        let parts = session_ops::norm_parts(m);
        let results: Vec<&Value> = parts.iter().filter(|p| util::vstr(p, "k") == "result").collect();
        let texts: Vec<&Value> = parts.iter().filter(|p| util::vstr(p, "k") == "text").collect();

        if util::vstr(m, "role") == "user" {
            if !texts.is_empty() {
                *a.borrow_mut() = None;
                *ab.borrow_mut() = None;
                let d = dom::create("div");
                d.set_class_name("u msg");
                let b = dom::create("div");
                b.set_class_name("ub");
                let tx = dom::create("div");
                let joined = texts.iter().map(|p| util::vstr(p, "text")).collect::<Vec<_>>().join("\n\n");
                dom::text(&tx, &joined);
                dom::append(&b, &tx);
                dom::append(&d, &b);
                dom::append(host, &d);
            }
            let displays = m.get("displays").cloned().unwrap_or(Value::Null);
            for (i, r) in results.iter().enumerate() {
                let display = displays.get(i).cloned().unwrap_or_else(|| {
                    json!({ "kind": "plain", "text": util::vstr(r, "text") })
                });
                let rid = util::vstr(r, "id");
                let card = match card_by_id.get(&rid) {
                    Some(c) => c.clone(),
                    None => {
                        let ab_el = ensure_a(host, &ab, &a);
                        let card = tools_ui::tool_card(&ab_el, &rid, "tool", "");
                        card_by_id.insert(rid.clone(), card.clone());
                        card
                    }
                };
                let title = dom::qs_in(&card, ".fi b")
                    .map(|b| dom::val(&b))
                    .unwrap_or_default();
                tools_ui::fill_tool_card(&card, &display, !util::vbool(r, "error", false), &title, false);
            }
            continue;
        }

        for p in parts.iter() {
            match util::vstr(p, "k").as_str() {
                "think" => {
                    let th = dom::create("div");
                    th.set_class_name("th");
                    let head = icons::think_head_html("<span class=\"tht\"></span>");
                    dom::html(&th, &format!("{head}<div class=\"thb\"><div class=\"thbody\"></div></div>"));
                    chat_queue::bind_think(&th);
                    if let Some(tt) = dom::qs_in(&th, ".thh .tht") {
                        dom::text(&tt, &chat_msg::think_label(util::vnum(p, "ms", 0.0)));
                    }
                    if let Some(body) = dom::qs_in(&th, ".thbody") {
                        dom::text(&body, &util::vstr(p, "text"));
                    }
                    chat_queue::fit_think(&th);
                    let ab_el = ensure_a(host, &ab, &a);
                    dom::append(&ab_el, &th);
                }
                "tool" => {
                    let ab_el = ensure_a(host, &ab, &a);
                    let id = util::vstr(p, "id");
                    let name = util::vstr(p, "name");
                    let title = session_ops::tool_title(&name, &p.get("args").cloned().unwrap_or(Value::Null));
                    let card = tools_ui::tool_card(&ab_el, &id, &name, &title);
                    card_by_id.insert(id, card);
                }
                "text" => {
                    let ab_el = ensure_a(host, &ab, &a);
                    md::render_blocks(&ab_el, &util::vstr(p, "text"));
                }
                _ => {}
            }
        }
    }

    // 连续工具卡折叠成「已运行N条命令，调用M个工具」。
    for ab in dom::qsa_in(host, ":scope > .a > .ab") {
        chat_msg::compact_tool_runs(&ab);
    }
}

// ------------------------------------------------------------------ spSideIdx / spSideText

/// 侧聊本地消息 → 服务端消息下标。
pub fn sp_side_idx(tab: &SpTab, i: usize) -> f64 {
    let st = st_read(tab);
    let msgs = util::varr(&st, "msgs");
    if let Some(m) = msgs.get(i) {
        if let Some(si) = m.get("si") {
            if !si.is_null() {
                return util::vnum(m, "si", 0.0);
            }
        }
    }
    let base = util::vnum(&st, "forked", 0.0);
    let mut n = 0.0;
    for k in 0..i {
        if let Some(m) = msgs.get(k) {
            if util::vstr(m, "role") != "error" {
                n += 1.0;
            }
        }
    }
    base + n
}

/// 从存储消息里提取正文（用于把本地气泡对齐到服务端下标）。
pub fn sp_side_text(m: &Value) -> String {
    session_ops::norm_parts(m)
        .iter()
        .filter(|p| util::vstr(p, "k") == "text")
        .map(|p| util::vstr(p, "text"))
        .collect::<Vec<_>>()
        .join("\n\n")
        .trim()
        .to_string()
}

// ------------------------------------------------------------------ spSideRemap

/// 重新把本地气泡映射到服务端下标（尾部按 role + 正文回溯对齐）。
pub async fn sp_side_remap(tab: &SpTab) {
    let st0 = st_read(tab);
    let sid = util::vstr(&st0, "sid");
    drop(st0);
    if sid.is_empty() {
        return;
    }
    let msgs: Value = match api::get(&format!("/sessions/{}/messages", js_encode(&sid))).await {
        Ok(res) => res.get("messages").cloned().unwrap_or(json!([])),
        Err(_) => return,
    };
    if !tabs().iter().any(|t| t.id == tab.id) {
        return;
    }
    let remote = util::varr(&msgs, "");
    {
        let mut st = tab.st.borrow_mut();
        st["srvCount"] = Value::from(remote.len() as f64);
        let mut local = util::varr(&st, "msgs");
        // 先清掉上一轮的映射：本次没匹配上的消息必须退回「未知」。
        for m in local.iter_mut() {
            if m.get("si").map(|v| !v.is_null()).unwrap_or(false) {
                m["si"] = Value::Null;
            }
        }
        let mut from = 0usize;
        for i in 0..local.len() {
            let m = local[i].clone();
            if m.is_null() || util::vstr(&m, "role") == "error" {
                continue;
            }
            let want = util::vstr(&m, "text").trim().to_string();
            if want.is_empty() {
                continue;
            }
            let mut found: i32 = -1;
            for k in from..remote.len() {
                let sm = &remote[k];
                if sm.is_null() || util::vstr(sm, "role") != util::vstr(&m, "role") {
                    continue;
                }
                let tx = sp_side_text(sm);
                if tx.is_empty() {
                    continue;
                }
                let hit = if util::vstr(&m, "role") == "user" {
                    tx == want
                } else {
                    tx == want || tx.starts_with(&want) || want.starts_with(&tx)
                };
                if hit {
                    found = k as i32;
                    break;
                }
            }
            if found >= 0 {
                local[i]["si"] = Value::from(found as f64);
                from = found as usize + 1;
            }
        }
        st["msgs"] = Value::Array(local);
    }
}

// ------------------------------------------------------------------ spSideRegen

/// 侧聊：删掉这条回答，让模型带着同样的上下文重跑一遍。
pub async fn sp_side_regen(tab: &SpTab, i: usize, at: f64) {
    let st0 = st_read(tab);
    let sid = util::vstr(&st0, "sid");
    if sid.is_empty() || util::vbool(&st0, "streaming", false) {
        return;
    }
    drop(st0);
    if api::delete_body(&format!("/sessions/{}/messages", js_encode(&sid)), json!({ "from": at }))
        .await
        .is_err()
    {
        ui_kit::toast(&i18n::t("toast"));
        return;
    }

    // DELETE 期间标签可能被关掉：再发 /chat 会让后端白烧一轮 token。
    if !tabs().iter().any(|t| t.id == tab.id) {
        return;
    }

    let now = dom::now_ms();
    {
        let mut st = tab.st.borrow_mut();
        let mut local = util::varr(&st, "msgs");
        local.truncate(i);
        let cur = json!({ "role": "assistant", "text": "" });
        local.push(cur.clone());
        st["msgs"] = Value::Array(local);
        st["cur"] = cur;
        st["streaming"] = Value::Bool(true);
        st["t0"] = Value::from(now);
    }

    let tab_id = tab.id.clone();
    let wkt = {
        let mut st = tab.st.borrow_mut();
        let old = st.get("wkt").and_then(|v| v.as_f64()).unwrap_or(0.0) as i32;
        if old != 0 {
            dom::clear_interval(old);
        }
        let id = dom::set_interval(1000, {
            let tab_id = tab_id.clone();
            move || {
                let streaming = sp_active_tab()
                    .map(|t| util::vbool(&t.st.borrow(), "streaming", false))
                    .unwrap_or(false);
                if !streaming {
                    if let Some(cur) = sp_active_tab() {
                        let w = cur.st.borrow().get("wkt").and_then(|v| v.as_f64()).unwrap_or(0.0) as i32;
                        if w != 0 {
                            dom::clear_interval(w);
                            cur.st.borrow_mut()["wkt"] = Value::from(0.0);
                        }
                    }
                    return;
                }
                if let Some(cur) = sp_active_tab() {
                    if cur.id == tab_id {
                        if let Some(host) = dom::by_id("spbody") {
                            crate::sp_sidechat::sp_side_sync(&host, &cur);
                        }
                    }
                }
            }
        });
        st["wkt"] = Value::from(id as f64);
        id
    };
    let _ = wkt;

    if let Some(host) = dom::by_id("spbody") {
        crate::sp_sidechat::sp_side_sync(&host, tab);
        crate::sp_sidechat::sp_side_chrome(&host, tab);
    }

    let s = settings::s();
    let body = json!({
        "session_id": sid,
        "text": "",
        "retry": true,
        "model": s.model,
        "permission_mode": s.perm,
        "thinking_level": settings_core::clamp_lvl()
    });
    let tab_c = tab.clone();
    let tab_id_c = tab_id.clone();
    api::spawn(async move {
        if api::post("/chat", body).await.is_err() {
            {
                let mut st = tab_c.st.borrow_mut();
                st["streaming"] = Value::Bool(false);
                st["cur"] = Value::Null;
                if let Some(w) = st.get("wkt").and_then(|v| v.as_f64()) {
                    dom::clear_interval(w as i32);
                    st["wkt"] = Value::from(0.0);
                }
            }
            if let Some(host) = dom::by_id("spbody") {
                crate::sp_sidechat::sp_side_sync(&host, &tab_c);
            }
            let tab_c2 = tab_c.clone();
            sp_side_remap(&tab_c).await;
            if sp_active() == tab_id_c {
                if let Some(host) = dom::by_id("spbody") {
                    crate::sp_sidechat::sp_side_sync(&host, &tab_c2);
                }
            }
        }
    });
}

// ------------------------------------------------------------------ spSideEdit

/// 侧聊：就地改这段回答的正文并落库。
pub fn sp_side_edit(tab: &SpTab, i: usize, at: f64, node: &El, m: &Value) {
    let st0 = st_read(tab);
    if util::vbool(&st0, "streaming", false) {
        return;
    }
    drop(st0);
    let sid = util::vstr(&st_read(tab), "sid");

    let box_el = dom::create("textarea");
    box_el.set_class_name("tx");
    dom::set_val(&box_el, &util::vstr(m, "text"));
    dom::style(&box_el, "margin", "6px 0");
    dom::style(&box_el, "min-height", "44px");

    let bar = dom::create("div");
    bar.set_class_name("macts");
    dom::style(&bar, "opacity", "1");
    dom::style(&bar, "transform", "none");
    dom::style(&bar, "justify-content", "flex-start");
    dom::html(
        &bar,
        &format!(
            "<button class=\"btn\" data-save>{}</button><button class=\"btn\" data-cancel>{}</button>",
            i18n::t("save"),
            i18n::t("close")
        ),
    );

    // 关键：骨架标记必须一起清掉，否则 spSideSync 会去取 dataset.tx 抛 TypeError。
    dom::html(node, "");
    dom::rm_attr(node, "data-init");
    dom::rm_attr(node, "data-tx");
    dom::set_data(node, "editing", "1");
    dom::append(node, &box_el);
    dom::append(node, &bar);
    dom::focus(&box_el);

    let node_c = node.clone();
    let tab_c = tab.clone();
    if let Some(cancel) = dom::qs_in(&bar, "[data-cancel]") {
        dom::on_click0(&cancel, move || {
            dom::rm_attr(&node_c, "data-editing");
            if let Some(host) = dom::by_id("spbody") {
                crate::sp_sidechat::sp_side_sync(&host, &tab_c);
            }
        });
    }

    let box_c = box_el.clone();
    let node_s = node.clone();
    let tab_s = tab.clone();
    let sid_s = sid.clone();
    if let Some(save) = dom::qs_in(&bar, "[data-save]") {
        dom::on_click0(&save, move || {
            let v = dom::val(&box_c);
            let tab_c2 = tab_s.clone();
            let node_s2 = node_s.clone();
            let sid_s2 = sid_s.clone();
            api::spawn(async move {
                match api::patch(
                    &format!("/sessions/{}/messages/{}", js_encode(&sid_s2), at),
                    json!({ "text": v }),
                )
                .await
                {
                    Ok(_) => {
                        {
                            let mut st = tab_c2.st.borrow_mut();
                            let mut local = util::varr(&st, "msgs");
                            if i < local.len() {
                                local[i]["text"] = Value::from(v.clone());
                            }
                            st["msgs"] = Value::Array(local);
                        }
                        dom::rm_attr(&node_s2, "data-editing");
                        if let Some(host) = dom::by_id("spbody") {
                            crate::sp_sidechat::sp_side_sync(&host, &tab_c2);
                        }
                    }
                    Err(e) => {
                        dom::rm_attr(&node_s2, "data-editing");
                        if let Some(host) = dom::by_id("spbody") {
                            crate::sp_sidechat::sp_side_sync(&host, &tab_c2);
                        }
                        ui_kit::toast(&e);
                    }
                }
            });
        });
    }
}

// ------------------------------------------------------------------ spSideDel

/// 侧聊：删掉这条回答（本地 + 服务端），之前的上下文保留。
pub fn sp_side_del(tab: &SpTab, i: usize, at: f64) {
    let st0 = st_read(tab);
    if util::vbool(&st0, "streaming", false) {
        return;
    }
    drop(st0);
    let msg = if settings::s().lang == "zh" { "确定删除这条消息？" } else { "Delete this message?" };
    let tab_c = tab.clone();
    ui_kit::confirm_box(msg, move |ok: bool| {
        if !ok {
            return;
        }
        let st = tab_c.st.borrow();
        let local = util::varr(&st, "msgs");
        let sid = util::vstr(&st, "sid");

        // 一个气泡可能横跨 assistant + 多条 ToolResult user 消息：删除范围要取下一条已知服务端下标。
        let next = local.iter().skip(i + 1).find(|x| {
            x.get("si").map(|v| !v.is_null()).unwrap_or(false) && util::vnum(x, "si", 0.0) > at
        });
        let to = match next {
            Some(n) => util::vnum(n, "si", at),
            None => {
                let srv = util::vnum(&st, "srvCount", 0.0);
                if srv > at { srv } else { at + 1.0 }
            }
        };
        drop(st);

        {
            let mut st = tab_c.st.borrow_mut();
            let mut list = util::varr(&st, "msgs");
            if i < list.len() {
                list.remove(i);
            }
            for x in list.iter_mut() {
                if x.get("si").map(|v| !v.is_null()).unwrap_or(false) {
                    let si = util::vnum(x, "si", 0.0);
                    if si >= to {
                        x["si"] = Value::from(si - (to - at));
                    }
                }
            }
            if st.get("srvCount").map(|v| !v.is_null()).unwrap_or(false) {
                let c = util::vnum(&st, "srvCount", 0.0);
                st["srvCount"] = Value::from(c - (to - at));
            }
            st["msgs"] = Value::Array(list);
        }
        if let Some(host) = dom::by_id("spbody") {
            crate::sp_sidechat::sp_side_sync(&host, &tab_c);
        }

        let tab_c2 = tab_c.clone();
        api::spawn(async move {
            let _ = api::delete_body(
                &format!("/sessions/{}/messages", js_encode(&sid)),
                json!({ "from": at, "to": to }),
            )
            .await
            .map_err(|e| ui_kit::toast(&e));
            let _ = tab_c2;
        });
    });
}

// ------------------------------------------------------------------ spSideStats

/// 侧聊底部三块统计（会话 / token / 上下文），口径与主对话一致。
pub fn sp_side_stats(tab: &SpTab) {
    if !is_active(tab) {
        return;
    }
    let host = match dom::by_id("spbody") {
        Some(h) => h,
        None => return,
    };
    let st = tab.st.borrow();
    let status = st.get("status").cloned().unwrap_or(Value::Null);

    let set = |id: &str, v: String| {
        if let Some(e) = dom::qs_in(&host, &format!("#{id}")) {
            dom::text(&e, &v);
        }
    };

    let turns = util::vnum(&status, "turns", 0.0);
    let steps = util::vnum(&status, "steps", 0.0);
    let tps_raw = status.get("tps").cloned().unwrap_or(Value::Null);
    let tps_num = if tps_raw.is_null() || tps_raw.as_str().unwrap_or("").is_empty() {
        f64::NAN
    } else {
        util::vnum(&tps_raw, "", f64::NAN)
    };
    let tps_tx = if tps_num.is_finite() && tps_num > 0.0 {
        format!("{:.1} tok/s", tps_num)
    } else {
        "—".to_string()
    };
    set(
        "spc-stats-tx",
        format!(
            "{} {} {} {} · {tps}",
            turns as i64,
            i18n::t("u_turns"),
            steps as i64,
            i18n::t("u_steps"),
            tps = tps_tx
        ),
    );

    let tk = status.get("tokens").cloned().unwrap_or(json!({}));
    set(
        "spc-token-tx",
        format!(
            "{} tok · {} {}",
            kfmt(util::vnum(&tk, "total", 0.0)),
            i18n::t("cache_hit"),
            crate::events::token_buckets_hit_text(&tk, 0)
        ),
    );

    let cx = status.get("context").cloned().unwrap_or(json!({}));
    let limit = util::vnum(&cx, "limit", 0.0);
    let used = util::vnum(&cx, "used", 0.0);
    let pct = if limit > 0.0 { ((used / limit) * 100.0).round() as i64 } else { 0 };
    set("spc-ctx-tx", format!("{pct}%"));
}

// ------------------------------------------------------------------ spSidePending

/// 侧聊内联的权限/提问面板（复用同一组 /permission、/answer 接口）。
pub fn sp_side_pending(host: &El, tab: &SpTab) {
    if host.id() == "spbody" && !is_active(tab) {
        return;
    }
    let el = match dom::qs_in(host, "#spc-perm") {
        Some(e) => e,
        None => return,
    };
    let st = tab.st.borrow();
    let perm = st.get("perm").cloned().unwrap_or(Value::Null);
    let question = st.get("question").cloned().unwrap_or(Value::Null);
    let key = if !perm.is_null() {
        format!("p:{}", util::vstr(&perm, "callId"))
    } else if !question.is_null() {
        format!("q:{}", util::vstr(&question, "callId"))
    } else {
        String::new()
    };
    drop(st);

    // 流式 delta 每秒都会调 spSideSync；内容没变就不要重建，否则正在输入的回答会被清掉。
    if dom::data(&el, "k") == key {
        return;
    }
    dom::set_data(&el, "k", &key);

    if !perm.is_null() {
        let p = perm;
        let tool = util::vstr(&p, "tool");
        let path = util::vstr(&p, "path");
        let reason = util::vstr(&p, "reason");
        let path_html = if path.is_empty() {
            String::new()
        } else {
            format!("<div style=\"font-family:var(--mono);word-break:break-all;opacity:.8\">{}</div>", util::esc(&path))
        };
        let reason_html = if reason.is_empty() {
            String::new()
        } else {
            format!("<div style=\"opacity:.8\">{}</div>", util::esc(&reason))
        };
        dom::html(
            &el,
            &format!(
                "<div style=\"margin:8px 10px;padding:10px 12px;border:1px solid var(--line);border-radius:12px;background:var(--bg2)\">\
<div style=\"font:12px/1.6 var(--sans)\"><b>{tool}</b> {risk}{path}{reason}<div style=\"opacity:.6\">{wp}</div></div>\
<div style=\"display:flex;gap:8px;margin-top:8px;flex-wrap:wrap\">\
<button class=\"btn\" data-pd=\"once\">{a1}</button>\
<button class=\"btn ghost\" data-pd=\"always\">{aa}</button>\
<button class=\"btn ghost\" data-pd=\"deny\">{dy}</button>\
</div></div>",
                tool = util::esc(&tool),
                risk = chat_perm::risk_chip(&p.get("risk").cloned().unwrap_or(Value::Null)),
                path = path_html,
                reason = reason_html,
                wp = util::esc(&i18n::t("wp")),
                a1 = util::esc(&i18n::t("a1")),
                aa = util::esc(&i18n::t("aa")),
                dy = util::esc(&i18n::t("dy")),
            ),
        );

        let el_c = el.clone();
        let host_c = host.clone();
        let tab_c = tab.clone();
        let p_c = p.clone();
        dom::delegate(&el, "[data-pd]", "click", move |b, _ev| {
            let decision = dom::data(&b, "pd");
            let ptool = util::vstr(&p_c, "tool");
            let p_c2 = p_c.clone();
            let el_c2 = el_c.clone();
            let host_c2 = host_c.clone();
            let tab_c2 = tab_c.clone();
            let b_c = b.clone();
            let decision_c = decision.clone();
            let go: Rc<dyn Fn()> = Rc::new(move || {
                dom::set_disabled(&b_c, true);
                let b_c2 = b_c.clone();
                let decision_c2 = decision_c.clone();
                let p_c3 = p_c2.clone();
                let tab_c3 = tab_c2.clone();
                let el_c3 = el_c2.clone();
                let host_c3 = host_c2.clone();
                api::spawn(async move {
                    match api::post(
                        "/permission",
                        json!({ "call_id": util::vstr(&p_c3, "callId"), "decision": decision_c2 }),
                    )
                    .await
                    {
                        Ok(_) => {
                            tab_c3.st.borrow_mut()["perm"] = Value::Null;
                            dom::rm_attr(&el_c3, "data-k");
                            sp_side_pending(&host_c3, &tab_c3);
                            crate::sp_sidechat::sp_side_sync(&host_c3, &tab_c3);
                        }
                        Err(e) => {
                            dom::set_disabled(&b_c2, false);
                            ui_kit::toast(&e);
                        }
                    }
                });
            });
            // 与主对话 showPermPanel 一致：「始终允许」是持久规则，先二次确认。
            if decision == "always" {
                let msg = i18n::tf("perm_always_c", &[("t", &ptool)]);
                let go_c = go.clone();
                ui_kit::confirm_box(&msg, move |ok: bool| {
                    if ok {
                        go_c();
                    }
                });
            } else {
                go();
            }
        });
        return;
    }

    if !question.is_null() {
        let q = question;
        let opts: Vec<String> = util::varr(&q, "options")
            .iter()
            .map(|o| o.as_str().unwrap_or("").trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let opts_html: String = if opts.is_empty() {
            String::new()
        } else {
            let btns = opts
                .iter()
                .enumerate()
                .map(|(i, o)| format!("<button class=\"btn ghost\" data-qo=\"{i}\">{}</button>", util::esc(o)))
                .collect::<Vec<_>>()
                .join("");
            format!("<div style=\"display:flex;gap:6px;flex-wrap:wrap;margin-top:8px\">{btns}</div>")
        };
        dom::html(
            &el,
            &format!(
                "<div style=\"margin:8px 10px;padding:10px 12px;border:1px solid var(--line);border-radius:12px;background:var(--bg2)\">\
<div style=\"font:12px/1.6 var(--sans);white-space:pre-wrap\">{q}</div>{opts}\
<div style=\"display:flex;gap:6px;margin-top:8px\"><input class=\"spq-in\" style=\"flex:1;min-width:0\" placeholder=\"{hint}\"><button class=\"btn\" data-qs>{send}</button></div></div>",
                q = util::esc(&util::vstr(&q, "question")),
                opts = opts_html,
                hint = util::esc(&i18n::t("q_hint")),
                send = util::esc(&i18n::t("send_answer")),
            ),
        );

        let inp = dom::qs_in(&el, ".spq-in");
        let el_c = el.clone();
        let host_c = host.clone();
        let tab_c = tab.clone();
        let q_c = q.clone();
        let opts_c = opts.clone();

        let send: Rc<dyn Fn(Option<String>)> = Rc::new({
            let el_c = el_c.clone();
            let host_c = host_c.clone();
            let tab_c = tab_c.clone();
            let q_c = q_c.clone();
            let inp_c = inp.clone();
            move |v: Option<String>| {
                let val = v.unwrap_or_else(|| inp_c.as_ref().map(|i| dom::val(i)).unwrap_or_default());
                let val = val.trim().to_string();
                if val.is_empty() {
                    ui_kit::toast(&i18n::t("q_need"));
                    if let Some(i) = &inp_c {
                        dom::focus(i);
                    }
                    return;
                }
                for x in dom::qsa_in(&el_c, "button,input") {
                    dom::set_disabled(&x, true);
                }
                let el_c2 = el_c.clone();
                let host_c2 = host_c.clone();
                let tab_c2 = tab_c.clone();
                let q_c2 = q_c.clone();
                api::spawn(async move {
                    match api::post("/answer", json!({ "call_id": util::vstr(&q_c2, "callId"), "answer": val })).await {
                        Ok(r) => {
                            let answered = r.get("answered").map(|v| v.as_bool().unwrap_or(false)).unwrap_or(false);
                            if !answered {
                                ui_kit::toast(&i18n::t("q_closed"));
                            }
                            tab_c2.st.borrow_mut()["question"] = Value::Null;
                            dom::rm_attr(&el_c2, "data-k");
                            sp_side_pending(&host_c2, &tab_c2);
                            crate::sp_sidechat::sp_side_sync(&host_c2, &tab_c2);
                        }
                        Err(e) => {
                            for x in dom::qsa_in(&el_c2, "button,input") {
                                dom::set_disabled(&x, false);
                            }
                            ui_kit::toast(&e);
                        }
                    }
                });
            }
        });

        let send_qo = {
            let send = send.clone();
            move |i: usize| {
                let o = opts_c.get(i).cloned().unwrap_or_default();
                send(Some(o));
            }
        };
        let send_qs: Rc<dyn Fn()> = Rc::new({
            let send = send.clone();
            move || send(None)
        });

        dom::delegate(&el, "[data-qo]", "click", move |b, _ev| {
            let i = dom::data(&b, "qo").parse::<usize>().unwrap_or(0);
            send_qo(i);
        });
        if let Some(qs) = dom::qs_in(&el, "[data-qs]") {
            let send_qs2 = send_qs.clone();
            dom::on_click0(&qs, move || send_qs2());
        }
        if let Some(inp) = &inp {
            let inp_c = inp.clone();
            let send_qs3 = send_qs.clone();
            dom::on_keydown(inp, move |ev: web_sys::KeyboardEvent| {
                dom::stop(&ev);
                if ev.key() == "Enter" {
                    dom::prevent(&ev);
                    let _ = &inp_c;
                    send_qs3();
                }
            });
        }
        let key_c = key.clone();
        let el_c2 = el.clone();
        let inp_c = inp.clone();
        dom::set_timeout(30, move || {
            if dom::data(&el_c2, "k") == key_c {
                if let Some(i) = inp_c {
                    dom::focus(&i);
                }
            }
        });
        return;
    }

    dom::html(&el, "");
}

// ------------------------------------------------------------------ spOnEvent

/// 侧边栏的 SSE 钩子：挂在会话过滤之前，只往侧边栏自己的标签里写。
pub fn sp_on_event(ev: &Value) {
    if tabs().is_empty() || !util::truthy(ev) {
        return;
    }
    let ev_type = util::vstr(ev, "type");
    let ev_sid = util::vstr(ev, "sessionId");

    // 辅助对话标签：只处理属于自己会话的事件。
    with_tabs(|tabs| {
        for tab in tabs.iter_mut() {
            if tab.kind != "sidechat" {
                continue;
            }
            let st = &mut tab.st.borrow_mut();
            let sid = util::vstr(st, "sid");
            if sid.is_empty() || ev_sid != sid {
                continue;
            }
            let streaming = util::vbool(st, "streaming", false);
            let pass = matches!(
                ev_type.as_str(),
                "turn.end" | "status" | "permission.request" | "question"
                | "permission.resolved" | "error"
            );
            if !streaming && !pass {
                continue;
            }

            match ev_type.as_str() {
                "text.delta" => {
                    if st.get("cur").map(|c| c.is_null()).unwrap_or(true) {
                        st["cur"] = json!({ "role": "assistant", "text": "" });
                        let mut local = util::varr(st, "msgs");
                        local.push(st["cur"].clone());
                        st["msgs"] = Value::Array(local);
                    }
                    let cur = st.get_mut("cur").unwrap();
                    let tx = util::vstr(cur, "text") + &util::vstr(ev, "text");
                    cur["text"] = Value::from(tx);
                }
                "tool.call" => {
                    if st.get("cur").map(|c| c.is_null()).unwrap_or(true) {
                        st["cur"] = json!({ "role": "assistant", "text": "" });
                        let mut local = util::varr(st, "msgs");
                        local.push(st["cur"].clone());
                        st["msgs"] = Value::Array(local);
                    }
                    let cur = st.get_mut("cur").unwrap();
                    let call_id = util::vstr(ev, "callId");
                    let tools = cur.get_mut("tools").and_then(|v| v.as_array_mut());
                    let found = tools.as_ref().and_then(|t| t.iter().position(|x| util::vstr(x, "id") == call_id));
                    match found {
                        Some(idx) => {
                            let tl0 = &mut tools.unwrap()[idx];
                            let args = ev.get("args").cloned().unwrap_or(Value::Null);
                            let args_empty = args.as_object().map(|o| o.is_empty()).unwrap_or(true);
                            if !args.is_null() && !args_empty {
                                tl0["args"] = args;
                            }
                            let title = util::vstr(ev, "title");
                            if !title.is_empty() {
                                tl0["title"] = Value::from(title);
                            }
                        }
                        None => {
                            let tl = json!({
                                "id": call_id,
                                "name": util::vstr(ev, "tool"),
                                "args": ev.get("args").cloned().unwrap_or(json!({})),
                                "title": util::vstr(ev, "title"),
                                "display": Value::Null,
                                "ok": true
                            });
                            if let Some(tools) = cur.get_mut("tools").and_then(|v| v.as_array_mut()) {
                                tools.push(tl);
                            } else {
                                cur["tools"] = Value::Array(vec![tl]);
                            }
                        }
                    }
                }
                "tool.result" => {
                    let cur0 = st.get("cur").cloned().unwrap_or(Value::Null);
                    let tools = util::varr(&cur0, "tools");
                    let call_id = util::vstr(ev, "callId");
                    if let Some(tl) = tools.iter().find(|x| util::vstr(x, "id") == call_id) {
                        let mut tl = tl.clone();
                        tl["display"] = ev.get("display").cloned().unwrap_or(Value::Null);
                        tl["ok"] = Value::Bool(util::vbool(ev, "ok", true));
                        let title = util::vstr(ev, "title");
                        if !title.is_empty() {
                            tl["title"] = Value::from(title);
                        }
                        let cur = st.get_mut("cur").unwrap();
                        if let Some(arr) = cur.get_mut("tools").and_then(|v| v.as_array_mut()) {
                            if let Some(pos) = arr.iter().position(|x| util::vstr(x, "id") == call_id) {
                                arr[pos] = tl;
                            }
                        }
                    }
                }
                "text.done" => {
                    st["cur"] = Value::Null;
                }
                "turn.end" => {
                    let mut local = util::varr(st, "msgs");
                    if let Some(last) = local.last_mut() {
                        if util::vstr(last, "role") == "assistant" {
                            let t0 = util::vnum(st, "t0", 0.0);
                            let now = dom::now_ms();
                            last["doneMs"] = Value::from(if t0 > 0.0 { now - t0 } else { 0.0 });
                            if last.get("ts").map(|v| v.is_null()).unwrap_or(true) {
                                last["ts"] = Value::from(now);
                            }
                        }
                    }
                    st["msgs"] = Value::Array(local);
                    st["cur"] = Value::Null;
                    st["streaming"] = Value::Bool(false);
                    if let Some(w) = st.get("wkt").and_then(|v| v.as_f64()) {
                        if w != 0.0 {
                            dom::clear_interval(w as i32);
                            st["wkt"] = Value::from(0.0);
                        }
                    }
                }
                "status" => {
                    st["status"] = ev.clone();
                }
                "permission.request" => {
                    st["perm"] = ev.clone();
                }
                "permission.resolved" => {
                    let id = {
                        let i = util::vstr(ev, "id");
                        if i.is_empty() { util::vstr(ev, "callId") } else { i }
                    };
                    let perm = st.get("perm").cloned().unwrap_or(Value::Null);
                    if !perm.is_null() && (id.is_empty() || util::vstr(&perm, "callId") == id) {
                        st["perm"] = Value::Null;
                    }
                }
                "question" => {
                    st["question"] = ev.clone();
                }
                "error" => {
                    let msg = {
                        let e = util::vstr(ev, "error");
                        if e.is_empty() { util::vstr(ev, "message") } else { e }
                    };
                    let msg = if msg.is_empty() { "error".to_string() } else { msg };
                    let mut local = util::varr(st, "msgs");
                    local.push(json!({ "role": "error", "text": msg }));
                    st["msgs"] = Value::Array(local);
                    if util::vbool(ev, "fatal", false) {
                        st["streaming"] = Value::Bool(false);
                        st["cur"] = Value::Null;
                        if let Some(w) = st.get("wkt").and_then(|v| v.as_f64()) {
                            if w != 0.0 {
                                dom::clear_interval(w as i32);
                                st["wkt"] = Value::from(0.0);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    });

    // turn.end：侧聊重新对齐下标后前台重绘。
    if ev_type == "turn.end" {
        let tabs = tabs();
        for tab in tabs.iter() {
            if tab.kind != "sidechat" {
                continue;
            }
            let tab_c = tab.clone();
            let id_c = tab.id.clone();
            api::spawn(async move {
                sp_side_remap(&tab_c).await;
                if active() == id_c {
                    if let Some(host) = dom::by_id("spbody") {
                        crate::sp_sidechat::sp_side_sync(&host, &tab_c);
                    }
                }
            });
        }
    }

    // 终端面板：收集本标签发起的命令的流式输出。
    with_tabs(|tabs| {
        for tab in tabs.iter_mut() {
            if tab.kind != "terminal" {
                continue;
            }
            let st = &mut tab.st.borrow_mut();
            if st.get("runId").map(|v| v.is_null()).unwrap_or(true) {
                continue;
            }
            if ev_type == "tool.progress" && util::vstr(st, "runId") == util::vstr(ev, "callId") {
                let out = util::vstr(st, "out") + &util::vstr(ev, "chunk") + "\n";
                st["out"] = Value::from(out);
            }
        }
    });

    // 智能体对话：子智能体跑起来时实时刷新（400ms 合并一次）。
    with_tabs(|tabs| {
        for tab in tabs.iter_mut() {
            if tab.kind != "agent" {
                continue;
            }
            let st = &mut tab.st.borrow_mut();
            if ev_sid != util::vstr(st, "sid") {
                continue;
            }
            if !matches!(
                ev_type.as_str(),
                "text.delta" | "reasoning.delta" | "tool.result" | "turn.end"
                | "error" | "step.persisted" | "pending.changed"
            ) {
                continue;
            }
            if ev_type == "turn.end" {
                st["status"] = Value::from("completed");
            }
            if let Some(w) = st.get("t").and_then(|v| v.as_f64()) {
                dom::clear_timeout(w as i32);
            }
            let tab_id = tab.id.clone();
            let id_c = tab_id.clone();
            let tid = dom::set_timeout(400, move || {
                let cur = sp_active_tab();
                match cur {
                    Some(c) if c.id == id_c => {
                        let c = c.clone();
                        api::spawn(async move { sp_agent_fetch(&c).await });
                    }
                    _ => {
                        // 不在前台：标脏，切回来再拉。
                        with_tabs(|tabs| {
                            if let Some(t) = tabs.iter_mut().find(|t| t.id == id_c) {
                                t.st.borrow_mut()["msgs"] = Value::Null;
                            }
                        });
                    }
                }
            });
            st["t"] = Value::from(tid as f64);
        }
    });

    // 只有当前可见的面板需要重绘。
    let cur = match sp_active_tab() {
        Some(c) => c,
        None => return,
    };
    if cur.kind == "sidechat"
        && matches!(
            ev_type.as_str(),
            "text.delta" | "turn.end" | "tool.call" | "tool.result"
            | "text.done" | "permission.request" | "question"
            | "permission.resolved" | "error"
        ) {
        if let Some(host) = dom::by_id("spbody") {
            crate::sp_sidechat::sp_side_sync(&host, &cur);
            crate::sp_sidechat::sp_side_chrome(&host, &cur);
        }
    } else if cur.kind == "terminal"
        && ev_type == "tool.progress"
        && util::vstr(&cur.st.borrow(), "runId") == util::vstr(ev, "callId")
    {
        if let Some(host) = dom::by_id("spbody") {
            if let Some(log) = dom::qs_in(&host, "#spt-log") {
                dom::text(&log, &util::vstr(&cur.st.borrow(), "out"));
                dom::set_scroll_top(&log, dom::scroll_height(&log));
            }
        }
    }
}

// ------------------------------------------------------------------ init

pub fn init() {}

// ------------------------------------------------------------------ 菜单缺口（集成阶段接 shared builder）

/// 模型分组下拉渲染（settings_core::pk_render_into 当前私有）。
fn pk_render_into_gap(_root: &El) {}
/// 权限模式浮动菜单（sp_sidechat::MenuGroup 私有，待暴露共享构造器）。
fn perm_menu_gap(_anchor: &El, _host: &El, _tab: &SpTab) {}
/// 思考档位浮动菜单（同上）。
fn lvl_menu_gap(_anchor: &El, _host: &El, _tab: &SpTab) {}

// ------------------------------------------------------------------ 本地小工具

const PK: [&str; 3] = ["ask", "ws", "full"];

fn js_encode(s: &str) -> String {
    js_sys::encode_uri_component(s)
        .as_string()
        .unwrap_or_else(|| s.to_string())
}

/// `kfmt(v)` — compact number for the status bar。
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

fn files_from_list(list: JsValue) -> Vec<File> {
    if let Ok(f) = list.clone().dyn_into::<File>() {
        return vec![f];
    }
    let len = js_sys::Reflect::get(&list, &JsValue::from_str("length"))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0) as u32;
    let mut out = Vec::new();
    for i in 0..len {
        let item = js_sys::Reflect::get(&list, &JsValue::from(i)).ok();
        let item = match item {
            Some(v) => Some(v),
            None => js_sys::Reflect::get(&list, &JsValue::from_str("item"))
                .ok()
                .and_then(|f| f.dyn_into::<js_sys::Function>().ok())
                .and_then(|f| f.call1(&list, &JsValue::from(i)).ok()),
        };
        if let Some(f) = item.and_then(|v| v.dyn_into::<File>().ok()) {
            out.push(f);
        }
    }
    out
}

fn file_name(f: &File) -> String {
    js_sys::Reflect::get(f, &JsValue::from_str("name"))
        .ok()
        .and_then(|v| v.as_string())
        .unwrap_or_default()
}

fn file_size(f: &File) -> f64 {
    js_sys::Reflect::get(f, &JsValue::from_str("size"))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0)
}

fn js_err(e: JsValue) -> String {
    js_sys::Reflect::get(&e, &JsValue::from_str("message"))
        .ok()
        .and_then(|v| v.as_string())
        .or_else(|| e.as_string())
        .unwrap_or_else(|| "Failed to fetch".to_string())
}
