//! 团队大纲 / 智能体库页（legacy-js.txt 2700–3647：`to*` `ag*` `renderTeamPage` `bindTeamPage`）。
//!
//! 旧前端的团队大纲是全局数据（`/api/team-outline`），智能体库定义在 `/agents/defs`。

use crate::api;
use crate::dom::{self, El};
use crate::i18n;
use crate::icons;
use crate::settings;
use crate::state;
use crate::ui_kit;
use crate::util;
use serde_json::Value;
use std::cell::RefCell;
use std::rc::Rc;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::JsCast;
use web_sys::HtmlInputElement;

// ---------------------------------------------------------------- 静态常量

const AG_COLORS: [(&str, &str); 8] = [
    ("red", "#EA4045"),
    ("blue", "#3C82F6"),
    ("green", "#5BC67A"),
    ("yellow", "#F19D38"),
    ("purple", "#885CF5"),
    ("orange", "#ED712E"),
    ("pink", "#EB4699"),
    ("cyan", "#54B9A6"),
];

const AG_TOOLS: [&str; 13] = [
    "read_file",
    "write_file",
    "edit_file",
    "list_dir",
    "glob",
    "grep",
    "bash",
    "web_search",
    "web_fetch",
    "todo_write",
    "read_skill",
    "ask_user",
    "spawn_agent",
];

// ---------------------------------------------------------------- 模块状态

crate::gcell!(ag_defs: Vec<Value> = Vec::new());
crate::gcell!(ag_problems: Vec<Value> = Vec::new());
crate::gcell!(ag_roots: Value = Value::Null);
crate::gcell!(ag_scope: String = "user".to_string());
crate::gcell!(tm_tab: String = "outline".to_string());

#[derive(Default, Clone)]
struct ToState {
    root: Option<El>,
    doc: Option<Value>,
    loading: bool,
    error: String,
    load_seq: u32,
    selected_team_id: String,
    editing_team_id: String,
    draft: String,
    picker_team_id: String,
    picker_query: String,
    picker_seq: u32,
    saving: bool,
    save_queued: bool,
    doc_key_bound: bool,
}

crate::gcell!(to_state: ToState = ToState::default());

fn z() -> bool {
    settings::s().lang == "zh"
}

fn enc(s: &str) -> String {
    js_sys::encode_uri_component(s).as_string().unwrap_or_default()
}

// ---------------------------------------------------------------- 颜色 / 头像

fn ag_color(k: &str) -> String {
    AG_COLORS
        .iter()
        .find(|(c, _)| *c == k)
        .map(|(_, v)| v.to_string())
        .unwrap_or_else(|| AG_COLORS[1].1.to_string())
}

/// ZCode 瓦片脸：圆角机身 + 两只药丸眼（idle 表情静态版）。
fn ag_face(k: &str, size: i32) -> String {
    let c = ag_color(k);
    format!(
        r##"<svg viewBox="0 0 20 20" width="{size}" height="{size}" style="display:block" aria-hidden="true"><rect width="20" height="20" rx="7" fill="{c}"/><g fill="#fff"><rect x="7" y="6" width="4" height="6" rx="2"/><rect x="13" y="6" width="4" height="6" rx="2"/></g></svg>"##,
        c = c, size = size
    )
}

// ---------------------------------------------------------------- 状态标签

pub fn team_status_label(st: &str) -> String {
    match st {
        "in_progress" => if z() { "进行中" } else { "In progress" }.to_string(),
        "completed" => if z() { "已完成" } else { "Completed" }.to_string(),
        "deleted" => if z() { "已删除" } else { "Deleted" }.to_string(),
        _ => if z() { "待认领" } else { "Pending" }.to_string(),
    }
}

pub fn team_status_class(st: &str) -> &'static str {
    match st {
        "in_progress" | "completed" => "active",
        "deleted" => "ended",
        _ => "paused",
    }
}

pub fn team_member_status(st: &str) -> String {
    match st {
        "Running" => if z() { "运行中" } else { "Running" }.to_string(),
        "Done" => if z() { "已完成" } else { "Done" }.to_string(),
        "Failed" => if z() { "失败" } else { "Failed" }.to_string(),
        "Cancelled" => if z() { "已取消" } else { "Cancelled" }.to_string(),
        _ => st.to_string(),
    }
}

// ---------------------------------------------------------------- 大纲数据结构

fn teams_of(doc: &Value) -> &[Value] {
    doc.get("teams")
        .and_then(Value::as_array)
        .map(|a| a.as_slice())
        .unwrap_or(&[])
}

fn teams_of_mut(doc: &mut Value) -> &mut Vec<Value> {
    if !doc.get("teams").map(|v| v.is_array()).unwrap_or(false) {
        doc["teams"] = Value::Array(vec![]);
    }
    doc.get_mut("teams").and_then(Value::as_array_mut).expect("teams array")
}

fn find_path(teams: &[Value], id: &str) -> Option<Vec<usize>> {
    for (i, t) in teams.iter().enumerate() {
        if t.get("id").and_then(Value::as_str) == Some(id) {
            return Some(vec![i]);
        }
        if let Some(children) = t.get("teams").and_then(Value::as_array) {
            if let Some(mut p) = find_path(children, id) {
                p.insert(0, i);
                return Some(p);
            }
        }
    }
    None
}

fn team_at<'a>(doc: &'a Value, path: &[usize]) -> Option<&'a Value> {
    let mut cur = doc;
    for &i in path {
        let arr = cur.get("teams").and_then(Value::as_array)?;
        cur = arr.get(i)?;
    }
    Some(cur)
}

fn team_at_mut<'a>(doc: &'a mut Value, path: &[usize]) -> Option<&'a mut Value> {
    let mut cur = doc;
    for &i in path {
        let arr = cur.get_mut("teams").and_then(Value::as_array_mut)?;
        cur = arr.get_mut(i)?;
    }
    Some(cur)
}

fn walk_teams(teams: &Value, f: &mut dyn FnMut(&Value, i32), depth: i32) {
    let arr = teams.get("teams").and_then(Value::as_array).map(|a| a.as_slice());
    if let Some(arr) = arr {
        for t in arr {
            f(t, depth);
            walk_teams(t, f, depth + 1);
        }
    }
}

pub fn to_walk_teams(teams: &Value, f: &mut dyn FnMut(&Value, i32)) {
    walk_teams(teams, f, 0);
}

fn crypto_uuid() -> Option<String> {
    let global = js_sys::global();
    let crypto = js_sys::Reflect::get(&global, &"crypto".into()).ok()?;
    let f = js_sys::Reflect::get(&crypto, &"randomUUID".into()).ok()?;
    let f: js_sys::Function = f.dyn_into().ok()?;
    let args = js_sys::Array::new();
    let v = f.apply(&crypto, &args).ok()?;
    v.as_string()
}

fn rand_suffix() -> String {
    let n = js_sys::Number::from(js_sys::Math::random());
    let s = n
        .to_string_with_radix(36)
        .map(|s| s.as_string().unwrap_or_default())
        .unwrap_or_default();
    s.chars().skip(2).take(8).collect()
}

pub fn to_uuid(prefix: &str) -> String {
    if let Some(u) = crypto_uuid() {
        return format!("{}-{}", prefix, u);
    }
    let t = dom::now_ms().to_string();
    format!("{}-{}-{}", prefix, t, rand_suffix())
}

fn norm_agent(a: &Value) -> Value {
    let scope = if a.get("scope").and_then(Value::as_str) == Some("project") {
        "project"
    } else {
        "user"
    };
    serde_json::json!({
        "id": a.get("id").and_then(Value::as_str).map(|s| s.to_string()).unwrap_or_else(|| to_uuid("agent")),
        "agentId": util::vstr(a, "agentId"),
        "scope": scope,
    })
}

fn norm_team(t: &Value) -> Value {
    let teams = t.get("teams").map(|x| norm_teams(x)).unwrap_or(Value::Array(vec![]));
    let agents = t
        .get("agents")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().map(norm_agent).collect::<Vec<_>>())
        .unwrap_or_default();
    serde_json::json!({
        "id": t.get("id").and_then(Value::as_str).map(|s| s.to_string()).unwrap_or_else(|| to_uuid("team")),
        "name": t.get("name").and_then(Value::as_str).map(|s| s.to_string()).unwrap_or_else(|| "未命名队伍".to_string()),
        "note": util::vstr(t, "note"),
        "collapsed": t.get("collapsed").map(|v| v.as_bool().unwrap_or(false)).unwrap_or(false),
        "teams": teams,
        "agents": agents,
    })
}

fn norm_teams(teams: &Value) -> Value {
    let arr = teams.as_array().map(|a| a.as_slice()).unwrap_or(&[]);
    Value::Array(arr.iter().map(norm_team).collect())
}

pub fn to_normalize_teams(teams: Option<&Value>) -> Value {
    match teams {
        Some(v) => norm_teams(v),
        None => Value::Array(vec![]),
    }
}

pub fn to_normalize_doc(d: Option<&Value>) -> Value {
    let d = d.cloned().unwrap_or(Value::Null);
    serde_json::json!({
        "version": util::vnum(&d, "version", 1.0) as i64,
        "revision": util::vnum(&d, "revision", 0.0),
        "updatedAt": util::vnum(&d, "updatedAt", 0.0),
        "teams": norm_teams(d.get("teams").unwrap_or(&Value::Array(vec![]))),
    })
}

fn owned_teams(teams: Option<&Value>) -> Vec<Value> {
    match teams {
        Some(t) => t.get("teams").and_then(Value::as_array).cloned().unwrap_or_default(),
        None => to_state()
            .doc
            .as_ref()
            .and_then(|d| d.get("teams").and_then(Value::as_array))
            .cloned()
            .unwrap_or_default(),
    }
}

fn find_team_clone(id: &str, teams: Option<&Value>) -> Option<Value> {
    let arr = owned_teams(teams);
    for t in &arr {
        if t.get("id").and_then(Value::as_str) == Some(id) {
            return Some(t.clone());
        }
        if let Some(hit) = find_team_clone(id, t.get("teams")) {
            return Some(hit);
        }
    }
    None
}

pub fn to_find_team(id: &str, teams: Option<&Value>) -> Option<Value> {
    find_team_clone(id, teams)
}

pub fn to_team_location(id: &str, teams: Option<&Value>) -> Option<Value> {
    let arr = owned_teams(teams);
    for (i, t) in arr.iter().enumerate() {
        if t.get("id").and_then(Value::as_str) == Some(id) {
            return Some(serde_json::json!({ "team": t.clone(), "index": i, "parent": Value::Null }));
        }
        if let Some(hit) = to_team_location(id, t.get("teams")) {
            return Some(hit);
        }
    }
    None
}

pub fn to_stats(teams: Option<&Value>) -> (usize, usize) {
    let mut tc = 0usize;
    let mut ac = 0usize;
    let arr = teams.map(teams_of).unwrap_or(&[]);
    for t in arr {
        walk_teams(t, &mut |t: &Value, _d: i32| {
            tc += 1;
            ac += t.get("agents").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0);
        }, 0);
    }
    (tc, ac)
}

pub fn to_agent_usage(scope: &str, agent_id: &str) -> usize {
    let doc = to_state().doc;
    let mut n = 0usize;
    if let Some(doc) = doc.as_ref() {
        walk_teams(doc, &mut |t: &Value, _d: i32| {
            if let Some(ags) = t.get("agents").and_then(Value::as_array) {
                for a in ags {
                    if util::vstr(a, "scope") == scope && util::vstr(a, "agentId") == agent_id {
                        n += 1;
                    }
                }
            }
        }, 0);
    }
    n
}

pub fn to_find_def(scope: &str, agent_id: &str) -> Option<Value> {
    ag_defs()
        .into_iter()
        .find(|d| util::vstr(d, "id") == agent_id && util::vstr(d, "scope") == scope)
}

// ---------------------------------------------------------------- 加载 / 保存

pub async fn to_load() {
    let seq = with_to_state(|s| {
        s.load_seq += 1;
        s.load_seq
    });
    with_to_state(|s| {
        s.loading = true;
        s.error = String::new();
        s.doc = None;
    });
    to_render();

    match api::get("/team-outline").await {
        Ok(r) => {
            let cur = to_state().load_seq;
            if seq != cur {
                return;
            }
            let outline = r.get("outline");
            with_to_state(|s| {
                s.doc = Some(to_normalize_doc(outline));
                s.loading = false;
            });
            to_render();
        }
        Err(e) => {
            let cur = to_state().load_seq;
            if seq != cur {
                return;
            }
            with_to_state(|s| {
                s.loading = false;
                s.error = e;
            });
            to_render();
        }
    }
}

pub fn to_update_save_indicator() {
    let root = to_state().root;
    let Some(root) = root.as_ref() else { return };
    let Some(el) = dom::qs_in(root, "[data-to-save]") else { return };
    let saving = to_state().saving;
    let rev = to_state()
        .doc
        .as_ref()
        .map(|d| util::vnum(d, "revision", 0.0))
        .unwrap_or(0.0);
    let text = if saving {
        if z() { "保存中…" } else { "Saving…" }.to_string()
    } else {
        format!("{}{}", if z() { "已保存 · rev " } else { "Saved · rev " }, rev as i64)
    };
    dom::text(&el, &text);
    dom::cls(&el, "is-saving", saving);
}

fn to_bar_html(st: (usize, usize)) -> String {
    let (tc, ac) = st;
    let title = if z() { "队伍" } else { "Teams" };
    let stat = if z() {
        format!("{} 支队伍 · {} 个智能体节点", tc, ac)
    } else {
        format!("{} teams · {} agent nodes", tc, ac)
    };
    let saving = to_state().saving;
    let rev = to_state()
        .doc
        .as_ref()
        .map(|d| util::vnum(d, "revision", 0.0))
        .unwrap_or(0.0);
    let save_txt = if saving {
        if z() { "保存中…" } else { "Saving…" }.to_string()
    } else {
        format!("{}{}", if z() { "已保存 · rev " } else { "Saved · rev " }, rev as i64)
    };
    let new_btn = if z() { "+ 新建队伍" } else { "+ New team" };
    format!(
        r#"<div class="to-bar"><span class="to-bar__title">{title}</span><span class="to-bar__stat">{stat}</span><span class="to-save" data-to-save>{save_txt}</span><div class="to-bar__actions"><button type="button" class="btn pri" data-to-act="new-root">{new_btn}</button></div></div>"#,
        title = title, stat = stat, save_txt = save_txt, new_btn = new_btn
    )
}

fn to_empty_html() -> String {
    let ico = icons::ic("folder");
    let b = if z() { "还没有队伍" } else { "No teams yet" };
    let p = if z() {
        "点击「新建队伍」创建第一支队伍。队伍可以继续分叉出子队伍，也可以挂上智能体库里的智能体；同一个智能体可以重复使用。"
    } else {
        "Create your first team. Teams can branch into sub-teams and attach agents from the library; the same agent can be reused."
    };
    let btn = if z() { "+ 新建队伍" } else { "+ New team" };
    format!(
        r#"<div class="to-empty" data-to-empty><div class="to-empty__ico">{ico}</div><b>{b}</b><p>{p}</p><button type="button" class="btn pri" data-to-act="new-root">{btn}</button></div>"#,
        ico = ico, b = b, p = p, btn = btn
    )
}

fn to_render_agent(ap: &Value, team: &Value, depth: i32) -> String {
    let scope = util::vstr(ap, "scope");
    let agent_id = util::vstr(ap, "agentId");
    let def = to_find_def(&scope, &agent_id);
    let name = def
        .as_ref()
        .map(|d| util::vstr(d, "name"))
        .unwrap_or_else(|| if z() { "智能体已不存在" } else { "Missing agent" }.to_string());
    let model = def
        .as_ref()
        .and_then(|d| {
            let m = util::vstr(d, "model");
            if m.is_empty() { None } else { Some(m) }
        })
        .unwrap_or_else(|| if z() { "继承默认" } else { "inherit" }.to_string());
    let scope_label = if scope == "project" {
        if z() { "项目" } else { "Project" }
    } else {
        if z() { "用户" } else { "User" }
    };
    let use_count = to_agent_usage(&scope, &agent_id);
    let meta = match def.as_ref() {
        Some(_) => format!("{} · {}", model, scope_label),
        None => format!("{} · {}", if z() { "不在智能体库" } else { "Not in library" }, agent_id),
    };
    let pad = 8 + depth * 24 + 54;
    let face_color = def.as_ref().map(|d| util::vstr(d, "color")).unwrap_or_else(|| "gray".into());
    let missing = if def.is_none() { " is-missing" } else { "" };
    let reuse = if use_count > 1 {
        let title = if z() { "这个智能体在团队大纲里被重复使用" } else { "This agent is reused in the outline" };
        let label = if z() { "复用 ×" } else { "reused ×" };
        format!(
            r#"<span class="to-agent__reuse" title="{title}">{label}{n}</span>"#,
            title = title, label = label, n = use_count
        )
    } else {
        String::new()
    };
    let x = icons::ic("x");
    format!(
        r#"<div class="to-agent{missing}" data-to-agent="{aid}" data-to-team-id="{tid}" data-agent-scope="{scope}" data-agent-id="{agent_id}" role="treeitem" style="padding-left:{pad}px"><span class="to-agent__face">{face}</span><span class="to-agent__name">{name}</span>{reuse}<span class="to-agent__meta">{meta}</span><button type="button" class="to-agent__x" data-to-act="remove-agent" data-team-id="{tid}" data-node-id="{aid}" title="{xtitle}" aria-label="{xlabel}">{x}</button></div>"#,
        missing = missing,
        aid = util::esc(&util::vstr(ap, "id")),
        tid = util::esc(&util::vstr(team, "id")),
        scope = util::esc(&scope),
        agent_id = util::esc(&agent_id),
        pad = pad,
        face = ag_face(&face_color, 22),
        name = util::esc(&name),
        reuse = reuse,
        meta = util::esc(&meta),
        x = x,
        xtitle = util::esc(if z() { "移出这个节点（智能体库保留）" } else { "Remove node (library keeps it)" }),
        xlabel = util::esc(if z() { "移出这个节点" } else { "Remove node" }),
    )
}

fn to_render_team(team: &Value, depth: i32) -> String {
    let selected = to_state().selected_team_id == util::vstr(team, "id");
    let editing = to_state().editing_team_id == util::vstr(team, "id");
    let pad = 8 + depth * 24;
    let name_html = if editing {
        format!(
            r#"<input class="to-rename" data-to-rename="{tid}" value="{draft}" maxlength="80" aria-label="{label}" />"#,
            tid = util::esc(&util::vstr(team, "id")),
            draft = util::esc(&to_state().draft),
            label = util::esc(if z() { "队伍名称" } else { "Team name" })
        )
    } else {
        format!(
            r#"<span class="to-team__name" data-to-act="select" data-team-id="{tid}" title="{title}">{name}</span>"#,
            tid = util::esc(&util::vstr(team, "id")),
            title = util::esc(if z() { "点击选中，双击重命名" } else { "Click to select, double-click to rename" }),
            name = util::esc(&util::vstr(team, "name"))
        )
    };

    let sub = team.get("teams").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0);
    let ags = team.get("agents").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0);
    let mut bits: Vec<String> = Vec::new();
    if sub > 0 {
        bits.push(if z() { format!("{} 支子队伍", sub) } else { format!("{} sub-teams", sub) });
    }
    if ags > 0 {
        bits.push(if z() { format!("{} 个智能体", ags) } else { format!("{} agents", ags) });
    }
    let meta = bits.join(" · ");
    let collapsed = team.get("collapsed").map(|v| v.as_bool().unwrap_or(false)).unwrap_or(false);
    let sel = if selected { " is-selected" } else { "" };
    let caret_leaf = if sub > 0 { "" } else { " is-leaf" };
    let caret_char = if collapsed { "▸" } else { "▾" };
    let caret_label = if collapsed {
        if z() { "展开" } else { "Expand" }
    } else {
        if z() { "折叠" } else { "Collapse" }
    };
    let folder = icons::ic("folder");
    let plus = icons::ic("plus");
    let edit = icons::ic("edit");
    let trash = icons::ic("trash");
    let row = format!(
        r#"<div class="to-team{sel}" data-to-team="{tid}" role="treeitem" aria-expanded="{exp}" style="padding-left:{pad}px"><button type="button" class="to-caret{leaf}" data-to-act="toggle" data-team-id="{tid}" aria-label="{clabel}">{caret}</button><span class="to-team__ico">{folder}</span>{name_html}{meta_html}<span class="to-team__acts"><button type="button" class="to-act" data-to-act="add-team" data-team-id="{tid}" title="{t1}">{plus}<span>{l1}</span></button><button type="button" class="to-act" data-to-act="add-agent" data-team-id="{tid}" title="{t2}">{plus}<span>{l2}</span></button><button type="button" class="to-act to-act--icon" data-to-act="rename" data-team-id="{tid}" title="{t3}">{edit}</button><button type="button" class="to-act to-act--icon danger" data-to-act="delete-team" data-team-id="{tid}" title="{t4}">{trash}</button></span></div>"#,
        sel = sel,
        tid = util::esc(&util::vstr(team, "id")),
        exp = (!collapsed).to_string(),
        pad = pad,
        leaf = caret_leaf,
        clabel = util::esc(caret_label),
        caret = caret_char,
        folder = folder,
        name_html = name_html,
        meta_html = if meta.is_empty() { String::new() } else { format!("<span class=\"to-team__meta\">{}</span>", util::esc(&meta)) },
        plus = plus,
        t1 = util::esc(if z() { "添加子队伍" } else { "Add sub-team" }),
        l1 = if z() { "子队伍" } else { "Sub-team" },
        t2 = util::esc(if z() { "从智能体库添加智能体" } else { "Add agent from library" }),
        l2 = if z() { "智能体" } else { "Agent" },
        t3 = util::esc(if z() { "重命名" } else { "Rename" }),
        t4 = util::esc(if z() { "删除队伍" } else { "Delete team" }),
        edit = edit,
        trash = trash,
    );

    let mut kids = String::new();
    if !collapsed {
        let sub_html = if sub > 0 {
            team.get("teams")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().map(|t| to_render_team(t, depth + 1)).collect::<Vec<_>>().join(""))
                .unwrap_or_default()
        } else {
            String::new()
        };
        let ags_html = if ags > 0 {
            team.get("agents")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().map(|a| to_render_agent(a, team, depth + 1)).collect::<Vec<_>>().join(""))
                .unwrap_or_default()
        } else {
            String::new()
        };
        if !sub_html.is_empty() || !ags_html.is_empty() {
            kids = format!("<div class=\"to-team__kids\" role=\"group\">{}{}</div>", sub_html, ags_html);
        }
    }
    format!(r#"<div class="to-branch" data-branch="{bid}">{row}{kids}</div>"#, bid = util::esc(&util::vstr(team, "id")), row = row, kids = kids)
}

fn to_render_teams(teams: &Value, depth: i32) -> String {
    teams
        .as_array()
        .map(|arr| arr.iter().map(|t| to_render_team(t, depth)).collect::<Vec<_>>().join(""))
        .unwrap_or_default()
}

pub fn to_render() {
    let state = to_state();
    let Some(root) = state.root.as_ref() else { return };
    if !root.is_connected() {
        return;
    }
    if state.loading {
        let txt = if z() { "正在加载团队大纲…" } else { "Loading team outline…" };
        dom::html(root, &format!("<div class=\"to-page\"><div class=\"to-state\">{}</div></div>", txt));
        return;
    }
    if !state.error.is_empty() {
        let title = if z() { "团队大纲加载失败" } else { "Failed to load team outline" };
        dom::html(
            root,
            &format!(
                r#"<div class="to-page"><div class="to-state to-state--err"><b>{title}</b><p>{err}</p><button type="button" class="btn" data-to-act="retry">{retry}</button></div></div>"#,
                title = title,
                err = util::esc(&state.error),
                retry = if z() { "重试" } else { "Retry" }
            ),
        );
        return;
    }
    let doc = state.doc.clone().unwrap_or_else(|| serde_json::json!({ "revision": 0.0, "teams": [] }));
    let st = to_stats(Some(&doc));
    let body = if teams_of(&doc).is_empty() {
        to_empty_html()
    } else {
        let label = if z() { "团队大纲" } else { "Team outline" };
        format!(
            r#"<div class="to-tree" role="tree" aria-label="{label}">{tree}</div>"#,
            label = util::esc(label),
            tree = to_render_teams(doc.get("teams").unwrap_or(&Value::Array(vec![])), 0)
        )
    };
    dom::html(root, &format!("<div class=\"to-page\">{bar}{body}</div>", bar = to_bar_html(st), body = body));
}

fn to_focus_rename() {
    dom::set_timeout(0, || {
        let root = to_state().root;
        let Some(root) = root.as_ref() else { return };
        if let Some(inp) = dom::qs_in(root, "[data-to-rename]") {
            dom::focus(&inp);
            let _ = inp.dyn_ref::<HtmlInputElement>().map(|i| i.select());
        }
    });
}

// ---------------------------------------------------------------- 大纲编辑

pub fn to_add_team(parent_id: &str) {
    if to_state().doc.is_none() {
        return;
    }
    let name = if z() { "新队伍" } else { "New team" };
    let new_team = serde_json::json!({
        "id": to_uuid("team"),
        "name": name,
        "note": "",
        "collapsed": false,
        "teams": [],
        "agents": []
    });
    if parent_id.is_empty() {
        with_to_state(|s| {
            if let Some(doc) = s.doc.as_mut() {
                teams_of_mut(doc).push(new_team.clone());
            }
        });
    } else {
        with_to_state(|s| {
            if let Some(doc) = s.doc.as_mut() {
                if let Some(path) = find_path(teams_of(doc), parent_id) {
                    if let Some(t) = team_at_mut(doc, &path) {
                        t["collapsed"] = Value::Bool(false);
                        if let Some(arr) = t.get_mut("teams").and_then(Value::as_array_mut) {
                            arr.push(new_team.clone());
                        }
                    }
                }
            }
        });
    }
    let tid = util::vstr(&new_team, "id");
    with_to_state(|s| {
        s.selected_team_id = tid.clone();
        s.editing_team_id = tid.clone();
        s.draft = name.to_string();
    });
    to_queue_save();
    to_render();
    to_focus_rename();
}

pub fn to_start_rename(id: &str) {
    let Some(team) = to_find_team(id, None) else { return };
    with_to_state(|s| {
        s.selected_team_id = id.to_string();
        s.editing_team_id = id.to_string();
        s.draft = util::vstr(&team, "name");
    });
    to_render();
    to_focus_rename();
}

pub fn to_commit_rename(raw: Option<String>) {
    let id = to_state().editing_team_id;
    if id.is_empty() {
        return;
    }
    let team = to_find_team(&id, None);
    with_to_state(|s| s.editing_team_id = String::new());
    let Some(team) = team else {
        to_render();
        return;
    };
    let raw_val = raw.unwrap_or_else(|| to_state().draft);
    let val = raw_val.trim().chars().take(80).collect::<String>();
    let name = if val.is_empty() {
        if z() { "未命名队伍" } else { "Untitled team" }.to_string()
    } else {
        val
    };
    let changed = name != util::vstr(&team, "name");
    with_to_state(|s| {
        if let Some(doc) = s.doc.as_mut() {
            if let Some(path) = find_path(teams_of(doc), &id) {
                if let Some(t) = team_at_mut(doc, &path) {
                    t["name"] = Value::String(name);
                }
            }
        }
    });
    if changed && to_state().doc.is_some() {
        to_queue_save();
    }
    to_render();
}

pub fn to_cancel_rename() {
    with_to_state(|s| s.editing_team_id = String::new());
    to_render();
}

pub fn to_delete_team(id: &str) {
    let doc = to_state().doc;
    let Some(doc) = doc.as_ref() else { return };
    let Some(path) = find_path(teams_of(doc), id) else { return };
    let Some(team) = team_at(doc, &path) else { return };

    let mut tc = 0usize;
    let mut ac = 0usize;
    walk_teams(team, &mut |t: &Value, _d: i32| {
        tc += 1;
        ac += t.get("agents").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0);
    }, 0);
    let extra = if tc > 1 || ac > 0 {
        if z() {
            format!("这会同时移除 {} 支队伍和 {} 个智能体节点（智能体库中的定义不受影响）。", tc, ac)
        } else {
            format!("This also removes {} team(s) and {} agent node(s) (library definitions are untouched).", tc, ac)
        }
    } else {
        String::new()
    };
    let msg = if z() {
        format!("删除队伍「{}」？", util::vstr(team, "name"))
    } else {
        format!("Delete team \"{}\"?", util::vstr(team, "name"))
    };
    let msg = if extra.is_empty() { msg } else { format!("{}\n{}", msg, extra) };

    let id_owned = id.to_string();
    ui_kit::confirm_box(&msg, move |ok| {
        if !ok {
            return;
        }
        let doc = to_state().doc;
        let Some(doc) = doc.as_ref() else { return };
        let Some(path) = find_path(teams_of(doc), &id_owned) else { return };
        with_to_state(|s| {
            if let Some(d) = s.doc.as_mut() {
                let parent = &path[..path.len() - 1];
                let arr_opt: Option<&mut Vec<Value>> = if parent.is_empty() {
                    Some(teams_of_mut(d))
                } else {
                    team_at_mut(d, parent)
                        .and_then(|p| p.get_mut("teams"))
                        .and_then(Value::as_array_mut)
                };
                if let Some(arr) = arr_opt {
                    arr.remove(path[path.len() - 1]);
                }
            }
        });
        let sel = to_state().selected_team_id;
        if !sel.is_empty() && to_find_team(&sel, None).is_none() {
            with_to_state(|s| s.selected_team_id = String::new());
        }
        let ed = to_state().editing_team_id;
        if !ed.is_empty() && to_find_team(&ed, None).is_none() {
            with_to_state(|s| s.editing_team_id = String::new());
        }
        to_queue_save();
        to_render();
    });
}

pub fn to_remove_agent(team_id: &str, node_id: &str) {
    with_to_state(|s| {
        if let Some(doc) = s.doc.as_mut() {
            if let Some(path) = find_path(teams_of(doc), team_id) {
                if let Some(t) = team_at_mut(doc, &path) {
                    if let Some(ags) = t.get_mut("agents").and_then(Value::as_array_mut) {
                        if let Some(i) = ags.iter().position(|a| util::vstr(a, "id") == node_id) {
                            ags.remove(i);
                        }
                    }
                }
            }
        }
    });
    to_queue_save();
    to_render();
    ui_kit::toast(if z() {
        "已移出队伍节点（智能体库保留）"
    } else {
        "Removed from team (library keeps it)"
    });
}

// ---------------------------------------------------------------- 智能体选择弹窗

pub fn to_close_picker() {
    with_to_state(|s| {
        s.picker_team_id = String::new();
        s.picker_query = String::new();
        s.picker_seq += 1;
    });
    if let Some(el) = dom::qs("[data-to-picker]") {
        dom::remove(&el);
    }
}

fn to_picker_list_html() -> String {
    let q = to_state().picker_query.trim().to_lowercase();
    let defs: Vec<Value> = ag_defs()
        .into_iter()
        .filter(|d| {
            if q.is_empty() {
                return true;
            }
            let name = util::vstr(d, "name").to_lowercase();
            let desc = util::vstr(d, "description").to_lowercase();
            let id = util::vstr(d, "id").to_lowercase();
            name.contains(&q) || desc.contains(&q) || id.contains(&q)
        })
        .collect();
    if defs.is_empty() {
        let b = if z() { "没有匹配的智能体" } else { "No matching agents" };
        let p = if ag_defs().is_empty() {
            if z() {
                "智能体库还是空的。先到「智能体库」新建一个，再回来添加。"
            } else {
                "Your agent library is empty. Create one in the Agent library tab first."
            }
        } else {
            if z() { "换个关键词试试。" } else { "Try another keyword." }
        };
        return format!(r#"<div class="to-empty to-empty--sm"><b>{b}</b><p>{p}</p></div>"#, b = b, p = p);
    }
    defs
        .iter()
        .map(|d| {
            let scope = util::vstr(d, "scope");
            let id = util::vstr(d, "id");
            let use_count = to_agent_usage(&scope, &id);
            let scope_label = if scope == "project" {
                if z() { "项目" } else { "Project" }
            } else {
                if z() { "用户" } else { "User" }
            };
            let use_txt = if use_count > 0 {
                if z() { format!("已使用 {} 次", use_count) } else { format!("used {}×", use_count) }
            } else {
                if z() { "未使用".to_string() } else { "unused".to_string() }
            };
            let mut desc = util::vstr(d, "description");
            if desc.is_empty() {
                desc = util::vstr(d, "model");
            }
            let raw = format!("{}|{}", util::esc(&scope), util::esc(&id));
            format!(
                r#"<button type="button" class="to-pick" data-to-pick="{raw}"><span class="to-pick__face">{face}</span><span class="to-pick__main"><span class="to-pick__name">{name}<span class="to-pick__scope">{scope}</span></span><span class="to-pick__desc">{desc}</span></span><span class="to-pick__use">{use_txt}</span></button>"#,
                raw = raw,
                face = ag_face(&util::vstr(d, "color"), 26),
                name = util::esc(&util::vstr(d, "name")),
                scope = util::esc(&scope_label),
                desc = util::esc(&desc),
                use_txt = use_txt
            )
        })
        .collect::<Vec<_>>()
        .join("")
}

fn to_render_picker() {
    let mut el = dom::qs("[data-to-picker]");
    if to_state().picker_team_id.is_empty() {
        if let Some(el) = el {
            dom::remove(&el);
        }
        return;
    }
    let team = to_find_team(to_state().picker_team_id.as_str(), None);
    if team.is_none() {
        to_close_picker();
        return;
    }
    let team_name = team.map(|t| util::vstr(&t, "name")).unwrap_or_default();
    if el.is_none() {
        let node = dom::create("div");
        node.set_class_name("to-modal");
        dom::set_data(&node, "to-picker", "");
        let n2 = node.clone();
        dom::on_event(&node, "click", move |ev| to_picker_click(ev));
        let n3 = node.clone();
        dom::on_event(&node, "input", move |ev| to_picker_input(ev));
        dom::append(&dom::body(), &node);
        el = Some(n2);
        let _ = n3;
    }
    let el = el.expect("picker el");
    let title = if z() { "选择智能体" } else { "Pick an agent" };
    let x = icons::ic("x");
    let sub = if z() {
        format!("插入到队伍「{}」。同一智能体可以重复添加，也可以在其他队伍再次使用。", team_name)
    } else {
        format!("Insert into team \"{}\". The same agent can be added repeatedly and reused in other teams.", team_name)
    };
    let placeholder = if z() { "搜索智能体库…" } else { "Search agent library…" };
    dom::html(
        &el,
        &format!(
            r#"<div class="to-modal__box" role="dialog" aria-modal="true" aria-label="{title}"><div class="to-modal__head"><b class="to-modal__title">{title}</b><button type="button" class="to-act to-act--icon" data-to-pick-close title="{close}">{x}</button></div><div class="to-modal__sub">{sub}</div><div class="to-modal__search"><input type="search" data-to-pick-search placeholder="{ph}" value="{q}" autocomplete="off" /></div><div class="to-modal__list">{list}</div></div>"#,
            title = util::esc(title),
            close = util::esc(if z() { "关闭" } else { "Close" }),
            x = x,
            sub = util::esc(&sub),
            ph = util::esc(placeholder),
            q = util::esc(&to_state().picker_query),
            list = to_picker_list_html()
        ),
    );
    if let Some(input) = dom::qs_in(&el, "[data-to-pick-search]") {
        if dom::active_element().as_ref() != Some(&input) {
            dom::focus(&input);
            let _ = input
                .dyn_ref::<HtmlInputElement>()
                .map(|i| {
                    let len = i.value().len() as u32;
                    i.set_selection_range(len, len)
                });
        }
    }
}

pub async fn to_open_picker(team_id: &str) {
    if to_find_team(team_id, None).is_none() {
        return;
    }
    let seq = with_to_state(|s| {
        s.picker_seq += 1;
        s.picker_seq
    });
    with_to_state(|s| {
        s.picker_team_id = team_id.to_string();
        s.picker_query = String::new();
    });
    match api::get("/agents/defs").await {
        Ok(r) => {
            set_ag_defs(util::varr(&r, "agents"));
            set_ag_problems(util::varr(&r, "problems"));
            if let Some(roots) = r.get("roots") {
                set_ag_roots(roots.clone());
            }
        }
        Err(e) => ui_kit::toast(&e),
    }
    let state = to_state();
    let stale = seq != state.picker_seq;
    let root_ok = state.root.is_some();
    let team_ok = to_find_team(team_id, None).is_some();
    if stale || !root_ok || !team_ok {
        if seq == to_state().picker_seq {
            with_to_state(|s| s.picker_team_id = String::new());
        }
        return;
    }
    to_render_picker();
}

fn to_picker_input(ev: web_sys::Event) {
    let Some(target) = dom::target_el(&ev) else { return };
    if target.get_attribute("data-to-pick-search").is_none() {
        return;
    }
    with_to_state(|s| s.picker_query = dom::val(&target));
    if let Some(el) = dom::qs("[data-to-picker]") {
        if let Some(list) = dom::qs_in(&el, ".to-modal__list") {
            dom::html(&list, &to_picker_list_html());
        }
    }
}

fn to_picker_click(ev: web_sys::Event) {
    let Some(target) = dom::target_el(&ev) else { return };
    if dom::closest(&target, "[data-to-pick-close]").is_some() {
        to_close_picker();
        return;
    }
    if target.get_attribute("data-to-picker").is_some() {
        to_close_picker();
        return;
    }
    let Some(item) = dom::closest(&target, "[data-to-pick]") else { return };
    let raw = dom::data(&item, "to-pick");
    let Some(cut) = raw.find('|') else { return };
    let scope = raw[..cut].to_string();
    let agent_id = raw[cut + 1..].to_string();
    let team = to_find_team(to_state().picker_team_id.as_str(), None);
    let Some(team) = team else { return };
    if to_state().doc.is_none() {
        return;
    }
    let def = to_find_def(&scope, &agent_id);
    let team_id = util::vstr(&team, "id");
    with_to_state(|s| {
        if let Some(doc) = s.doc.as_mut() {
            if let Some(path) = find_path(teams_of(doc), &team_id) {
                if let Some(t) = team_at_mut(doc, &path) {
                    if let Some(ags) = t.get_mut("agents").and_then(Value::as_array_mut) {
                        ags.push(serde_json::json!({ "id": to_uuid("agent"), "agentId": agent_id, "scope": scope }));
                    }
                    t["collapsed"] = Value::Bool(false);
                }
            }
        }
        s.selected_team_id = team_id.clone();
    });
    to_close_picker();
    to_queue_save();
    to_render();
    let label = def.as_ref().map(|d| util::vstr(d, "name")).unwrap_or(agent_id);
    ui_kit::toast(&format!(
        "{}{}",
        if z() { "已添加智能体：" } else { "Added agent: " },
        label
    ));
}

// ---------------------------------------------------------------- 大纲宿主事件

fn to_host_click(ev: web_sys::Event) {
    let Some(target) = dom::target_el(&ev) else { return };
    if dom::closest(&target, ".to-rename").is_some() {
        return;
    }
    let act_btn = dom::closest(&target, "[data-to-act]");
    let root = to_state().root;
    if let Some(btn) = act_btn.as_ref() {
        let inside = root.as_ref().map(|r| dom::contains(r, btn)).unwrap_or(false);
        if inside {
            let act = dom::data(btn, "to-act");
            let id = dom::data(btn, "team-id");
            match act.as_str() {
                "retry" => api::spawn(async { to_load().await }),
                "new-root" => to_add_team(""),
                "select" => {
                    if to_state().selected_team_id != id {
                        with_to_state(|s| s.selected_team_id = id.clone());
                        to_render();
                    }
                }
                "toggle" => {
                    if to_find_team(&id, None).is_some() {
                        with_to_state(|s| {
                            if let Some(doc) = s.doc.as_mut() {
                                if let Some(path) = find_path(teams_of(doc), &id) {
                                    if let Some(t) = team_at_mut(doc, &path) {
                                        let c = t.get("collapsed").and_then(Value::as_bool).unwrap_or(false);
                                        t["collapsed"] = Value::Bool(!c);
                                    }
                                }
                            }
                        });
                        to_queue_save();
                        to_render();
                    }
                }
                "add-team" => to_add_team(&id),
                "add-agent" => api::spawn(async move { to_open_picker(&id).await }),
                "rename" => to_start_rename(&id),
                "delete-team" => to_delete_team(&id),
                "remove-agent" => to_remove_agent(&dom::data(btn, "team-id"), &dom::data(btn, "node-id")),
                _ => {}
            }
            return;
        }
    }
    if let Some(row) = dom::closest(&target, ".to-team") {
        let rid = dom::data(&row, "to-team");
        if !rid.is_empty() && to_state().selected_team_id != rid {
            with_to_state(|s| s.selected_team_id = rid);
            to_render();
        }
    }
}

fn to_host_input(ev: web_sys::Event) {
    let Some(target) = dom::target_el(&ev) else { return };
    if target.get_attribute("data-to-rename").is_some() {
        with_to_state(|s| s.draft = dom::val(&target));
    }
}

fn to_host_keydown(ev: web_sys::Event) {
    let Some(target) = dom::target_el(&ev) else { return };
    if target.get_attribute("data-to-rename").is_none() {
        return;
    }
    let key = dom::key_of(&ev);
    if key == "Enter" {
        dom::prevent(&ev);
        to_commit_rename(Some(dom::val(&target)));
    } else if key == "Escape" {
        dom::prevent(&ev);
        dom::stop(&ev);
        to_cancel_rename();
    }
}

fn to_host_focus_out(ev: web_sys::Event) {
    let Some(target) = dom::target_el(&ev) else { return };
    if target.get_attribute("data-to-rename").is_some() && !to_state().editing_team_id.is_empty() {
        to_commit_rename(Some(dom::val(&target)));
    }
}

fn to_host_dbl_click(ev: web_sys::Event) {
    let Some(target) = dom::target_el(&ev) else { return };
    if let Some(name) = dom::closest(&target, ".to-team__name") {
        let id = dom::data(&name, "team-id");
        if !id.is_empty() {
            to_start_rename(&id);
        }
    }
}

fn to_doc_key(ev: web_sys::KeyboardEvent) {
    if ev.key() == "Escape" && !to_state().picker_team_id.is_empty() {
        ev.stop_propagation();
        to_close_picker();
    }
}

// ---------------------------------------------------------------- 保存队列

pub fn to_queue_save() {
    if to_state().doc.is_none() {
        return;
    }
    let saving = to_state().saving;
    with_to_state(|s| s.save_queued = true);
    if !saving {
        api::spawn(async { to_save_loop().await });
    }
}

pub async fn to_save_loop() {
    with_to_state(|s| s.saving = true);
    to_update_save_indicator();
    loop {
        let queued = to_state().save_queued;
        if !queued {
            break;
        }
        with_to_state(|s| s.save_queued = false);
        if to_state().doc.is_none() {
            break;
        }
        let doc = to_state().doc.clone();
        let Some(doc) = doc.as_ref() else { break };
        let rev = util::vnum(doc, "revision", 0.0);
        let teams = doc.get("teams").cloned().unwrap_or(Value::Array(vec![]));
        let body = serde_json::json!({ "expected_revision": rev, "teams": teams });
        match api::put("/team-outline", body).await {
            Ok(r) => {
                if let Some(outline) = r.get("outline") {
                    let next_rev = util::vnum(outline, "revision", rev + 1.0);
                    let next_upd = util::vnum(outline, "updatedAt", util::vnum(doc, "updatedAt", 0.0));
                    with_to_state(|s| {
                        if let Some(d) = s.doc.as_mut() {
                            d["revision"] = Value::from(next_rev);
                            d["updatedAt"] = Value::from(next_upd);
                        }
                    });
                }
            }
            Err(msg) => {
                if msg.to_ascii_lowercase().contains("stale revision") {
                    match api::get("/team-outline").await {
                        Ok(fresh) => {
                            if let Some(outline) = fresh.get("outline") {
                                with_to_state(|s| {
                                    s.doc = Some(to_normalize_doc(Some(outline)));
                                    s.save_queued = false;
                                    let sel = s.selected_team_id.clone();
                                    if !sel.is_empty() && to_find_team(&sel, None).is_none() {
                                        s.selected_team_id = String::new();
                                    }
                                    s.editing_team_id = String::new();
                                });
                                to_render();
                                ui_kit::toast(if z() {
                                    "团队大纲已在其他地方更新，已载入最新版本"
                                } else {
                                    "Team outline changed elsewhere; loaded the latest version"
                                });
                            }
                        }
                        Err(e2) => ui_kit::toast(&e2),
                    }
                } else {
                    ui_kit::toast(&format!(
                        "{}{}",
                        if z() { "保存失败：" } else { "Save failed: " },
                        msg
                    ));
                }
                break;
            }
        }
    }
    with_to_state(|s| s.saving = false);
    to_update_save_indicator();
    let again = to_state().save_queued && to_state().doc.is_some();
    if again {
        api::spawn(async { to_save_loop().await });
    }
}

fn to_bind(host: &El) {
    if dom::data(host, "to-bound") == "1" {
        return;
    }
    dom::set_data(host, "to-bound", "1");
    let h = host.clone();
    dom::on_event(&h, "click", move |ev| to_host_click(ev));
    let h2 = host.clone();
    dom::on_event(&h2, "input", move |ev| to_host_input(ev));
    let h3 = host.clone();
    dom::on_event(&h3, "keydown", move |ev| to_host_keydown(ev));
    let h4 = host.clone();
    dom::on_event(&h4, "focusout", move |ev| to_host_focus_out(ev));
    let h5 = host.clone();
    dom::on_event(&h5, "dblclick", move |ev| to_host_dbl_click(ev));
}

pub async fn to_mount(host: &El) {
    let same = to_state().root.as_ref() == Some(host) && to_state().doc.is_some();
    if same {
        to_render();
        return;
    }
    if !to_state().picker_team_id.is_empty() {
        to_close_picker();
    }
    with_to_state(|s| {
        s.root = Some(host.clone());
        s.doc = None;
        s.selected_team_id = String::new();
        s.editing_team_id = String::new();
        s.draft = String::new();
        s.error = String::new();
        s.loading = true;
        s.save_queued = false;
        s.saving = false;
    });
    to_bind(host);
    if !to_state().doc_key_bound {
        let closure: Closure<dyn Fn(web_sys::KeyboardEvent)> = Closure::new(move |e| to_doc_key(e));
        let _ = dom::doc().add_event_listener_with_callback("keydown", closure.as_ref().unchecked_ref());
        closure.forget();
        with_to_state(|s| s.doc_key_bound = true);
    }
    // 旧 JS 会 await 上一次在飞的保存 Promise；Rust 侧 spawn_local 句柄不可 join，
    // 这里直接进入加载（保存循环自身已保证队列幂等）。
    to_load().await;
}

// ---------------------------------------------------------------- 团队页渲染

pub async fn render_team_page() -> String {
    let zh = z();
    // 团队大纲是全局数据，不依赖会话；这里只加载智能体库。
    match api::get("/agents/defs").await {
        Ok(r) => {
            set_ag_defs(util::varr(&r, "agents"));
            set_ag_problems(util::varr(&r, "problems"));
            if let Some(roots) = r.get("roots") {
                set_ag_roots(roots.clone());
            }
        }
        Err(_) => {}
    }

    let scope = ag_scope();
    let mine: Vec<Value> = ag_defs()
        .into_iter()
        .filter(|d| util::vstr(d, "scope") == scope)
        .collect();
    let has_conv = !state::conv_id().is_empty();

    let def_rows: String = mine
        .iter()
        .map(|d| {
            let c = ag_color(&util::vstr(d, "color"));
            let tools = util::varr(d, "tools");
            let tools_label = if tools.is_empty() {
                if zh { "全部工具".to_string() } else { "all tools".to_string() }
            } else {
                if zh { format!("{} 个工具", tools.len()) } else { format!("{} tools", tools.len()) }
            };
            let model = util::vstr(d, "model");
            let model_txt = if model.is_empty() {
                if zh { "继承默认".to_string() } else { "inherit".to_string() }
            } else {
                model.clone()
            };
            let run_btn = if has_conv {
                format!(
                    r#"<button class="btn" data-agrun="{}">{}</button>"#,
                    util::esc(&util::vstr(d, "id")),
                    if zh { "启动" } else { "Launch" }
                )
            } else {
                String::new()
            };
            let trash = icons::ic("trash");
            let edit = icons::ic("edit");
            format!(
                r#"<div class="skr ed" data-agerow="{id}" data-agsc2="{scope}"><span class="sktile" style="background:transparent">{face}</span><div class="skt"><b>{name}<em class="agb" style="background:color-mix(in srgb,{c} 14%,transparent);color:{c}">{model}</em><em class="agb">{tools_label}</em></b><span>{desc}</span></div>{run_btn}<button class="ib" data-aged="{id}" title="{edit_t}">{edit}</button><button class="tg{on}" data-agtg="{id}" title="{en_t}"></button><button class="ib danger" data-agdel="{id}" title="{del_t}">{trash}</button></div>"#,
                id = util::esc(&util::vstr(d, "id")),
                scope = util::esc(&util::vstr(d, "scope")),
                face = ag_face(&util::vstr(d, "color"), 26),
                name = util::esc(&util::vstr(d, "name")),
                c = c,
                model = util::esc(&model_txt),
                tools_label = tools_label,
                desc = util::esc(&util::vstr(d, "description")),
                run_btn = run_btn,
                edit_t = util::esc(if zh { "编辑" } else { "Edit" }),
                edit = edit,
                on = if util::vbool(d, "enabled", false) { " on" } else { "" },
                en_t = util::esc(if zh { "启用" } else { "Enabled" }),
                del_t = util::esc(if zh { "删除" } else { "Delete" }),
                trash = trash
            )
        })
        .collect::<Vec<_>>()
        .join("");

    let prob_list: Vec<Value> = ag_problems()
        .into_iter()
        .filter(|p| util::vstr(p, "scope") == scope)
        .collect();
    let problems_html = if prob_list.is_empty() {
        String::new()
    } else {
        let n = prob_list.len();
        let head = if zh { format!("{} 个文件加载失败", n) } else { format!("{} file(s) failed to load", n) };
        let body = prob_list
            .iter()
            .map(|p| format!("{} — {}", util::esc(&util::vstr(p, "path")), util::esc(&util::vstr(p, "reason"))))
            .collect::<Vec<_>>()
            .join("<br>");
        format!(
            r#"<div class="diag open"><div class="dh">{warn}{head}</div><div class="dbody">{body}</div></div>"#,
            warn = icons::ic("warn"),
            head = head,
            body = body
        )
    };

    let agents_html = format!(
        r#"<div class="sksh"><b>{lib}</b><em>{n}</em><span class="fl"></span><label class="scope">{mon}<select id="agsc"><option value="user">{u}</option><option value="project">{p}</option></select></label><button class="ib" id="ag-ref" title="{ref_t}">{refresh}</button><button class="btn pri" id="ag-add">{add}</button></div>{problems}<div class="skl" id="ag-list">{rows}</div>"#,
        lib = if zh { "智能体库" } else { "Agent library" },
        n = mine.len(),
        mon = icons::ic("monitor"),
        u = if zh { "用户" } else { "User" },
        p = if zh { "项目" } else { "Project" },
        ref_t = util::esc(if zh { "刷新" } else { "Refresh" }),
        refresh = icons::ic("refresh"),
        add = if zh { "+ 新建智能体" } else { "+ New agent" },
        problems = problems_html,
        rows = if def_rows.is_empty() {
            format!(
                r#"<div class="pempty">{}</div>"#,
                if zh {
                    "还没有智能体。新建一个，给它名字、人设和工具。"
                } else {
                    "No agents yet. Create one with a name, persona and tools."
                }
            )
        } else {
            def_rows
        }
    );

    let tab = tm_tab();
    let tab_btn = |id: &str, label: &str| {
        format!(
            r#"<button type="button" class="tm-tab{on}" data-tmtab="{id}">{label}</button>"#,
            on = if tab == id { " on" } else { "" },
            id = id,
            label = label
        )
    };

    let title = if zh { "团队大纲" } else { "Team outline" };
    let desc = if zh {
        "全局团队大纲：页面里可以有多支队伍，每支队伍都能继续分叉出子队伍，也可以挂上智能体库里的智能体。同一智能体可以在不同队伍、不同节点重复使用；不需要先打开对话。"
    } else {
        "Global team outline: multiple teams, each can branch into sub-teams and attach agents from the library. The same agent can be reused across teams and nodes — no conversation required."
    };
    let outline_on = tab == "outline";
    format!(
        r#"<div class="pg-head"><h2>{title}</h2><p>{desc}</p></div><div class="tm-tabs" role="tablist">{tb1}{tb2}</div><div class="tm-pane" id="tm-pane-outline" data-tmpane="outline"{oh}><div id="tm-outline-root"></div></div><div class="tm-pane" id="tm-pane-agents" data-tmpane="agents"{ah}>{agents}</div>"#,
        title = title,
        desc = desc,
        tb1 = tab_btn("outline", if zh { "团队大纲" } else { "Team outline" }),
        tb2 = tab_btn("agents", if zh { "智能体库" } else { "Agent library" }),
        oh = if outline_on { "" } else { " hidden" },
        ah = if outline_on { " hidden" } else { "" },
        agents = agents_html
    )
}

// ---------------------------------------------------------------- 智能体编辑器 / 启动弹窗

fn models_list() -> Vec<Value> {
    // 旧 JS 全局 MODELS（由 /api/models 填充）；models_page 模块落地前保持空清单。
    Vec::new()
}

fn valid_agent_name(n: &str) -> bool {
    let mut chars = n.chars();
    let Some(f) = chars.next() else { return false };
    let head_ok = f.is_ascii_alphabetic()
        || (0x3400..=0x4DBF).contains(&(f as u32))
        || (0x4E00..=0x9FFF).contains(&(f as u32));
    let rest_ok = chars.all(|c| {
        c.is_ascii_alphanumeric()
            || c == '-'
            || (0x3400..=0x4DBF).contains(&(c as u32))
            || (0x4E00..=0x9FFF).contains(&(c as u32))
    });
    head_ok && rest_ok
}

pub fn ag_edit(id: Option<&str>) {
    let zh = z();
    let defs = ag_defs();
    let scope = ag_scope();
    let src = id
        .and_then(|i| defs.iter().find(|x| util::vstr(x, "id") == i && util::vstr(x, "scope") == scope))
        .cloned();
    let is_new = src.is_none();
    let src_id = src.as_ref().map(|s| util::vstr(s, "id")).unwrap_or_default();

    let ov = dom::create("div");
    ov.set_class_name("mdl");
    dom::append(&dom::body(), &ov);
    let ov_c = ov.clone();
    let key_holder: Rc<RefCell<Option<Closure<dyn Fn(web_sys::KeyboardEvent)>>>> = Rc::new(RefCell::new(None));
    let close: Rc<dyn Fn()> = {
        let ov_c = ov_c.clone();
        let holder = key_holder.clone();
        Rc::new(move || {
            if let Some(k) = holder.borrow_mut().take() {
                let _ = dom::doc().remove_event_listener_with_callback("keydown", k.as_ref().unchecked_ref());
            }
            dom::remove(&ov_c);
        })
    };
    let on_key: Closure<dyn Fn(web_sys::KeyboardEvent)> = {
        let close = close.clone();
        Closure::new(move |e: web_sys::KeyboardEvent| {
            if e.key() == "Escape" {
                e.stop_propagation();
                close();
            }
        })
    };
    let _ = dom::doc().add_event_listener_with_callback_and_bool("keydown", on_key.as_ref().unchecked_ref(), true);
    *key_holder.borrow_mut() = Some(on_key);

    let dots = AG_COLORS
        .iter()
        .map(|(c0, _)| {
            let on = src.as_ref().map(|s| util::vstr(s, "color") == *c0).unwrap_or(*c0 == "blue");
            format!(
                r#"<button type="button" class="agdot{on}" data-c="{c0}" title="{c0}" aria-label="{c0}">{face}</button>"#,
                on = if on { " on" } else { "" },
                c0 = c0,
                face = ag_face(c0, 20)
            )
        })
        .collect::<Vec<_>>()
        .join("");

    let model = src.as_ref().map(|s| util::vstr(s, "model")).unwrap_or_default();
    let model_opts = {
        let mut opts = vec![format!(
            r#"<option value="">{v}</option>"#,
            v = if zh { "继承默认" } else { "Inherit default" }
        )];
        for m in models_list() {
            let val = util::vstr(&m, "value");
            let label = util::vstr(&m, "label");
            let selected = if model == val { " selected" } else { "" };
            opts.push(format!(
                r#"<option value="{val}"{selected}>{label}</option>"#,
                val = util::esc(&val),
                selected = selected,
                label = util::esc(if label.is_empty() { val.as_str() } else { label.as_str() })
            ));
        }
        opts.join("")
    };

    let thinking = src
        .as_ref()
        .and_then(|s| s.get("thinking").and_then(Value::as_f64))
        .map(|v| v as i32)
        .unwrap_or(-1);
    let think_opts = [-1, 0, 1, 2, 3]
        .map(|n| {
            let selected = if thinking == n { " selected" } else { "" };
            let label = if n < 0 {
                if zh { "继承默认".to_string() } else { "Inherit".to_string() }
            } else {
                if zh { format!("档位 {}", n) } else { format!("level {}", n) }
            };
            format!(r#"<option value="{n}"{selected}>{label}</option>"#, n = n, selected = selected, label = label)
        })
        .join("");

    let tools: Vec<String> = src
        .as_ref()
        .map(|s| util::varr(s, "tools").into_iter().map(|t| util::vstr(&t, "")).collect())
        .unwrap_or_default();
    let all_tools = src.as_ref().map(|s| util::varr(s, "tools").is_empty()).unwrap_or(true);
    let tool_grid = AG_TOOLS
        .iter()
        .map(|t| {
            let on = !all_tools && tools.iter().any(|x| x == t);
            format!(
                r#"<span class="agtool{on}" data-t="{t}"><i>&#10003;</i>{t}</span>"#,
                on = if on { " on" } else { "" },
                t = t
            )
        })
        .collect::<Vec<_>>()
        .join("");

    let name = src.as_ref().map(|s| util::vstr(s, "name")).unwrap_or_default();
    let description = src.as_ref().map(|s| util::vstr(s, "description")).unwrap_or_default();
    let prompt = src.as_ref().map(|s| util::vstr(s, "system_prompt")).unwrap_or_default();

    ov.set_inner_html(&format!(
        r#"<div class="mdlc"><div class="mdlh"><h3>{title}</h3><button class="ib" data-x title="{close_t}">{x}</button></div><div class="mdlb"><div class="mp-field"><label>{name_l}</label><input class="mp-in" id="agn1" value="{name}" placeholder="{ph}" spellcheck="false"></div><div class="mp-field"><label>{color_l}</label><div class="agdots">{dots}</div></div><div class="mp-row2"><div class="mp-field"><label>{model_l}</label><select class="mp-in" id="agm1">{model_opts}</select></div><div class="mp-field"><label>{think_l}</label><select class="mp-in" id="agk1">{think_opts}</select></div></div><div class="mp-field"><label>{desc_l}</label><input class="mp-in" id="agd1" value="{desc}" placeholder="{desc_ph}"></div><div class="mp-field"><label>{tools_l}</label><div class="mp-inline"><select class="mp-in" id="agtmode" style="width:auto"><option value="all"{all_s}>{all_t}</option><option value="custom"{custom_s}>{custom_t}</option></select><span class="agtnote">{note}</span></div><div class="agtgrid" id="agtgrid"{grid_hide}>{tool_grid}</div></div><div class="mp-field"><label>{prompt_l}</label><textarea class="mp-in js" id="agp1" spellcheck="false" style="min-height:140px" placeholder="{prompt_ph}">{prompt}</textarea></div></div><div class="mderr" id="mderr"></div><div class="mdlf"><span class="fl"></span>{del_btn}<button class="btn" data-x>{cancel}</button><button class="btn pri" data-save>{save}</button></div></div>"#,
        title = util::esc(if is_new {
            if zh { "新建智能体" } else { "New agent" }
        } else {
            if zh { "编辑智能体" } else { "Edit agent" }
        }),
        close_t = util::esc(&i18n::t("close")),
        x = icons::ic("x"),
        name_l = if zh { "名称" } else { "Name" },
        name = util::esc(&name),
        ph = util::esc(if zh { "如：文档整理师（1-32 字，中文优先）" } else { "e.g. Doc curator (1-32 chars)" }),
        color_l = if zh { "颜色" } else { "Color" },
        dots = dots,
        model_l = if zh { "模型" } else { "Model" },
        model_opts = model_opts,
        think_l = if zh { "思考档位" } else { "Thinking" },
        think_opts = think_opts,
        desc_l = if zh { "描述" } else { "Description" },
        desc = util::esc(&description),
        desc_ph = util::esc(if zh { "什么时候派它出场（会显示给主智能体）" } else { "When to delegate to it (shown to the main agent)" }),
        tools_l = if zh { "工具" } else { "Tools" },
        all_s = if all_tools { " selected" } else { "" },
        all_t = if zh { "全部工具" } else { "All tools" },
        custom_s = if all_tools { "" } else { " selected" },
        custom_t = if zh { "自定义" } else { "Custom" },
        note = if zh { "自定义时勾选这个智能体可以用的工具" } else { "pick the tools this agent may call" },
        grid_hide = if all_tools { " style=\"display:none\"" } else { "" },
        tool_grid = tool_grid,
        prompt_l = if zh { "系统提示词（人设）" } else { "System prompt (persona)" },
        prompt_ph = util::esc(if zh { "你是……" } else { "You are..." }),
        prompt = util::esc(&prompt),
        del_btn = if src.is_some() {
            format!(r#"<button class="btn danger" data-del>{del}</button>"#, del = if zh { "删除" } else { "Delete" })
        } else {
            String::new()
        },
        cancel = util::esc(&i18n::t("mem_cancel")),
        save = util::esc(&i18n::t("mem_save")),
    ));

    let err: Rc<dyn Fn(&str)> = {
        let ov_e = ov_c.clone();
        Rc::new(move |m: &str| {
            if let Some(el) = dom::qs_in(&ov_e, "#mderr") {
                dom::text(&el, m);
            }
        })
    };

    let ov_change = ov_c.clone();
    dom::on_event(&ov, "change", move |ev| {
        let Some(target) = dom::target_el(&ev) else { return };
        if target.get_attribute("id") != Some("agtmode".to_string()) {
            return;
        }
        let Some(grid) = dom::qs_in(&ov_change, "#agtgrid") else { return };
        let custom = dom::val(&target) != "all";
        dom::style(&grid, "display", if custom { "" } else { "none" });
        if custom && dom::qs_in(&ov_change, ".agtool.on").is_none() {
            for x in dom::qsa_in(&ov_change, ".agtool") {
                dom::add_cls(&x, "on");
            }
        }
    });

    let ov_click = ov_c.clone();
    let close_c = close.clone();
    let src_clone = src.clone();
    let scope_owned = scope.clone();
    let src_id_owned = src_id.clone();
    dom::on_click(&ov, move |ev| {
        let Some(target) = dom::target_el(&ev) else { return };
        if dom::closest(&target, "[data-x]").is_some() {
            close_c();
            return;
        }
        if let Some(dot) = dom::closest(&target, ".agdot") {
            let cur = dom::data(&dot, "c");
            for x in dom::qsa_in(&ov_click, ".agdot") {
                dom::cls(&x, "on", dom::data(&x, "c") == cur);
            }
            return;
        }
        if let Some(tl) = dom::closest(&target, ".agtool") {
            dom::cls(&tl, "on", !dom::has_cls(&tl, "on"));
            return;
        }
        if dom::closest(&target, "[data-del]").is_some() {
            let Some(src) = src_clone.as_ref() else { return };
            let sid = util::vstr(src, "id");
            let sscope = util::vstr(src, "scope");
            let msg = if zh { format!("删除智能体「{}」？", sid) } else { format!("Delete agent \"{}\"?", sid) };
            let close_d = close_c.clone();
            let err_c = err.clone();
            ui_kit::confirm_box(&msg, move |ok| {
                if !ok {
                    return;
                }
                let path = format!("/agents/defs/{}/{}", enc(&sscope), enc(&sid));
                let close_d = close_d.clone();
                let err_d = err_c.clone();
                api::spawn(async move {
                    match api::delete(&path).await {
                        Ok(_) => {
                            close_d();
                            let _ = ui_kit::go(Some("team".into()), true).await;
                        }
                        Err(x) => err_d(&x),
                    }
                });
            });
            return;
        }
        if dom::closest(&target, "[data-save]").is_none() {
            return;
        }
        let name = dom::qs_in(&ov_click, "#agn1").map(|e| dom::val(&e).trim().to_string()).unwrap_or_default();
        let description = dom::qs_in(&ov_click, "#agd1").map(|e| dom::val(&e).trim().to_string()).unwrap_or_default();
        let model = dom::qs_in(&ov_click, "#agm1").map(|e| dom::val(&e).trim().to_string()).unwrap_or_default();
        let thinking = dom::qs_in(&ov_click, "#agk1")
            .map(|e| dom::val(&e).parse::<i32>().unwrap_or(-1))
            .unwrap_or(-1);
        let prompt = dom::qs_in(&ov_click, "#agp1").map(|e| dom::val(&e).trim().to_string()).unwrap_or_default();
        let all_tools = dom::qs_in(&ov_click, "#agtmode").map(|e| dom::val(&e) == "all").unwrap_or(true);
        let tools: Vec<String> = dom::qsa_in(&ov_click, ".agtool.on")
            .iter()
            .map(|x| dom::data(&x, "t"))
            .collect();
        let color = dom::qs_in(&ov_click, ".agdot.on")
            .map(|x| dom::data(&x, "c"))
            .unwrap_or_else(|| "blue".to_string());

        if name.is_empty() {
            return err(if zh { "名称不能为空" } else { "Name is required" });
        }
        if name.len() > 32 {
            return err(if zh { "名称最多 32 个字符" } else { "Name is limited to 32 characters" });
        }
        if name == "lead" || !valid_agent_name(&name) {
            return err(if zh {
                "名称需以中文或字母开头，只含中文/字母/数字/连字符，且不能叫 lead"
            } else {
                "Start with a letter; only letters, digits, hyphens (and not \"lead\")"
            });
        }
        if description.is_empty() {
            return err(if zh { "描述不能为空" } else { "Description is required" });
        }
        if prompt.is_empty() {
            return err(if zh { "系统提示词不能为空" } else { "System prompt is required" });
        }
        if !is_new && src_id_owned != name {
            let dup = ag_defs().iter().any(|x| {
                util::vstr(x, "scope") == scope_owned && util::vstr(x, "id") == name
            });
            if dup {
                return err(if zh { "同名智能体已存在" } else { "An agent with this name already exists" });
            }
        }
        let body = serde_json::json!({
            "name": name,
            "description": description,
            "color": color,
            "model": model,
            "thinking": if thinking >= 0 { Value::from(thinking) } else { Value::Null },
            "tools": tools,
            "system_prompt": prompt,
            "scope": scope_owned,
            "rename_from": if is_new { Value::Null } else { Value::String(src_id_owned.clone()) }
        });
        let close_d = close_c.clone();
        let err_d = err.clone();
        api::spawn(async move {
            match api::post("/agents/defs", body).await {
                Ok(_) => {
                    close_d();
                    ui_kit::toast(if is_new {
                        if zh { "智能体已创建" } else { "Agent created" }
                    } else {
                        if zh { "已保存" } else { "Saved" }
                    });
                    let _ = ui_kit::go(Some("team".into()), true).await;
                }
                Err(x) => err_d(&x),
            }
        });
    });

    let ov_focus = ov_c.clone();
    dom::set_timeout(40, move || {
        if let Some(f) = dom::qs_in(&ov_focus, "#agn1") {
            dom::focus(&f);
        }
    });
}

pub fn ag_run(id: &str) {
    let zh = z();
    let defs = ag_defs();
    let scope = ag_scope();
    let Some(src) = defs.iter().find(|x| util::vstr(x, "id") == id && util::vstr(x, "scope") == scope).cloned() else { return };
    if state::conv_id().is_empty() {
        ui_kit::toast(if zh { "先打开一个会话" } else { "Open a conversation first" });
        return;
    }

    let ov = dom::create("div");
    ov.set_class_name("mdl");
    dom::append(&dom::body(), &ov);
    let ov_c = ov.clone();
    let key_holder: Rc<RefCell<Option<Closure<dyn Fn(web_sys::KeyboardEvent)>>>> = Rc::new(RefCell::new(None));
    let close: Rc<dyn Fn()> = {
        let ov_c = ov_c.clone();
        let holder = key_holder.clone();
        Rc::new(move || {
            if let Some(k) = holder.borrow_mut().take() {
                let _ = dom::doc().remove_event_listener_with_callback("keydown", k.as_ref().unchecked_ref());
            }
            dom::remove(&ov_c);
        })
    };
    let on_key: Closure<dyn Fn(web_sys::KeyboardEvent)> = {
        let close = close.clone();
        Closure::new(move |e: web_sys::KeyboardEvent| {
            if e.key() == "Escape" {
                e.stop_propagation();
                close();
            }
        })
    };
    let _ = dom::doc().add_event_listener_with_callback_and_bool("keydown", on_key.as_ref().unchecked_ref(), true);
    *key_holder.borrow_mut() = Some(on_key);

    let name = util::vstr(&src, "name");
    let desc = util::vstr(&src, "description");
    ov.set_inner_html(&format!(
        r#"<div class="mdlc"><div class="mdlh"><h3>{head} {name}</h3><button class="ib" data-x title="{close_t}">{x}</button></div><div class="mdlb"><div class="agr-head"><span class="sktile" style="background:transparent">{face}</span><div>{desc}</div></div><div class="mp-field"><label>{task_l}</label><textarea class="mp-in js" id="agrt" spellcheck="false" style="min-height:110px" placeholder="{ph}"></textarea></div></div><div class="mderr" id="mderr"></div><div class="mdlf"><span class="fl"></span><button class="btn" data-x>{cancel}</button><button class="btn pri" data-go>{go_t}</button></div></div>"#,
        head = if zh { "启动" } else { "Launch " },
        name = util::esc(&name),
        close_t = util::esc(&i18n::t("close")),
        x = icons::ic("x"),
        face = ag_face(&util::vstr(&src, "color"), 24),
        desc = util::esc(&desc),
        task_l = if zh { "任务指令" } else { "Task" },
        ph = util::esc(if zh { "让它去做什么？" } else { "What should it do?" }),
        cancel = util::esc(&i18n::t("mem_cancel")),
        go_t = if zh { "启动" } else { "Launch" },
    ));

    let err: Rc<dyn Fn(&str)> = {
        let ov_e = ov_c.clone();
        Rc::new(move |m: &str| {
            if let Some(el) = dom::qs_in(&ov_e, "#mderr") {
                dom::text(&el, m);
            }
        })
    };

    let ov_click = ov_c.clone();
    let close_c = close.clone();
    let src_id = util::vstr(&src, "id");
    let src_name = name.clone();
    dom::on_click(&ov, move |ev| {
        let Some(target) = dom::target_el(&ev) else { return };
        if dom::closest(&target, "[data-x]").is_some() {
            close_c();
            return;
        }
        if dom::closest(&target, "[data-go]").is_none() {
            return;
        }
        let task = dom::qs_in(&ov_click, "#agrt").map(|e| dom::val(&e).trim().to_string()).unwrap_or_default();
        if task.is_empty() {
            return err(if zh { "任务指令不能为空" } else { "Task is required" });
        }
        let body = serde_json::json!({ "session_id": state::conv_id(), "name": src_id, "task": task });
        let close_d = close_c.clone();
        let err_d = err.clone();
        let nm = src_name.clone();
        api::spawn(async move {
            match api::post("/agents/defs/run", body).await {
                Ok(_) => {
                    close_d();
                    ui_kit::toast(&format!("{}{}", if zh { "已启动 " } else { "Launched " }, nm));
                    let _ = ui_kit::go(Some("team".into()), true).await;
                }
                Err(x) => err_d(&x),
            }
        });
    });

    let ov_focus = ov_c.clone();
    dom::set_timeout(40, move || {
        if let Some(f) = dom::qs_in(&ov_focus, "#agrt") {
            dom::focus(&f);
        }
    });
}

// ---------------------------------------------------------------- 页面绑定

pub fn bind_team_page(root: &El) {
    let zh = z();

    let outline_mount: Rc<dyn Fn()> = {
        let root = root.clone();
        Rc::new(move || {
            if let Some(host) = dom::qs_in(&root, "#tm-outline-root") {
                api::spawn(async move { to_mount(&host).await });
            }
        })
    };

    let switch_tab = {
        let root = root.clone();
        let mount = outline_mount.clone();
        Rc::new(move |tab: &str| {
            let tab = if tab == "agents" { "agents" } else { "outline" };
            set_tm_tab(tab.to_string());
            for b in dom::qsa_in(&root, ".tm-tab") {
                dom::cls(&b, "on", dom::data(&b, "tmtab") == tab);
            }
            for p in dom::qsa_in(&root, ".tm-pane") {
                dom::set_hidden(&p, dom::data(&p, "tmpane") != tab);
            }
            if tab == "outline" {
                let m = mount.clone();
                dom::set_timeout(0, move || m());
            }
        })
    };

    for b in dom::qsa_in(root, ".tm-tab") {
        let sw = switch_tab.clone();
        let b2 = b.clone();
        dom::on_click(&b, move |_| sw(&dom::data(&b2, "tmtab")));
    }
    if dom::qs_in(root, ".tm-tab.on").is_none() {
        switch_tab("outline");
    } else if tm_tab() == "outline" {
        let mount = outline_mount.clone();
        dom::set_timeout(0, move || mount());
    }

    if let Some(agsc) = dom::qs_in(root, "#agsc") {
        dom::set_val(&agsc, &ag_scope());
        dom::on_change(&agsc, |v| {
            set_ag_scope(v);
            let _ = ui_kit::go(Some("team".into()), true);
        });
    }
    if let Some(ag_ref) = dom::qs_in(root, "#ag-ref") {
        dom::on_click(&ag_ref, |_| {
            let _ = ui_kit::go(Some("team".into()), true);
        });
    }
    if let Some(ag_add) = dom::qs_in(root, "#ag-add") {
        dom::on_click(&ag_add, |_| ag_edit(None));
    }

    let root_c = root.clone();
    dom::on_click(&root_c, move |ev| {
        let Some(target) = dom::target_el(&ev) else { return };
        let g = |k: &str| dom::closest(&target, &format!("[{}]", k));
        let row = g("data-agerow");
        let sc = row.as_ref().map(|r| dom::data(r, "agsc2")).unwrap_or_else(|| ag_scope());

        if let Some(run) = g("data-agrun") {
            ag_run(&dom::data(&run, "agrun"));
            return;
        }
        if let Some(tg) = g("data-agtg") {
            let tg_id = dom::data(&tg, "agtg");
            let defs = ag_defs();
            let Some(it) = defs.iter().find(|x| util::vstr(x, "id") == tg_id && util::vstr(x, "scope") == sc).cloned() else { return };
            let next = !util::vbool(&it, "enabled", false);
            let path = format!("/agents/defs/{}/{}/enabled", enc(&sc), enc(&tg_id));
            api::spawn(async move {
                match api::post(&path, serde_json::json!({ "enabled": next })).await {
                    Ok(_) => {
                        // it.enabled = next（本地镜像），然后刷新页面
                        let _ = next;
                        let _ = ui_kit::go(Some("team".into()), true).await;
                    }
                    Err(err) => ui_kit::toast(&err),
                }
            });
            return;
        }
        if let Some(del) = g("data-agdel") {
            let id = dom::data(&del, "agdel");
            let msg = if zh { format!("删除智能体「{}」？", id) } else { format!("Delete agent \"{}\"?", id) };
            ui_kit::confirm_box(&msg, move |ok| {
                if !ok {
                    return;
                }
                let path = format!("/agents/defs/{}/{}", enc(&sc), enc(&id));
                api::spawn(async move {
                    match api::delete(&path).await {
                        Ok(_) => {
                            let _ = ui_kit::go(Some("team".into()), true).await;
                        }
                        Err(err) => ui_kit::toast(&err),
                    }
                });
            });
            return;
        }
        if let Some(ed) = g("data-aged") {
            ag_edit(Some(&dom::data(&ed, "aged")));
            return;
        }
        if let Some(row) = row {
            ag_edit(Some(&dom::data(&row, "agerow")));
        }
    });
}

pub fn init() {}
