//! Port of legacy-js.txt lines 20645–21744 — side pane Git management panel.
//!
//! Staged/unstaged files + hunks, commit/amend/selective commit, branch
//! switch/create/merge/rebase/delete, cherry-pick, history/show/blame, remotes
//! fetch/pull/push, tags, stash, conflict resolution and worktree management.
//!
//! The legacy `tab` object (`{id, kind, title, st}`) is owned by `sp_core`;
//! here the per-tab `st` is held in a thread-local map keyed by tab id. The
//! renderer entry point is `sp_render_git(host, id)`.

use crate::api;
use crate::dom::{self, El};
use crate::settings;
use crate::ui_kit;
use crate::util::{esc, to_str, vbool, vget, vnum, varr, vstr};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use wasm_bindgen::JsValue;

// ------------------------------------------------------------------ state

#[derive(Default, Clone)]
struct DiffView {
    path: String,
    seq: u32,
}

#[derive(Default, Clone)]
struct BlameView {
    path: String,
    seq: u32,
}

#[derive(Default, Clone)]
struct Notice {
    ok: bool,
    text: String,
}

#[derive(Default, Clone)]
struct GitState {
    view: String,
    pick: HashMap<String, bool>,
    commit_msg: String,
    seq: u32,
    loading: bool,
    status: Value,
    error: Option<String>,
    branches: Value,
    remotes: Vec<Value>,
    commits: Vec<Value>,
    stashes: Vec<Value>,
    worktrees: Vec<Value>,
    busy: bool,
    diff: Option<DiffView>,
    commit_detail: Option<String>,
    blame: Option<BlameView>,
    amend: bool,
    add_all: bool,
    last_message: String,
    notice: Option<Notice>,
    blame_path: String,
    cd_seq: u32,
    new_branch: String,
    new_branch_start: String,
    new_branch_co: Option<bool>,
    new_tag: String,
    new_tag_commit: String,
    new_tag_msg: String,
    new_remote_name: String,
    new_remote_url: String,
    stash_msg: String,
    stash_untracked: bool,
    new_wt_name: String,
    new_wt_branch: String,
}

crate::gcell!(git_tabs: HashMap<String, GitState> = HashMap::new());
crate::gcell!(git_active: Option<String> = None);

type AfterCb = Rc<dyn Fn(&mut GitState)>;

fn ensure(id: &str) -> String {
    let mut tabs = git_tabs();
    if !tabs.contains_key(id) {
        let mut st = GitState::default();
        st.view = "changes".to_string();
        tabs.insert(id.to_string(), st);
    }
    set_git_tabs(tabs);
    id.to_string()
}

fn get_st(id: &str) -> GitState {
    ensure(id);
    git_tabs()
        .get(id)
        .cloned()
        .unwrap_or_default()
}

fn mut_st<R>(id: &str, f: impl FnOnce(&mut GitState) -> R) -> R {
    ensure(id);
    let mut tabs = git_tabs();
    let st = tabs.get_mut(id).expect("git state");
    let r = f(st);
    set_git_tabs(tabs);
    r
}

fn alive(id: &str) -> bool {
    git_tabs().contains_key(id)
}

fn is_active(id: &str) -> bool {
    git_active().as_deref() == Some(id)
}

// ------------------------------------------------------------------ helpers

fn gz() -> bool {
    settings::s().lang == "zh"}

fn gl(zh: &str, en: &str) -> String {
    if gz() {
        zh.to_string()
    } else {
        en.to_string()
    }
}

fn g_date(iso: &str) -> String {
    if iso.is_empty() {
        return String::new();
    }
    let d = js_sys::Date::new(&JsValue::from_str(iso));
    if d.get_time().is_nan() {
        return iso.chars().take(16).collect::<String>().replace('T', " ");
    }
    let p = |n: u32| format!("{n:02}");
    format!(
        "{}-{}-{} {}:{}",
        d.get_full_year(),
        p(d.get_month() + 1),
        p(d.get_date()),
        p(d.get_hours()),
        p(d.get_minutes())
    )
}

fn files_of(st: &GitState) -> Vec<Value> {
    varr(&st.status, "files")
}

fn state_info(f: &Value) -> (String, String) {
    let st = vstr(f, "state");
    let st = if st.is_empty() { "modified"} else { st.as_str() };
    match st {
        "conflicted"=> ("!".into(), "U".into()),
        "untracked"=> ("?".into(), "U".into()),
        _ => {
            let m: (&str, &str) = match st {
                "added"=> ("A", "A"),
                "deleted"=> ("D", "D"),
                "renamed"=> ("R", "R"),
                "copied"=> ("C", "C"),
                "typechange"=> ("T", "T"),
                "ignored"=> ("I", "I"),
                _ => ("M", "M"),
            };
            (m.0.into(), m.1.into())
        }
    }
}

fn pick_paths(st: &GitState) -> Vec<String> {
    let have: HashSet<String> = files_of(st).iter().map(|f| vstr(f, "path")).collect();
    st.pick
        .iter()
        .filter(|(_, v)| **v)
        .map(|(p, _)| p.clone())
        .filter(|p| have.contains(p))
        .collect()
}

fn qenc(s: &str) -> String {
    js_sys::encode_uri_component(s)
        .as_string()
        .unwrap_or_default()
}

// ------------------------------------------------------------------ legacy review-panel diff (spGitDiff)

/// Legacy leftover: render the review panel's `#spg-diff` block for one path.
pub async fn sp_git_diff(id: &str, path: &str) {
    let Some(host) = dom::by_id("spbody") else { return };
    let Some(boxx) = dom::qs_in(&host, "#spg-diff") else { return };
    dom::html(&boxx, "<div class=\"spempty\">…</div>");
    let res = match api::get(&format!("/git/diff?path={}", qenc(path))).await {
        Ok(v) => v,
        Err(e) => {
            dom::html(&boxx, &format!("<div class=\"spempty\">{}</div>", esc(&e)));
            return;
        }
    };
    if !is_active(id) {
        return;
    }
    let d = vget(&res, "diff");
    if !vstr(&d, "note").is_empty() {
        dom::html(&boxx, &format!("<div class=\"spempty\">{}</div>", esc(&vstr(&d, "note"))));
        return;
    }
    let hunks = varr(&d, "hunks");
    if hunks.is_empty() {
        let empty = crate::i18n::t("sp_empty_git");
        dom::html(&boxx, &format!("<div class=\"spempty\">{}</div>", esc(&empty)));
        return;
    }
    let mut h = format!(
        "<div style=\"padding:12px 16px 0\"><div class=\"spfmeta\" style=\"padding:0 0 8px;border:0\">{}</div></div>",
        esc(&vstr(&d, "path"))
    );
    for hk in &hunks {
        h += &format!(
            "<div class=\"spdiff\"><div class=\"hh\">{}</div>",
            esc(&vstr(hk, "header"))
        );
        for l in varr(hk, "lines") {
            let sign = vstr(&l, "sign");
            let cls = if sign == "+"{ "p"} else if sign == "-"{ "m"} else { ""};
            h += &format!(
                "<div class=\"dl {cls}\"><span class=\"sg\">{}</span><span>{}</span></div>",
                esc(&sign),
                esc(&vstr(&l, "text"))
            );
        }
        h += "</div>";
    }
    dom::html(&boxx, &h);
}

// ------------------------------------------------------------------ render / refresh

pub fn init() {}

/// Mark the git tab that currently owns the side pane (called by sp_core).
pub fn sp_git_set_active(id: Option<&str>) {
    set_git_active(id.map(|s| s.to_string()));
}

/// `spRenderGit(host, tab)` — build the panel shell and paint it.
pub fn sp_render_git(host: &El, id: &str) {
    ensure(id);
    set_git_active(Some(id.to_string()));
    dom::html(
        host,
        "<div class=\"gwrap\" id=\"git-wrap\"><div class=\"gbar\" id=\"git-bar\"></div><div class=\"gnav\" id=\"git-nav\"></div><div id=\"git-notice\"></div><div class=\"gmain\" id=\"git-main\"><div class=\"spempty\">…</div></div></div>",
    );
    sp_git_paint_all(id);
    let id = id.to_string();
    api::spawn(async move { sp_git_refresh(&id).await });
}

/// `spGitRefresh(tab)` — load status first, then branches/remotes/log/stash/worktrees.
pub async fn sp_git_refresh(id: &str) {
    if !alive(id) {
        return;
    }
    let seq = mut_st(id, |st| {
        st.seq += 1;
        st.loading = true;
        st.seq
    });
    paint_bar(id);

    let status: Value = match api::get("/git/status").await {
        Ok(v) => vget(&v, "status"),
        Err(e) => {
            let msg = e;
            if !alive(id) {
                return;
            }
            mut_st(id, |st| {
                st.error = Some(msg.clone());
                st.loading = false;
            });
            if is_active(id) {
                paint_all(id);
            }
            return;
        }
    };

    let status = if status.is_null() {
        json!({ "is_repo": false, "files": [] })
    } else {
        status
    };

    let still = |id: &str, seq: u32| alive(id) && mut_st(id, |st| st.seq == seq);

    if !still(id, seq) {
        return;
    }
    mut_st(id, |st| {
        st.status = status;
        st.error = None;
    });

    let is_repo = vbool(&get_st(id).status, "is_repo", false);
    if !is_repo {
        mut_st(id, |st| st.loading = false);
        if is_active(id) {
            paint_all(id);
        }
        return;
    }

    // Render status immediately; the auxiliary data follows so staging etc.
    // does not feel sluggish.
    if is_active(id) {
        paint_all(id);
    }

    let br = api::get("/git/branches").await.ok();
    let rm = api::get("/git/remotes").await.ok();
    let lg = api::get("/git/log?limit=80").await.ok();
    let stash_res = api::get("/git/stash").await.ok();
    let wt = api::get("/git/worktrees").await.ok();

    if !still(id, seq) {
        return;
    }
    mut_st(id, |st| {
        if let Some(b) = &br {
            st.branches = vget(b, "branches");
        }
        if let Some(r) = &rm {
            st.remotes = varr(r, "remotes");
        }
        if let Some(l) = &lg {
            st.commits = varr(l, "commits");
        }
        if let Some(s) = &stash_res {
            st.stashes = varr(s, "stashes");
        }
        if let Some(w) = &wt {
            st.worktrees = varr(w, "worktrees");
        }
        // drop pick entries whose file no longer exists
        let have: HashSet<String> = files_of(st).iter().map(|f| vstr(f, "path")).collect();
        let keys: Vec<String> = st.pick.keys().cloned().collect();
        for p in keys {
            if !have.contains(&p) {
                st.pick.remove(&p);
            }
        }
        st.loading = false;
    });

    if alive(id) && is_active(id) {
        paint_all(id);
    }
}

/// `spGitPaintAll(tab)` — dispatch to the current view/detail renderer.
pub fn sp_git_paint_all(id: &str) {
    paint_all(id);
}

fn paint_all(id: &str) {
    if !alive(id) || !is_active(id) {
        return;
    }
    paint_bar(id);
    paint_nav(id);
    paint_notice(id);
    let Some(main) = dom::by_id("git-main") else { return };
    let st = get_st(id);
    if let Some(wrap) = dom::by_id("git-wrap") {
        dom::cls(&wrap, "busy", st.busy);
    }
    if st.loading && st.status.is_null() {
        dom::html(&main, "<div class=\"spempty\">…</div>");
        return;
    }
    if st.status.is_null() {
        let msg = st.error.clone().unwrap_or_else(|| gl("加载失败", "Failed to load"));
        dom::html(&main, &format!("<div class=\"gempty\">{}</div>", esc(&msg)));
        return;
    }
    if !vbool(&st.status, "is_repo", false) {
        paint_not_repo(&main, id);
        return;
    }
    if st.diff.is_some() {
        paint_diff(id);
        return;
    }
    if st.commit_detail.is_some() {
        paint_commit_detail(id);
        return;
    }
    if st.blame.is_some() {
        paint_blame(id);
        return;
    }
    match st.view.as_str() {
        "history"=> paint_history(id),
        "branches"=> paint_branches(id),
        "remotes"=> paint_remotes(id),
        "stash"=> paint_stash(id),
        "worktrees"=> paint_worktrees(id),
        _ => paint_changes(id),
    }
}

// ------------------------------------------------------------------ bar / nav / notice

fn paint_bar(id: &str) {
    let Some(bar) = dom::by_id("git-bar") else { return };
    let st = get_st(id);
    let s = &st.status;
    if !vbool(s, "is_repo", false) {
        dom::html(&bar, &format!(
            "<div class=\"gbar-top\"><span class=\"gup\">{}</span></div>",
            esc(&gl("Git", "Git"))
        ));
        return;
    }
    let branches = &st.branches;
    let local = varr(branches, "local");
    let remote = varr(branches, "remote");
    let mut opts = String::new();
    let detached = vbool(s, "detached", false);
    if detached {
        opts.push_str(&format!(
            "<option value=\"__detached\" selected>{}</option>",
            esc(&gl("(分离 HEAD)", "(detached HEAD)"))
        ));
    }
    let cur_branch = vstr(s, "branch");
    for b in &local {
        let name = vstr(b, "name");
        let cur = !detached && name == cur_branch;
        opts.push_str(&format!(
            "<option value=\"b:{}\"{}>{}</option>",
            esc(&name),
            if cur { " selected"} else { ""},
            esc(&name)
        ));
    }
    if !local.iter().any(|b| vstr(b, "name") == cur_branch) && !detached {
        opts.push_str(&format!(
            "<option value=\"b:{}\" selected>{}</option>",
            esc(&cur_branch),
            esc(&cur_branch)
        ));
    }
    for b in &remote {
        let name = vstr(b, "name");
        opts.push_str(&format!(
            "<option value=\"r:{}\">{}</option>",
            esc(&name),
            esc(&name)
        ));
    }

    let ahead = vnum(s, "ahead", 0.0);
    let behind = vnum(s, "behind", 0.0);
    let ab = if ahead > 0.0 || behind > 0.0 {
        let a = if ahead > 0.0 { format!("<b>↑{}</b>", ahead as i64) } else { String::new() };
        let b = if behind > 0.0 { format!("<span>↓{}</span>", behind as i64) } else { String::new() };
        format!("<span class=\"gab\">{a}{b}</span>")
    } else {
        String::new()
    };
    let upstream = vstr(s, "upstream");
    let up = if !upstream.is_empty() {
        format!(
            "<span class=\"gup\" title=\"{}\">{}</span>",
            esc(&upstream),
            esc(&upstream)
        )
    } else {
        format!("<span class=\"gup\">{}</span>", esc(&gl("无上游", "no upstream")))
    };
    let operation = vstr(s, "operation");
    let op_txt = if operation.is_empty() {
        String::new()
    } else {
        let label = match operation.as_str() {
            "merge"=> gl("合并中", "merging"),
            "rebase"=> gl("变基中", "rebasing"),
            "cherry-pick"=> gl("cherry-pick 中", "cherry-picking"),
            "revert"=> gl("revert 中", "reverting"),
            other => other.to_string(),
        };
        format!("<span class=\"gbadge warn\">{}</span>", esc(&label))
    };

    dom::html(
        &bar,
        &format!(
            "<div class=\"gbar-top\"><select class=\"gbranch\" id=\"git-branch-sel\" title=\"{}\">{}</select><button class=\"gbtn giconb\" id=\"git-refresh\" title=\"{}\"{}>↻</button></div><div class=\"gbar-acts\"><span class=\"gbadge cur\" title=\"{}\">{}</span>{up}{ab}{op_txt}<span style=\"flex:1\"></span><button class=\"gbtn sm\" id=\"git-new-branch-btn\">＋ {}</button><button class=\"gbtn sm\" id=\"git-fetch-btn\">{}</button><button class=\"gbtn sm\" id=\"git-pull-btn\">{}</button><button class=\"gbtn sm pri\" id=\"git-push-btn\">{}</button></div>",
            esc(&gl("切换分支", "Switch branch")),
            opts,
            esc(&gl("刷新", "Refresh")),
            if st.loading { " disabled"} else { ""},
            esc(&gl("当前分支", "Current branch")),
            esc(if cur_branch.is_empty() { "HEAD"} else { cur_branch.as_str() }),
            esc(&gl("分支", "Branch")),
            esc(&gl("抓取", "Fetch")),
            esc(&gl("拉取", "Pull")),
            esc(&gl("推送", "Push")),
        ),
    );

    if let Some(sel) = dom::qs_in(&bar, "#git-branch-sel") {
        let id = id.to_string();
        let current = cur_branch.clone();
        dom::on_change(&sel, move |v| {
            if v.is_empty() || v == "__detached"{
                return;
            }
            if let Some(rest) = v.strip_prefix("b:") {
                if rest == current {
                    return;
                }
                let name = rest.to_string();
                let msg = gl("已切换到 ", "Switched to ") + &name;
                sp_git_run(&id, "/git/branch/switch", json!({ "name": name }), Some(msg), None);
            } else if let Some(rest) = v.strip_prefix("r:") {
                let name = rest.to_string();
                let msg = gl("已切换到 ", "Switched to ") + &name;
                sp_git_run(&id, "/git/branch/switch", json!({ "name": name }), Some(msg), None);
            }
        });
    }
    if let Some(b) = dom::qs_in(&bar, "#git-refresh") {
        let id = id.to_string();
        dom::on_click0(&b, move || {
            let id = id.clone();
            api::spawn(async move { sp_git_refresh(&id).await });
        });
    }
    if let Some(b) = dom::qs_in(&bar, "#git-new-branch-btn") {
        let id = id.to_string();
        dom::on_click0(&b, move || {
            mut_st(&id, |st| {
                st.view = "branches".to_string();
                st.diff = None;
                st.commit_detail = None;
                st.blame = None;
            });
            paint_all(&id);
            if let Some(inp) = dom::by_id("git-new-branch") {
                dom::focus(&inp);
            }
        });
    }
    if let Some(b) = dom::qs_in(&bar, "#git-fetch-btn") {
        let id = id.to_string();
        dom::on_click0(&b, move || sp_git_net(&id, "fetch"));
    }
    if let Some(b) = dom::qs_in(&bar, "#git-pull-btn") {
        let id = id.to_string();
        dom::on_click0(&b, move || sp_git_net(&id, "pull"));
    }
    if let Some(b) = dom::qs_in(&bar, "#git-push-btn") {
        let id = id.to_string();
        dom::on_click0(&b, move || sp_git_net(&id, "push"));
    }
}

fn sp_git_net(id: &str, kind: &str) {
    let st = get_st(id);
    let s = &st.status;
    if !vbool(s, "is_repo", false) {
        return;
    }
    let upstream = vstr(s, "upstream");
    let slash = upstream.find('/');
    let (mut remote, mut branch) = (String::new(), String::new());
    if let Some(slash) = slash {
        if slash > 0 {
            remote = upstream[..slash].to_string();
            branch = upstream[slash + 1..].to_string();
        }
    }
    let remotes = &st.remotes;
    if remote.is_empty() && !remotes.is_empty() {
        let orig = remotes.iter().find(|r| vstr(r, "name") == "origin");
        remote = orig.unwrap_or(&remotes[0])
            .get("name")
            .map(to_str)
            .unwrap_or_default();
    }
    let detached = vbool(s, "detached", false);
    if kind != "fetch"&& detached {
        ui_kit::toast(&gl("分离 HEAD 状态无法拉取或推送", "Cannot pull/push on detached HEAD"));
        return;
    }

    let body: Value;
    if kind == "fetch"{
        body = json!({ "remote": remote });
    } else if kind == "pull"{
        if !upstream.is_empty() {
            body = json!({});
        } else {
            if remote.is_empty() {
                ui_kit::toast(&gl("尚未配置远端", "No remote configured"));
                return;
            }
            body = json!({ "remote": remote, "branch": vstr(s, "branch") });
        }
    } else {
        // push
        if remote.is_empty() {
            ui_kit::toast(&gl("尚未配置远端", "No remote configured"));
            return;
        }
        if !upstream.is_empty() {
            body = json!({ "remote": remote, "branch": branch, "set_upstream": false });
        } else {
            body = json!({ "remote": remote, "branch": vstr(s, "branch"), "set_upstream": true });
        }
    }
    let ok_msg = match kind {
        "fetch"=> gl("抓取完成", "Fetched"),
        "pull"=> gl("拉取完成", "Pulled"),
        _ => gl("推送完成", "Pushed"),
    };
    sp_git_run(id, &format!("/git/{kind}"), body, Some(ok_msg), None);
}

fn paint_nav(id: &str) {
    let Some(nav) = dom::by_id("git-nav") else { return };
    let st = get_st(id);
    if !vbool(&st.status, "is_repo", false) {
        dom::html(&nav, "");
        return;
    }
    let files = files_of(&st);
    let conf = files.iter().filter(|f| vbool(f, "conflicted", false)).count();
    let tabs: Vec<(&str, String, Value, &str)> = vec![
        ("changes", gl("变更", "Changes"), Value::from(files.len() as i64), if conf > 0 { "warn"} else { ""}),
        ("history", gl("历史", "History"), Value::Null, ""),
        ("branches", gl("分支", "Branches"), Value::Null, ""),
        ("remotes", gl("远端", "Remotes"), Value::Null, ""),
        ("stash", gl("贮藏", "Stash"), Value::from(st.stashes.len() as i64), ""),
        ("worktrees", gl("工作树", "Worktrees"), Value::Null, ""),
    ];
    let mut h = String::new();
    for (key, label, count, warn) in &tabs {
        let on = st.view == *key && st.diff.is_none() && st.commit_detail.is_none() && st.blame.is_none();
        let mut cnt = String::new();
        if !count.is_null() {
            let n = to_str(count);
            if !n.is_empty() {
                cnt = format!("<span class=\"gcnt{}\">{}</span>", if warn.is_empty() { String::new() } else { format!(" {warn}") }, esc(&n));
            }
        }
        h += &format!(
            "<button class=\"gtab{on}\" data-gview=\"{key}\">{label}{cnt}</button>",
            on = if on { " on"} else { ""},
            label = esc(label),
            cnt = cnt
        );
    }
    dom::html(&nav, &h);
    for b in dom::qsa_in(&nav, "[data-gview]") {
        let id = id.to_string();
        let b = b.clone();
        dom::on_click0(&b.clone(), move || {
            let view = dom::data(&b, "gview");
            let need_refresh = view == "history"&& get_st(&id).commits.is_empty();
            mut_st(&id, |st| {
                st.view = view.clone();
                st.diff = None;
                st.commit_detail = None;
                st.blame = None;
            });
            if need_refresh {
                let id = id.clone();
                api::spawn(async move { sp_git_refresh(&id).await });
            } else {
                paint_all(&id);
            }
        });
    }
}

fn paint_notice(id: &str) {
    let Some(boxx) = dom::by_id("git-notice") else { return };
    let st = get_st(id);
    let Some(n) = &st.notice else {
        dom::html(&boxx, "");
        return;
    };
    dom::html(
        &boxx,
        &format!(
            "<div class=\"gnotice {ok}\"><span class=\"gntx\">{}</span><button class=\"gnx\" title=\"{}\">×</button></div>",
            esc(&n.text),
            esc(&gl("关闭", "Dismiss")),
            ok = if n.ok { "ok"} else { "err"}
        ),
    );
    if let Some(x) = dom::qs_in(&boxx, ".gnx") {
        let id = id.to_string();
        dom::on_click0(&x, move || {
            mut_st(&id, |st| st.notice = None);
            paint_notice(&id);
        });
    }
}

// ------------------------------------------------------------------ generic run

/// `spGitRun(tab, path, body, opts)` — POST a git command, toast/notice the
/// result, then refresh. Returns the response JSON when available.
fn sp_git_run(
    id: &str,
    path: &str,
    body: Value,
    ok_msg: Option<String>,
    after: Option<AfterCb>,
) -> Option<Value> {
    if mut_st(id, |st| st.busy) {
        return None;
    }
    mut_st(id, |st| st.busy = true);
    if let Some(wrap) = dom::by_id("git-wrap") {
        dom::add_cls(&wrap, "busy");
    }
    let id = id.to_string();
    let path = path.to_string();
    let ok_msg = ok_msg.clone();
    let after = after.clone();
    let result: Rc<RefCell<Option<Value>>> = Rc::new(RefCell::new(None));

    api::spawn(async move {
        let mut res: Option<Value> = None;
        match api::req("POST", &path, Some(body), 180_000).await {
            Ok(r) => {
                res = Some(r.clone());
                let ok_flag = r.get("ok").and_then(|v| v.as_bool());
                if let Some(false) = ok_flag {
                    let msg = r.get("output").map(to_str).unwrap_or_else(|| gl("操作失败", "Operation failed"));
                    mut_st(&id, |st| st.notice = Some(Notice { ok: false, text: msg.clone() }));
                    let tip = if msg.len() > 220 { msg.chars().take(220).collect::<String>() + "…"} else { msg };
                    ui_kit::toast(&tip);
                } else {
                    let out = r.get("output").map(to_str).unwrap_or_default();
                    if let Some(m) = &ok_msg {
                        ui_kit::toast(m);
                    }
                    mut_st(&id, |st| {
                        st.notice = if !out.is_empty() {
                            Some(Notice { ok: true, text: out })
                        } else if let Some(m) = &ok_msg {
                            Some(Notice { ok: true, text: m.clone() })
                        } else {
                            None
                        };
                    });
                    if let Some(cb) = &after {
                        mut_st(&id, |st| cb(st));
                    }
                }
            }
            Err(e) => {
                let msg = e;
                mut_st(&id, |st| st.notice = Some(Notice { ok: false, text: msg.clone() }));
                let tip = if msg.len() > 220 { msg.chars().take(220).collect::<String>() + "…"} else { msg };
                ui_kit::toast(&tip);
            }
        }
        mut_st(&id, |st| st.busy = false);
        if alive(&id) {
            sp_git_refresh(&id).await;
            if is_active(&id) {
                if let Some(w) = dom::by_id("git-wrap") {
                    dom::rm_cls(&w, "busy");
                }
            }
        }
        *result.borrow_mut() = res;
    });
    None
}

fn paint_not_repo(main: &El, id: &str) {
    dom::html(
        main,
        &format!(
            "<div class=\"gempty\"><span class=\"gic\">⎇</span>{note}<div style=\"margin-top:10px\"><button class=\"gbtn pri\" id=\"git-init-btn\">{init}</button></div></div>",
            note = esc(&gl("当前工作区还不是 Git 仓库。", "This workspace is not a Git repository yet.")),
            init = esc(&gl("初始化 Git 仓库", "Initialize repository"))
        ),
    );
    if let Some(b) = dom::qs_in(&main, "#git-init-btn") {
        let id = id.to_string();
        dom::on_click0(&b, move || {
            if mut_st(&id, |st| st.busy) {
                return;
            }
            let id = id.clone();
            api::spawn(async move {
                if api::req("POST", "/git/init", Some(json!({})), 180_000).await.is_ok() {
                    ui_kit::toast(&gl("已初始化 Git 仓库", "Repository initialized"));
                }
                sp_git_refresh(&id).await;
            });
        });
    }
}

// ------------------------------------------------------------------ changes

fn paint_changes(id: &str) {
    let Some(main) = dom::by_id("git-main") else { return };
    let st = get_st(id);
    let files = files_of(&st);
    let conflicts: Vec<&Value> = files.iter().filter(|f| vbool(f, "conflicted", false)).collect();
    let staged: Vec<&Value> = files
        .iter()
        .filter(|f| vbool(f, "staged", false) && !vbool(f, "conflicted", false))
        .collect();
    let unstaged: Vec<&Value> = files
        .iter()
        .filter(|f| vbool(f, "worktree", false) && !vbool(f, "conflicted", false))
        .collect();

    let mut h = String::new();
    let operation = vstr(&st.status, "operation");
    if !operation.is_empty() || !conflicts.is_empty() {
        let op_name = match operation.as_str() {
            "merge"=> gl("合并", "Merge"),
            "rebase"=> gl("变基", "Rebase"),
            "cherry-pick"=> "Cherry-pick".into(),
            "revert"=> "Revert".into(),
            "bisect"=> "Bisect".into(),
            _ => if operation.is_empty() { gl("Git", "Git") } else { operation.clone() },
        };
        let state_label = if !conflicts.is_empty() {
            gl("遇到冲突", "conflicted")
        } else {
            gl("进行中", "in progress")
        };
        h += &format!(
            "<div class=\"gop\"><div class=\"gop-h\"><span>{op_name} {state_label}</span><span class=\"gsp\"></span><button class=\"gbtn sm\" data-gop=\"continue\">{cont}</button><button class=\"gbtn sm danger\" data-gop=\"abort\">{abort}</button></div><div class=\"gconf-list\">",
            op_name = esc(&op_name),
            state_label = esc(&state_label),
            cont = esc(&gl("继续", "Continue")),
            abort = esc(&gl("中止", "Abort")),
        );
        for f in &conflicts {
            let p = vstr(f, "path");
            h += &format!(
                "<div class=\"gconf-row\"><span class=\"gpath\">{}</span><div class=\"gdots\"><button class=\"gbtn sm\" data-gres=\"ours\" data-path=\"{}\">{}</button><button class=\"gbtn sm\" data-gres=\"theirs\" data-path=\"{}\">{}</button><button class=\"gbtn sm pri\" data-gres=\"stage\" data-path=\"{}\">{}</button><button class=\"gbtn sm\" data-gopen=\"{}\">{}</button></div></div>",
                esc(&p),
                esc(&p), esc(&gl("采用 HEAD", "Take HEAD")),
                esc(&p), esc(&gl("采用对方", "Take theirs")),
                esc(&p), esc(&gl("标记已解决", "Mark resolved")),
                esc(&p), esc(&gl("查看", "View")),
            );
        }
        h += "</div></div>";
    }

    let pick_n = pick_paths(&st).len();
    if !files.is_empty() || st.amend {
        let label = if pick_n > 0 {
            gl(&format!("提交选中 ({pick_n})"), &format!("Commit selected ({pick_n})"))
        } else if st.add_all {
            gl("暂存全部并提交", "Stage all & commit")
        } else {
            gl(&format!("提交已暂存 ({})", staged.len()), &format!("Commit staged ({})", staged.len()))
        };
        let meta = if pick_n > 0 {
            gl(&format!("已选 {pick_n} 个文件"), &format!("{pick_n} selected"))
        } else {
            gl(&format!("已暂存 {} 个文件", staged.len()), &format!("{} staged", staged.len()))
        };
        h += &format!(
            "<div class=\"gcommit\"><textarea id=\"git-msg\" placeholder=\"{}\" spellcheck=\"false\">{}</textarea><div class=\"gcommit-row\"><label class=\"gchk\"><input type=\"checkbox\" id=\"git-amend\"{}> amend</label><label class=\"gchk\" title=\"{}\"><input type=\"checkbox\" id=\"git-addall\"{}> {}</label><span class=\"gmeta\" id=\"git-commit-meta\">{}</span><button class=\"gbtn pri\" id=\"git-commit-btn\">{}</button></div></div>",
            esc(&gl("提交信息…（Ctrl+Enter 提交）", "Commit message… (Ctrl+Enter)")),
            esc(&st.commit_msg),
            if st.amend { " checked"} else { ""},
            esc(&gl("提交前先暂存全部更改", "Stage everything before committing")),
            if st.add_all { " checked"} else { ""},
            esc(&gl("全部暂存", "Add all")),
            esc(&meta),
            esc(&label)
        );
    }

    if !staged.is_empty() {
        let rows: String = staged.iter().map(|f| file_row_html(&st, f, "staged")).collect();
        h += &format!(
            "<div class=\"gsec-t\"><span>{}</span><span class=\"gcnt\">{}</span><span class=\"gsp\"></span><button class=\"gbtn sm\" data-gall=\"unstage\">{}</button></div><div class=\"glist\">{}</div>",
            esc(&gl("已暂存更改", "Staged Changes")),
            staged.len(),
            esc(&gl("全部取消暂存", "Unstage all")),
            rows
        );
    }
    if !unstaged.is_empty() {
        let rows: String = unstaged.iter().map(|f| file_row_html(&st, f, "unstaged")).collect();
        h += &format!(
            "<div class=\"gsec-t\"><span>{}</span><span class=\"gcnt\">{}</span><span class=\"gsp\"></span><button class=\"gbtn sm\" data-gall=\"stage\">{}</button></div><div class=\"glist\">{}</div>",
            esc(&gl("未暂存更改", "Changes")),
            unstaged.len(),
            esc(&gl("全部暂存", "Stage all")),
            rows
        );
    }
    if files.is_empty() {
        h += &format!(
            "<div class=\"gempty\"><span class=\"gic\">✓</span>{}</div>",
            esc(&gl("工作区干净，没有待处理的更改。", "Working tree clean. Nothing to commit."))
        );
    }
    dom::html(&main, &h);

    if let Some(ta) = dom::qs_in(&main, "#git-msg") {
        let id = id.to_string();
        let id2 = id.clone();
        dom::on_input(&ta, move |v| mut_st(&id, |st| st.commit_msg = v));
        dom::on_keydown(&ta, move |e: web_sys::KeyboardEvent| {
            if (e.ctrl_key() || e.meta_key()) && e.key() == "Enter"{
                e.prevent_default();
                sp_git_commit(&id2);
            }
        });
    }
    if let Some(amend) = dom::qs_in(&main, "#git-amend") {
        let id = id.to_string();
        let amend = amend.clone();
        dom::on_change(&amend.clone(), move |_| {
            let checked = dom::checked(&amend);
            mut_st(&id, |st| {
                st.amend = checked;
                if st.amend && st.commit_msg.is_empty() && !st.last_message.is_empty() {
                    st.commit_msg = st.last_message.clone();
                }
            });
            if let Some(ta) = dom::by_id("git-msg") {
                dom::set_val(&ta, &mut_st(&id, |st| st.commit_msg.clone()));
            }
            sync_composer(&id);
        });
    }
    if let Some(addall) = dom::qs_in(&main, "#git-addall") {
        let id = id.to_string();
        let addall = addall.clone();
        dom::on_change(&addall.clone(), move |_| {
            mut_st(&id, |st| st.add_all = dom::checked(&addall));
            sync_composer(&id);
        });
    }
    if let Some(cb) = dom::qs_in(&main, "#git-commit-btn") {
        let id = id.to_string();
        dom::on_click0(&cb, move || sp_git_commit(&id));
    }

    for b in dom::qsa_in(&main, "[data-gop]") {
        let id = id.to_string();
        let b = b.clone();
        dom::on_click0(&b.clone(), move || {
            let act = dom::data(&b, "gop");
            let id2 = id.clone();
            if act == "abort"{
                ui_kit::confirm_box_opts(
                    &gl("中止当前 Git 操作并回到操作前状态？", "Abort the current Git operation?"),
                    true,
                    Some(&gl("中止", "Abort")),
                    None,
                    move |ok| {
                        if !ok {
                            return;
                        }
                        let msg = gl("已中止操作", "Operation aborted");
                        sp_git_run(&id2, "/git/operation/abort", json!({}), Some(msg), None);
                    },
                );
            } else {
                let msg = gl("操作继续完成", "Operation continued");
                sp_git_run(&id, &format!("/git/operation/{act}"), json!({}), Some(msg), None);
            }
        });
    }
    for b in dom::qsa_in(&main, "[data-gres]") {
        let id = id.to_string();
        let b = b.clone();
        dom::on_click0(&b.clone(), move || {
            let p = dom::data(&b, "path");
            let side = dom::data(&b, "gres");
            let msg = gl("冲突已处理", "Resolution recorded");
            sp_git_run(
                &id,
                "/git/resolve",
                json!({ "path": p, "side": side }),
                Some(msg),
                None,
            );
        });
    }
    for b in dom::qsa_in(&main, "[data-gall]") {
        let id = id.to_string();
        let b = b.clone();
        dom::on_click0(&b.clone(), move || {
            let act = dom::data(&b, "gall");
            let (path, msg) = if act == "stage"{
                ("/git/stage-all", gl("已全部暂存", "All staged"))
            } else {
                ("/git/unstage-all", gl("已全部取消暂存", "All unstaged"))
            };
            sp_git_run(&id, path, json!({}), Some(msg), None);
        });
    }
    for row in dom::qsa_in(&main, ".gfile") {
        let id = id.to_string();
        let row = row.clone();
        dom::listen_click(&row.clone(), move |ev| {
            if let Some(t) = dom::target_el(&ev) {
                if dom::closest(&t, "button,input").is_some() {
                    return;
                }
            }
            sp_git_open_diff(&id, dom::data(&row, "gopen"));
        });
    }
    for b in dom::qsa_in(&main, "button[data-gopen]") {
        let id = id.to_string();
        let b = b.clone();
        dom::on_click(&b.clone(), move |ev| {
            dom::stop(&ev);
            sp_git_open_diff(&id, dom::data(&b, "gopen"));
        });
    }
    for c in dom::qsa_in(&main, ".gpick") {
        let id = id.to_string();
        let c = c.clone();
        dom::on_event(&c.clone(), "change", move |ev| {
            dom::stop(&ev);
            let p = dom::data(&c, "gpick");
            let checked = dom::checked(&c);
            mut_st(&id, |st| {
                if checked {
                    st.pick.insert(p.clone(), true);
                } else {
                    st.pick.remove(&p);
                }
            });
            if let Some(row) = dom::closest(&c, ".gfile") {
                dom::cls(&row, "picked", checked);
            }
            sync_composer(&id);
        });
    }
    for b in dom::qsa_in(&main, "[data-gfact]") {
        let id = id.to_string();
        let b = b.clone();
        dom::on_click0(&b.clone(), move || {
            let act = dom::data(&b, "gfact");
            let p = dom::data(&b, "path");
            match act.as_str() {
                "stage"=> {
                    let msg = gl("已暂存", "Staged");
                    sp_git_run(&id, "/git/stage", json!({ "paths": [p] }), Some(msg), None);
                }
                "unstage"=> {
                    let msg = gl("已取消暂存", "Unstaged");
                    sp_git_run(&id, "/git/unstage", json!({ "paths": [p] }), Some(msg), None);
                }
                "discard"=> {
                    let untracked = dom::data(&b, "untracked") == "1";
                    sp_git_discard_path(&id, &p, untracked);
                }
                _ => {}
            }
        });
    }
}

fn file_row_html(st: &GitState, f: &Value, scope: &str) -> String {
    let (label, cls) = state_info(f);
    let path = vstr(f, "path");
    let picked = st.pick.get(&path).copied().unwrap_or(false);
    let acts = if scope == "staged"{
        format!(
            "<button class=\"gmini\" data-gfact=\"unstage\" data-scope=\"staged\" data-path=\"{}\">{}</button>",
            esc(&path),
            esc(&gl("取消暂存", "Unstage"))
        )
    } else {
        format!(
            "<button class=\"gmini pri\" data-gfact=\"stage\" data-scope=\"unstaged\" data-path=\"{}\">{}</button><button class=\"gmini danger\" data-gfact=\"discard\" data-scope=\"unstaged\" data-untracked=\"{}\" data-path=\"{}\">{}</button>",
            esc(&path),
            esc(&gl("暂存", "Stage")),
            if vbool(f, "untracked", false) { "1"} else { "0"},
            esc(&path),
            esc(&gl("丢弃", "Discard"))
        )
    };
    let orig = vstr(f, "orig");
    let orig_html = if orig.is_empty() {
        String::new()
    } else {
        format!("<span class=\"gorig\">← {}</span>", esc(&orig))
    };
    let picked_cls = if picked { " picked" } else { "" };
    let picked_check = if picked { " checked" } else { "" };
    format!(
        "<div class=\"gfile{}\" data-gopen=\"{}\" data-scope=\"{}\"><input type=\"checkbox\" class=\"gpick\" data-gpick=\"{}\"{} title=\"{}\"><span class=\"gst {}\">{}</span><span class=\"gnm\" title=\"{}\">{}</span>{}<span class=\"gacts\">{}</span></div>",
        picked_cls,
        esc(&path),
        scope,
        esc(&path),
        picked_check,
        esc(&gl("选择此文件提交", "Select for commit")),
        cls,
        esc(&label),
        esc(&path),
        esc(&path),
        orig_html,
        acts
    )
}

fn sync_composer(id: &str) {
    let Some(btn) = dom::by_id("git-commit-btn") else { return };
    let st = get_st(id);
    let files = files_of(&st);
    let staged_n = files
        .iter()
        .filter(|f| vbool(f, "staged", false) && !vbool(f, "conflicted", false))
        .count();
    let n = pick_paths(&st).len();
    let label = if n > 0 {
        gl(&format!("提交选中 ({n})"), &format!("Commit selected ({n})"))
    } else if st.add_all {
        gl("暂存全部并提交", "Stage all & commit")
    } else {
        gl(&format!("提交已暂存 ({staged_n})"), &format!("Commit staged ({staged_n})"))
    };
    dom::text(&btn, &label);
    if let Some(meta) = dom::by_id("git-commit-meta") {
        let m = if n > 0 {
            gl(&format!("已选 {n} 个文件"), &format!("{n} selected"))
        } else {
            gl(&format!("已暂存 {staged_n} 个文件"), &format!("{staged_n} staged"))
        };
        dom::text(&meta, &m);
    }
}

fn sp_git_commit(id: &str) {
    if mut_st(id, |st| st.busy) {
        return;
    }
    let msg = get_st(id).commit_msg.trim().to_string();
    if msg.is_empty() {
        ui_kit::toast(&gl("请输入提交信息", "Commit message required"));
        if let Some(ta) = dom::by_id("git-msg") {
            dom::focus(&ta);
        }
        return;
    }
    let st = get_st(id);
    let picks = pick_paths(&st);
    let staged_n = files_of(&st)
        .iter()
        .filter(|f| vbool(f, "staged", false) && !vbool(f, "conflicted", false))
        .count();
    if picks.is_empty() && !st.add_all && !st.amend && staged_n == 0 {
        ui_kit::toast(&gl("没有已暂存的更改", "Nothing staged to commit"));
        return;
    }
    let mut body = json!({
        "message": msg,
        "amend": st.amend,
        "add_all": st.add_all && picks.is_empty(),
    });
    if !picks.is_empty() {
        body["paths"] = Value::from(picks.clone());
    }
    let after: AfterCb = Rc::new(|st: &mut GitState| {
        st.commit_msg = String::new();
        st.pick = HashMap::new();
        st.amend = false;
        st.add_all = false;
    });
    sp_git_run(
        id,
        "/git/commit",
        body,
        Some(gl("提交成功", "Committed")),
        Some(after),
    );
}

fn sp_git_discard_path(id: &str, path: &str, untracked: bool) {
    let msg = if untracked {
        gl(&format!("删除未跟踪文件 {path}？"), &format!("Delete untracked file {path}?"))
    } else {
        gl(
            &format!("丢弃 {path} 的全部更改？此操作不可恢复。"),
            &format!("Discard all changes to {path}? This cannot be undone."),
        )
    };
    let id = id.to_string();
    let path = path.to_string();
    ui_kit::confirm_box_opts(&msg, true, Some(&gl("丢弃", "Discard")), None, move |ok| {
        if !ok {
            return;
        }
        let msg = gl("已丢弃更改", "Discarded");
        sp_git_run(&id, "/git/discard", json!({ "paths": [path.clone()] }), Some(msg), None);
    });
}

// ------------------------------------------------------------------ diff

fn sp_git_open_diff(id: &str, path: String) {
    mut_st(id, |st| {
        st.diff = Some(DiffView { path, seq: 0 });
        st.commit_detail = None;
        st.blame = None;
        st.view = "changes".to_string();
    });
    paint_all(id);
}

fn paint_diff(id: &str) {
    let Some(main) = dom::by_id("git-main") else { return };
    let st = get_st(id);
    let Some(d) = &st.diff else { return };
    dom::html(
        &main,
        &format!(
            "<div class=\"gdhdr\"><button class=\"gbtn\" id=\"gdiff-back\">← {}</button><span class=\"gpath\">{}</span></div><div id=\"gdiff-body\"><div class=\"spempty\">…</div></div>",
            esc(&gl("返回", "Back")),
            esc(&d.path)
        ),
    );
    if let Some(back) = dom::qs_in(&main, "#gdiff-back") {
        let id = id.to_string();
        dom::on_click0(&back, move || {
            mut_st(&id, |st| st.diff = None);
            paint_all(&id);
        });
    }
    let seq = mut_st(id, |st| {
        if let Some(d) = st.diff.as_mut() {
            d.seq += 1;
            d.seq
        } else {
            0
        }
    });
    let path = d.path.clone();
    let file = files_of(&st).into_iter().find(|x| vstr(x, "path") == path);
    let conflicted = file.as_ref().map(|f| vbool(f, "conflicted", false)).unwrap_or(false);

    let id2 = id.to_string();
    api::spawn(async move {
        let staged = api::get(&format!("/git/diff?path={}&scope=staged", qenc(&path))).await;
        let unstaged = api::get(&format!("/git/diff?path={}&scope=unstaged", qenc(&path))).await;
        let ftext = if conflicted {
            api::get(&format!("/fs/file?path={}", qenc(&path)))
                .await
                .ok()
                .and_then(|v| vget(&v, "file").get("text").cloned())
                .map(|v| to_str(&v))
                .unwrap_or_default()
        } else {
            String::new()
        };
        let cur = get_st(&id2);
        let Some(d2) = &cur.diff else { return };
        if d2.path != path || d2.seq != seq || !is_active(&id2) {
            return;
        }
        let Some(body) = dom::by_id("gdiff-body") else { return };
        if staged.is_err() && unstaged.is_err() {
            let reason = staged
                .as_ref()
                .err()
                .or_else(|| unstaged.as_ref().err())
                .cloned()
                .unwrap_or_default();
            dom::html(&body, &format!("<div class=\"gempty\">{}</div>", esc(&reason)));
            return;
        }
        let staged_diff = staged
            .as_ref()
            .ok()
            .map(|v| vget(v, "diff"))
            .unwrap_or(Value::Null);
        let unstaged_diff = unstaged
            .as_ref()
            .ok()
            .map(|v| vget(v, "diff"))
            .unwrap_or(Value::Null);
        paint_diff_body(&id2, &body, &path, file.as_ref(), &staged_diff, &unstaged_diff, &ftext);
    });
}

fn paint_diff_body(
    id: &str,
    body: &El,
    path: &str,
    file: Option<&Value>,
    staged_diff: &Value,
    unstaged_diff: &Value,
    ftext: &str,
) {
    let f = file;
    let staged_hunks = varr(staged_diff, "hunks");
    let unstaged_hunks = varr(unstaged_diff, "hunks");
    let mut h = "<div class=\"gdhdr\" style=\"margin-bottom:6px\"><div class=\"gbtns\">".to_string();
    if let Some(f) = f {
        if vbool(f, "staged", false) && !vbool(f, "conflicted", false) {
            h += &format!("<button class=\"gbtn sm\" data-gdiffact=\"unstage-file\">{}</button>", esc(&gl("取消暂存文件", "Unstage file")));
        }
        if vbool(f, "worktree", false) && !vbool(f, "conflicted", false) {
            h += &format!("<button class=\"gbtn sm\" data-gdiffact=\"stage-file\">{}</button>", esc(&gl("暂存文件", "Stage file")));
        }
        if !vbool(f, "conflicted", false) {
            h += &format!(
                "<button class=\"gbtn sm danger\" data-gdiffact=\"discard-file\">{}</button>",
                esc(&gl(if vbool(f, "untracked", false) { "删除文件"} else { "丢弃更改"},
                    if vbool(f, "untracked", false) { "Delete file"} else { "Discard changes"}))
            );
        }
        if !vbool(f, "untracked", false) && !vbool(f, "conflicted", false) {
            h += "<button class=\"gbtn sm\" data-gdiffact=\"blame\">Blame</button>";
        }
    }
    h += "</div></div>";

    let conflicted = f.map(|x| vbool(x, "conflicted", false)).unwrap_or(false);
    if conflicted {
        h += &format!(
            "<div class=\"gop\"><div class=\"gop-h\"><span>{}</span></div><div class=\"gdots\"><button class=\"gbtn sm\" data-gres=\"ours\" data-path=\"{}\">{}</button><button class=\"gbtn sm\" data-gres=\"theirs\" data-path=\"{}\">{}</button><button class=\"gbtn sm pri\" data-gres=\"stage\" data-path=\"{}\">{}</button></div></div>",
            esc(&gl("冲突文件", "Conflicted file")),
            esc(path), esc(&gl("采用 HEAD (ours)", "Take HEAD (ours)")),
            esc(path), esc(&gl("采用对方 (theirs)", "Take theirs")),
            esc(path), esc(&gl("标记已解决", "Mark resolved")),
        );
        if !ftext.is_empty() {
            h += &format!(
                "<div class=\"gsec-t\">{}</div><pre class=\"gpre\">{}</pre>",
                esc(&gl("文件内容", "File contents")),
                esc(ftext)
            );
        }
    }

    let has_staged = !staged_hunks.is_empty();
    let f_staged = f.map(|x| vbool(x, "staged", false) && !vbool(x, "conflicted", false)).unwrap_or(false);
    if has_staged || f_staged {
        let added = vnum(staged_diff, "added", 0.0) as i64;
        let removed = vnum(staged_diff, "removed", 0.0) as i64;
        let stat = if has_staged {
            format!(" · <span class=\"ga\" style=\"color:var(--diff-add)\">+{added}</span> <span style=\"color:var(--diff-del)\">−{removed}</span>")
        } else {
            String::new()
        };
        h += &format!(
            "<div class=\"gsec-t\">{}{}</div>",
            esc(&gl("已暂存（index）", "Staged (index)")),
            stat
        );
        if has_staged {
            h += &hunks_html(&staged_hunks, "staged");
        } else {
            let note = vstr(staged_diff, "note");
            let note = if note.is_empty() { gl("没有可显示的文本差异", "No textual diff") } else { note };
            h += &format!("<div class=\"gnote\">{}</div>", esc(&note));
        }
    }

    let has_unstaged = !unstaged_hunks.is_empty();
    let f_worktree = f.map(|x| vbool(x, "worktree", false) && !vbool(x, "conflicted", false)).unwrap_or(false);
    if has_unstaged || f_worktree {
        let added = vnum(unstaged_diff, "added", 0.0) as i64;
        let removed = vnum(unstaged_diff, "removed", 0.0) as i64;
        let stat = if has_unstaged {
            format!(" · <span style=\"color:var(--diff-add)\">+{added}</span> <span style=\"color:var(--diff-del)\">−{removed}</span>")
        } else {
            String::new()
        };
        h += &format!(
            "<div class=\"gsec-t\">{}{}</div>",
            esc(&gl("未暂存（工作区）", "Unstaged (work tree)")),
            stat
        );
        if has_unstaged {
            h += &hunks_html(&unstaged_hunks, "unstaged");
        } else {
            let note = vstr(unstaged_diff, "note");
            let note = if note.is_empty() { gl("没有可显示的文本差异", "No textual diff") } else { note };
            h += &format!("<div class=\"gnote\">{}</div>", esc(&note));
        }
    }

    if !h.contains("ghunk") && !conflicted && !has_staged && !has_unstaged {
        h += &format!("<div class=\"gempty\">{}</div>", esc(&gl("没有可显示的差异。", "No diff to show.")));
    }
    dom::html(body, &h);

    for b in dom::qsa_in(body, "[data-gdiffact]") {
        let id = id.to_string();
        let path = path.to_string();
        let untracked = f.map(|x| vbool(x, "untracked", false)).unwrap_or(false);
        let b = b.clone();
        dom::on_click0(&b.clone(), move || {
            let a = dom::data(&b, "gdiffact");
            match a.as_str() {
                "stage-file"=> {
                    let msg = gl("已暂存文件", "File staged");
                    sp_git_run(&id, "/git/stage", json!({ "paths": [path] }), Some(msg), None);
                }
                "unstage-file"=> {
                    let msg = gl("已取消暂存", "Unstaged");
                    sp_git_run(&id, "/git/unstage", json!({ "paths": [path] }), Some(msg), None);
                }
                "discard-file"=> sp_git_discard_path(&id, &path, untracked),
                "blame"=> {
                    mut_st(&id, |st| {
                        st.diff = None;
                        st.view = "history".to_string();
                        st.blame = Some(BlameView { path: path.clone(), seq: 0 });
                    });
                    paint_all(&id);
                }
                _ => {}
            }
        });
    }
    for b in dom::qsa_in(body, "[data-gres]") {
        let id = id.to_string();
        let b = b.clone();
        dom::on_click0(&b.clone(), move || {
            let p = dom::data(&b, "path");
            let side = dom::data(&b, "gres");
            let msg = gl("冲突已处理", "Resolution recorded");
            sp_git_run(&id, "/git/resolve", json!({ "path": p, "side": side }), Some(msg), None);
        });
    }
    for b in dom::qsa_in(body, "[data-ghunk]") {
        let id = id.to_string();
        let path = path.to_string();
        let b = b.clone();
        dom::on_click0(&b.clone(), move || {
            let idx = dom::data(&b, "idx").parse::<i64>().unwrap_or(0);
            let action = dom::data(&b, "ghunk");
            let scope = dom::data(&b, "scope");
            let id2 = id.clone();
            if action == "discard"{
                let path_c = path.clone();
                let scope_c = scope.clone();
                let action_c = action.clone();
                ui_kit::confirm_box_opts(
                    &gl("丢弃这个改动块？此操作不可恢复。", "Discard this hunk? This cannot be undone."),
                    true,
                    Some(&gl("丢弃", "Discard")),
                    None,
                    move |ok| {
                        if !ok {
                            return;
                        }
                        let msg = gl("已处理该块", "Hunk updated");
                        sp_git_run(
                            &id2,
                            "/git/hunk",
                            json!({ "path": path_c, "scope": scope_c, "hunk_index": idx, "action": action_c }),
                            Some(msg),
                            None,
                        );
                    },
                );
            } else {
                let msg = gl("已处理该块", "Hunk updated");
                sp_git_run(
                    &id,
                    "/git/hunk",
                    json!({ "path": path, "scope": scope, "hunk_index": idx, "action": action }),
                    Some(msg),
                    None,
                );
            }
        });
    }
}

fn hunks_html(hunks: &[Value], scope: &str) -> String {
    let mut out = String::new();
    for (i, hk) in hunks.iter().enumerate() {
        let btn = if scope == "staged"{
            format!(
                "<button class=\"gbtn sm\" data-ghunk=\"unstage\" data-scope=\"staged\" data-idx=\"{i}\">{}</button>",
                esc(&gl("取消暂存", "Unstage"))
            )
        } else if scope == "unstaged"{
            format!(
                "<button class=\"gbtn sm\" data-ghunk=\"stage\" data-scope=\"unstaged\" data-idx=\"{i}\">{}</button><button class=\"gbtn sm danger\" data-ghunk=\"discard\" data-scope=\"unstaged\" data-idx=\"{i}\">{}</button>",
                esc(&gl("暂存此块", "Stage hunk")),
                esc(&gl("丢弃此块", "Discard hunk"))
            )
        } else {
            String::new()
        };
        let mut lines = String::new();
        for l in varr(hk, "lines") {
            let sign = vstr(&l, "sign");
            let cls = if sign == "+"{ "p"} else if sign == "-"{ "m"} else { ""};
            lines += &format!(
                "<div class=\"gl {cls}\"><span class=\"gsg\">{}</span><span>{}</span></div>",
                esc(&sign),
                esc(&vstr(&l, "text"))
            );
        }
        out += &format!(
            "<div class=\"gblock\"><div class=\"ghunk-h\"><span class=\"ghh\" title=\"{}\">{}</span>{}</div><div class=\"glines\">{}</div></div>",
            esc(&vstr(hk, "header")),
            esc(&vstr(hk, "header")),
            if btn.is_empty() { String::new() } else { format!("<span class=\"gbtns\">{btn}</span>") },
            lines
        );
    }
    out
}

// ------------------------------------------------------------------ history / show / blame

fn paint_history(id: &str) {
    let Some(main) = dom::by_id("git-main") else { return };
    let st = get_st(id);
    let commits = &st.commits;
    let mut h = format!(
        "<div class=\"gform\"><input id=\"git-blame-path\" placeholder=\"{}\" value=\"{}\" spellcheck=\"false\"><button class=\"gbtn\" id=\"git-blame-go\">Blame</button></div>",
        esc(&gl("输入文件路径查看逐行 blame", "File path for blame")),
        esc(&st.blame_path)
    );
    h += &format!(
        "<div class=\"gsec-t\"><span>{}</span><span class=\"gcnt\">{}</span></div>",
        esc(&gl("提交历史", "History")),
        commits.len()
    );
    if commits.is_empty() {
        h += &format!("<div class=\"gempty\">{}</div>", esc(&gl("还没有提交记录。", "No commits yet.")));
    } else {
        let rows: String = commits
            .iter()
            .map(|c| {
                let hash = vstr(c, "hash");
                let short = vstr(c, "short");
                let short = if short.is_empty() { hash.chars().take(7).collect() } else { short };
                format!(
                    "<div class=\"grow gclick\" data-gcommit=\"{}\"><div class=\"gmain-txt\"><div class=\"gsubj\">{}</div><div class=\"gmeta\"><code>{}</code> · {} · {}</div></div><span class=\"gchev\">›</span></div>",
                    esc(&hash),
                    esc(&vstr(c, "subject")),
                    esc(&short),
                    esc(&vstr(c, "author")),
                    esc(&g_date(&vstr(c, "date")))
                )
            })
            .collect();
        h += &format!("<div class=\"glist\">{rows}</div>");
    }
    dom::html(&main, &h);

    if let Some(bi) = dom::qs_in(&main, "#git-blame-path") {
        let id = id.to_string();
        dom::on_input(&bi, move |v| mut_st(&id, |st| st.blame_path = v));
    }
    if let Some(bg) = dom::qs_in(&main, "#git-blame-go") {
        let id = id.to_string();
        dom::on_click0(&bg, move || {
            let p = get_st(&id).blame_path.trim().to_string();
            if p.is_empty() {
                ui_kit::toast(&gl("请输入文件路径", "File path required"));
                return;
            }
            mut_st(&id, |st| st.blame = Some(BlameView { path: p, seq: 0 }));
            paint_all(&id);
        });
    }
    for r in dom::qsa_in(&main, "[data-gcommit]") {
        let id = id.to_string();
        let r = r.clone();
        dom::on_click0(&r.clone(), move || {
            mut_st(&id, |st| st.commit_detail = Some(dom::data(&r, "gcommit")));
            paint_all(&id);
        });
    }
}

fn paint_commit_detail(id: &str) {
    let Some(main) = dom::by_id("git-main") else { return };
    let st = get_st(id);
    let Some(hash) = &st.commit_detail else { return };
    let hash = hash.clone();
    dom::html(
        &main,
        &format!(
            "<div class=\"gdhdr\"><button class=\"gbtn\" id=\"gcommit-back\">← {}</button><span class=\"gpath\">{}</span></div><div id=\"gcommit-body\"><div class=\"spempty\">…</div></div>",
            esc(&gl("返回历史", "Back to history")),
            esc(&hash.chars().take(10).collect::<String>())
        ),
    );
    if let Some(back) = dom::qs_in(&main, "#gcommit-back") {
        let id = id.to_string();
        dom::on_click0(&back, move || {
            mut_st(&id, |st| st.commit_detail = None);
            paint_all(&id);
        });
    }
    let seq = mut_st(id, |st| {
        st.cd_seq += 1;
        st.cd_seq
    });
    let id2 = id.to_string();
    api::spawn(async move {
        let res = api::get(&format!("/git/show?hash={}", qenc(&hash))).await;
        let boxx = dom::by_id("gcommit-body");
        let cur = get_st(&id2);
        if cur.commit_detail.as_deref() != Some(hash.as_str()) || cur.cd_seq != seq || !is_active(&id2) {
            return;
        }
        let Some(boxx) = boxx else { return };
        match res {
            Ok(r) => {
                let c = vget(&r, "commit");
                let subject = vstr(&c, "subject");
                let body_txt = vstr(&c, "body");
                let hash_full = vstr(&c, "hash");
                let author = vstr(&c, "author");
                let date = g_date(&vstr(&c, "date"));
                let mut h = format!(
                    "<div class=\"gdetail\"><div class=\"gdhdr\" style=\"margin-bottom:4px\"><span class=\"gpath\" style=\"font-weight:600\">{}</span><span class=\"gbtns\"><button class=\"gbtn sm\" id=\"gcherry-btn\">Cherry-pick</button></span></div><div class=\"gmeta\"><code>{}</code> · {} · {}</div>",
                    esc(&subject),
                    esc(&hash_full),
                    esc(&author),
                    esc(&date)
                );
                let body_trim = body_txt.trim();
                if !body_trim.is_empty() && body_trim != subject.trim() {
                    h += &format!("<pre class=\"gdbody\">{}</pre>", esc(&body_txt));
                }
                h += "</div>";

                let files = varr(&c, "files");
                if !files.is_empty() {
                    h += &format!(
                        "<div class=\"gsec-t\">{} <span class=\"gcnt\">{}</span></div><div class=\"gdetail\">",
                        esc(&gl("变更文件", "Files changed")),
                        files.len()
                    );
                    for f in &files {
                        let status = vstr(f, "status");
                        let mapped = match status.as_str() {
                            "A"=> "added",
                            "D"=> "deleted",
                            "R"=> "renamed",
                            "C"=> "copied",
                            _ => "modified",
                        };
                        let info = state_info(&json!({ "state": mapped }));
                        let path = vstr(f, "path");
                        let added = vnum(f, "added", 0.0) as i64;
                        let removed = vnum(f, "removed", 0.0) as i64;
                        h += &format!(
                            "<div class=\"gfilestat\"><span class=\"gst {}\" style=\"width:15px;height:15px;border-radius:4px;display:grid;place-items:center;font:700 10px var(--sans);color:#fff;background:var(--fg2)\">{}</span><span class=\"gnm\" title=\"{}\">{}</span>{}{}</div>",
                            info.1,
                            esc(&if status.is_empty() { "M".into() } else { status }),
                            esc(&path),
                            esc(&path),
                            if added > 0 { format!("<span class=\"ga\">+{added}</span>") } else { String::new() },
                            if removed > 0 { format!("<span class=\"gd\">−{removed}</span>") } else { String::new() },
                        );
                    }
                    h += "</div>";
                }
                let hunks = varr(&c, "hunks");
                if !hunks.is_empty() {
                    h += &format!("<div class=\"gsec-t\">{}</div>{}", esc(&gl("补丁", "Patch")), hunks_html(&hunks, ""));
                } else {
                    h += &format!("<div class=\"gnote\">{}</div>", esc(&gl("该提交没有可显示的文本差异。", "No textual diff for this commit.")));
                }
                dom::html(&boxx, &h);
                if let Some(cb) = dom::qs_in(&boxx, "#gcherry-btn") {
                    let id2 = id2.clone();
                    let hash_full = hash_full.clone();
                    dom::on_click0(&cb, move || {
                        let msg = gl("已 cherry-pick", "Cherry-picked");
                        sp_git_run(&id2, "/git/cherry-pick", json!({ "hash": hash_full }), Some(msg), None);
                    });
                }
            }
            Err(e) => {
                dom::html(&boxx, &format!("<div class=\"gempty\">{}</div>", esc(&e)));
            }
        }
    });
}

fn paint_blame(id: &str) {
    let Some(main) = dom::by_id("git-main") else { return };
    let st = get_st(id);
    let Some(b) = &st.blame else { return };
    let path = b.path.clone();
    dom::html(
        &main,
        &format!(
            "<div class=\"gdhdr\"><button class=\"gbtn\" id=\"gblame-back\">← {}</button><span class=\"gpath\">{}</span></div><div id=\"gblame-body\"><div class=\"spempty\">…</div></div>",
            esc(&gl("返回", "Back")),
            esc(&path)
        ),
    );
    if let Some(back) = dom::qs_in(&main, "#gblame-back") {
        let id = id.to_string();
        dom::on_click0(&back, move || {
            mut_st(&id, |st| st.blame = None);
            paint_all(&id);
        });
    }
    let seq = mut_st(id, |st| {
        if let Some(b) = st.blame.as_mut() {
            b.seq += 1;
            b.seq
        } else {
            0
        }
    });
    let id2 = id.to_string();
    api::spawn(async move {
        let res = api::get(&format!("/git/blame?path={}", qenc(&path))).await;
        let cur = get_st(&id2);
        let Some(b2) = &cur.blame else { return };
        if b2.path != path || b2.seq != seq || !is_active(&id2) {
            return;
        }
        let Some(boxx) = dom::by_id("gblame-body") else { return };
        match res {
            Ok(r) => {
                let lines = varr(&r, "lines");
                if lines.is_empty() {
                    dom::html(&boxx, &format!("<div class=\"gempty\">{}</div>", esc(&gl("没有 blame 数据。", "No blame data."))));
                    return;
                }
                let rows: String = lines
                    .iter()
                    .map(|l| {
                        format!(
                            "<div class=\"gblame-row\"><span class=\"gln\">{}</span><span class=\"ghash\" title=\"{}\">{}</span><span class=\"gauth\" title=\"{}\">{}</span><span class=\"gtxt\">{}</span></div>",
                            esc(&vnum(l, "line", 0.0).to_string()),
                            esc(&vstr(l, "hash")),
                            esc(&vstr(l, "hash")),
                            esc(&vstr(l, "author")),
                            esc(&vstr(l, "author")),
                            esc(&vstr(l, "content"))
                        )
                    })
                    .collect();
                dom::html(&boxx, &format!("<div class=\"gblame\">{rows}</div>"));
            }
            Err(e) => {
                dom::html(&boxx, &format!("<div class=\"gempty\">{}</div>", esc(&e)));
            }
        }
    });
}

// ------------------------------------------------------------------ branches / tags

fn row_actions(html: &str) -> String {
    format!("<span class=\"gbtns\" style=\"display:flex;gap:3px;flex:none\">{html}</span>")
}

fn paint_branches(id: &str) {
    let Some(main) = dom::by_id("git-main") else { return };
    let st = get_st(id);
    let br = &st.branches;
    let local = varr(br, "local");
    let remote = varr(br, "remote");
    let tags = varr(br, "tags");
    let cur = vstr(&st.status, "branch");
    let cur = if cur.is_empty() { vstr(br, "current") } else { cur };

    let mut h = format!(
        "<div class=\"gform\"><input id=\"git-new-branch\" placeholder=\"{}\" value=\"{}\" spellcheck=\"false\"><input id=\"git-new-branch-start\" class=\"gsm\" placeholder=\"{}\" value=\"{}\" spellcheck=\"false\"><label class=\"gchk\"><input type=\"checkbox\" id=\"git-new-branch-co\"{}> {}</label><button class=\"gbtn pri\" id=\"git-branch-create\">{}</button></div>",
        esc(&gl("新分支名", "New branch name")),
        esc(&st.new_branch),
        esc(&gl("起点（默认 HEAD）", "Start (default HEAD)")),
        esc(&st.new_branch_start),
        if st.new_branch_co != Some(false) { " checked"} else { ""},
        esc(&gl("创建并切换", "Checkout")),
        esc(&gl("创建", "Create"))
    );

    h += &format!(
        "<div class=\"gsec-t\"><span>{}</span><span class=\"gcnt\">{}</span></div>",
        esc(&gl("本地分支", "Local branches")),
        local.len()
    );
    if local.is_empty() {
        h += &format!("<div class=\"gempty\">{}</div>", esc(&gl("没有本地分支。", "No local branches.")));
    } else {
        let rows: String = local
            .iter()
            .map(|b| {
                let name = vstr(b, "name");
                let is_cur = name == cur && !vbool(&st.status, "detached", false);
                let acts = if !is_cur {
                    format!(
                        "<button class=\"gbtn sm\" data-gbact=\"switch\" data-name=\"{}\">{}</button><button class=\"gbtn sm\" data-gbact=\"merge\" data-name=\"{}\">{}</button><button class=\"gbtn sm\" data-gbact=\"rebase\" data-name=\"{}\">{}</button><button class=\"gbtn sm danger\" data-gbact=\"delete\" data-name=\"{}\">{}</button>",
                        esc(&name), esc(&gl("切换", "Switch")),
                        esc(&name), esc(&gl("合并", "Merge")),
                        esc(&name), esc(&gl("变基", "Rebase")),
                        esc(&name), esc(&gl("删除", "Delete")),
                    )
                } else {
                    String::new()
                };
                let upstream = vstr(b, "upstream");
                let upstream_html = if upstream.is_empty() {
                    String::new()
                } else {
                    format!("<span class=\"gmeta\" style=\"margin:0\">{}</span>", esc(&upstream))
                };
                format!(
                    "<div class=\"grow\"><div class=\"gmain-txt\"><div style=\"display:flex;align-items:center;gap:5px;min-width:0\"><span class=\"gname\">{}</span>{}{}</div><div class=\"gmeta\"><code>{}</code> · {} · {}</div></div>{}</div>",
                    esc(&name),
                    if is_cur { format!("<span class=\"gbadge cur\">{}</span>", esc(&gl("当前", "current"))) } else { String::new() },
                    upstream_html,
                    esc(&vstr(b, "hash")),
                    esc(&g_date(&vstr(b, "date"))),
                    esc(&vstr(b, "subject")),
                    if acts.is_empty() { String::new() } else { row_actions(&acts) }
                )
            })
            .collect();
        h += &format!("<div class=\"glist\">{rows}</div>");
    }

    if !remote.is_empty() {
        h += &format!(
            "<div class=\"gsec-t\"><span>{}</span><span class=\"gcnt\">{}</span></div>",
            esc(&gl("远端分支", "Remote branches")),
            remote.len()
        );
        let rows: String = remote
            .iter()
            .map(|b| {
                let name = vstr(b, "name");
                let acts = format!(
                    "<button class=\"gbtn sm\" data-gbact=\"switch\" data-name=\"{}\">{}</button><button class=\"gbtn sm\" data-gbact=\"merge\" data-name=\"{}\">{}</button>",
                    esc(&name), esc(&gl("切换", "Switch")),
                    esc(&name), esc(&gl("合并", "Merge")),
                );
                format!(
                    "<div class=\"grow\"><div class=\"gmain-txt\"><div class=\"gname\" style=\"font-weight:500\">{}</div><div class=\"gmeta\"><code>{}</code> · {} · {}</div></div>{}</div>",
                    esc(&name),
                    esc(&vstr(b, "hash")),
                    esc(&g_date(&vstr(b, "date"))),
                    esc(&vstr(b, "subject")),
                    row_actions(&acts)
                )
            })
            .collect();
        h += &format!("<div class=\"glist\">{rows}</div>");
    }

    h += &format!(
        "<div class=\"gsec-t\"><span>{}</span><span class=\"gcnt\">{}</span></div>",
        esc(&gl("标签", "Tags")),
        tags.len()
    );
    h += &format!(
        "<div class=\"gform\"><input id=\"git-new-tag\" placeholder=\"{}\" value=\"{}\" spellcheck=\"false\"><input id=\"git-new-tag-commit\" class=\"gsm\" placeholder=\"{}\" value=\"{}\" spellcheck=\"false\"><input id=\"git-new-tag-msg\" placeholder=\"{}\" value=\"{}\"><button class=\"gbtn pri\" id=\"git-tag-create\">{}</button></div>",
        esc(&gl("标签名", "Tag name")),
        esc(&st.new_tag),
        esc(&gl("提交（可选）", "Commit (optional)")),
        esc(&st.new_tag_commit),
        esc(&gl("说明（可选，填了即附注标签）", "Message (optional annotated)")),
        esc(&st.new_tag_msg),
        esc(&gl("创建标签", "Create tag"))
    );
    if tags.is_empty() {
        h += &format!("<div class=\"gnote\">{}</div>", esc(&gl("还没有标签。", "No tags yet.")));
    } else {
        let rows: String = tags
            .iter()
            .map(|t| {
                let name = vstr(t, "name");
                let subject = vstr(t, "subject");
                let subject_html = if subject.is_empty() {
                    String::new()
                } else {
                    format!(" · {}", esc(&subject))
                };
                let acts = format!(
                    "<button class=\"gbtn sm danger\" data-gtagdel=\"{}\">{}</button>",
                    esc(&name),
                    esc(&gl("删除", "Delete"))
                );
                format!(
                    "<div class=\"grow\"><div class=\"gmain-txt\"><div class=\"gname\" style=\"font-weight:500\">{}</div><div class=\"gmeta\"><code>{}</code> · {}{}</div></div>{}</div>",
                    esc(&name),
                    esc(&vstr(t, "hash")),
                    esc(&g_date(&vstr(t, "date"))),
                    subject_html,
                    row_actions(&acts)
                )
            })
            .collect();
        h += &format!("<div class=\"glist\">{rows}</div>");
    }
    dom::html(&main, &h);

    let bind_in = |id: &str, key: &str| {
        if let Some(el) = dom::qs_in(&main, &format!("#{id}")) {
            let id = id.to_string();
            let key = key.to_string();
            dom::on_input(&el, move |v| mut_st(&id, |st| match key.as_str() {
                "newBranch"=> st.new_branch = v,
                "newBranchStart"=> st.new_branch_start = v,
                "newTag"=> st.new_tag = v,
                "newTagCommit"=> st.new_tag_commit = v,
                "newTagMsg"=> st.new_tag_msg = v,
                _ => {}
            }));
        }
    };
    bind_in("git-new-branch", "newBranch");
    bind_in("git-new-branch-start", "newBranchStart");
    bind_in("git-new-tag", "newTag");
    bind_in("git-new-tag-commit", "newTagCommit");
    bind_in("git-new-tag-msg", "newTagMsg");

    if let Some(co) = dom::qs_in(&main, "#git-new-branch-co") {
        let id = id.to_string();
        let co = co.clone();
        dom::on_change(&co.clone(), move |_| {
            mut_st(&id, |st| st.new_branch_co = Some(dom::checked(&co)));
        });
    }
    if let Some(bc) = dom::qs_in(&main, "#git-branch-create") {
        let id = id.to_string();
        dom::on_click0(&bc, move || {
            let st = get_st(&id);
            let name = st.new_branch.trim().to_string();
            if name.is_empty() {
                ui_kit::toast(&gl("请输入分支名", "Branch name required"));
                return;
            }
            let after: AfterCb = Rc::new(|st: &mut GitState| {
                st.new_branch = String::new();
                st.new_branch_start = String::new();
            });
            sp_git_run(
                &id,
                "/git/branch/create",
                json!({
                    "name": name.clone(),
                    "start": st.new_branch_start.trim(),
                    "checkout": st.new_branch_co != Some(false)
                }),
                Some(gl("已创建分支", "Branch created")),
                Some(after),
            );
        });
    }
    for b in dom::qsa_in(&main, "[data-gbact]") {
        let id = id.to_string();
        let b = b.clone();
        dom::on_click0(&b.clone(), move || {
            let act = dom::data(&b, "gbact");
            let name = dom::data(&b, "name");
            match act.as_str() {
                "switch"=> {
                    let msg = gl("已切换分支", "Switched branch");
                    sp_git_run(&id, "/git/branch/switch", json!({ "name": name.clone() }), Some(msg), None);
                }
                "merge"=> {
                    let msg = gl("合并完成", "Merged");
                    sp_git_run(&id, "/git/merge", json!({ "target": name }), Some(msg), None);
                }
                "rebase"=> {
                    let id2 = id.clone();
                    let name2 = name.clone();
                    ui_kit::confirm_box_opts(
                        &gl(
                            &format!("将当前分支变基到 {name}？会重写当前分支的历史。"),
                            &format!("Rebase current branch onto {name}? This rewrites history."),
                        ),
                        false,
                        Some(&gl("变基", "Rebase")),
                        None,
                        move |ok| {
                            if !ok {
                                return;
                            }
                            let msg = gl("变基完成", "Rebased");
                            sp_git_run(&id2, "/git/rebase", json!({ "target": name2 }), Some(msg), None);
                        },
                    );
                }
                "delete"=> sp_git_delete_branch(&id, &name),
                _ => {}
            }
        });
    }
    if let Some(tc) = dom::qs_in(&main, "#git-tag-create") {
        let id = id.to_string();
        dom::on_click0(&tc, move || {
            let st = get_st(&id);
            let name = st.new_tag.trim().to_string();
            if name.is_empty() {
                ui_kit::toast(&gl("请输入标签名", "Tag name required"));
                return;
            }
            let after: AfterCb = Rc::new(|st: &mut GitState| {
                st.new_tag = String::new();
                st.new_tag_commit = String::new();
                st.new_tag_msg = String::new();
            });
            sp_git_run(
                &id,
                "/git/tag/create",
                json!({
                    "name": name.clone(),
                    "commit": st.new_tag_commit.trim(),
                    "message": st.new_tag_msg.trim()
                }),
                Some(gl("已创建标签", "Tag created")),
                Some(after),
            );
        });
    }
    for b in dom::qsa_in(&main, "[data-gtagdel]") {
        let id = id.to_string();
        let b = b.clone();
        dom::on_click0(&b.clone(), move || {
            let name = dom::data(&b, "gtagdel");
            let id2 = id.clone();
            let name2 = name.clone();
            ui_kit::confirm_box_opts(
                &gl(&format!("删除标签 {name}？"), &format!("Delete tag {name}?")),
                true,
                Some(&gl("删除", "Delete")),
                None,
                move |ok| {
                    if !ok {
                        return;
                    }
                    let msg = gl("已删除标签", "Tag deleted");
                    sp_git_run(&id2, "/git/tag/delete", json!({ "name": name2 }), Some(msg), None);
                },
            );
        });
    }
}

fn sp_git_delete_branch(id: &str, name: &str) {
    let id = id.to_string();
    let name = name.to_string();
    ui_kit::confirm_box_opts(
        &gl(&format!("删除分支 {name}？"), &format!("Delete branch {name}?")),
        true,
        Some(&gl("删除", "Delete")),
        None,
        move |ok| {
            if !ok {
                return;
            }
            let id_c = id.clone();
            let name_c = name.clone();
            api::spawn(async move {
                let body = json!({ "name": name_c, "force": false });
                match api::req("POST", "/git/branch/delete", Some(body), 180_000).await {
                    Ok(_) => {
                        mut_st(&id_c, |st| {
                            st.notice = Some(Notice { ok: true, text: gl(&format!("已删除分支 {name_c}"), &format!("Deleted branch {name_c}")) });
                        });
                        ui_kit::toast(&gl("已删除分支", "Branch deleted"));
                    }
                    Err(e) => {
                        let msg = e;
                        let force = regex_branch_not_merged(&msg);
                        if force {
                            let id2 = id_c.clone();
                            let name2 = name_c.clone();
                            ui_kit::confirm_box_opts(
                                &gl(
                                    &format!("分支 {name_c} 尚未完全合并，仍要强制删除？"),
                                    &format!("Branch {name_c} is not fully merged. Force delete?"),
                                ),
                                true,
                                Some(&gl("强制删除", "Force delete")),
                                None,
                                move |ok2| {
                                    if !ok2 {
                                        return;
                                    }
                                    let id3 = id2.clone();
                                    let name3 = name2.clone();
                                    api::spawn(async move {
                                        let body = json!({ "name": name3, "force": true });
                                        match api::req("POST", "/git/branch/delete", Some(body), 180_000).await {
                                            Ok(_) => {
                                                mut_st(&id3, |st| {
                                                    st.notice = Some(Notice { ok: true, text: gl(&format!("已强制删除分支 {name3}"), &format!("Force-deleted branch {name3}")) });
                                                });
                                                ui_kit::toast(&gl("已删除分支", "Branch deleted"));
                                            }
                                            Err(e2) => {
                                                mut_st(&id3, |st| {
                                                    st.notice = Some(Notice { ok: false, text: e2.clone() });
                                                });
                                                ui_kit::toast(&e2);
                                            }
                                        }
                                        sp_git_refresh(&id3).await;
                                    });
                                },
                            );
                        } else {
                            mut_st(&id_c, |st| st.notice = Some(Notice { ok: false, text: msg.clone() }));
                            ui_kit::toast(&msg);
                        }
                    }
                }
                sp_git_refresh(&id_c).await;
            });
        },
    );
}

fn regex_branch_not_merged(msg: &str) -> bool {
    let lower = msg.to_lowercase();
    lower.contains("not fully merged") || lower.contains("is not fully merged")
}

// ------------------------------------------------------------------ remotes

fn paint_remotes(id: &str) {
    let Some(main) = dom::by_id("git-main") else { return };
    let st = get_st(id);
    let remotes = &st.remotes;
    let mut h = format!(
        "<div class=\"gform\"><input id=\"git-remote-name\" class=\"gsm\" placeholder=\"{}\" value=\"{}\" spellcheck=\"false\"><input id=\"git-remote-url\" placeholder=\"{}\" value=\"{}\" spellcheck=\"false\"><button class=\"gbtn pri\" id=\"git-remote-add\">{}</button></div>",
        esc(&gl("远端名（如 origin）", "Remote name")),
        esc(&st.new_remote_name),
        esc(&gl("仓库 URL（https://… 或 git@…）", "Repository URL")),
        esc(&st.new_remote_url),
        esc(&gl("添加远端", "Add remote"))
    );
    h += &format!(
        "<div class=\"gsec-t\"><span>{}</span><span class=\"gcnt\">{}</span><span class=\"gsp\"></span><button class=\"gbtn sm\" id=\"git-fetch-all\">{}</button></div>",
        esc(&gl("远端仓库", "Remotes")),
        remotes.len(),
        esc(&gl("抓取全部", "Fetch all"))
    );
    if remotes.is_empty() {
        h += &format!("<div class=\"gempty\">{}</div>", esc(&gl("尚未配置远端仓库。", "No remotes configured.")));
    } else {
        let rows: String = remotes
            .iter()
            .map(|r| {
                let name = vstr(r, "name");
                let url = vstr(r, "url");
                format!(
                    "<div class=\"grow\" style=\"align-items:flex-start;flex-direction:column;gap:5px\"><div style=\"display:flex;align-items:center;gap:6px;width:100%;min-width:0\"><span class=\"gname\" style=\"font-weight:600\">{}</span><span class=\"gmeta\" style=\"margin:0;flex:1\" title=\"{}\">{}</span></div><div class=\"gdots\"><button class=\"gbtn sm\" data-gract=\"fetch\" data-name=\"{}\">Fetch</button><button class=\"gbtn sm\" data-gract=\"pull\" data-name=\"{}\">Pull</button><button class=\"gbtn sm pri\" data-gract=\"push\" data-name=\"{}\">Push</button><button class=\"gbtn sm\" data-gract=\"tags\" data-name=\"{}\">{}</button><button class=\"gbtn sm\" data-gract=\"url\" data-name=\"{}\">{}</button><button class=\"gbtn sm danger\" data-gract=\"remove\" data-name=\"{}\">{}</button></div></div>",
                    esc(&name),
                    esc(&url),
                    esc(&url),
                    esc(&name),
                    esc(&name),
                    esc(&name),
                    esc(&name), esc(&gl("推送标签", "Push tags")),
                    esc(&name), esc(&gl("改 URL", "Set URL")),
                    esc(&name), esc(&gl("删除", "Remove"))
                )
            })
            .collect();
        h += &format!("<div class=\"glist\">{rows}</div>");
    }
    h += &format!(
        "<div class=\"gnote\">{}</div>",
        esc(&gl(
            "提示：网络操作不会弹终端凭据框，需要凭据请使用带 token 的 HTTPS 远端或系统凭据管理器。",
            "Network operations never open a terminal prompt; use a token-bearing HTTPS URL or the system credential helper."))
    );
    dom::html(&main, &h);

    if let Some(rn) = dom::qs_in(&main, "#git-remote-name") {
        let id = id.to_string();
        dom::on_input(&rn, move |v| mut_st(&id, |st| st.new_remote_name = v));
    }
    if let Some(ru) = dom::qs_in(&main, "#git-remote-url") {
        let id = id.to_string();
        dom::on_input(&ru, move |v| mut_st(&id, |st| st.new_remote_url = v));
    }
    if let Some(add) = dom::qs_in(&main, "#git-remote-add") {
        let id = id.to_string();
        dom::on_click0(&add, move || {
            let st = get_st(&id);
            let name = st.new_remote_name.trim().to_string();
            let url = st.new_remote_url.trim().to_string();
            if name.is_empty() || url.is_empty() {
                ui_kit::toast(&gl("请填写远端名和 URL", "Remote name and URL required"));
                return;
            }
            let after: AfterCb = Rc::new(|st: &mut GitState| {
                st.new_remote_name = String::new();
                st.new_remote_url = String::new();
            });
            sp_git_run(
                &id,
                "/git/remote/add",
                json!({ "name": name.clone(), "url": url }),
                Some(gl("已添加远端", "Remote added")),
                Some(after),
            );
        });
    }
    if let Some(fa) = dom::qs_in(&main, "#git-fetch-all") {
        let id = id.to_string();
        dom::on_click0(&fa, move || {
            sp_git_run(&id, "/git/fetch", json!({ "remote": ""}), Some(gl("抓取完成", "Fetched")), None);
        });
    }
    for b in dom::qsa_in(&main, "[data-gract]") {
        let id = id.to_string();
        let b = b.clone();
        dom::on_click0(&b.clone(), move || {
            let act = dom::data(&b, "gract");
            let name = dom::data(&b, "name");
            let st = get_st(&id);
            let s = &st.status;
            let upstream = vstr(s, "upstream");
            match act.as_str() {
                "fetch"=> {
                    let msg = gl("抓取完成", "Fetched");
                    sp_git_run(&id, "/git/fetch", json!({ "remote": name.clone() }), Some(msg), None);
                }
                "pull"=> {
                    let body = if upstream.starts_with(&format!("{name}/")) {
                        json!({})
                    } else {
                        json!({ "remote": name.clone(), "branch": vstr(s, "branch") })
                    };
                    let msg = gl("拉取完成", "Pulled");
                    sp_git_run(&id, "/git/pull", body, Some(msg), None);
                }
                "push"=> {
                    let body = if upstream.starts_with(&format!("{name}/")) {
                        json!({ "remote": name.clone(), "branch": vstr(s, "branch") })
                    } else {
                        json!({ "remote": name.clone(), "branch": vstr(s, "branch"), "set_upstream": upstream.is_empty() })
                    };
                    let msg = gl("推送完成", "Pushed");
                    sp_git_run(&id, "/git/push", body, Some(msg), None);
                }
                "tags"=> {
                    let id2 = id.clone();
                    let name2 = name.clone();
                    ui_kit::confirm_box_opts(
                        &gl(&format!("将本地标签推送到 {name}？"), &format!("Push local tags to {name}?")),
                        false,
                        Some(&gl("推送标签", "Push tags")),
                        None,
                        move |ok| {
                            if !ok {
                                return;
                            }
                            let msg = gl("标签已推送", "Tags pushed");
                            sp_git_run(&id2, "/git/push", json!({ "remote": name2, "tags": true }), Some(msg), None);
                        },
                    );
                }
                "url"=> {
                    let cur = st.remotes.iter().find(|x| vstr(x, "name") == name);
                    let cur_url = cur.map(|r| vstr(r, "url")).unwrap_or_default();
                    let id2 = id.clone();
                    let name2 = name.clone();
                    ui_kit::prompt_box(
                        &gl(&format!("修改远端 {name} 的 URL"), &format!("Set URL for remote {name}")),
                        Some(&cur_url),
                        Some("https://…"),
                        None,
                        move |v| {
                            let Some(v) = v else { return };
                            let msg = gl("已修改远端 URL", "Remote URL updated");
                            sp_git_run(&id2, "/git/remote/set-url", json!({ "name": name2, "url": v.trim() }), Some(msg), None);
                        },
                    );
                }
                "remove"=> {
                    let id2 = id.clone();
                    let name2 = name.clone();
                    ui_kit::confirm_box_opts(
                        &gl(
                            &format!("删除远端 {name}？不会删除远程服务器上的仓库。"),
                            &format!("Remove remote {name}? The server repository is untouched."),
                        ),
                        true,
                        Some(&gl("删除", "Remove")),
                        None,
                        move |ok| {
                            if !ok {
                                return;
                            }
                            let msg = gl("已删除远端", "Remote removed");
                            sp_git_run(&id2, "/git/remote/remove", json!({ "name": name2 }), Some(msg), None);
                        },
                    );
                }
                _ => {}
            }
        });
    }
}

// ------------------------------------------------------------------ stash

fn paint_stash(id: &str) {
    let Some(main) = dom::by_id("git-main") else { return };
    let st = get_st(id);
    let stashes = &st.stashes;
    let mut h = format!(
        "<div class=\"gform\"><input id=\"git-stash-msg\" placeholder=\"{}\" value=\"{}\"><label class=\"gchk\"><input type=\"checkbox\" id=\"git-stash-u\"{}> {}</label><button class=\"gbtn pri\" id=\"git-stash-push\">{}</button></div>",
        esc(&gl("贮藏说明（可选）", "Stash message (optional)")),
        esc(&st.stash_msg),
        if st.stash_untracked { " checked"} else { ""},
        esc(&gl("包含未跟踪文件", "Include untracked")),
        esc(&gl("贮藏当前更改", "Stash changes"))
    );
    h += &format!(
        "<div class=\"gsec-t\"><span>{}</span><span class=\"gcnt\">{}</span></div>",
        esc(&gl("贮藏列表", "Stashes")),
        stashes.len()
    );
    if stashes.is_empty() {
        h += &format!("<div class=\"gempty\">{}</div>", esc(&gl("没有贮藏记录。", "No stashes.")));
    } else {
        let rows: String = stashes
            .iter()
            .map(|s| {
                let reference = vstr(s, "reference");
                let idx = vnum(s, "index", 0.0) as i64;
                let acts = row_actions(&format!(
                    "<button class=\"gbtn sm\" data-gstash=\"apply\" data-idx=\"{idx}\">Apply</button><button class=\"gbtn sm pri\" data-gstash=\"pop\" data-idx=\"{idx}\">Pop</button><button class=\"gbtn sm danger\" data-gstash=\"drop\" data-idx=\"{idx}\">{}</button>",
                    esc(&gl("删除", "Drop"))
                ));
                format!(
                    "<div class=\"grow\"><div class=\"gmain-txt\"><div class=\"gsubj\">{}</div><div class=\"gmeta\"><code>{}</code> · {}</div></div>{}</div>",
                    esc(&vstr(s, "subject")),
                    esc(&reference),
                    esc(&g_date(&vstr(s, "date"))),
                    acts
                )
            })
            .collect();
        h += &format!("<div class=\"glist\">{rows}</div>");
    }
    dom::html(&main, &h);

    if let Some(sm) = dom::qs_in(&main, "#git-stash-msg") {
        let id = id.to_string();
        dom::on_input(&sm, move |v| mut_st(&id, |st| st.stash_msg = v));
    }
    if let Some(su) = dom::qs_in(&main, "#git-stash-u") {
        let id = id.to_string();
        let su = su.clone();
        dom::on_change(&su.clone(), move |_| mut_st(&id, |st| st.stash_untracked = dom::checked(&su)));
    }
    if let Some(spb) = dom::qs_in(&main, "#git-stash-push") {
        let id = id.to_string();
        dom::on_click0(&spb, move || {
            let after: AfterCb = Rc::new(|st: &mut GitState| st.stash_msg = String::new());
            sp_git_run(
                &id,
                "/git/stash/push",
                json!({
                    "message": get_st(&id).stash_msg.trim(),
                    "include_untracked": get_st(&id).stash_untracked
                }),
                Some(gl("已贮藏", "Stashed")),
                Some(after),
            );
        });
    }
    for b in dom::qsa_in(&main, "[data-gstash]") {
        let id = id.to_string();
        let b = b.clone();
        dom::on_click0(&b.clone(), move || {
            let act = dom::data(&b, "gstash");
            let idx = dom::data(&b, "idx").parse::<i64>().unwrap_or(0);
            let id2 = id.clone();
            if act == "drop"{
                ui_kit::confirm_box_opts(
                    &gl("删除这条贮藏？此操作不可恢复。", "Drop this stash? This cannot be undone."),
                    true,
                    Some(&gl("删除", "Drop")),
                    None,
                    move |ok| {
                        if !ok {
                            return;
                        }
                        let msg = gl("已删除贮藏", "Stash dropped");
                        sp_git_run(&id2, "/git/stash/drop", json!({ "index": idx }), Some(msg), None);
                    },
                );
            } else {
                let msg = match act.as_str() {
                    "apply"=> gl("已应用贮藏", "Stash applied"),
                    "pop"=> gl("已弹出贮藏", "Stash popped"),
                    _ => gl("已删除贮藏", "Stash dropped"),
                };
                sp_git_run(&id, &format!("/git/stash/{act}"), json!({ "index": idx }), Some(msg), None);
            }
        });
    }
}

// ------------------------------------------------------------------ worktrees

fn paint_worktrees(id: &str) {
    let Some(main) = dom::by_id("git-main") else { return };
    let st = get_st(id);
    let wts = &st.worktrees;
    let mut h = format!(
        "<div class=\"gform\"><input id=\"git-wt-name\" class=\"gsm\" placeholder=\"{}\" value=\"{}\" spellcheck=\"false\"><input id=\"git-wt-branch\" placeholder=\"{}\" value=\"{}\" spellcheck=\"false\"><button class=\"gbtn pri\" id=\"git-wt-add\">{}</button></div>",
        esc(&gl("工作树名称", "Worktree name")),
        esc(&st.new_wt_name),
        esc(&gl("新分支名（默认同名）", "New branch (default same)")),
        esc(&st.new_wt_branch),
        esc(&gl("新增工作树", "Add worktree"))
    );
    h += &format!(
        "<div class=\"gsec-t\"><span>{}</span><span class=\"gcnt\">{}</span></div>",
        esc(&gl("工作树", "Worktrees")),
        wts.len()
    );
    if wts.is_empty() {
        h += &format!("<div class=\"gempty\">{}</div>", esc(&gl("没有工作树信息。", "No worktree data.")));
    } else {
        let root = vstr(&st.status, "root").replace('\\', "/");
        let root = root.trim_end_matches('/');
        let rows: String = wts
            .iter()
            .map(|w| {
                let path_n = vstr(w, "path").replace('\\', "/");
                let nm = if !root.is_empty() && path_n.starts_with(&format!("{root}/")) {
                    path_n[root.len() + 1..].to_string()
                } else {
                    path_n[path_n.rfind('/').map(|i| i + 1).unwrap_or(0)..].to_string()
                };
                let mut badges = String::new();
                if vbool(w, "is_main", false) {
                    badges += &format!("<span class=\"gbadge cur\">{}</span>", esc(&gl("主工作树", "main")));
                }
                let branch = vstr(w, "branch");
                if !branch.is_empty() {
                    badges += &format!("<span class=\"gbadge\">{}</span>", esc(&branch));
                }
                if vbool(w, "detached", false) {
                    badges += "<span class=\"gbadge warn\">detached</span>";
                }
                if vbool(w, "locked", false) {
                    badges += &format!("<span class=\"gbadge warn\">{}</span>", esc(&gl("已锁定", "locked")));
                }
                let acts = if vbool(w, "is_main", false) {
                    String::new()
                } else {
                    row_actions(&format!(
                        "<button class=\"gbtn sm danger\" data-gwtdel=\"{}\">{}</button>",
                        esc(&nm),
                        esc(&gl("移除", "Remove"))
                    ))
                };
                format!(
                    "<div class=\"grow\" style=\"align-items:flex-start\"><div class=\"gmain-txt\"><div style=\"display:flex;align-items:center;gap:5px;flex-wrap:wrap\">{badges}</div><div class=\"gmeta\" style=\"white-space:normal;word-break:break-all\">{} · <code>{}</code></div></div>{acts}</div>",
                    esc(&path_n),
                    esc(&vstr(w, "head")),
                )
            })
            .collect();
        h += &format!("<div class=\"glist\">{rows}</div>");
    }
    h += &format!(
        "<div class=\"gnote\">{}</div>",
        esc(&gl(
            "新增的工作树落在仓库根目录下的同名文件夹，并创建对应分支。移除不会强制丢弃未提交修改。",
            "New worktrees are created under the repository root with a matching branch. Removal refuses dirty worktrees."))
    );
    dom::html(&main, &h);

    if let Some(wn) = dom::qs_in(&main, "#git-wt-name") {
        let id = id.to_string();
        dom::on_input(&wn, move |v| mut_st(&id, |st| st.new_wt_name = v));
    }
    if let Some(wb) = dom::qs_in(&main, "#git-wt-branch") {
        let id = id.to_string();
        dom::on_input(&wb, move |v| mut_st(&id, |st| st.new_wt_branch = v));
    }
    if let Some(wa) = dom::qs_in(&main, "#git-wt-add") {
        let id = id.to_string();
        dom::on_click0(&wa, move || {
            let st = get_st(&id);
            let name = st.new_wt_name.trim().to_string();
            if name.is_empty() {
                ui_kit::toast(&gl("请输入工作树名称", "Worktree name required"));
                return;
            }
            let after: AfterCb = Rc::new(|st: &mut GitState| {
                st.new_wt_name = String::new();
                st.new_wt_branch = String::new();
            });
            sp_git_run(
                &id,
                "/git/worktree/add",
                json!({ "name": name.clone(), "branch": st.new_wt_branch.trim() }),
                Some(gl("已新增工作树", "Worktree added")),
                Some(after),
            );
        });
    }
    for b in dom::qsa_in(&main, "[data-gwtdel]") {
        let id = id.to_string();
        let b = b.clone();
        dom::on_click0(&b.clone(), move || {
            let name = dom::data(&b, "gwtdel");
            let id2 = id.clone();
            let name2 = name.clone();
            ui_kit::confirm_box_opts(
                &gl(&format!("移除工作树 {name}？"), &format!("Remove worktree {name}?")),
                true,
                Some(&gl("移除", "Remove")),
                None,
                move |ok| {
                    if !ok {
                        return;
                    }
                    let msg = gl("已移除工作树", "Worktree removed");
                    sp_git_run(&id2, "/git/worktree/remove", json!({ "name": name2 }), Some(msg), None);
                },
            );
        });
    }
}
