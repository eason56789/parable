//! 本模块由 `server.rs` 拆分而来：只放 HTTP handler 与它们的请求/响应类型。
//! 鉴权已由 `crate::server::auth_guard` 在路由层统一完成，这里不再各自校验 token。

use crate::server::*;


/// POST /api/attachments?name=<urlencoded filename>:body 为原始字节
/// (octet-stream),与其他 POST 一致用 X-Parable-Token 鉴权。落盘到
/// `~/.parable/uploads/`,返回的 `path` 直接可被 ChatReq.attachments
/// (`Attachment{path,name,size}`)引用。
pub(crate) async fn upload_attachment(
    Query(q): Query<std::collections::HashMap<String, String>>,
    body: axum::body::Bytes,
) -> Response {
    let Some(name) = q
        .get("name")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    else {
        return bad_request("name query parameter is required");
    };
    if body.len() > MAX_UPLOAD_BYTES {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({
                "error": format!("attachment too large: {} bytes (limit 20 MB)", body.len())
            })),
        )
            .into_response();
    }
    let dir = crate::config::Config::uploads_dir();
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return server_error(e);
    }
    // 时间戳前缀防同名覆盖;原名只取文件名部分并清洗非法字符,防路径穿越
    let fname = format!("{}-{}", crate::event::now_ms(), sanitize_filename(&name));
    let path = dir.join(&fname);
    if let Err(e) = std::fs::write(&path, &body) {
        return server_error(e);
    }
    let kind = if is_image_name(&name) { "image" } else { "file" };
    Json(json!({
        "path": path.to_string_lossy(),
        "kind": kind,
        "name": name,
        "size": body.len(),
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
pub(crate) struct RevealReq {
    path: String,
}

pub(crate) async fn reveal_file(
    State(state): State<SharedState>,
    Json(r): Json<RevealReq>,
) -> Response {
    let p = std::path::PathBuf::from(r.path.trim());
    if r.path.trim().is_empty() {
        return bad_request("path is required");
    }
    if !p.exists() {
        return bad_request("file not found");
    }
    // C-18：只允许定位工作区或 ~/.parable/uploads 下的文件，避免借资源管理器
    // 暴露本机任意路径的文件名/位置。
    let uploads = crate::config::Config::uploads_dir();
    let mut allowed_roots: Vec<std::path::PathBuf> = vec![uploads];
    for s in state.store.list("").await {
        if !s.workspace.is_empty() {
            allowed_roots.push(std::path::PathBuf::from(s.workspace));
        }
    }
    // 当前配置的工作区即使还没开过任何会话，也要允许定位：文件树右键
    // 「在文件夹中显示」在首会话之前就可用，否则会以「不在工作区」被拒。
    {
        let cfg = state.config.read().await;
        if !cfg.workspace.is_empty() {
            allowed_roots.push(std::path::PathBuf::from(&cfg.workspace));
        }
    }
    let within = allowed_roots
        .iter()
        .any(|root| crate::permission::inside_workspace(root, &p));
    if !within {
        return bad_request("路径不在工作区或上传目录内，已拒绝定位");
    }
    #[cfg(windows)]
    let spawned = std::process::Command::new("explorer")
        .arg(format!("/select,{}", p.display()))
        .spawn();
    #[cfg(target_os = "macos")]
    let spawned = std::process::Command::new("open")
        .arg("-R")
        .arg(&p)
        .spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let spawned = std::process::Command::new("xdg-open")
        .arg(p.parent().unwrap_or(std::path::Path::new("/")))
        .spawn();
    match spawned {
        Ok(_) => Json(json!({"ok": true})).into_response(),
        Err(e) => server_error(crate::error::HarnessError::Io(e)),
    }
}

/// 只取最后一段文件名(剥掉任何目录成分),替换文件系统非法字符,去掉结尾
/// 的点/空白(Windows 语义),并控制长度。
pub(crate) fn sanitize_filename(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("").trim();
    let mut out = String::new();
    for c in base.chars().take(120) {
        match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0' => out.push('_'),
            c if (c as u32) < 32 => out.push('_'),
            c => out.push(c),
        }
    }
    let out = out.trim().trim_end_matches('.');
    if out.is_empty() {
        "upload".into()
    } else {
        out.into()
    }
}

/// 图片判断:先看扩展名 jpg/jpeg/png/gif/webp/bmp(魔数校验可选,交给读取侧)。
pub(crate) fn is_image_name(name: &str) -> bool {
    let ext = std::path::Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp")
}

/// The workspace root the side pane browses.
///
/// Falls back to the process's current directory, matching how the agent
/// runtime resolves an empty `workspace` setting.
pub(crate) async fn workspace_root(state: &AppState) -> std::path::PathBuf {
    let ws = state.config.read().await.workspace.clone();
    if ws.is_empty() {
        std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."))
    } else {
        std::path::PathBuf::from(ws)
    }
}

/// Map a domain error onto an HTTP response.
pub(crate) fn ws_error(e: &crate::HarnessError) -> Response {
    match e {
        crate::HarnessError::PermissionDenied(m) => {
            (StatusCode::FORBIDDEN, Json(json!({"error": m}))).into_response()
        }
        crate::HarnessError::NotFound(m) => {
            (StatusCode::NOT_FOUND, Json(json!({"error": m}))).into_response()
        }
        _ => bad_request(&e.to_string()),
    }
}

/// GET /api/fs/tree — one directory level of the workspace.
pub(crate) async fn fs_tree(
    State(state): State<SharedState>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let ws = workspace_root(&state).await;
    let path = q.get("path").cloned().unwrap_or_default();
    match crate::wsfs::tree(&ws, &path) {
        Ok(entries) => Json(json!({"entries": entries})).into_response(),
        Err(e) => ws_error(&e),
    }
}

/// GET /api/fs/file — read a text file.
pub(crate) async fn fs_file(
    State(state): State<SharedState>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let ws = workspace_root(&state).await;
    let path = q.get("path").cloned().unwrap_or_default();
    let offset = q.get("offset").and_then(|v| v.parse().ok()).unwrap_or(1);
    let limit = q.get("limit").and_then(|v| v.parse().ok()).unwrap_or(500);
    match crate::wsfs::read(&ws, &path, offset, limit) {
        Ok(f) => Json(json!({"file": f})).into_response(),
        Err(e) => ws_error(&e),
    }
}

/// GET /api/fs/search — find files by name.
pub(crate) async fn fs_search(
    State(state): State<SharedState>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let ws = workspace_root(&state).await;
    let query = q.get("q").cloned().unwrap_or_default();
    match crate::wsfs::search(&ws, &query) {
        Ok(matches) => Json(json!({"matches": matches})).into_response(),
        Err(e) => ws_error(&e),
    }
}

/// GET /api/git/status — working-tree status of the workspace.
pub(crate) async fn git_status(State(state): State<SharedState>) -> Response {
    let ws = workspace_root(&state).await;
    match crate::git::status(&ws) {
        Ok(s) => Json(json!({"status": s})).into_response(),
        Err(e) => ws_error(&e),
    }
}

/// GET /api/git/diff — diff for one file.
pub(crate) async fn git_diff(
    State(state): State<SharedState>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let ws = workspace_root(&state).await;
    let path = q.get("path").cloned().unwrap_or_default();
    match crate::git::diff(&ws, &path) {
        Ok(d) => Json(json!({"diff": d})).into_response(),
        Err(e) => ws_error(&e),
    }
}

