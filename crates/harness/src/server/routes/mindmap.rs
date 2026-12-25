//! 思维导图 HTTP 路由（契约 docs/design/team-mindmap.md §4.3）。
//!
//! 鉴权已由 `crate::server::auth_guard` 在路由层统一完成，这里不再各自校验 token。
//! 读写全部经过 `state.store.get_mindmaps / set_mindmaps`，并在整段读-改-写临界区
//! 持有 `state.store.mindmap_lock(&root)`；持久化模型位于 `crate::mindmap`（集成后合入）。
//!
//! # Handler 列表与路由映射（挂载于 `/api` 之下）
//!
//! | `pub(crate)` handler | 方法 + 路由 |
//! |---|---|
//! | `get_mindmaps` | `GET  /mindmaps?session=` |
//! | `create_mindmap` | `POST /mindmaps` |
//! | `get_mindmap` | `GET  /mindmaps/{id}?session=` |
//! | `update_mindmap` | `PATCH /mindmaps/{id}` |
//! | `delete_mindmap` | `DELETE /mindmaps/{id}?session=&expected_revision=` |
//! | `apply_mindmap_ops` | `POST /mindmaps/{id}/ops` |
//! | `undo_mindmap` | `POST /mindmaps/{id}/undo` |
//! | `redo_mindmap` | `POST /mindmaps/{id}/redo` |
//! | `duplicate_mindmap` | `POST /mindmaps/{id}/duplicate` |
//! | `mindmap_from_team` | `POST /mindmaps/from-team` |
//! | `mindmap_ai_edit` | `POST /mindmaps/{id}/ai` |

use crate::server::*;

// ------------------------------------------------------------------ 请求体

#[derive(Debug, Deserialize)]
pub(crate) struct MindmapCreateReq {
    session_id: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    template: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct MindmapUpdateReq {
    session_id: String,
    expected_revision: u64,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    description: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct MindmapOpsReq {
    session_id: String,
    expected_revision: u64,
    #[serde(default)]
    label: Option<String>,
    ops: Vec<crate::mindmap::MindMapOp>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct MindmapRevisionReq {
    session_id: String,
    #[serde(default)]
    expected_revision: Option<u64>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct MindmapDuplicateReq {
    session_id: String,
    #[serde(default)]
    title: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct MindmapFromTeamReq {
    session_id: String,
    #[serde(default)]
    title: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct MindmapAiReq {
    session_id: String,
    instruction: String,
    #[serde(default)]
    node_id: Option<String>,
    #[serde(default)]
    action: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct MindmapDeleteQuery {
    #[serde(default)]
    session: Option<String>,
    #[serde(default)]
    expected_revision: Option<u64>,
}

// ------------------------------------------------------------------ 本地辅助

/// 子代理名兜底：找不到 catalog 记录时沿用团队侧 `lead` 惯例。
async fn caller_name(state: &SharedState, sid: &str) -> String {
    state
        .subagents
        .catalog
        .find_by_session(sid)
        .await
        .map(|c| c.name)
        .unwrap_or_else(|| "lead".to_string())
}

/// 读取导图状态；无持久化状态时由 `ensure_state` 给一份默认空态（不落盘）。
async fn load_doc(state: &SharedState, root: &str) -> crate::mindmap::MindMapState {
    state
        .store
        .get_mindmaps(root)
        .await
        .unwrap_or_else(|| crate::mindmap::ensure_state(None))
}

/// 错误到 HTTP 响应的映射（契约 §4.3）：
/// - `NotFound` → 404；
/// - 错误文本包含 `stale revision` → 409（CAS 冲突，文案保留）；
/// - `Tool` / `Other` → 400；
/// - 其余内部错误（Provider/Permission/Config/Io/Http/Json）→ 500。
fn map_err(e: crate::HarnessError) -> Response {
    let msg = e.to_string();
    if msg.contains("stale revision") {
        return conflict(&msg);
    }
    match &e {
        crate::HarnessError::NotFound(_) => not_found(&msg),
        crate::HarnessError::Provider(_)
        | crate::HarnessError::PermissionDenied(_)
        | crate::HarnessError::Config(_)
        | crate::HarnessError::Io(_)
        | crate::HarnessError::Http(_)
        | crate::HarnessError::Json(_) => server_error(&e),
        _ => bad_request(&msg),
    }
}

fn conflict(msg: &str) -> Response {
    (StatusCode::CONFLICT, Json(json!({"error": msg}))).into_response()
}

// ------------------------------------------------------------------ 处理器

/// `GET /api/mindmaps?session=` → `{ sessionId, root, activeMapId, maps, map }`。
/// 无持久化状态时返回空列表 + `map: null`，不写盘。
pub(crate) async fn get_mindmaps(
    State(state): State<SharedState>,
    Query(q): Query<SessionQuery>,
) -> Response {
    let Some(sid) = q.session.filter(|s| !s.is_empty()) else {
        return bad_request("`session` query parameter is required");
    };
    let root = root_of(&state, &sid).await;
    let doc = load_doc(&state, &root).await;
    let summaries = crate::mindmap::list_summaries(&doc);
    let active = crate::mindmap::active_map(&doc).cloned();
    let active_id = active.as_ref().map(|m| m.id.clone());
    Json(json!({
        "sessionId": sid,
        "root": root,
        "activeMapId": active_id,
        "maps": summaries,
        "map": active,
    }))
    .into_response()
}

/// `POST /api/mindmaps` ← `{ session_id, title?, template? }` → `{ map, maps, activeMapId }`。
pub(crate) async fn create_mindmap(
    State(state): State<SharedState>,
    Json(r): Json<MindmapCreateReq>,
) -> Response {
    let root = root_of(&state, &r.session_id).await;
    let lock = state.store.mindmap_lock(&root).await;
    let _guard = lock.lock().await;
    let mut doc = load_doc(&state, &root).await;
    let author = crate::mindmap::OpAuthor::user();
    let title = r.title.as_deref().unwrap_or_default();
    let template = r.template.as_deref().unwrap_or("blank");
    let map = match crate::mindmap::create_map(&mut doc, title, template, &author) {
        Ok(m) => m,
        Err(e) => return map_err(e),
    };
    if let Err(e) = state.store.set_mindmaps(&root, Some(doc.clone())).await {
        return server_error(e);
    }
    let by_name = caller_name(&state, &r.session_id).await;
    state.hub.publish(
        &root,
        "team.mindmap",
        json!({
            "mapId": map.id,
            "revision": map.revision,
            "action": "create",
            "by": "user",
            "byName": by_name,
            "label": format!("新建导图「{}」", map.title),
        }),
    );
    let active_id = map.id.clone();
    let summaries = crate::mindmap::list_summaries(&doc);
    Json(json!({
        "map": map,
        "maps": summaries,
        "activeMapId": active_id,
    }))
    .into_response()
}

/// `GET /api/mindmaps/{id}?session=` → `{ map, maps }`；不存在 404。
pub(crate) async fn get_mindmap(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    Query(q): Query<SessionQuery>,
) -> Response {
    let Some(sid) = q.session.filter(|s| !s.is_empty()) else {
        return bad_request("`session` query parameter is required");
    };
    let root = root_of(&state, &sid).await;
    let doc = load_doc(&state, &root).await;
    let Some(map) = crate::mindmap::find_map(&doc, &id).cloned() else {
        return not_found(&format!("mindmap {id}"));
    };
    let summaries = crate::mindmap::list_summaries(&doc);
    Json(json!({ "map": map, "maps": summaries })).into_response()
}

/// `PATCH /api/mindmaps/{id}` ← `{ session_id, expected_revision, title?, description? }`
/// 走 `update_map` op，返回 `{ map, maps }`。
pub(crate) async fn update_mindmap(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    Json(r): Json<MindmapUpdateReq>,
) -> Response {
    let root = root_of(&state, &r.session_id).await;
    let lock = state.store.mindmap_lock(&root).await;
    let _guard = lock.lock().await;
    let mut doc = load_doc(&state, &root).await;
    if r.title.is_none() && r.description.is_none() {
        return bad_request("nothing to update: title and description are both empty");
    }
    let op = crate::mindmap::MindMapOp::UpdateMap {
        title: r.title,
        description: r.description,
        layout: None,
        theme: None,
        settings: None,
    };
    let author = crate::mindmap::OpAuthor::user();
    let result = match crate::mindmap::apply_ops(
        &mut doc,
        &id,
        r.expected_revision,
        &author,
        "更新导图信息",
        &[op],
    ) {
        Ok(v) => v,
        Err(e) => return map_err(e),
    };
    if let Err(e) = state.store.set_mindmaps(&root, Some(doc.clone())).await {
        return server_error(e);
    }
    let by_name = caller_name(&state, &r.session_id).await;
    state.hub.publish(
        &root,
        "team.mindmap",
        json!({
            "mapId": result.map.id,
            "revision": result.map.revision,
            "action": "ops",
            "by": "user",
            "byName": by_name,
            "label": "更新导图信息",
        }),
    );
    let summaries = crate::mindmap::list_summaries(&doc);
    Json(json!({ "map": result.map, "maps": summaries })).into_response()
}

/// `DELETE /api/mindmaps/{id}?session=&expected_revision=` → `{ ok, activeMapId, maps }`。
/// 删除前发布 `team.mindmap`（`deleted: true`）。
pub(crate) async fn delete_mindmap(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    Query(q): Query<MindmapDeleteQuery>,
) -> Response {
    let Some(sid) = q.session.filter(|s| !s.is_empty()) else {
        return bad_request("`session` query parameter is required");
    };
    let root = root_of(&state, &sid).await;
    let lock = state.store.mindmap_lock(&root).await;
    let _guard = lock.lock().await;
    let mut doc = load_doc(&state, &root).await;
    let prior = crate::mindmap::find_map(&doc, &id).cloned();
    if let Err(e) = crate::mindmap::delete_map(&mut doc, &id, q.expected_revision) {
        return map_err(e);
    }
    if let Err(e) = state.store.set_mindmaps(&root, Some(doc.clone())).await {
        return server_error(e);
    }
    let by_name = caller_name(&state, &sid).await;
    let label = prior
        .as_ref()
        .map(|m| format!("删除导图「{}」", m.title))
        .unwrap_or_else(|| format!("删除导图 {id}"));
    state.hub.publish(
        &root,
        "team.mindmap",
        json!({
            "mapId": id,
            "action": "delete",
            "deleted": true,
            "by": "user",
            "byName": by_name,
            "label": label,
        }),
    );
    let summaries = crate::mindmap::list_summaries(&doc);
    let active_id = crate::mindmap::active_map(&doc).map(|m| m.id.clone());
    Json(json!({ "ok": true, "activeMapId": active_id, "maps": summaries })).into_response()
}

/// `POST /api/mindmaps/{id}/ops` ← `{ session_id, expected_revision, label?, ops }`
/// → `{ map, maps, created, applied }`。author = 用户。
pub(crate) async fn apply_mindmap_ops(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    Json(r): Json<MindmapOpsReq>,
) -> Response {
    let root = root_of(&state, &r.session_id).await;
    let lock = state.store.mindmap_lock(&root).await;
    let _guard = lock.lock().await;
    let mut doc = load_doc(&state, &root).await;
    let author = crate::mindmap::OpAuthor::user();
    let label = r.label.unwrap_or_else(|| "编辑导图".to_string());
    let result = match crate::mindmap::apply_ops(
        &mut doc,
        &id,
        r.expected_revision,
        &author,
        &label,
        &r.ops,
    ) {
        Ok(v) => v,
        Err(e) => return map_err(e),
    };
    if let Err(e) = state.store.set_mindmaps(&root, Some(doc.clone())).await {
        return server_error(e);
    }
    let by_name = caller_name(&state, &r.session_id).await;
    state.hub.publish(
        &root,
        "team.mindmap",
        json!({
            "mapId": result.map.id,
            "revision": result.map.revision,
            "action": "ops",
            "by": "user",
            "byName": by_name,
            "label": label,
        }),
    );
    let summaries = crate::mindmap::list_summaries(&doc);
    Json(json!({
        "map": result.map,
        "maps": summaries,
        "created": result.created,
        "applied": result.applied,
    }))
    .into_response()
}

/// `POST /api/mindmaps/{id}/undo` ← `{ session_id, expected_revision? }` → `{ map, maps }`。
pub(crate) async fn undo_mindmap(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    Json(r): Json<MindmapRevisionReq>,
) -> Response {
    let root = root_of(&state, &r.session_id).await;
    let lock = state.store.mindmap_lock(&root).await;
    let _guard = lock.lock().await;
    let mut doc = load_doc(&state, &root).await;
    let author = crate::mindmap::OpAuthor::user();
    let map = match crate::mindmap::undo(&mut doc, &id, r.expected_revision, &author) {
        Ok(v) => v,
        Err(e) => return map_err(e),
    };
    if let Err(e) = state.store.set_mindmaps(&root, Some(doc.clone())).await {
        return server_error(e);
    }
    let by_name = caller_name(&state, &r.session_id).await;
    state.hub.publish(
        &root,
        "team.mindmap",
        json!({
            "mapId": map.id,
            "revision": map.revision,
            "action": "undo",
            "by": "user",
            "byName": by_name,
            "label": "撤销",
        }),
    );
    let summaries = crate::mindmap::list_summaries(&doc);
    Json(json!({ "map": map, "maps": summaries })).into_response()
}

/// `POST /api/mindmaps/{id}/redo` ← `{ session_id, expected_revision? }` → `{ map, maps }`。
pub(crate) async fn redo_mindmap(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    Json(r): Json<MindmapRevisionReq>,
) -> Response {
    let root = root_of(&state, &r.session_id).await;
    let lock = state.store.mindmap_lock(&root).await;
    let _guard = lock.lock().await;
    let mut doc = load_doc(&state, &root).await;
    let author = crate::mindmap::OpAuthor::user();
    let map = match crate::mindmap::redo(&mut doc, &id, r.expected_revision, &author) {
        Ok(v) => v,
        Err(e) => return map_err(e),
    };
    if let Err(e) = state.store.set_mindmaps(&root, Some(doc.clone())).await {
        return server_error(e);
    }
    let by_name = caller_name(&state, &r.session_id).await;
    state.hub.publish(
        &root,
        "team.mindmap",
        json!({
            "mapId": map.id,
            "revision": map.revision,
            "action": "redo",
            "by": "user",
            "byName": by_name,
            "label": "重做",
        }),
    );
    let summaries = crate::mindmap::list_summaries(&doc);
    Json(json!({ "map": map, "maps": summaries })).into_response()
}

/// `POST /api/mindmaps/{id}/duplicate` ← `{ session_id, title? }` → `{ map, maps, activeMapId }`。
pub(crate) async fn duplicate_mindmap(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    Json(r): Json<MindmapDuplicateReq>,
) -> Response {
    let root = root_of(&state, &r.session_id).await;
    let lock = state.store.mindmap_lock(&root).await;
    let _guard = lock.lock().await;
    let mut doc = load_doc(&state, &root).await;
    let author = crate::mindmap::OpAuthor::user();
    let map = match crate::mindmap::duplicate_map(&mut doc, &id, r.title.as_deref(), &author) {
        Ok(v) => v,
        Err(e) => return map_err(e),
    };
    if let Err(e) = state.store.set_mindmaps(&root, Some(doc.clone())).await {
        return server_error(e);
    }
    let by_name = caller_name(&state, &r.session_id).await;
    state.hub.publish(
        &root,
        "team.mindmap",
        json!({
            "mapId": map.id,
            "revision": map.revision,
            "action": "duplicate",
            "by": "user",
            "byName": by_name,
            "label": format!("复制导图「{}」", map.title),
        }),
    );
    let active_id = map.id.clone();
    let summaries = crate::mindmap::list_summaries(&doc);
    Json(json!({ "map": map, "maps": summaries, "activeMapId": active_id })).into_response()
}

/// `POST /api/mindmaps/from-team` ← `{ session_id, title? }`。
///
/// 读取共享看板与成员树；无任务时也生成一张带说明节点的导图。任务按状态分入
/// 「待认领 / 可开始 / 进行中 / 已完成」四个一级分支；`set_tree` 重建后，再用
/// 一批 `update_node` op 把任务 id、负责人回填到对应节点（`set_tree` 本身不保留
/// `taskId / assignee`）。
pub(crate) async fn mindmap_from_team(
    State(state): State<SharedState>,
    Json(r): Json<MindmapFromTeamReq>,
) -> Response {
    let root = root_of(&state, &r.session_id).await;
    let board = state.store.get_team(&root).await;
    let _members = state.subagents.tree(&root).await;
    let views = board
        .as_ref()
        .map(crate::team::board_view)
        .unwrap_or_default();

    let lock = state.store.mindmap_lock(&root).await;
    let _guard = lock.lock().await;
    let mut doc = load_doc(&state, &root).await;
    let author = crate::mindmap::OpAuthor::user();
    let title = r.title.unwrap_or_else(|| "团队任务导图".to_string());
    let template = if views.is_empty() { "blank" } else { "team" };
    let map = match crate::mindmap::create_map(&mut doc, &title, template, &author) {
        Ok(v) => v,
        Err(e) => return map_err(e),
    };

    let plan = plan_branches(&views);
    let tree = build_team_tree(&title, &plan);
    let set_tree_op = crate::mindmap::MindMapOp::SetTree {
        keep_root: Some(true),
        tree,
    };
    let first = match crate::mindmap::apply_ops(
        &mut doc,
        &map.id,
        map.revision,
        &author,
        "从团队任务生成导图",
        &[set_tree_op],
    ) {
        Ok(v) => v,
        Err(e) => return map_err(e),
    };

    // 第二批：按文本在对应分支下回填 taskId / assignee。
    let link_ops = build_link_ops(&first.map, &plan);
    let final_map = if link_ops.is_empty() {
        first.map
    } else {
        match crate::mindmap::apply_ops(
            &mut doc,
            &map.id,
            first.map.revision,
            &author,
            "关联团队任务",
            &link_ops,
        ) {
            Ok(v) => v.map,
            Err(e) => return map_err(e),
        }
    };

    if let Err(e) = state.store.set_mindmaps(&root, Some(doc.clone())).await {
        return server_error(e);
    }
    let by_name = caller_name(&state, &r.session_id).await;
    state.hub.publish(
        &root,
        "team.mindmap",
        json!({
            "mapId": final_map.id,
            "revision": final_map.revision,
            "action": "from_team",
            "by": "user",
            "byName": by_name,
            "label": "从团队任务生成导图",
        }),
    );
    let summaries = crate::mindmap::list_summaries(&doc);
    Json(json!({
        "map": final_map,
        "maps": summaries,
        "activeMapId": final_map.id,
    }))
    .into_response()
}

/// 分支分组计划：一级分支标签 + 该分支下按看板顺序排列的任务。
struct BranchPlan<'a> {
    label: &'static str,
    tasks: Vec<&'a crate::team::TaskView>,
}

/// 按任务生命周期分组：pending 且未 ready → 待认领；pending 且 ready → 可开始；
/// in_progress → 进行中；completed → 已完成；deleted 不进导图。
fn plan_branches(tasks: &[crate::team::TaskView]) -> Vec<BranchPlan<'_>> {
    let mut pending_unready: Vec<&crate::team::TaskView> = Vec::new();
    let mut pending_ready: Vec<&crate::team::TaskView> = Vec::new();
    let mut doing: Vec<&crate::team::TaskView> = Vec::new();
    let mut done: Vec<&crate::team::TaskView> = Vec::new();
    for task in tasks {
        match task.status {
            crate::team::TaskStatus::Pending if task.ready => pending_ready.push(task),
            crate::team::TaskStatus::Pending => pending_unready.push(task),
            crate::team::TaskStatus::InProgress => doing.push(task),
            crate::team::TaskStatus::Completed => done.push(task),
            crate::team::TaskStatus::Deleted => {}
        }
    }
    vec![
        BranchPlan {
            label: "待认领",
            tasks: pending_unready,
        },
        BranchPlan {
            label: "可开始",
            tasks: pending_ready,
        },
        BranchPlan {
            label: "进行中",
            tasks: doing,
        },
        BranchPlan {
            label: "已完成",
            tasks: done,
        },
    ]
}

/// 由分组计划构造 `set_tree` 输入树；空看板时根下只放一个「暂无任务」提示节点。
fn build_team_tree(title: &str, plan: &[BranchPlan<'_>]) -> crate::mindmap::TreeNodeInput {
    if plan.iter().all(|b| b.tasks.is_empty()) {
        return crate::mindmap::TreeNodeInput {
            text: title.to_string(),
            note: None,
            icon: None,
            color: None,
            status: None,
            priority: None,
            progress: None,
            tags: None,
            children: Some(vec![crate::mindmap::TreeNodeInput {
                text: "暂无任务".to_string(),
                note: Some("团队任务列表为空".to_string()),
                icon: None,
                color: None,
                status: None,
                priority: None,
                progress: None,
                tags: None,
                children: None,
            }]),
        };
    }

    let children = plan
        .iter()
        .filter(|b| !b.tasks.is_empty())
        .map(|b| crate::mindmap::TreeNodeInput {
            text: b.label.to_string(),
            note: None,
            icon: None,
            color: None,
            status: None,
            priority: None,
            progress: None,
            tags: None,
            children: Some(b.tasks.iter().map(|t| task_node(t)).collect()),
        })
        .collect();

    crate::mindmap::TreeNodeInput {
        text: title.to_string(),
        note: None,
        icon: None,
        color: None,
        status: None,
        priority: None,
        progress: None,
        tags: None,
        children: Some(children),
    }
}

/// 单个任务节点：文本=标题，备注=描述（含写入范围/依赖），状态按任务生命周期映射，
/// 保留写入范围标签。taskId / assignee 由第二批 `update_node` 回填。
fn task_node(task: &crate::team::TaskView) -> crate::mindmap::TreeNodeInput {
    let mut note = task.description.clone();
    if !task.write_scopes.is_empty() {
        note.push_str("\n写入范围：");
        note.push_str(&task.write_scopes.join("、"));
    }
    if !task.blocked_by.is_empty() {
        note.push_str("\n依赖：");
        note.push_str(&task.blocked_by.join("、"));
    }
    let status = match task.status {
        crate::team::TaskStatus::Pending => "todo",
        crate::team::TaskStatus::InProgress => "doing",
        crate::team::TaskStatus::Completed => "done",
        crate::team::TaskStatus::Deleted => "none",
    };
    crate::mindmap::TreeNodeInput {
        text: task.subject.clone(),
        note: if note.is_empty() { None } else { Some(note) },
        icon: None,
        color: None,
        status: Some(status.to_string()),
        priority: None,
        progress: None,
        tags: if task.write_scopes.is_empty() {
            None
        } else {
            Some(task.write_scopes.clone())
        },
        children: None,
    }
}

/// 在 `set_tree` 重建后的导图里，按分支文本 + 节点文本顺序匹配任务节点，
/// 生成回填 `taskId / assignee` 的 `update_node` op。
fn build_link_ops(
    map: &crate::mindmap::MindMap,
    plan: &[BranchPlan<'_>],
) -> Vec<crate::mindmap::MindMapOp> {
    let root_id = map.root_id.as_str();
    let mut ops = Vec::new();
    for branch in plan {
        if branch.tasks.is_empty() {
            continue;
        }
        let Some(branch_id) = map
            .nodes
            .iter()
            .find(|n| n.parent_id.as_deref() == Some(root_id) && n.text == branch.label)
            .map(|n| n.id.clone())
        else {
            continue;
        };
        let mut under: Vec<&crate::mindmap::MindMapNode> = map
            .nodes
            .iter()
            .filter(|n| n.parent_id.as_deref() == Some(branch_id.as_str()))
            .collect();
        under.sort_by_key(|n| n.order);
        for (task, node) in branch.tasks.iter().zip(under.iter()) {
            if node.text != task.subject {
                continue;
            }
            ops.push(crate::mindmap::MindMapOp::UpdateNode {
                node_id: node.id.clone(),
                text: None,
                note: None,
                icon: None,
                color: None,
                text_color: None,
                shape: None,
                status: None,
                priority: None,
                progress: None,
                collapsed: None,
                tags: None,
                assignee: task.owner_name.clone(),
                task_id: Some(task.id.clone()),
                link: None,
                clear_fields: None,
            });
        }
    }
    ops
}

/// `POST /api/mindmaps/{id}/ai` ← `{ session_id, instruction, node_id?, action? }`。
/// 启动一个仅开放 `mindmap_*` 工具白名单、结果回传给调用方的受限子代理。
pub(crate) async fn mindmap_ai_edit(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    Json(r): Json<MindmapAiReq>,
) -> Response {
    let instruction = r.instruction.trim().to_string();
    if instruction.is_empty() {
        return bad_request("instruction must not be empty");
    }
    if instruction.chars().count() > 8000 {
        return bad_request("instruction must be at most 8000 characters");
    }

    let root = root_of(&state, &r.session_id).await;
    let doc = state
        .store
        .get_mindmaps(&root)
        .await
        .unwrap_or_else(|| crate::mindmap::ensure_state(None));
    let Some(map) = crate::mindmap::find_map(&doc, &id) else {
        return not_found(&format!("mindmap {id}"));
    };
    let revision = map.revision;

    let ws = workspace_of(&state).await;
    let node_ctx = match r.node_id {
        Some(ref n) if !n.is_empty() => n.clone(),
        _ => "无".to_string(),
    };
    let action_hint = r.action.filter(|a| !a.is_empty());

    let mut prompt = format!(
        "你是 Parable 团队页思维导图的编辑师。\n\n\
         上下文：会话根 {root}；导图 {id}（revision {revision}）；选中节点 {node_ctx}。\n\
         用户指令：{instruction}\n"
    );
    if let Some(action) = action_hint {
        prompt.push_str(&format!("快捷动作：{action}\n"));
    }
    prompt.push_str(
        "\n操作要求：\n\
         1. 先用 mindmap_get 读取当前导图，确认节点与现有结构；\n\
         2. 必须实际调用 mindmap_* 工具完成编辑，不要只给文字建议；\n\
         3. 尽量批量操作，把多次修改合并到更少的批次里；\n\
         4. 保留用户没有要求删除的节点与内容，不要擅自删除；\n\
         5. 完成后用简短中文总结改动了哪些节点。",
    );

    let starter: std::sync::Arc<dyn crate::tools::TurnStarter> =
        std::sync::Arc::new(state.agent.clone());
    let req = crate::subagent::SpawnRequest {
        label: "思维导图编辑师".to_string(),
        name: None,
        task: prompt,
        cwd: None,
        seed_history: false,
        model: String::new(),
        system_prompt: "你是 Parable 团队页的思维导图编辑师，只能使用 mindmap_* 工具编辑思维导图；\
             不要调用其他工具，不要改动导图以外的内容。"
            .to_string(),
        tools: vec![
            "mindmap_list".to_string(),
            "mindmap_get".to_string(),
            "mindmap_create".to_string(),
            "mindmap_apply".to_string(),
            "mindmap_add_node".to_string(),
            "mindmap_update_node".to_string(),
            "mindmap_delete_node".to_string(),
            "mindmap_move_node".to_string(),
            "mindmap_set_tree".to_string(),
            "mindmap_link_nodes".to_string(),
        ],
        delivery: Some(crate::subagent::Delivery::Caller),
    };

    match state
        .subagents
        .spawn(starter, &r.session_id, &ws.to_string_lossy(), req)
        .await
    {
        Ok(agent_id) => Json(json!({
            "ok": true,
            "agentId": agent_id,
            "label": "思维导图编辑师",
            "mapId": id,
        }))
        .into_response(),
        Err(e) => server_error(e),
    }
}
