//! Git management REST API (status/diff live in `files.rs` for compatibility).
//!
//! Every mutating endpoint owns path/revision validation in `crate::git`; these
//! handlers only decode JSON, resolve the workspace, and map domain errors.

use crate::server::routes::files::{workspace_root, ws_error};
use crate::server::*;
use serde::Deserialize;

fn ok_action(ws: &std::path::Path) -> Response {
    Json(json!({"ok": true, "operation": crate::git::operation_state(ws)})).into_response()
}

fn out_response(out: crate::git::CommandOutput) -> Response {
    Json(out).into_response()
}

// ------------------------------------------------------------------ lists

/// GET /api/git/branches
pub(crate) async fn git_branches(State(state): State<SharedState>) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::branches(&ws) {
        Ok(b) => Json(json!({"branches": b})).into_response(),
        Err(e) => ws_error(&e),
    }
}

/// GET /api/git/log?limit=50
pub(crate) async fn git_log(
    State(state): State<SharedState>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let ws = workspace_root(&state).await;
    let limit = q
        .get("limit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(60);
    match crate::git::recent_commits(&ws, limit) {
        Ok(commits) => Json(json!({"commits": commits})).into_response(),
        Err(e) => ws_error(&e),
    }
}

/// GET /api/git/show?hash=<rev>
pub(crate) async fn git_show(
    State(state): State<SharedState>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let ws = workspace_root(&state).await;
    let hash = q.get("hash").cloned().unwrap_or_default();
    match crate::git::commit_detail(&ws, &hash) {
        Ok(c) => Json(json!({"commit": c})).into_response(),
        Err(e) => ws_error(&e),
    }
}

/// GET /api/git/blame?path=<rel>
pub(crate) async fn git_blame(
    State(state): State<SharedState>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let ws = workspace_root(&state).await;
    let path = q.get("path").cloned().unwrap_or_default();
    match crate::git::blame(&ws, &path) {
        Ok(lines) => Json(json!({"lines": lines})).into_response(),
        Err(e) => ws_error(&e),
    }
}

/// GET /api/git/remotes
pub(crate) async fn git_remotes(State(state): State<SharedState>) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::remotes(&ws) {
        Ok(remotes) => Json(json!({"remotes": remotes})).into_response(),
        Err(e) => ws_error(&e),
    }
}

/// GET /api/git/tags
pub(crate) async fn git_tags(State(state): State<SharedState>) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::tag_list(&ws) {
        Ok(tags) => Json(json!({"tags": tags})).into_response(),
        Err(e) => ws_error(&e),
    }
}

/// GET /api/git/stash
pub(crate) async fn git_stash_list(State(state): State<SharedState>) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::stash_list(&ws) {
        Ok(stashes) => Json(json!({"stashes": stashes})).into_response(),
        Err(e) => ws_error(&e),
    }
}

/// GET /api/git/worktrees
pub(crate) async fn git_worktrees(State(state): State<SharedState>) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::worktree_list(&ws) {
        Ok(worktrees) => Json(json!({"worktrees": worktrees})).into_response(),
        Err(e) => ws_error(&e),
    }
}

/// POST /api/git/init
pub(crate) async fn git_init_api(State(state): State<SharedState>) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::init_repo(&ws) {
        Ok(()) => ok_action(&ws),
        Err(e) => ws_error(&e),
    }
}

// ------------------------------------------------------------------ staging

#[derive(Deserialize)]
pub(crate) struct PathsReq {
    #[serde(default)]
    paths: Vec<String>,
}

/// POST /api/git/stage {paths}
pub(crate) async fn git_stage(
    State(state): State<SharedState>,
    Json(req): Json<PathsReq>,
) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::stage_paths(&ws, &req.paths) {
        Ok(()) => ok_action(&ws),
        Err(e) => ws_error(&e),
    }
}

/// POST /api/git/unstage {paths}
pub(crate) async fn git_unstage(
    State(state): State<SharedState>,
    Json(req): Json<PathsReq>,
) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::unstage_paths(&ws, &req.paths) {
        Ok(()) => ok_action(&ws),
        Err(e) => ws_error(&e),
    }
}

/// POST /api/git/discard {paths}
pub(crate) async fn git_discard(
    State(state): State<SharedState>,
    Json(req): Json<PathsReq>,
) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::discard_paths(&ws, &req.paths) {
        Ok(()) => ok_action(&ws),
        Err(e) => ws_error(&e),
    }
}

/// POST /api/git/stage-all
pub(crate) async fn git_stage_all(State(state): State<SharedState>) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::stage_all(&ws) {
        Ok(()) => ok_action(&ws),
        Err(e) => ws_error(&e),
    }
}

/// POST /api/git/unstage-all
pub(crate) async fn git_unstage_all(State(state): State<SharedState>) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::unstage_all(&ws) {
        Ok(()) => ok_action(&ws),
        Err(e) => ws_error(&e),
    }
}

#[derive(Deserialize)]
pub(crate) struct DiscardAllReq {
    #[serde(default)]
    include_untracked: bool,
}

/// POST /api/git/discard-all {include_untracked}
pub(crate) async fn git_discard_all(
    State(state): State<SharedState>,
    Json(req): Json<DiscardAllReq>,
) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::discard_all(&ws, req.include_untracked) {
        Ok(()) => ok_action(&ws),
        Err(e) => ws_error(&e),
    }
}

#[derive(Deserialize)]
pub(crate) struct HunkReq {
    path: String,
    #[serde(default)]
    scope: String,
    #[serde(default)]
    hunk_index: usize,
    action: String,
}

/// POST /api/git/hunk {path, scope, hunk_index, action}
pub(crate) async fn git_hunk(
    State(state): State<SharedState>,
    Json(req): Json<HunkReq>,
) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::hunk_action(
        &ws,
        &req.path,
        &req.scope,
        req.hunk_index,
        &req.action,
    ) {
        Ok(()) => ok_action(&ws),
        Err(e) => ws_error(&e),
    }
}

#[derive(Deserialize)]
pub(crate) struct CommitReq {
    message: String,
    #[serde(default)]
    amend: bool,
    #[serde(default)]
    add_all: bool,
    #[serde(default)]
    paths: Vec<String>,
}

/// POST /api/git/commit {message, amend?, add_all?, paths?}
pub(crate) async fn git_commit_http(
    State(state): State<SharedState>,
    Json(req): Json<CommitReq>,
) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::commit(&ws, &req.message, req.amend, req.add_all, &req.paths) {
        Ok(r) => Json(json!({"ok": true, "result": r})).into_response(),
        Err(e) => ws_error(&e),
    }
}

// ------------------------------------------------------------------ branches

#[derive(Deserialize)]
pub(crate) struct BranchCreateReq {
    name: String,
    #[serde(default)]
    start: String,
    #[serde(default)]
    checkout: bool,
}

/// POST /api/git/branch/create {name, start?, checkout?}
pub(crate) async fn git_branch_create(
    State(state): State<SharedState>,
    Json(req): Json<BranchCreateReq>,
) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::create_branch(&ws, &req.name, &req.start, req.checkout) {
        Ok(()) => ok_action(&ws),
        Err(e) => ws_error(&e),
    }
}

#[derive(Deserialize)]
pub(crate) struct BranchSwitchReq {
    name: String,
}

/// POST /api/git/branch/switch {name}
pub(crate) async fn git_branch_switch(
    State(state): State<SharedState>,
    Json(req): Json<BranchSwitchReq>,
) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::switch_branch(&ws, &req.name) {
        Ok(()) => ok_action(&ws),
        Err(e) => ws_error(&e),
    }
}

#[derive(Deserialize)]
pub(crate) struct BranchDeleteReq {
    name: String,
    #[serde(default)]
    force: bool,
}

/// POST /api/git/branch/delete {name, force?}
pub(crate) async fn git_branch_delete(
    State(state): State<SharedState>,
    Json(req): Json<BranchDeleteReq>,
) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::delete_branch(&ws, &req.name, req.force) {
        Ok(()) => ok_action(&ws),
        Err(e) => ws_error(&e),
    }
}

#[derive(Deserialize)]
pub(crate) struct TargetReq {
    target: String,
}

/// POST /api/git/merge {target}
pub(crate) async fn git_merge(
    State(state): State<SharedState>,
    Json(req): Json<TargetReq>,
) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::merge_branch(&ws, &req.target) {
        Ok(out) => out_response(out),
        Err(e) => ws_error(&e),
    }
}

/// POST /api/git/rebase {target}
pub(crate) async fn git_rebase(
    State(state): State<SharedState>,
    Json(req): Json<TargetReq>,
) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::rebase_branch(&ws, &req.target) {
        Ok(out) => out_response(out),
        Err(e) => ws_error(&e),
    }
}

#[derive(Deserialize)]
pub(crate) struct CherryReq {
    hash: String,
}

/// POST /api/git/cherry-pick {hash}
pub(crate) async fn git_cherry_pick(
    State(state): State<SharedState>,
    Json(req): Json<CherryReq>,
) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::cherry_pick(&ws, &req.hash) {
        Ok(out) => out_response(out),
        Err(e) => ws_error(&e),
    }
}

/// POST /api/git/operation/continue
pub(crate) async fn git_op_continue(State(state): State<SharedState>) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::operation_continue(&ws) {
        Ok(out) => out_response(out),
        Err(e) => ws_error(&e),
    }
}

/// POST /api/git/operation/abort
pub(crate) async fn git_op_abort(State(state): State<SharedState>) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::operation_abort(&ws) {
        Ok(out) => out_response(out),
        Err(e) => ws_error(&e),
    }
}

#[derive(Deserialize)]
pub(crate) struct ResolveReq {
    path: String,
    side: String,
}

/// POST /api/git/resolve {path, side: stage|ours|theirs}
pub(crate) async fn git_resolve(
    State(state): State<SharedState>,
    Json(req): Json<ResolveReq>,
) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::resolve_path(&ws, &req.path, &req.side) {
        Ok(()) => ok_action(&ws),
        Err(e) => ws_error(&e),
    }
}

// ------------------------------------------------------------------ remotes

#[derive(Deserialize)]
pub(crate) struct RemoteReq {
    name: String,
    #[serde(default)]
    url: String,
}

/// POST /api/git/remote/add {name, url}
pub(crate) async fn git_remote_add(
    State(state): State<SharedState>,
    Json(req): Json<RemoteReq>,
) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::remote_add(&ws, &req.name, &req.url) {
        Ok(()) => ok_action(&ws),
        Err(e) => ws_error(&e),
    }
}

#[derive(Deserialize)]
pub(crate) struct RemoteNameReq {
    name: String,
}

/// POST /api/git/remote/remove {name}
pub(crate) async fn git_remote_remove(
    State(state): State<SharedState>,
    Json(req): Json<RemoteNameReq>,
) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::remote_remove(&ws, &req.name) {
        Ok(()) => ok_action(&ws),
        Err(e) => ws_error(&e),
    }
}

/// POST /api/git/remote/set-url {name, url}
pub(crate) async fn git_remote_set_url(
    State(state): State<SharedState>,
    Json(req): Json<RemoteReq>,
) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::remote_set_url(&ws, &req.name, &req.url) {
        Ok(()) => ok_action(&ws),
        Err(e) => ws_error(&e),
    }
}

#[derive(Deserialize)]
pub(crate) struct NetworkReq {
    #[serde(default)]
    remote: String,
    #[serde(default)]
    branch: String,
    #[serde(default)]
    set_upstream: bool,
    #[serde(default)]
    tags: bool,
}

/// POST /api/git/fetch {remote?}
pub(crate) async fn git_fetch(
    State(state): State<SharedState>,
    Json(req): Json<NetworkReq>,
) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::fetch(&ws, &req.remote) {
        Ok(out) => out_response(out),
        Err(e) => ws_error(&e),
    }
}

/// POST /api/git/pull {remote?, branch?}
pub(crate) async fn git_pull(
    State(state): State<SharedState>,
    Json(req): Json<NetworkReq>,
) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::pull(&ws, &req.remote, &req.branch) {
        Ok(out) => out_response(out),
        Err(e) => ws_error(&e),
    }
}

/// POST /api/git/push {remote?, branch?, set_upstream?, tags?}
pub(crate) async fn git_push(
    State(state): State<SharedState>,
    Json(req): Json<NetworkReq>,
) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::push(
        &ws,
        &req.remote,
        &req.branch,
        req.set_upstream,
        req.tags,
    ) {
        Ok(out) => out_response(out),
        Err(e) => ws_error(&e),
    }
}

// ------------------------------------------------------------------ tags

#[derive(Deserialize)]
pub(crate) struct TagCreateReq {
    name: String,
    #[serde(default)]
    message: String,
    #[serde(default)]
    commit: String,
}

/// POST /api/git/tag/create {name, message?, commit?}
pub(crate) async fn git_tag_create(
    State(state): State<SharedState>,
    Json(req): Json<TagCreateReq>,
) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::tag_create(&ws, &req.name, &req.message, &req.commit) {
        Ok(()) => ok_action(&ws),
        Err(e) => ws_error(&e),
    }
}

#[derive(Deserialize)]
pub(crate) struct TagDeleteReq {
    name: String,
}

/// POST /api/git/tag/delete {name}
pub(crate) async fn git_tag_delete(
    State(state): State<SharedState>,
    Json(req): Json<TagDeleteReq>,
) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::tag_delete(&ws, &req.name) {
        Ok(()) => ok_action(&ws),
        Err(e) => ws_error(&e),
    }
}

// ------------------------------------------------------------------ stash

#[derive(Deserialize)]
pub(crate) struct StashPushReq {
    #[serde(default)]
    message: String,
    #[serde(default)]
    include_untracked: bool,
}

/// POST /api/git/stash/push {message?, include_untracked?}
pub(crate) async fn git_stash_push(
    State(state): State<SharedState>,
    Json(req): Json<StashPushReq>,
) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::stash_push(&ws, &req.message, req.include_untracked) {
        Ok(out) => out_response(out),
        Err(e) => ws_error(&e),
    }
}

#[derive(Deserialize)]
pub(crate) struct StashIndexReq {
    #[serde(default)]
    index: usize,
}

/// POST /api/git/stash/apply {index}
pub(crate) async fn git_stash_apply(
    State(state): State<SharedState>,
    Json(req): Json<StashIndexReq>,
) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::stash_apply(&ws, req.index, false) {
        Ok(out) => out_response(out),
        Err(e) => ws_error(&e),
    }
}

/// POST /api/git/stash/pop {index}
pub(crate) async fn git_stash_pop(
    State(state): State<SharedState>,
    Json(req): Json<StashIndexReq>,
) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::stash_apply(&ws, req.index, true) {
        Ok(out) => out_response(out),
        Err(e) => ws_error(&e),
    }
}

/// POST /api/git/stash/drop {index}
pub(crate) async fn git_stash_drop(
    State(state): State<SharedState>,
    Json(req): Json<StashIndexReq>,
) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::stash_drop(&ws, req.index) {
        Ok(out) => out_response(out),
        Err(e) => ws_error(&e),
    }
}

// ------------------------------------------------------------------ worktrees

#[derive(Deserialize)]
pub(crate) struct WorktreeAddReq {
    name: String,
    #[serde(default)]
    branch: String,
}

/// POST /api/git/worktree/add {name, branch?}
pub(crate) async fn git_worktree_add_http(
    State(state): State<SharedState>,
    Json(req): Json<WorktreeAddReq>,
) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::worktree_add(&ws, &req.name, &req.branch) {
        Ok(w) => Json(json!({"ok": true, "worktree": w})).into_response(),
        Err(e) => ws_error(&e),
    }
}

#[derive(Deserialize)]
pub(crate) struct WorktreeRemoveReq {
    name: String,
}

/// POST /api/git/worktree/remove {name}
pub(crate) async fn git_worktree_remove_http(
    State(state): State<SharedState>,
    Json(req): Json<WorktreeRemoveReq>,
) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::worktree_remove(&ws, &req.name) {
        Ok(()) => ok_action(&ws),
        Err(e) => ws_error(&e),
    }
}
