//! 全局「团队大纲」数据：多级队伍 + 引用智能体库的成员节点。
//!
//! 与旧思维导图（`mindmap.rs`，按会话存储）不同，团队大纲不依赖任何对话，
//! 独立持久化在 `<home>/team-outline.json`。一支队伍可以继续分叉出多支子队伍，
//! 也可以挂多个智能体节点；智能体节点只存 `scope + agentId` 引用，因此同一个
//! 智能体库里的智能体可以在任意队伍/任意节点重复使用。

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub const CURRENT_VERSION: u32 = 1;
pub const MAX_TEAMS: usize = 500;
pub const MAX_AGENT_NODES: usize = 5000;
pub const MAX_DEPTH: usize = 32;
pub const MAX_NAME_CHARS: usize = 80;
pub const MAX_NOTE_CHARS: usize = 2000;
pub const MAX_ID_CHARS: usize = 100;

fn default_version() -> u32 {
    CURRENT_VERSION
}

/// 团队大纲文档（`GET/PUT /api/team-outline`）。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TeamOutlineDoc {
    #[serde(default = "default_version")]
    pub version: u32,
    /// 乐观并发版本号；每次保存 +1。
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub updated_at: u64,
    /// 顶层队伍（可有多个平级队伍）。
    #[serde(default)]
    pub teams: Vec<TeamBranch>,
}

impl Default for TeamOutlineDoc {
    fn default() -> Self {
        Self {
            version: CURRENT_VERSION,
            revision: 0,
            updated_at: 0,
            teams: Vec::new(),
        }
    }
}

/// 一支队伍：可以继续分叉子队伍，也可以挂多个智能体节点。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TeamBranch {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub collapsed: bool,
    #[serde(default)]
    pub teams: Vec<TeamBranch>,
    #[serde(default)]
    pub agents: Vec<AgentNode>,
}

/// 队伍里的一个智能体节点：只保存对智能体库定义的引用。
/// 同一 `(scope, agentId)` 可出现多次（每次有独立节点 `id`），实现重复使用。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AgentNode {
    pub id: String,
    pub agent_id: String,
    #[serde(default = "default_scope")]
    pub scope: String,
}

fn default_scope() -> String {
    "user".to_string()
}

pub fn doc_path(home: &Path) -> PathBuf {
    home.join("team-outline.json")
}

/// 读取全局团队大纲；文件不存在或为空时返回空文档（不写盘）。
pub fn load(home: &Path) -> Result<TeamOutlineDoc, crate::HarnessError> {
    let path = doc_path(home);
    if !path.exists() {
        return Ok(TeamOutlineDoc::default());
    }
    let text = std::fs::read_to_string(&path)?;
    if text.trim().is_empty() {
        return Ok(TeamOutlineDoc::default());
    }
    let mut doc: TeamOutlineDoc = serde_json::from_str(&text)?;
    doc.version = CURRENT_VERSION;
    Ok(doc)
}

/// 原子写入全局团队大纲。
pub fn save(home: &Path, doc: &TeamOutlineDoc) -> Result<(), crate::HarnessError> {
    std::fs::create_dir_all(home)?;
    let body = serde_json::to_vec_pretty(doc)?;
    crate::atomic_write(&doc_path(home), &body)?;
    Ok(())
}

fn clip_chars(s: &str, max: usize) -> String {
    let trimmed = s.trim();
    if trimmed.chars().count() <= max {
        trimmed.to_string()
    } else {
        trimmed.chars().take(max).collect()
    }
}

fn validate_id(id: &str, what: &str, seen: &mut HashSet<String>) -> Result<String, String> {
    let id = id.trim();
    if id.is_empty() {
        return Err(format!("{what} id is required"));
    }
    if id.chars().count() > MAX_ID_CHARS {
        return Err(format!("{what} id is too long (max {MAX_ID_CHARS} chars)"));
    }
    if !seen.insert(id.to_string()) {
        return Err(format!("duplicate id: {id}"));
    }
    Ok(id.to_string())
}

fn walk_team(
    src: TeamBranch,
    depth: usize,
    seen: &mut HashSet<String>,
    team_count: &mut usize,
    agent_count: &mut usize,
) -> Result<TeamBranch, String> {
    if depth + 1 > MAX_DEPTH {
        return Err(format!("team tree is too deep (max {MAX_DEPTH} levels)"));
    }
    *team_count += 1;
    if *team_count > MAX_TEAMS {
        return Err(format!("too many teams (max {MAX_TEAMS})"));
    }
    let id = validate_id(&src.id, "team", seen)?;
    let name = clip_chars(&src.name, MAX_NAME_CHARS);
    let name = if name.is_empty() {
        "未命名队伍".to_string()
    } else {
        name
    };
    let note = clip_chars(&src.note, MAX_NOTE_CHARS);

    let mut agents = Vec::with_capacity(src.agents.len());
    for a in src.agents {
        *agent_count += 1;
        if *agent_count > MAX_AGENT_NODES {
            return Err(format!(
                "too many agent nodes (max {MAX_AGENT_NODES})"
            ));
        }
        let node_id = validate_id(&a.id, "agent node", seen)?;
        let agent_id = a.agent_id.trim().to_string();
        if agent_id.is_empty() {
            return Err("agentId is required".to_string());
        }
        if agent_id.chars().count() > 200 {
            return Err("agentId is too long (max 200 chars)".to_string());
        }
        let scope = match a.scope.trim() {
            "project" => "project".to_string(),
            _ => "user".to_string(),
        };
        agents.push(AgentNode {
            id: node_id,
            agent_id,
            scope,
        });
    }

    let mut teams = Vec::with_capacity(src.teams.len());
    for child in src.teams {
        teams.push(walk_team(child, depth + 1, seen, team_count, agent_count)?);
    }

    Ok(TeamBranch {
        id,
        name,
        note,
        collapsed: src.collapsed,
        teams,
        agents,
    })
}

/// 校验并规范化客户端提交的队伍树：裁剪文本长度、拒绝重复 id、限制总数量与深度。
pub fn validate_teams(teams: Vec<TeamBranch>) -> Result<Vec<TeamBranch>, String> {
    let mut seen = HashSet::new();
    let mut team_count = 0usize;
    let mut agent_count = 0usize;
    let mut out = Vec::with_capacity(teams.len());
    for team in teams {
        out.push(walk_team(
            team,
            0,
            &mut seen,
            &mut team_count,
            &mut agent_count,
        )?);
    }
    Ok(out)
}

/// 全局读-改-写锁：HTTP PUT 与 Agent 工具共用同一把进程级锁，避免并发
/// 保存互相覆盖（CAS 版本号负责跨进程/跨页面冲突提示）。
static WRITE_LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();

pub async fn write_lock() -> tokio::sync::MutexGuard<'static, ()> {
    WRITE_LOCK
        .get_or_init(|| tokio::sync::Mutex::new(()))
        .lock()
        .await
}

/// 统计整棵树里的队伍数与智能体节点数。
pub fn stats(teams: &[TeamBranch]) -> (usize, usize) {
    let mut team_count = 0usize;
    let mut agent_count = 0usize;
    fn walk(t: &TeamBranch, tc: &mut usize, ac: &mut usize) {
        *tc += 1;
        *ac += t.agents.len();
        for c in &t.teams {
            walk(c, tc, ac);
        }
    }
    for t in teams {
        walk(t, &mut team_count, &mut agent_count);
    }
    (team_count, agent_count)
}

/// 一条 `team_outline_apply` 操作。字段按 `op` 类型取用：
/// - `create_team{id?,parent_id?,name,note?,collapsed?,index?}`
/// - `update_team{team_id,name?,note?,collapsed?}`
/// - `delete_team{team_id}`
/// - `move_team{team_id,parent_id?,index?}`（parent_id 省略/空 = 顶层）
/// - `duplicate_team{team_id,parent_id?,name?,index?}`
/// - `add_agent{team_id,id?,agent|agent_id+scope,index?}`
/// - `remove_agent{node_id,team_id?}`
/// - `update_agent_node{node_id,agent|agent_id+scope?,team_id?,index?}`
#[derive(Clone, Debug, Default, serde::Deserialize)]
pub struct TeamOutlineOp {
    pub op: String,
    #[serde(default, alias = "team")]
    pub team_id: Option<String>,
    #[serde(default, alias = "parent")]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub collapsed: Option<bool>,
    #[serde(default)]
    pub index: Option<usize>,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub node_id: Option<String>,
}

fn collect_ids(teams: &[TeamBranch], out: &mut HashSet<String>) {
    for t in teams {
        out.insert(t.id.clone());
        for a in &t.agents {
            out.insert(a.id.clone());
        }
        collect_ids(&t.teams, out);
    }
}

fn fresh_id(prefix: &str, used: &HashSet<String>) -> String {
    loop {
        let id = format!("{prefix}-{}", uuid::Uuid::new_v4().simple());
        if !used.contains(&id) {
            return id;
        }
    }
}

fn insert_at<T>(vec: &mut Vec<T>, index: Option<usize>, item: T) {
    match index {
        Some(i) => {
            let i = i.min(vec.len());
            vec.insert(i, item);
        }
        None => vec.push(item),
    }
}

fn find_team_path(teams: &[TeamBranch], id: &str) -> Option<Vec<usize>> {
    fn walk(teams: &[TeamBranch], id: &str, prefix: &mut Vec<usize>) -> bool {
        for (i, t) in teams.iter().enumerate() {
            prefix.push(i);
            if t.id == id || walk(&t.teams, id, prefix) {
                return true;
            }
            prefix.pop();
        }
        false
    }
    let mut path = Vec::new();
    if walk(teams, id, &mut path) {
        Some(path)
    } else {
        None
    }
}

fn team_at<'a>(teams: &'a [TeamBranch], path: &[usize]) -> Option<&'a TeamBranch> {
    let (first, rest) = path.split_first()?;
    let t = teams.get(*first)?;
    if rest.is_empty() {
        Some(t)
    } else {
        team_at(&t.teams, rest)
    }
}

fn team_at_mut<'a>(teams: &'a mut [TeamBranch], path: &[usize]) -> Option<&'a mut TeamBranch> {
    let (first, rest) = path.split_first()?;
    let t = teams.get_mut(*first)?;
    if rest.is_empty() {
        Some(t)
    } else {
        team_at_mut(&mut t.teams, rest)
    }
}

fn remove_at_path(teams: &mut Vec<TeamBranch>, path: &[usize]) -> Option<TeamBranch> {
    let (last, parent_path) = path.split_last()?;
    let parent: &mut Vec<TeamBranch> = if parent_path.is_empty() {
        teams
    } else {
        &mut team_at_mut(teams, parent_path)?.teams
    };
    if *last < parent.len() {
        Some(parent.remove(*last))
    } else {
        None
    }
}

fn subtree_contains(team: &TeamBranch, id: &str) -> bool {
    team.id == id || team.teams.iter().any(|c| subtree_contains(c, id))
}

fn named_teams(teams: &[TeamBranch], name: &str, out: &mut Vec<String>) {
    for t in teams {
        if t.name == name {
            out.push(t.id.clone());
        }
        named_teams(&t.teams, name, out);
    }
}

/// 把 `team_id`（或唯一的队伍名）解析成真实队伍 id。
fn resolve_team_id(teams: &[TeamBranch], raw: Option<&str>, what: &str) -> Result<String, String> {
    let key = raw.map(str::trim).unwrap_or("");
    if key.is_empty() {
        return Err(format!("{what}: team_id is required"));
    }
    if find_team_path(teams, key).is_some() {
        return Ok(key.to_string());
    }
    let mut hits = Vec::new();
    named_teams(teams, key, &mut hits);
    match hits.len() {
        0 => Err(format!("{what}: team not found: `{key}`")),
        1 => Ok(hits.remove(0)),
        _ => Err(format!(
            "{what}: multiple teams named `{key}`; use an explicit team id ({})",
            hits.join(", ")
        )),
    }
}

fn find_node(teams: &[TeamBranch], node_id: &str) -> Option<(Vec<usize>, usize)> {
    fn walk(
        teams: &[TeamBranch],
        node_id: &str,
        prefix: &mut Vec<usize>,
    ) -> Option<(Vec<usize>, usize)> {
        for (i, t) in teams.iter().enumerate() {
            prefix.push(i);
            if let Some(idx) = t.agents.iter().position(|a| a.id == node_id) {
                return Some((prefix.clone(), idx));
            }
            if let Some(hit) = walk(&t.teams, node_id, prefix) {
                return Some(hit);
            }
            prefix.pop();
        }
        None
    }
    walk(teams, node_id, &mut Vec::new())
}

#[derive(Clone, Debug)]
struct ResolvedAgent {
    id: String,
    scope: String,
    name: String,
}

fn normalize_scope(raw: Option<&str>) -> Option<String> {
    raw.map(|s| {
        if s.trim().eq_ignore_ascii_case("project") {
            "project".to_string()
        } else {
            "user".to_string()
        }
    })
}

fn resolve_agent_ref(workspace: &Path, op: &TeamOutlineOp) -> Result<ResolvedAgent, String> {
    let listing = crate::agents::list(workspace, None);
    let scope_filter = normalize_scope(op.scope.as_deref());
    let by_name_key = op
        .agent
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let by_id_key = op
        .agent_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let (key, match_both) = if let Some(k) = by_name_key {
        (k, true)
    } else if let Some(k) = by_id_key {
        (k, false)
    } else {
        return Err("agent is required: pass `agent` (saved agent name or id) or `agent_id`".into());
    };
    let mut candidates: Vec<&crate::agents::AgentDef> = listing
        .agents
        .iter()
        .filter(|a| {
            if let Some(s) = scope_filter.as_deref() {
                if a.scope != s {
                    return false;
                }
            }
            if match_both {
                a.name == key || a.id == key
            } else {
                a.id == key
            }
        })
        .collect();
    candidates.sort_by_key(|a| {
        (
            if a.name == key { 0u8 } else { 1u8 },
            if a.enabled { 0u8 } else { 1u8 },
            if a.scope == "project" { 0u8 } else { 1u8 },
        )
    });
    if let Some(a) = candidates.first() {
        return Ok(ResolvedAgent {
            id: a.id.clone(),
            scope: a.scope.clone(),
            name: a.name.clone(),
        });
    }
    let mut names: Vec<String> = listing
        .agents
        .iter()
        .map(|a| format!("{}（{}/{}）", a.name, a.scope, a.id))
        .collect();
    names.sort();
    names.truncate(30);
    let available = if names.is_empty() {
        "the agent library is empty".to_string()
    } else {
        format!("available: {}", names.join("、"))
    };
    Err(format!(
        "agent not found in library: `{key}` ({available}); create the profile in the agent library first, or call team_outline_get to inspect available agents"
    ))
}

fn rewrite_ids(branch: &TeamBranch, used: &mut HashSet<String>, root_name: Option<String>) -> TeamBranch {
    let id = fresh_id("team", used);
    used.insert(id.clone());
    let mut agents = Vec::with_capacity(branch.agents.len());
    for a in &branch.agents {
        let nid = fresh_id("node", used);
        used.insert(nid.clone());
        agents.push(AgentNode {
            id: nid,
            agent_id: a.agent_id.clone(),
            scope: a.scope.clone(),
        });
    }
    let teams = branch
        .teams
        .iter()
        .map(|c| rewrite_ids(c, used, None))
        .collect();
    TeamBranch {
        id,
        name: root_name.unwrap_or_else(|| branch.name.clone()),
        note: branch.note.clone(),
        collapsed: branch.collapsed,
        teams,
        agents,
    }
}

/// 对团队大纲原地应用一批操作；全部成功后才写回 `doc.teams`（并校验），
/// 任意一条失败则整个批次不生效。返回每条操作的结果（含新生成的 id）。
pub fn apply_ops(
    doc: &mut TeamOutlineDoc,
    ops: &[TeamOutlineOp],
    workspace: &Path,
) -> Result<Vec<serde_json::Value>, String> {
    use serde_json::json;
    if ops.is_empty() {
        return Err("ops must contain at least one operation".into());
    }
    if ops.len() > 200 {
        return Err("too many operations in one batch (max 200)".into());
    }
    let mut teams = doc.teams.clone();
    let mut results = Vec::with_capacity(ops.len());

    for (i, op) in ops.iter().enumerate() {
        let kind = op.op.trim();
        let ctx_err = |msg: String| format!("ops[{i}] {kind}: {msg}");
        match kind {
            "create_team" => {
                let name = op.name.as_deref().map(str::trim).unwrap_or("");
                if name.is_empty() {
                    return Err(ctx_err("name is required".into()));
                }
                let mut used = HashSet::new();
                collect_ids(&teams, &mut used);
                let id = match op.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    Some(explicit) => {
                        if !used.insert(explicit.to_string()) {
                            return Err(ctx_err(format!("duplicate id: {explicit}")));
                        }
                        explicit.to_string()
                    }
                    None => {
                        let id = fresh_id("team", &used);
                        used.insert(id.clone());
                        id
                    }
                };
                let team = TeamBranch {
                    id: id.clone(),
                    name: name.to_string(),
                    note: op.note.clone().unwrap_or_default(),
                    collapsed: op.collapsed.unwrap_or(false),
                    teams: Vec::new(),
                    agents: Vec::new(),
                };
                let parent_raw = op.parent_id.as_deref().map(str::trim).unwrap_or("");
                let parent_id = if parent_raw.is_empty() {
                    insert_at(&mut teams, op.index, team);
                    None
                } else {
                    let pid = resolve_team_id(&teams, Some(parent_raw), kind).map_err(&ctx_err)?;
                    let path = find_team_path(&teams, &pid).expect("resolved parent exists");
                    let parent = team_at_mut(&mut teams, &path).expect("resolved parent exists");
                    parent.collapsed = false;
                    insert_at(&mut parent.teams, op.index, team);
                    Some(pid)
                };
                results.push(json!({
                    "op": kind, "index": i, "id": id, "name": name,
                    "parentId": parent_id,
                }));
            }
            "update_team" => {
                if op.name.is_none() && op.note.is_none() && op.collapsed.is_none() {
                    return Err(ctx_err(
                        "nothing to update: pass name, note and/or collapsed".into(),
                    ));
                }
                let tid = resolve_team_id(&teams, op.team_id.as_deref(), kind).map_err(&ctx_err)?;
                let path = find_team_path(&teams, &tid).expect("resolved team exists");
                let team = team_at_mut(&mut teams, &path).expect("resolved team exists");
                if let Some(n) = &op.name {
                    team.name = n.clone();
                }
                if let Some(n) = &op.note {
                    team.note = n.clone();
                }
                if let Some(c) = op.collapsed {
                    team.collapsed = c;
                }
                results.push(json!({
                    "op": kind, "index": i, "id": tid, "name": team.name,
                }));
            }
            "delete_team" => {
                let tid = resolve_team_id(&teams, op.team_id.as_deref(), kind).map_err(&ctx_err)?;
                let path = find_team_path(&teams, &tid).expect("resolved team exists");
                let removed = remove_at_path(&mut teams, &path).expect("resolved team exists");
                let (tc, ac) = stats(std::slice::from_ref(&removed));
                results.push(json!({
                    "op": kind, "index": i, "id": tid, "name": removed.name,
                    "removedTeams": tc, "removedAgents": ac,
                }));
            }
            "move_team" => {
                let tid = resolve_team_id(&teams, op.team_id.as_deref(), kind).map_err(&ctx_err)?;
                let path = find_team_path(&teams, &tid).expect("resolved team exists");
                let parent_raw = op.parent_id.as_deref().map(str::trim).unwrap_or("");
                let new_parent = if parent_raw.is_empty() {
                    None
                } else {
                    let pid = resolve_team_id(&teams, Some(parent_raw), kind).map_err(&ctx_err)?;
                    let moving = team_at(&teams, &path).expect("resolved team exists");
                    if pid == tid || subtree_contains(moving, &pid) {
                        return Err(ctx_err(
                            "cannot move a team into itself or one of its sub-teams".into(),
                        ));
                    }
                    Some(pid)
                };
                let branch = remove_at_path(&mut teams, &path).expect("resolved team exists");
                let parent_id = if let Some(pid) = new_parent {
                    let ppath = find_team_path(&teams, &pid).expect("parent exists after removal");
                    let parent = team_at_mut(&mut teams, &ppath).expect("parent exists");
                    parent.collapsed = false;
                    insert_at(&mut parent.teams, op.index, branch);
                    Some(pid)
                } else {
                    insert_at(&mut teams, op.index, branch);
                    None
                };
                results.push(json!({
                    "op": kind, "index": i, "id": tid, "parentId": parent_id,
                }));
            }
            "duplicate_team" => {
                let tid = resolve_team_id(&teams, op.team_id.as_deref(), kind).map_err(&ctx_err)?;
                let path = find_team_path(&teams, &tid).expect("resolved team exists");
                let source = team_at(&teams, &path).expect("resolved team exists").clone();
                let parent_raw = op.parent_id.as_deref().map(str::trim).unwrap_or("");
                let explicit_parent = if parent_raw.is_empty() {
                    None
                } else {
                    let pid = resolve_team_id(&teams, Some(parent_raw), kind).map_err(&ctx_err)?;
                    if pid == tid || subtree_contains(&source, &pid) {
                        return Err(ctx_err(
                            "cannot duplicate a team into itself or one of its sub-teams".into(),
                        ));
                    }
                    Some(pid)
                };
                let mut used = HashSet::new();
                collect_ids(&teams, &mut used);
                let name = op
                    .name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("{} 副本", source.name));
                let copy = rewrite_ids(&source, &mut used, Some(name.clone()));
                let new_id = copy.id.clone();
                let (tc, ac) = stats(std::slice::from_ref(&copy));
                let parent_id = if let Some(pid) = explicit_parent {
                    let ppath = find_team_path(&teams, &pid).expect("parent exists");
                    let parent = team_at_mut(&mut teams, &ppath).expect("parent exists");
                    parent.collapsed = false;
                    insert_at(&mut parent.teams, op.index, copy);
                    Some(pid)
                } else {
                    let ppath = &path[..path.len() - 1];
                    let sibling_parent_id = if ppath.is_empty() {
                        None
                    } else {
                        Some(team_at(&teams, ppath).expect("parent exists").id.clone())
                    };
                    let idx = op.index.unwrap_or(path[path.len() - 1] + 1);
                    let dest: &mut Vec<TeamBranch> = if ppath.is_empty() {
                        &mut teams
                    } else {
                        &mut team_at_mut(&mut teams, ppath).expect("parent exists").teams
                    };
                    let idx = idx.min(dest.len());
                    dest.insert(idx, copy);
                    sibling_parent_id
                };
                results.push(json!({
                    "op": kind, "index": i, "id": new_id, "sourceId": tid,
                    "name": name, "parentId": parent_id,
                    "clonedTeams": tc, "clonedAgents": ac,
                }));
            }
            "add_agent" => {
                let tid = resolve_team_id(&teams, op.team_id.as_deref(), kind).map_err(&ctx_err)?;
                let agent = resolve_agent_ref(workspace, op).map_err(&ctx_err)?;
                let mut used = HashSet::new();
                collect_ids(&teams, &mut used);
                let node_id = match op.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    Some(explicit) => {
                        if !used.insert(explicit.to_string()) {
                            return Err(ctx_err(format!("duplicate id: {explicit}")));
                        }
                        explicit.to_string()
                    }
                    None => {
                        let id = fresh_id("node", &used);
                        used.insert(id.clone());
                        id
                    }
                };
                let path = find_team_path(&teams, &tid).expect("resolved team exists");
                let team = team_at_mut(&mut teams, &path).expect("resolved team exists");
                insert_at(
                    &mut team.agents,
                    op.index,
                    AgentNode {
                        id: node_id.clone(),
                        agent_id: agent.id.clone(),
                        scope: agent.scope.clone(),
                    },
                );
                results.push(json!({
                    "op": kind, "index": i, "teamId": tid, "nodeId": node_id,
                    "agentId": agent.id, "agentName": agent.name, "scope": agent.scope,
                }));
            }
            "remove_agent" => {
                let nid = op.node_id.as_deref().map(str::trim).unwrap_or("");
                if nid.is_empty() {
                    return Err(ctx_err("node_id is required".into()));
                }
                let (tpath, aidx) =
                    find_node(&teams, nid).ok_or_else(|| ctx_err(format!("agent node not found: `{nid}`")))?;
                let tid = team_at(&teams, &tpath).expect("node team exists").id.clone();
                if let Some(raw) = op.team_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    let want = resolve_team_id(&teams, Some(raw), kind).map_err(&ctx_err)?;
                    if want != tid {
                        return Err(ctx_err(format!(
                            "agent node `{nid}` is not in team `{want}` (it is in `{tid}`)"
                        )));
                    }
                }
                let team = team_at_mut(&mut teams, &tpath).expect("node team exists");
                let removed = team.agents.remove(aidx);
                results.push(json!({
                    "op": kind, "index": i, "teamId": tid, "nodeId": removed.id,
                    "agentId": removed.agent_id, "scope": removed.scope,
                }));
            }
            "update_agent_node" => {
                let nid = op.node_id.as_deref().map(str::trim).unwrap_or("");
                if nid.is_empty() {
                    return Err(ctx_err("node_id is required".into()));
                }
                let (tpath, aidx) =
                    find_node(&teams, nid).ok_or_else(|| ctx_err(format!("agent node not found: `{nid}`")))?;
                let old_tid = team_at(&teams, &tpath).expect("node team exists").id.clone();
                let has_agent_change = op.agent.as_deref().map(str::trim).is_some_and(|s| !s.is_empty())
                    || op.agent_id.as_deref().map(str::trim).is_some_and(|s| !s.is_empty());
                let target_tid_raw = op
                    .team_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if !has_agent_change && target_tid_raw.is_none() && op.index.is_none() {
                    return Err(ctx_err(
                        "nothing to update: pass agent/agent_id, team_id and/or index".into(),
                    ));
                }
                let new_agent = if has_agent_change {
                    Some(resolve_agent_ref(workspace, op).map_err(&ctx_err)?)
                } else {
                    None
                };
                let target_tid = if let Some(raw) = target_tid_raw {
                    Some(resolve_team_id(&teams, Some(raw), kind).map_err(&ctx_err)?)
                } else {
                    None
                };
                let mut node = {
                    let team = team_at(&teams, &tpath).expect("node team exists");
                    team.agents[aidx].clone()
                };
                if let Some(a) = &new_agent {
                    node.agent_id = a.id.clone();
                    node.scope = a.scope.clone();
                }
                let final_tid = target_tid.clone().unwrap_or_else(|| old_tid.clone());
                let same_team = final_tid == old_tid;
                if same_team {
                    let team = team_at_mut(&mut teams, &tpath).expect("node team exists");
                    team.agents.remove(aidx);
                    insert_at(&mut team.agents, op.index.or(Some(aidx)), node.clone());
                    results.push(json!({
                        "op": kind, "index": i, "teamId": old_tid, "nodeId": node.id,
                        "agentId": new_agent.as_ref().map(|a| a.id.clone()).unwrap_or(node.agent_id.clone()),
                        "agentName": new_agent.as_ref().map(|a| a.name.clone()),
                        "scope": node.scope,
                    }));
                } else {
                    {
                        let old = team_at_mut(&mut teams, &tpath).expect("node team exists");
                        old.agents.remove(aidx);
                    }
                    let tid = target_tid.expect("different team implies target");
                    let dest_path = find_team_path(&teams, &tid).expect("target team exists");
                    let dest = team_at_mut(&mut teams, &dest_path).expect("target team exists");
                    insert_at(&mut dest.agents, op.index, node.clone());
                    results.push(json!({
                        "op": kind, "index": i, "teamId": tid, "fromTeamId": old_tid,
                        "nodeId": node.id,
                        "agentId": new_agent.as_ref().map(|a| a.id.clone()).unwrap_or(node.agent_id.clone()),
                        "agentName": new_agent.as_ref().map(|a| a.name.clone()),
                        "scope": node.scope,
                    }));
                }
            }
            other => {
                return Err(ctx_err(format!(
                    "unknown op `{other}` (expected create_team | update_team | delete_team | move_team | duplicate_team | add_agent | remove_agent | update_agent_node)"
                )));
            }
        }
    }

    doc.teams = validate_teams(teams)?;
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn team(id: &str, name: &str) -> TeamBranch {
        TeamBranch {
            id: id.to_string(),
            name: name.to_string(),
            note: String::new(),
            collapsed: false,
            teams: Vec::new(),
            agents: Vec::new(),
        }
    }

    fn agent(id: &str, agent_id: &str) -> AgentNode {
        AgentNode {
            id: id.to_string(),
            agent_id: agent_id.to_string(),
            scope: "user".to_string(),
        }
    }

    #[test]
    fn save_and_load_roundtrip_global_doc() {
        let home = std::env::temp_dir().join(format!(
            "parable-team-outline-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let mut root = team("t1", "红队");
        let mut sub = team("t2", "红队-前端");
        sub.agents.push(agent("n1", "agent-a"));
        root.teams.push(sub);
        root.agents.push(agent("n2", "agent-a")); // 同一智能体重复使用
        let mut other = team("t3", "蓝队");
        other.agents.push(agent("n3", "agent-a"));
        let doc = TeamOutlineDoc {
            revision: 7,
            updated_at: 123,
            teams: vec![root, other],
            ..Default::default()
        };
        save(&home, &doc).unwrap();
        let loaded = load(&home).unwrap();
        assert_eq!(loaded, doc);
        assert_eq!(load(&home.join("missing")).unwrap().revision, 0);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn validate_rejects_duplicate_ids_and_bad_scope_is_normalized() {
        let mut root = team("t1", "  红队  ");
        let mut a = agent("n1", "agent-a");
        a.scope = "weird".to_string();
        root.agents.push(a);
        let out = validate_teams(vec![root]).unwrap();
        assert_eq!(out[0].name, "红队");
        assert_eq!(out[0].agents[0].scope, "user");

        let dup = vec![
            {
                let mut t = team("same", "A");
                t.agents.push(agent("same", "agent-a"));
                t
            },
        ];
        let err = validate_teams(dup).unwrap_err();
        assert!(err.contains("duplicate id"));
    }

    #[test]
    fn validate_enforces_depth_and_default_names() {
        let mut root = team("root", "");
        let mut cur = &mut root;
        for i in 1..=MAX_DEPTH {
            let mut child = team(&format!("t{i}"), "x");
            child.teams.clear();
            cur.teams.push(child);
            cur = cur.teams.last_mut().unwrap();
        }
        let err = validate_teams(vec![root]).unwrap_err();
        assert!(err.contains("too deep"), "{err}");

        let out = validate_teams(vec![team("a", "   ")]).unwrap();
        assert_eq!(out[0].name, "未命名队伍");
    }

    fn parse_ops(v: serde_json::Value) -> Vec<TeamOutlineOp> {
        serde_json::from_value(v).expect("valid ops json")
    }

    fn save_agent(workspace: &Path, name: &str, scope: &str) -> crate::agents::AgentDef {
        let input = crate::agents::AgentInput {
            name: name.to_string(),
            description: "测试智能体".to_string(),
            color: "blue".to_string(),
            model: String::new(),
            thinking: None,
            tools: Vec::new(),
            system_prompt: "你是测试智能体".to_string(),
            scope: Some(scope.to_string()),
            rename_from: None,
        };
        crate::agents::save(workspace, &input).expect("save test agent")
    }

    #[test]
    fn apply_ops_creates_nests_adds_agents_and_reuses_library_agents() {
        let _home = crate::testutil::TestHome::new("team-outline-ops");
        let ws = crate::config::Config::home_dir().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let doc_agent = save_agent(&ws, "文档整理师", "user");
        let code_agent = save_agent(&ws, "代码审查员", "project");

        let mut doc = TeamOutlineDoc::default();
        let res = apply_ops(
            &mut doc,
            &parse_ops(serde_json::json!([
                {"op":"create_team","id":"t-root","name":"研发中心","note":"核心研发"},
                {"op":"create_team","parent_id":"t-root","id":"t-fe","name":"前端组"},
                {"op":"add_agent","team":"t-fe","agent":"文档整理师","id":"n-doc"},
                {"op":"add_agent","team_id":"研发中心","agent_id":code_agent.id,"scope":"project"}
            ])),
            &ws,
        )
        .unwrap();
        assert_eq!(res[0]["id"], "t-root");
        assert_eq!(res[1]["parentId"], "t-root");
        assert_eq!(res[2]["nodeId"], "n-doc");
        assert_eq!(res[2]["agentId"], doc_agent.id);
        assert_eq!(res[3]["agentName"], "代码审查员");
        assert_eq!(res[3]["scope"], "project");
        assert_eq!(doc.teams.len(), 1);
        assert_eq!(doc.teams[0].teams[0].id, "t-fe");
        assert_eq!(doc.teams[0].teams[0].agents[0].id, "n-doc");
        assert_eq!(doc.teams[0].agents[0].agent_id, code_agent.id);
        assert!(res[3]["nodeId"].as_str().unwrap().starts_with("node-"));

        // 同一个智能体可以在不同队伍重复引用（新节点 id，不新建 profile）。
        let res2 = apply_ops(
            &mut doc,
            &parse_ops(serde_json::json!([
                {"op":"add_agent","team_id":"t-root","agent":"文档整理师"}
            ])),
            &ws,
        )
        .unwrap();
        assert_eq!(res2[0]["agentId"], doc_agent.id);
        assert_eq!(doc.teams[0].agents.len(), 2);
        assert_ne!(doc.teams[0].agents[0].id, doc.teams[0].agents[1].id);
    }

    #[test]
    fn apply_ops_update_move_duplicate_remove_and_delete() {
        let _home = crate::testutil::TestHome::new("team-outline-ops2");
        let ws = crate::config::Config::home_dir().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        save_agent(&ws, "文档整理师", "user");

        let mut doc = TeamOutlineDoc::default();
        apply_ops(
            &mut doc,
            &parse_ops(serde_json::json!([
                {"op":"create_team","id":"t1","name":"红队"},
                {"op":"create_team","parent_id":"t1","id":"t2","name":"红队-前端"},
                {"op":"add_agent","team_id":"t2","id":"n1","agent":"文档整理师"},
                {"op":"create_team","id":"t3","name":"蓝队"}
            ])),
            &ws,
        )
        .unwrap();

        // 重命名 + 备注 + 折叠；按唯一队名定位也能工作。
        let res = apply_ops(
            &mut doc,
            &parse_ops(serde_json::json!([
                {"op":"update_team","team_id":"红队-前端","name":"前端小组","note":"负责 UI","collapsed":true}
            ])),
            &ws,
        )
        .unwrap();
        assert_eq!(res[0]["name"], "前端小组");
        assert_eq!(doc.teams[0].teams[0].note, "负责 UI");
        assert!(doc.teams[0].teams[0].collapsed);

        // 把前端小组移到顶层：从红队里移除，成为第二个顶层队伍。
        apply_ops(
            &mut doc,
            &parse_ops(serde_json::json!([
                {"op":"move_team","team_id":"t2","index":1}
            ])),
            &ws,
        )
        .unwrap();
        assert!(doc.teams[0].teams.is_empty());
        assert_eq!(doc.teams.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), vec!["t1", "t2", "t3"]);

        // 移入自身后代必须被拒绝，并且整批不改。
        let before = doc.clone();
        let err = apply_ops(
            &mut doc,
            &parse_ops(serde_json::json!([
                {"op":"move_team","team_id":"t1","parent_id":"t1"}
            ])),
            &ws,
        )
        .unwrap_err();
        assert!(err.contains("cannot move a team into itself"), "{err}");
        assert_eq!(doc, before);

        // 深拷贝整支队伍：所有队伍/节点 id 都换新，成员引用保留。
        let res = apply_ops(
            &mut doc,
            &parse_ops(serde_json::json!([
                {"op":"duplicate_team","team_id":"t2","name":"前端小组-备份"}
            ])),
            &ws,
        )
        .unwrap();
        assert_eq!(res[0]["name"], "前端小组-备份");
        assert_eq!(res[0]["clonedTeams"], 1);
        assert_eq!(res[0]["clonedAgents"], 1);
        let new_id = res[0]["id"].as_str().unwrap().to_string();
        assert_ne!(new_id, "t2");
        let copy = doc.teams.iter().find(|t| t.id == new_id).unwrap();
        assert_eq!(copy.agents[0].agent_id, "文档整理师");
        assert_ne!(copy.agents[0].id, "n1");
        // 默认插在原队伍后面成为同级兄弟。
        assert_eq!(doc.teams[1].id, "t2");
        assert_eq!(doc.teams[2].id, new_id);

        // 修改成员引用 / 移动到另一队伍 + 重排。
        save_agent(&ws, "测试跑腿", "user");
        let res = apply_ops(
            &mut doc,
            &parse_ops(serde_json::json!([
                {"op":"update_agent_node","node_id":"n1","agent":"测试跑腿","team_id":"t1","index":0}
            ])),
            &ws,
        )
        .unwrap();
        assert_eq!(res[0]["teamId"], "t1");
        assert_eq!(res[0]["agentName"], "测试跑腿");
        assert_eq!(doc.teams[0].agents[0].id, "n1");
        assert_eq!(doc.teams[0].agents[0].agent_id, "测试跑腿");
        assert!(doc.teams[1].agents.is_empty());

        // 移出成员节点（节点本身删除，智能体库不动）。
        let res = apply_ops(
            &mut doc,
            &parse_ops(serde_json::json!([
                {"op":"remove_agent","node_id":"n1"}
            ])),
            &ws,
        )
        .unwrap();
        assert_eq!(res[0]["agentId"], "测试跑腿");
        assert!(doc.teams[0].agents.is_empty());
        assert!(doc.teams.iter().flat_map(|t| &t.agents).all(|a| a.id != "n1"));

        // 级联删除一棵子树，返回删除统计。
        let res = apply_ops(
            &mut doc,
            &parse_ops(serde_json::json!([
                {"op":"create_team","parent_id":"t1","id":"t1a","name":"子队"},
                {"op":"add_agent","team_id":"t1a","agent":"文档整理师"},
                {"op":"delete_team","team_id":"t1"}
            ])),
            &ws,
        )
        .unwrap();
        assert_eq!(res[2]["removedTeams"], 2);
        assert_eq!(res[2]["removedAgents"], 1);
        assert!(doc.teams.iter().all(|t| t.id != "t1" && t.id != "t1a"));
    }

    #[test]
    fn apply_ops_is_atomic_and_rejects_bad_inputs() {
        let _home = crate::testutil::TestHome::new("team-outline-ops3");
        let ws = crate::config::Config::home_dir().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let mut doc = TeamOutlineDoc::default();
        apply_ops(
            &mut doc,
            &parse_ops(serde_json::json!([
                {"op":"create_team","id":"t1","name":"红队"}
            ])),
            &ws,
        )
        .unwrap();
        let before = doc.clone();

        // 第二条失败 → 第一条 update_team 也不能生效。
        let err = apply_ops(
            &mut doc,
            &parse_ops(serde_json::json!([
                {"op":"update_team","team_id":"t1","name":"改名了"},
                {"op":"delete_team","team_id":"missing"}
            ])),
            &ws,
        )
        .unwrap_err();
        assert!(err.contains("team not found"), "{err}");
        assert_eq!(doc, before);

        // 引用了智能体库中不存在的智能体 → 拒绝。
        let err = apply_ops(
            &mut doc,
            &parse_ops(serde_json::json!([
                {"op":"add_agent","team_id":"t1","agent":"不存在的智能体"}
            ])),
            &ws,
        )
        .unwrap_err();
        assert!(err.contains("agent not found in library"), "{err}");
        assert_eq!(doc, before);

        // 空 ops、未知 op 都报错。
        assert!(apply_ops(&mut doc, &[], &ws).is_err());
        let err = apply_ops(
            &mut doc,
            &parse_ops(serde_json::json!([{"op":"explode","team_id":"t1"}])),
            &ws,
        )
        .unwrap_err();
        assert!(err.contains("unknown op"), "{err}");
    }
}