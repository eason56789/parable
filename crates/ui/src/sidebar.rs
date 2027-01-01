//! 会话侧栏（legacy-js.txt 11542–12200）：列表渲染 / 时间 / 未读点 / 工作区条 /
//! 归档正文回放 / 持久化阴影去重。
//!
//! 跨模块状态：`CONVS` / `conv` / `busy` 走 `crate::state`；`INFLIGHT` 走
//! `crate::chat_run`（运行中会话地图，chat_run 落地后对齐）。

use crate::dom::{self, El};
use wasm_bindgen::JsCast;
use crate::i18n;
use crate::icons;
use crate::state;
use crate::ui_kit;
use crate::util::{no_emoji, parse_json, vbool, vnum, vstr, varr, vget};
use crate::api;
use serde_json::{json, Value};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

// ------------------------------------------------------------------ 顶层状态

crate::gcell!(sb_view: String = "projects".into());
crate::gcell!(sb_open: HashMap<String, bool> = HashMap::new());
crate::gcell!(sb_limit: HashMap<String, f64> = HashMap::new());
crate::gcell!(sb_arch_open: bool = false);
/// 行 DOM 缓存：按插入序保留（Map 迭代序），超出上限淘汰最老的。
crate::gcell!(sb_cache: Vec<(String, El)> = Vec::new());
crate::gcell!(sess_limit: f64 = 200.0);
crate::gcell!(sess_total: f64 = 0.0);
crate::gcell!(sess_limited: bool = false);

const SB_CACHE_MAX: usize = 80;

// ------------------------------------------------------------------ 缓存 helpers

fn cache_get(id: &str) -> Option<El> {
    sb_cache()
        .into_iter()
        .find(|(k, _)| k.as_str() == id)
        .map(|(_, el)| el)
}

fn cache_set(id: String, el: El) {
    with_sb_cache(|c| {
        c.retain(|(k, _)| k.as_str() != id);
        c.push((id, el));
    });
}

fn cache_delete(id: &str) {
    with_sb_cache(|c| c.retain(|(k, _)| k.as_str() != id));
}

// ------------------------------------------------------------------ 工具

/// `fmtAgo(ts)` — 相对时长（刚刚 / n 分 / n 小时 / n 天）。
pub fn fmt_ago(ts: f64) -> String {
    let s = ((dom::now_ms() - ts.max(0.0)) / 1000.0).max(0.0).floor() as i64;
    if s < 60 {
        i18n::t("ago_now")
    } else if s < 3600 {
        i18n::tf("ago_m", &[("n", &(s / 60).to_string())])
    } else if s < 86400 {
        i18n::tf("ago_h", &[("n", &(s / 3600).to_string())])
    } else {
        i18n::tf("ago_d", &[("n", &(s / 86400).to_string())])
    }
}

/// 工作区名：取路径最后一段（ZCode 项目行只显示项目名）。
fn ws_name(ws: &str) -> String {
    let p = ws.trim_end_matches('/').trim_end_matches('\\');
    let seg = p
        .rsplit(&['/', '\\'][..])
        .find(|s| !s.is_empty())
        .unwrap_or(p);
    if seg.is_empty() {
        i18n::t("sb_all")
    } else {
        seg.to_string()
    }
}

fn parse_ts(v: &Value) -> f64 {
    match v {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::String(s) if !s.is_empty() => js_sys::Date::parse(s),
        _ => 0.0,
    }
}

fn insert_before(parent: &El, child: &El, anchor: Option<&El>) {
    let p = parent.clone();
    let a = anchor.map(|e| e.unchecked_ref::<web_sys::Node>());
    if let Some(node) = p.dyn_ref::<web_sys::Node>() {
        let _ = node.insert_before(child, a);
    }
}

// ------------------------------------------------------------------ 侧栏行

/// 一个会话行。节点按 id 复用：刷新只改文字/状态，不重建 DOM。
fn sb_node(c: &Value) -> El {
    let id = vstr(c, "id");
    let d = match cache_get(&id) {
        Some(d) => d,
        None => {
            let d = dom::create("div");
            dom::attr(&d, "class", "rc");
            dom::set_data(&d, "id", &id);
            dom::attr(&d, "role", "button");
            dom::attr(&d, "tabindex", "0");
            dom::html(
                &d,
                &format!(
                    "<span class=\"sdot\"></span><span class=\"rci\">{}</span>\
                     <span class=\"rct\"></span>\
                     <span class=\"rcmeta\"><span class=\"rcdt\"></span><span class=\"rcd\"></span></span>",
                    icons::ic("pin")
                ),
            );
            {
                let id2 = id.clone();
                dom::on_click(&d, move |_ev| {
                    let id3 = id2.clone();
                    api::spawn(async move {
                        let _ = crate::session::open_session(&id3, None).await;
                    });
                });
            }
            {
                let id2 = id.clone();
                dom::on_keydown(&d, move |e: web_sys::KeyboardEvent| {
                    let k = e.key();
                    if k == "Enter" || k == " " {
                        dom::prevent(&e);
                        let id3 = id2.clone();
                        api::spawn(async move {
                            let _ = crate::session::open_session(&id3, None).await;
                        });
                    }
                });
            }
            {
                let c2 = c.clone();
                let id2 = id.clone();
                let d3 = d.clone();
                dom::on_event(&d, "contextmenu", move |ev: web_sys::Event| {
                    dom::prevent(&ev);
                    dom::stop(&ev);
                    let (x, y) = ev
                        .dyn_ref::<web_sys::MouseEvent>()
                        .map(|m| (m.client_x(), m.client_y()))
                        .unwrap_or((0, 0));
                    let found = state::convs()
                        .into_iter()
                        .find(|x| vstr(x, "id") == id2)
                        .unwrap_or_else(|| c2.clone());
                    let _ = crate::session_ops::open_chat_menu(&found, &d3, x as f64, y as f64);
                });
            }
            dom::add_cls(&d, "in");
            let d2 = d.clone();
            dom::set_timeout(520, move || dom::rm_cls(&d2, "in"));
            cache_set(id.clone(), d.clone());
            d
        }
    };

    let ts = vnum(c, "ts", dom::now_ms());
    dom::set_data(&d, "ts", &ts.to_string());
    let title = no_emoji(&vstr(c, "t"));
    if let Some(t) = dom::qs_in(&d, ".rct") {
        dom::text(&t, &title);
    }
    let aria = if title.is_empty() { i18n::t("sb_all") } else { title.clone() };
    dom::attr(&d, "aria-label", &aria);
    if let Some(rcd) = dom::qs_in(&d, ".rcd") {
        dom::text(&rcd, &fmt_ago(ts));
    }
    if let Some(dot) = dom::qs_in(&d, ".sdot") {
        dom::attr(&dot, "class", &dot_class(&id));
    }
    let pin = vbool(c, "pin", false);
    let arch = vbool(c, "arch", false);
    dom::cls(&d, "pin", pin && !arch);
    dom::cls(&d, "arch", arch);
    if pin && !arch {
        let pin_at = vstr(c, "pinAt");
        let pin_at = if pin_at.is_empty() { vstr(c, "ts") } else { pin_at };
        dom::set_data(&d, "pinAt", &pin_at);
    } else {
        dom::rm_attr(&d, "data-pinAt");
    }
    dom::cls(&d, "on", state::conv_id() == id);
    d
}

/// 段标题（可点击折叠）。
fn sb_head(key: &str, label: &str, n: usize) -> El {
    let h = dom::create("div");
    dom::attr(&h, "class", "rch");
    if sb_open().get(key) == Some(&false) {
        dom::add_cls(&h, "closed");
    }
    dom::html(
        &h,
        &format!(
            "<span class=\"rcht\"></span><span class=\"rchn\"></span><span class=\"rchc\">{}</span>",
            icons::ic("chevr")
        ),
    );
    if let Some(t) = dom::qs_in(&h, ".rcht") {
        dom::text(&t, label);
    }
    if let Some(nn) = dom::qs_in(&h, ".rchn") {
        dom::text(&nn, &n.to_string());
    }
    let key2 = key.to_string();
    dom::on_click(&h, move |_ev| {
        let mut open = sb_open();
        // legacy: undefined !== false 视为展开（true）
        let cur = open.get(&key2).copied().unwrap_or(true);
        open.insert(key2.clone(), !cur);
        set_sb_open(open);
        sb_save();
        render_sidebar();
    });
    h
}

/// 运行中会话置顶，层内按更新时间倒序。
fn sb_sorted(list: &[Value]) -> Vec<Value> {
    let mut v: Vec<Value> = list.to_vec();
    v.sort_by(|a, b| {
        let ia = crate::chat_run::inflight(&vstr(a, "id")) as i32;
        let ib = crate::chat_run::inflight(&vstr(b, "id")) as i32;
        ib.cmp(&ia).then_with(|| {
            vnum(b, "ts", 0.0)
                .partial_cmp(&vnum(a, "ts", 0.0))
                .unwrap_or(Ordering::Equal)
        })
    });
    v
}

/// 项目视图里的一段：项目行 + 任务行 + 显示更多。
fn sb_proj(ws: &str, list: &[Value]) -> El {
    let key = format!("ws:{}", ws);
    let wrap = dom::create("div");
    dom::attr(&wrap, "class", "sbproj");
    let head = dom::create("button");
    dom::attr(
        &head,
        "class",
        if sb_open().get(&key) == Some(&false) {
            "sbph closed"
        } else {
            "sbph"
        },
    );
    dom::html(
        &head,
        &format!(
            "<span class=\"sbpi\">{}</span><b></b><span class=\"sbpn\"></span>\
             <span class=\"sbchev\">{}</span>",
            icons::ic("folder"),
            icons::ic("chevr")
        ),
    );
    if let Some(b) = dom::qs_in(&head, "b") {
        dom::text(&b, &ws_name(ws));
    }
    if let Some(nn) = dom::qs_in(&head, ".sbpn") {
        dom::text(&nn, &list.len().to_string());
    }
    let key2 = key.clone();
    dom::on_click(&head, move |ev| {
        dom::stop(&ev);
        let mut open = sb_open();
        let cur = open.get(&key2).copied().unwrap_or(true);
        open.insert(key2.clone(), !cur);
        set_sb_open(open);
        sb_save();
        render_sidebar();
    });
    dom::append(&wrap, &head);

    if sb_open().get(&key) != Some(&false) {
        let tasks = dom::create("div");
        dom::attr(&tasks, "class", "sbptasks");
        let lim = sb_limit().get(&key).copied().unwrap_or(5.0);
        for c in sb_sorted(list).into_iter().take(lim as usize) {
            dom::append(&tasks, &sb_node(&c));
        }
        dom::append(&wrap, &tasks);
        if list.len() > lim as usize {
            let more = dom::create("button");
            dom::attr(&more, "class", "sbmore");
            dom::text(
                &more,
                &format!(
                    "{}（{}/{}）",
                    i18n::t("show_more"),
                    lim.min(list.len() as f64) as usize,
                    list.len()
                ),
            );
            let key3 = key.clone();
            dom::on_click(&more, move |ev| {
                dom::stop(&ev);
                let mut limit = sb_limit();
                let cur = limit.get(&key3).copied().unwrap_or(5.0);
                limit.insert(key3.clone(), cur + 5.0);
                set_sb_limit(limit);
                sb_save();
                render_sidebar();
            });
            dom::append(&wrap, &more);
        }
    }
    wrap
}

/// 纯列表的一段（分组视图 / 时间线视图共用）。
fn sb_list(key: &str, list: &[Value], label: Option<&str>) -> El {
    let box_el = dom::create("div");
    dom::attr(&box_el, "class", "rcg");
    if let Some(l) = label {
        dom::append(&box_el, &sb_head(key, l, list.len()));
    }
    if sb_open().get(key) == Some(&false) {
        return box_el;
    }
    let lim = sb_limit()
        .get(key)
        .copied()
        .unwrap_or(if key == "tl" { 20.0 } else { 12.0 });
    let host = dom::create("div");
    dom::attr(&host, "class", "rcg");
    for c in sb_sorted(list).into_iter().take(lim as usize) {
        dom::append(&host, &sb_node(&c));
    }
    dom::append(&box_el, &host);
    if list.len() > lim as usize {
        let more = dom::create("button");
        dom::attr(&more, "class", "sbmore");
        dom::text(
            &more,
            &format!(
                "{}（{}/{}）",
                i18n::t("show_more"),
                lim.min(list.len() as f64) as usize,
                list.len()
            ),
        );
        let key2 = key.to_string();
        dom::on_click(&more, move |ev| {
            dom::stop(&ev);
            let mut limit = sb_limit();
            let cur = limit.get(&key2).copied().unwrap_or(12.0);
            limit.insert(key2.clone(), cur + 5.0);
            set_sb_limit(limit);
            sb_save();
            render_sidebar();
        });
        dom::append(&box_el, &more);
    }
    box_el
}

/// 渲染整列侧栏（项目 / 分组 / 时间线 + 置顶段 + 服务端加载更多）。
pub fn render_sidebar() {
    let Some(p) = dom::by_id("rcp") else { return };
    let Some(g) = dom::by_id("sbgroups") else { return };
    let Some(a) = dom::by_id("rca") else { return };

    // 删掉的会话：连同缓存节点一起清掉，避免缓存无限增长。
    let convs = state::convs();
    for (id, el) in sb_cache().iter() {
        if !convs.iter().any(|c| vstr(c, "id") == *id) {
            dom::remove(el);
            cache_delete(id);
        }
    }
    // 内存：超出活跃范围的老节点按插入序淘汰（Map 迭代是插入序）。
    let cache_len = sb_cache().len();
    if cache_len > SB_CACHE_MAX {
        let excess = cache_len - SB_CACHE_MAX;
        let mut n = 0usize;
        let cur = state::conv_id();
        for (id, el) in sb_cache().iter() {
            if n >= excess {
                break;
            }
            // 别淘汰当前正在显示的会话行。
            if !cur.is_empty() && cur == *id {
                continue;
            }
            dom::remove(el);
            cache_delete(id);
            n += 1;
        }
    }

    dom::html(&p, "");
    dom::html(&g, "");
    dom::html(&a, "");

    let live: Vec<Value> = convs.iter().filter(|c| !vbool(c, "arch", false)).cloned().collect();
    if let Some(sc) = dom::by_id("sbcount") {
        dom::text(&sc, &live.len().to_string());
    }
    for b in dom::qsa("#sbtabs .sv") {
        dom::cls(&b, "on", dom::data(&b, "v") == sb_view());
    }

    // Pinned：固定在切换条下方、所有列表之上。
    let pinned: Vec<Value> = live.iter().filter(|c| vbool(c, "pin", false)).cloned().collect();
    if !pinned.is_empty() {
        dom::show(&p);
        dom::append(&p, &sb_head("pin", &i18n::t("pinned"), pinned.len()));
        if sb_open().get("pin") != Some(&false) {
            for c in sb_sorted(&pinned) {
                dom::append(&p, &sb_node(&c));
            }
        }
    } else {
        dom::hide(&p);
    }

    let view = sb_view();
    if view == "projects" {
        let mut by_ws: HashMap<String, Vec<Value>> = HashMap::new();
        for c in live.iter().filter(|c| !vbool(c, "pin", false)) {
            let k = vstr(c, "ws");
            by_ws.entry(k).or_default().push(c.clone());
        }
        let ws_empty = by_ws.is_empty();
        let mut entries: Vec<(String, Vec<Value>)> = by_ws.into_iter().collect();
        // 最近用过的项目排前面。
        entries.sort_by(|x, y| {
            let mx = x.1.iter().map(|c| vnum(c, "ts", 0.0)).fold(0.0, f64::max);
            let my = y.1.iter().map(|c| vnum(c, "ts", 0.0)).fold(0.0, f64::max);
            my.partial_cmp(&mx).unwrap_or(Ordering::Equal)
        });
        for (ws, list) in entries {
            dom::append(&g, &sb_proj(&ws, &list));
        }
        if ws_empty && pinned.is_empty() {
            let e = dom::create("div");
            dom::attr(&e, "class", "dempty");
            dom::text(&e, &i18n::t("dk_none_session"));
            dom::append(&g, &e);
        }
    } else if view == "grouped" {
        let mut by_g: HashMap<String, Vec<Value>> = HashMap::new();
        for c in live.iter().filter(|c| !vbool(c, "pin", false)) {
            let k = vstr(c, "grp");
            by_g.entry(k).or_default().push(c.clone());
        }
        let mut entries: Vec<(String, Vec<Value>)> = by_g.into_iter().collect();
        entries.sort_by(|x, y| {
            let mx = x.1.iter().map(|c| vnum(c, "ts", 0.0)).fold(0.0, f64::max);
            let my = y.1.iter().map(|c| vnum(c, "ts", 0.0)).fold(0.0, f64::max);
            my.partial_cmp(&mx).unwrap_or(Ordering::Equal)
        });
        for (grp, list) in entries {
            let label = if grp.is_empty() { i18n::t("ungrouped") } else { grp.clone() };
            dom::append(&g, &sb_list(&format!("grp:{}", grp), &list, Some(&label)));
        }
    } else {
        let rest: Vec<Value> = live.iter().filter(|c| !vbool(c, "pin", false)).cloned().collect();
        dom::append(&g, &sb_list("tl", &rest, Some(&i18n::t("view_timeline"))));
    }

    // 归档对话已移到「设置 → 归档对话」；a 段保留为空并隐藏。
    dom::hide(&a);

    // 服务端分页的「加载更多」（超过 200 条时才出现）。
    if sess_limited() {
        let btn = dom::create("button");
        dom::attr(&btn, "class", "rcmore");
        dom::text(
            &btn,
            &format!(
                "{}（{}/{}）",
                i18n::t("sb_more_srv"),
                convs.len(),
                sess_total()
            ),
        );
        dom::on_click(&btn, |_ev| {
            set_sess_limit((sess_limit() + 200.0).min(1000.0));
            api::spawn(async move { load_sessions(true).await });
        });
        dom::append(&g, &btn);
    }
}

/// 兼容旧调用点：归档/置顶/删除后统一重排。
pub fn sort_rcs() {
    render_sidebar();
}

/// 刷新所有行的相对时间文案（不动行 DOM、不重排）。
pub fn refresh_times() {
    for el in dom::qsa("#rcs .rc") {
        let ts = dom::data(&el, "ts");
        if !ts.is_empty() {
            if let Some(rcd) = dom::qs_in(&el, ".rcd") {
                dom::text(&rcd, &fmt_ago(ts.parse::<f64>().unwrap_or(0.0)));
            }
        }
    }
}

/// 新增/回补一条会话行（节点复用由 sbNode 处理）。
pub fn add_rc(c: &Value) -> El {
    sb_node(c)
}

// ------------------------------------------------------------------ 会话列表分页

/// 拉取会话列表（quiet=true 时失败不弹 toast）。
pub async fn load_sessions(quiet: bool) {
    let res = match api::get(&format!("/sessions?limit={}", sess_limit())).await {
        Ok(v) => v,
        Err(e) => {
            if !quiet {
                ui_kit::toast(&e);
            }
            return;
        }
    };
    let list = varr(&res, "sessions");
    set_sess_total(vnum(&res, "total", list.len() as f64));
    set_sess_limited(vbool(&res, "limited", false));
    let mapped: Vec<Value> = list
        .iter()
        .map(|s| {
            let ts_raw = vstr(s, "updated_at");
            let ts_raw = if ts_raw.is_empty() { vstr(s, "created_at") } else { ts_raw };
            let st = vstr(s, "state");
            let st: String = if st.is_empty() { "ok".into() } else { st };
            json!({
                "id": vstr(s, "id"),
                "t": vstr(s, "title"),
                "ts": parse_ts(&Value::String(ts_raw)),
                "pin": vbool(s, "pinned", false),
                "pinAt": vstr(s, "updated_at"),
                "grp": vstr(s, "group"),
                "arch": vbool(s, "archived", false),
                "ws": vstr(s, "workspace"),
                "st": st,
                "dot": vbool(s, "dot", false),
                "sp": vstr(s, "system_prompt"),
                "mn": vbool(s, "minimal_mode", false),
            })
        })
        .collect();
    state::set_convs(mapped);
    render_sidebar();
    refresh_times();
}

// ------------------------------------------------------------------ 未读小球

/// 小球状态类：转圈（运行中实时态）> 未读彩色徽标 > 隐藏。当前会话恒隐藏。
pub fn dot_class(id: &str) -> String {
    let cur = state::conv_id();
    if !cur.is_empty() && cur == id {
        return "sdot hide".into();
    }
    if crate::chat_run::inflight(id) {
        return "sdot run".into();
    }
    let c = state::convs().into_iter().find(|x| vstr(x, "id") == id);
    match c {
        Some(c) if vbool(&c, "dot", false) => {
            match vstr(&c, "st").as_str() {
                "waiting" => "sdot wait",
                "failed" => "sdot fail",
                _ => "sdot",
            }
            .to_string()
        }
        _ => "sdot hide".into(),
    }
}

/// 侧栏小球实时刷新：切会话 / turn 起止 / 消费未读位后按行更新。
pub fn refresh_dots() {
    for row in dom::qsa(".rc[data-id]") {
        if let Some(dot) = dom::qs_in(&row, ".sdot") {
            dom::attr(&dot, "class", &dot_class(&dom::data(&row, "id")));
        }
    }
}

/// 消费会话的未读小球：本地清位 + 持久化，侧栏即时刷新。
pub fn consume_dot(id: &str) {
    let mut convs = state::convs();
    let mut had_dot = false;
    for c in convs.iter_mut() {
        if vstr(c, "id") == id {
            had_dot = vbool(c, "dot", false);
            if had_dot {
                c["dot"] = Value::Bool(false);
            }
            break;
        }
    }
    if !had_dot {
        return;
    }
    state::set_convs(convs);
    let sid = id.to_string();
    api::spawn(async move {
        let _ = api::patch(
            &format!("/sessions/{}", js_sys::encode_uri_component(&sid)),
            json!({ "dot": false }),
        )
        .await;
    });
    refresh_dots();
}

// ------------------------------------------------------------------ 工作中气泡 / 收尾控件

/// 确保顶部状态行存在并切到运行态（切回运行中的会话时复用既有气泡）。
pub fn ensure_work_bar(a: &El) {
    let el = match dom::qs_in(a, ".wktop") {
        Some(el) => el,
        None => {
            let el = dom::create("div");
            dom::attr(&el, "class", "wktop");
            dom::html(
                &el,
                &format!(
                    "<span class=\"wkd\"></span><span class=\"wkx\"></span><span class=\"wkchev\">{}</span>",
                    icons::ic("chev")
                ),
            );
            match dom::first_child(a) {
                Some(first) => insert_before(a, &el, Some(&first)),
                None => dom::append(a, &el),
            }
            crate::chat_msg::bind_wk_top(a);
            el
        }
    };
    if let Some(b) = dom::qs_in(a, ":scope > .wkbrief") {
        dom::remove(&b);
    }
    dom::rm_attr(&el, "data-wkbase");
    dom::rm_cls(&el, "done");
    dom::add_cls(&el, "on");
    dom::rm_cls(a, "folded");
    dom::rm_cls(a, "nofold");
}

/// 给一个已完成轮次的气泡盖「已工作 x 秒」开合头并折叠过程。
/// dur 缺省按消息时间戳估算——重放的历史轮次没有精确墙钟。
pub fn finish_turn_bubble(a: &El, dur: Option<f64>) {
    let el = match dom::qs_in(a, ".wktop") {
        Some(el) => el,
        None => {
            let el = dom::create("div");
            dom::attr(&el, "class", "wktop");
            dom::html(
                &el,
                &format!(
                    "<span class=\"wkd\"></span><span class=\"wkx\"></span><span class=\"wkchev\">{}</span>",
                    icons::ic("chev")
                ),
            );
            match dom::first_child(a) {
                Some(first) => insert_before(a, &el, Some(&first)),
                None => dom::append(a, &el),
            }
            crate::chat_msg::bind_wk_top(a);
            el
        }
    };
    dom::rm_cls(&el, "on");
    dom::add_cls(&el, "done");
    let total = match dur {
        Some(d) => d,
        None => {
            let t0: f64 = dom::data(&a, "turnTs").parse().unwrap_or(0.0);
            let t0 = if t0 == 0.0 { dom::data(&a, "tsMin").parse().unwrap_or(0.0) } else { t0 };
            let t1: f64 = dom::data(&a, "tsMax").parse().unwrap_or(t0);
            (t1 - t0).max(0.0)
        }
    };
    crate::chat_msg::wk_set_label(
        a,
        &i18n::tf("worked_done", &[("t", &crate::chat_msg::fmt_dur(total))]),
    );
    crate::chat_msg::fold_settled(a);
}

/// 同一轮被拆成多个 .a 气泡时不把收尾控件留在中间；不同轮次各自保留操作条。
pub fn tidy_turn_footers() {
    let Some(feed) = dom::by_id("feed") else { return };
    for b in dom::qsa_in(&feed, ":scope > .a") {
        if let Some(row) = dom::qs_in(&b, ":scope > .arow") {
            dom::style(&row, "display", "");
        }
        if let Some(wk) = dom::qs_in(&b, ":scope > .wktop") {
            dom::style(&wk, "display", "");
        }
        // 收尾控件按「这一条已经回答完」显形；唯一例外是还在跑的那条尾巴。
        let running = state::busy() && crate::chat_run::cur_a().as_ref() == Some(&b);
        if !running {
            crate::chat_msg::set_acts(&b, true);
        }
    }
}

/// 一轮在别的会话里跑完、之后才切回来的补正：盖「已工作 x 秒」头并折叠过程。
pub fn apply_done_turn(bubble: &El, done: &Value) {
    if !crate::util::truthy(done) {
        return;
    }
    let ms = done.get("ms").and_then(|v| v.as_f64());
    finish_turn_bubble(bubble, ms);
}

// ------------------------------------------------------------------ 压缩归档

/// 判断 parts 是否只有一条 `[context compacted…]` 摘要文本。
pub fn is_compact_summary_parts(parts: &Value) -> bool {
    let arr = varr(parts, "");
    let tx: Vec<&Value> = arr.iter().filter(|p| vstr(p, "k") == "text").collect();
    tx.len() == 1 && {
        let t = vstr(tx[0], "text");
        t.trim().starts_with("[context compacted")
    }
}

/// 预取会话的全部压缩归档正文（GET /sessions/{id}/compactions/{cid}）。
/// 返回 { [archiveId]: StoredMessage[] | null }（失败记 null，分隔条仍显示）。
pub async fn fetch_compaction_archives(sid: String, compactions: &Value) -> Value {
    let mut out = serde_json::Map::new();
    let list: Vec<Value> = varr(compactions, "")
        .into_iter()
        .filter(|c| !vstr(c, "id").is_empty())
        .collect();
    if sid.is_empty() || list.is_empty() {
        return Value::Object(out);
    }
    let sid = sid.as_str();
    // 并行发起所有归档请求（切换对话时若有多个压缩点，串行 await 会逐个 RTT 累加）。
    // 用 JS Promise.allSettled 并发执行、单条失败不影响其它条目。
    let js_arr = js_sys::Array::new();
    let mut cids: Vec<String> = Vec::with_capacity(list.len());
    for c in &list {
        let cid = vstr(c, "id");
        let path = format!(
            "/sessions/{}/compactions/{}",
            js_sys::encode_uri_component(sid),
            js_sys::encode_uri_component(&cid)
        );
        cids.push(cid);
        // 把 Rust async 转成 JS Promise，交给浏览器并发调度。
        // 结果统一编码成 JSON 字符串，避免 JsValue <-> serde_json::Value 来回转换。
        let p = wasm_bindgen_futures::future_to_promise(async move {
            let fut = api::get(&path);
            let msgs = match fut.await {
                Ok(v) => v
                    .get("archive")
                    .and_then(|a| a.get("messages"))
                    .cloned()
                    .unwrap_or(Value::Null),
                Err(_) => Value::Null,
            };
            Ok(wasm_bindgen::JsValue::from_str(&msgs.to_string()))
        });
        js_arr.push(&p);
    }
    let settled = js_sys::Promise::all_settled(&js_arr);
    let results = wasm_bindgen_futures::JsFuture::from(settled).await;
    for (i, cid) in cids.into_iter().enumerate() {
        let msgs = results
            .as_ref()
            .ok()
            .map(|r| js_sys::Array::from(r).get(i as u32))
            .and_then(|s| js_sys::Reflect::get(&s, &"value".into()).ok())
            .and_then(|v| v.as_string())
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .unwrap_or(Value::Null);
        out.insert(cid, msgs);
    }
    Value::Object(out)
}

/// 压缩检查点条目：分隔条（`.cmpnote`）+ 压缩前原始对话（`.cmpgroup`）。
pub struct CmpEntry {
    pub det: El,
    pub body: El,
    pub group: Option<El>,
    pub btn: Option<El>,
}

#[allow(unused_variables)]
pub fn cmp_entry_el(text: &str, archive: Option<&Value>, sid: &str, ctx: &Value) -> CmpEntry {
    let det = dom::create("details");
    dom::attr(&det, "class", "cmpnote");
    let sum = dom::create("summary");
    let sp = dom::create("span");
    dom::text(&sp, text);
    dom::append(&sum, &sp);
    let cbody = dom::create("div");
    dom::attr(&cbody, "class", "cmpbody");
    dom::append(&det, &sum);
    dom::append(&det, &cbody);

    let has_id = archive.map(|a| !vstr(a, "id").is_empty()).unwrap_or(false);
    if !has_id {
        return CmpEntry { det, body: cbody, group: None, btn: None };
    }
    let archives = vget(ctx, "archives");
    let rec = archives.get(vstr(archive.unwrap(), "id")).cloned();
    let Some(rec) = rec else {
        return CmpEntry { det, body: cbody, group: None, btn: None };
    };
    let Some(rec_arr) = rec.as_array() else {
        return CmpEntry { det, body: cbody, group: None, btn: None };
    };
    if rec_arr.is_empty() {
        return CmpEntry { det, body: cbody, group: None, btn: None };
    }

    let group = dom::create("div");
    dom::attr(&group, "class", "cmpgroup");
    render_archived_msgs(&group, &Value::Array(rec_arr.to_vec()), ctx);

    let btn = dom::create("button");
    dom::attr(&btn, "type", "button");
    dom::attr(&btn, "class", "cmpview");
    let group2 = group.clone();
    let btn2 = btn.clone();
    dom::on_click(&btn, move |ev| {
        // 按钮在 <summary> 里：必须阻止默认行为，否则连带折叠/展开摘要正文。
        dom::prevent(&ev);
        dom::stop(&ev);
        let on = dom::is_hidden(&group2);
        dom::set_hidden(&group2, !on);
        dom::attr(&btn2, "aria-expanded", if on { "true" } else { "false" });
        dom::text(&btn2, &if on { i18n::t("cmpHide") } else { i18n::t("cmpShow") });
    });
    dom::append(&sum, &btn);
    dom::set_hidden(&group, false);
    dom::attr(&btn, "aria-expanded", "true");
    dom::text(&btn, &i18n::t("cmpHide"));

    CmpEntry { det, body: cbody, group: Some(group), btn: Some(btn) }
}

const IMG_EXT: [&str; 9] = ["png", "jpeg", "jpg", "gif", "webp", "bmp", "avif", "ico", "svg"];

fn is_img_ext(name: &str) -> bool {
    name.rsplit('.')
        .next()
        .map(|e| IMG_EXT.contains(&e.to_lowercase().as_str()))
        .unwrap_or(false)
}

/// 重放一份压缩归档里的原始消息（用户气泡 / 附件 / 思考 / 工具卡 / 正文 / 时间）。
/// 走普通消息同一套 `.u` / `.a` 样式，不带可编辑操作条；更早的压缩检查点递归展开。
pub fn render_archived_msgs(host: &El, msgs: &Value, ctx: &Value) {
    let mut card_by_id: HashMap<String, El> = HashMap::new();
    let cur: std::cell::RefCell<Option<El>> = std::cell::RefCell::new(None);

    let ensure_a = |cur: &std::cell::RefCell<Option<El>>| -> El {
        if cur.borrow().is_none() {
            let a = dom::create("div");
            dom::attr(&a, "class", "a msg");
            dom::html(
                &a,
                "<div class=\"ab\"></div><div class=\"arow\"><span class=\"ts\"></span></div>",
            );
            dom::append(host, &a);
            *cur.borrow_mut() = Some(a);
        }
        cur.borrow()
            .as_ref()
            .and_then(|a| dom::qs_in(a, ".ab"))
            .unwrap_or_else(|| host.clone())
    };
    let close_a = |cur: &std::cell::RefCell<Option<El>>| {
        *cur.borrow_mut() = None;
    };

    for m in varr(msgs, "").iter() {
        if m.is_null() {
            continue;
        }
        if vbool(m, "hidden", false) {
            continue; // 系统注入 / 子代理通报不画
        }
        let parts = crate::session::norm_parts(m.get("parts").unwrap_or(&Value::Null));
        let results: Vec<&crate::session::Part> = parts.iter().filter(|p| p.k == "result").collect();
        let texts: Vec<&crate::session::Part> = parts.iter().filter(|p| p.k == "text").collect();

        if vstr(m, "role") == "user" {
            let files: Vec<Value> = parts
                .iter()
                .filter(|p| p.k == "file")
                .map(|f| {
                    let name = f.name.clone();
                    let rel = f.path.clone();
                    let is_img = is_img_ext(&name) || is_img_ext(&rel);
                    json!({
                        "name": name,
                        "path": f.path,
                        "size": f.size,
                        "url": if is_img && !rel.is_empty() {
                            Value::String(format!(
                                "/api/fs/raw?path={}",
                                js_sys::encode_uri_component(&rel)
                            ))
                        } else {
                            Value::Null
                        },
                        "kind": if is_img { "image" } else { "file" },
                    })
                })
                .collect();
            let shown: Vec<String> = texts
                .iter()
                .map(|x| x.text.clone())
                .filter(|x| !x.trim_start().starts_with("The user attached the following files:"))
                .collect();

            // 多次压缩嵌套：归档里更早的检查点也递归展开成「旧内容 + 分隔条」。
            if files.is_empty() && shown.len() == 1 && shown[0].trim().starts_with("[context compacted") {
                close_a(&cur);
                let raw = shown[0].trim().to_string();
                let first_line = raw.split('\n').next().unwrap_or("");
                let mg = first_line
                    .split(" older messages")
                    .next()
                    .and_then(|s| s.rsplit(' ').next().and_then(|n| n.parse::<u32>().ok()));
                let cmp_text = if crate::settings::s().lang == "zh" {
                    let n = mg.map(|n| format!("{n} 条较早消息")).unwrap_or_else(|| "历史".into());
                    format!("上下文已压缩 · {n}已折叠为摘要")
                } else {
                    first_line.trim_matches(&['[', ']'][..]).to_string()
                };
                let cmeta = varr(ctx, "compactions")
                    .iter()
                    .find(|c| {
                        !vstr(c, "created_at").is_empty()
                            && vstr(c, "created_at") == vstr(m, "created_at")
                    })
                    .cloned();
                let nested = cmp_entry_el(&cmp_text, cmeta.as_ref(), &vstr(ctx, "sid"), ctx);
                let body_text = strip_arch_tail(
                    &raw.split('\n').skip(1).collect::<Vec<_>>().join("\n"),
                );
                dom::text(&nested.body, &body_text);
                if let Some(g) = nested.group {
                    dom::append(host, &g);
                }
                dom::append(host, &nested.det);
                continue;
            }

            if !shown.is_empty() || !files.is_empty() {
                close_a(&cur);
                crate::chat_msg::u_msg(&shown.join("\n\n"), None, &files, Some(host), true);
            }
            for (i, r) in results.iter().enumerate() {
                let display = m
                    .get("displays")
                    .and_then(|d| d.get(i))
                    .cloned()
                    .unwrap_or_else(|| {
                        json!({ "kind": "plain", "text": r.text })
                    });
                let card = match card_by_id.get(&r.id) {
                    Some(c) => c.clone(),
                    None => {
                        let card = crate::tools_ui::tool_card(&ensure_a(&cur), &r.id, "tool", "");
                        card_by_id.insert(r.id.clone(), card.clone());
                        card
                    }
                };
                let title = dom::qs_in(&card, ".fi b")
                    .map(|b| dom::get_text(&b))
                    .unwrap_or_default();
                crate::tools_ui::fill_tool_card(
                    &card,
                    &display,
                    !r.error,
                    &title,
                    false,
                );
            }
            continue;
        }

        // assistant
        for p in parts.iter() {
            match p.k.as_str() {
                "think" => {
                    let th = dom::create("div");
                    dom::attr(&th, "class", "th");
                    dom::html(
                        &th,
                        &format!(
                            "{}{}",
                            icons::think_head_html("<span class=\"tht\"></span>"),
                            "<div class=\"thb\"><div class=\"thbody\"></div></div>"
                        ),
                    );
                    crate::chat_queue::bind_think(&th);
                    if let Some(t) = dom::qs_in(&th, ".thh .tht") {
                        dom::text(&t, &crate::chat_msg::think_label(p.ms));
                    }
                    if let Some(b) = dom::qs_in(&th, ".thbody") {
                        dom::text(&b, &p.text);
                    }
                    crate::chat_queue::fit_think(&th);
                    dom::append(&ensure_a(&cur), &th);
                }
                "tool" => {
                    let args = p.args.clone();
                    let card = crate::tools_ui::tool_card(
                        &ensure_a(&cur),
                        &p.id,
                        &p.name,
                        &crate::session_ops::tool_desc(&p.name, &args),
                    );
                    dom::set_data(
                        &card,
                        "args",
                        &serde_json::to_string(&args).unwrap_or_default(),
                    );
                    crate::tools_ui::show_args_body(&card, "");
                    card_by_id.insert(p.id.clone(), card);
                }
                "text" => {
                    crate::md::render_blocks(&ensure_a(&cur), &p.text);
                }
                _ => {}
            }
        }
        if cur.borrow().is_some() && !vstr(m, "created_at").is_empty() {
            if let Some(ts) = cur.borrow().as_ref().and_then(|a| dom::qs_in(a, ".ts")) {
                dom::text(
                    &ts,
                    &crate::chat_msg::fmt_when(parse_ts(m.get("created_at").unwrap_or(&Value::Null))),
                );
            }
        }
    }
    close_a(&cur);

    // 归档里的连续工具卡也照当前的组规则聚合（不折叠成「已工作」头，内容直接可见）。
    for a in dom::qsa_in(host, ".a") {
        if let Some(ab) = dom::qs_in(&a, ".ab") {
            crate::chat_msg::compact_tool_runs(&ab);
        }
    }
}

/// 去掉归档正文尾部的「summary 之后是最新消息 / 从此继续」尾段。
fn strip_arch_tail(s: &str) -> String {
    let mut body = s.to_string();
    for marker in [
        "\n\nThe messages after this summary are the most recent messages",
        "\n\nContinue the conversation from where it left off",
    ] {
        if let Some(i) = body.find(marker) {
            body.truncate(i);
        }
    }
    body.trim().to_string()
}

// ------------------------------------------------------------------ 持久化阴影去重

/// 事件缓冲兜底去重：最后一条已落库的 assistant 步若已包含缓冲里的
/// thinking / tool_call，就把这一段从 SHADOW 里剪掉。
pub fn drop_persisted_shadow(msgs: &Value, sh: &mut Value) {
    let evs = sh.get("events").cloned().unwrap_or(Value::Null);
    let ev_arr = evs.as_array().cloned().unwrap_or_default();
    if ev_arr.is_empty() {
        return;
    }
    let Some(msgs_arr) = msgs.as_array() else { return };
    let Some(last) = msgs_arr
        .iter()
        .rev()
        .find(|m| vstr(m, "role") == "assistant")
    else {
        return;
    };
    let parts = crate::session::norm_parts(last.get("parts").unwrap_or(&Value::Null));
    let tools: HashSet<String> = parts
        .iter()
        .filter(|p| p.k == "tool")
        .map(|p| p.id.clone())
        .collect();

    let mut cut = -1i32;
    for (i, e) in ev_arr.iter().enumerate() {
        if vstr(e, "type") == "tool.call" && tools.contains(&vstr(e, "callId")) {
            cut = i as i32;
        }
    }

    if cut >= 0 {
        let persisted: HashSet<String> = ev_arr[..=cut as usize]
            .iter()
            .filter(|e| vstr(e, "type") == "tool.call")
            .map(|e| vstr(e, "callId"))
            .collect();
        let kept: Vec<Value> = ev_arr[cut as usize + 1..]
            .iter()
            .filter(|e| {
                !(vstr(e, "type") == "tool.progress" && persisted.contains(&vstr(e, "callId")))
            })
            .cloned()
            .collect();
        sh["events"] = Value::Array(kept);
    } else {
        let stored_think = norm_ws(
            &parts
                .iter()
                .filter(|p| p.k == "think")
                .map(|p| p.text.clone())
                .collect::<Vec<_>>()
                .join("\n\n"),
        );
        let mut shadow_think = String::new();
        let mut i = 0usize;
        while i < ev_arr.len() {
            let e = &ev_arr[i];
            if vstr(e, "type") != "reasoning.delta" {
                break;
            }
            shadow_think.push_str(&vstr(e, "text"));
            i += 1;
        }
        if !stored_think.is_empty() && !shadow_think.is_empty()
            && stored_think.contains(&norm_ws(&shadow_think))
        {
            sh["events"] = Value::Array(ev_arr[i..].to_vec());
        }
    }

    if !vstr(sh, "text").trim().is_empty() {
        let stored_text = norm_ws(
            &parts
                .iter()
                .filter(|p| p.k == "text")
                .map(|p| p.text.clone())
                .collect::<Vec<_>>()
                .join("\n\n"),
        );
        if !stored_text.is_empty() && stored_text.contains(&norm_ws(&vstr(sh, "text"))) {
            sh["text"] = Value::String(String::new());
        }
    }
}

/// 空白归一：连续空白压成单空格并 trim（legacy `norm`）。
fn norm_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

// ------------------------------------------------------------------ 接线 / 持久化

fn sb_save() {
    let obj = json!({
        "view": sb_view(),
        "open": sb_open(),
        "limit": sb_limit(),
        "archOpen": sb_arch_open(),
    });
    dom::ls_set("parable-sidebar", &obj.to_string());
}

/// 模块顶层接线：读 localStorage 偏好 + 绑视图切换 / 搜索 / 新对话按钮。
pub fn init() {
    if let Some(raw) = dom::ls_get("parable-sidebar") {
        let v = parse_json(&raw);
        if let Some(view) = v.get("view").and_then(|x| x.as_str()) {
            set_sb_view(view.to_string());
        }
        if let Some(open) = v.get("open").and_then(|o| o.as_object()) {
            let m = open
                .iter()
                .map(|(k, val)| (k.clone(), val.as_bool().unwrap_or(false)))
                .collect();
            set_sb_open(m);
        }
        if let Some(limit) = v.get("limit").and_then(|o| o.as_object()) {
            let m = limit
                .iter()
                .map(|(k, val)| (k.clone(), val.as_f64().unwrap_or(0.0)))
                .collect();
            set_sb_limit(m);
        }
        set_sb_arch_open(
            v.get("archOpen")
                .map(|x| x.as_bool().unwrap_or(false))
                .unwrap_or(false),
        );
    }

    if let Some(tabs) = dom::by_id("sbtabs") {
        dom::on_event(&tabs, "click", move |ev: web_sys::Event| {
            let Some(b) = dom::target_el(&ev).and_then(|t| dom::closest(&t, ".sv")) else {
                return;
            };
            set_sb_view(dom::data(&b, "v"));
            sb_save();
            render_sidebar();
        });
    }
    if let Some(f) = dom::by_id("sbfind") {
        dom::on_click0(&f, || {
            crate::cmdk::open_cmd();
        });
    }
    if let Some(n) = dom::by_id("sbnew") {
        dom::on_click0(&n, || {
            crate::session_ops::new_chat();
        });
    }
}
