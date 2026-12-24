//! 技能社区（ClawHub / SkillHub）HTTP 路由。
//!
//! 鉴权 / Host / Origin 中间件由 `server.rs` 统一完成；这里只做参数解析、调用
//! `crate::skillhub` 业务层、错误映射。社区技能一律落到用户作用域
//! `~/.parable/skills/<id>`，不写当前项目目录。

use axum::extract::{Json as JsonBody, Query};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
pub(crate) struct SearchQuery {
    q: Option<String>,
    source: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct IdQuery {
    id: Option<String>,
    /// 兼容 `check=1`（前端旧调用）与 `check=true`；serde 原生 bool 不接受 `1`。
    check: Option<String>,
}

fn skills_dir() -> std::path::PathBuf {
    crate::config::Config::skills_dir()
}

/// 业务层错误 → HTTP 状态码：参数/白名单/校验类 400，上游缺失 404，其余 500。
fn map_err(e: crate::HarnessError) -> Response {
    match e {
        crate::HarnessError::NotFound(what) => crate::server::not_found(&what),
        crate::HarnessError::Config(msg) => crate::server::bad_request(&msg),
        other => crate::server::server_error(other.to_string()),
    }
}

/// `GET /api/skills/hub/search?source=clawhub|skillhub&q=`
pub(crate) async fn hub_search(Query(q): Query<SearchQuery>) -> Response {
    let source = q.source.as_deref().and_then(crate::skillhub::Source::parse);
    let query = q.q.as_deref().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
    match crate::skillhub::search(&skills_dir(), query.as_deref(), source).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => map_err(e),
    }
}

/// `GET /api/skills/hub/detail?id=<clawhub-xxx|skillhub-xxx>`
pub(crate) async fn hub_detail(Query(q): Query<IdQuery>) -> Response {
    let Some(id) = q.id.as_deref().map(|s| s.trim()).filter(|s| !s.is_empty()) else {
        return crate::server::bad_request("missing id");
    };
    match crate::skillhub::detail(id).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => map_err(e),
    }
}

/// `GET /api/skills/hub/installed?check=1` — check=1 时逐源比对版本可更新。
pub(crate) async fn hub_installed(Query(q): Query<IdQuery>) -> Response {
    let check = q
        .check
        .as_deref()
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
        .unwrap_or(false);
    match crate::skillhub::installed(&skills_dir(), check).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => map_err(e),
    }
}

/// `POST /api/skills/hub/install` — body `{id, overwrite?}`
pub(crate) async fn hub_install(JsonBody(v): JsonBody<Value>) -> Response {
    let Some(id) = v.get("id").and_then(|x| x.as_str()) else {
        return crate::server::bad_request("missing id");
    };
    let overwrite = v.get("overwrite").and_then(|x| x.as_bool()).unwrap_or(false);
    match crate::skillhub::install(&skills_dir(), id, overwrite).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => map_err(e),
    }
}

/// `POST /api/skills/hub/update` — body `{id}`，强制覆盖重装。
pub(crate) async fn hub_update(JsonBody(v): JsonBody<Value>) -> Response {
    let Some(id) = v.get("id").and_then(|x| x.as_str()) else {
        return crate::server::bad_request("missing id");
    };
    match crate::skillhub::update(&skills_dir(), id).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => map_err(e),
    }
}

/// `POST /api/skills/hub/uninstall` — body `{id}`。
pub(crate) async fn hub_uninstall(JsonBody(v): JsonBody<Value>) -> Response {
    let Some(id) = v.get("id").and_then(|x| x.as_str()) else {
        return crate::server::bad_request("missing id");
    };
    match crate::skillhub::uninstall(&skills_dir(), id).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => map_err(e),
    }
}
