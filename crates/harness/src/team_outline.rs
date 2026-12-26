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
}