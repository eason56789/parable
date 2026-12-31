//! 全局「团队大纲」HTTP 路由（不依赖会话）。
//!
//! - `GET /api/team-outline` → `{ outline }`
//! - `PUT /api/team-outline` ← `{ expected_revision?, teams }` → `{ outline }`
//!
//! 与按会话存储的思维导图不同，这里读写 `state.home_dir/team-outline.json`。
//! `home_dir` 来自 `serve_in` 传入的 home，测试里每个服务器各有独立目录，
//! 不会碰真实用户目录。读-改-写全程持有进程级共享锁（与 Agent 的
//! `team_outline_apply` 工具共用，见 `team_outline::write_lock`）。

use crate::server::*;
use crate::team_outline::{self, TeamBranch, TeamOutlineDoc, CURRENT_VERSION};

#[derive(Debug, Deserialize)]
pub(crate) struct TeamOutlinePutReq {
    #[serde(default)]
    expected_revision: Option<u64>,
    teams: Vec<TeamBranch>,
}

pub(crate) async fn get_team_outline(State(state): State<SharedState>) -> Response {
    let _guard = team_outline::write_lock().await;
    match team_outline::load(&state.home_dir) {
        Ok(outline) => Json(json!({ "outline": outline })).into_response(),
        Err(e) => server_error(e),
    }
}

pub(crate) async fn put_team_outline(
    State(state): State<SharedState>,
    Json(req): Json<TeamOutlinePutReq>,
) -> Response {
    let teams = match team_outline::validate_teams(req.teams) {
        Ok(t) => t,
        Err(msg) => return bad_request(&msg),
    };
    let _guard = team_outline::write_lock().await;
    let current = match team_outline::load(&state.home_dir) {
        Ok(d) => d,
        Err(e) => return server_error(e),
    };
    if let Some(expected) = req.expected_revision {
        if expected != current.revision {
            return (
                StatusCode::CONFLICT,
                Json(json!({
                    "error": format!(
                        "stale revision: expected {expected}, current {}",
                        current.revision
                    ),
                    "outline": current,
                })),
            )
                .into_response();
        }
    }
    let doc = TeamOutlineDoc {
        version: CURRENT_VERSION,
        revision: current.revision.saturating_add(1),
        updated_at: crate::event::now_ms(),
        teams,
    };
    if let Err(e) = team_outline::save(&state.home_dir, &doc) {
        return server_error(e);
    }
    Json(json!({ "outline": doc })).into_response()
}