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
    // 时间戳前缀防同名覆盖;原名只取文件名部分并清洗非法字符,防路径穿越
    let fname = format!("{}-{}", crate::event::now_ms(), sanitize_filename(&name));
    let path = dir.join(&fname);
    // 大附件（上限 20MB）落盘放到阻塞线程池，不占 axum 的 tokio worker。
    let pw = path.clone();
    let body_w = body.clone();
    match tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        std::fs::create_dir_all(&dir)?;
        std::fs::write(&pw, &body_w)
    })
    .await
    {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return server_error(e),
        Err(e) => return server_error(e),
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

/// C-18：只允许定位/打开工作区（含历史会话用过的工作区）或 ~/.parable/uploads
/// 下的文件，避免借资源管理器或系统默认应用暴露/启动本机任意路径的文件。
async fn within_allowed_roots(state: &SharedState, p: &std::path::Path) -> bool {
    let uploads = crate::config::Config::uploads_dir();
    let mut allowed_roots: Vec<std::path::PathBuf> = vec![uploads];
    for s in state.store.list("").await {
        if !s.workspace.is_empty() {
            allowed_roots.push(std::path::PathBuf::from(s.workspace));
        }
    }
    // 当前配置的工作区与用户保存的工作区列表也要允许：文件树右键
    // 「在文件夹中显示」在首会话之前就可用，否则会以「不在工作区」被拒。
    {
        let cfg = state.config.read().await;
        if !cfg.workspace.is_empty() {
            allowed_roots.push(std::path::PathBuf::from(&cfg.workspace));
        }
        for w in &cfg.workspaces {
            if !w.is_empty() {
                allowed_roots.push(std::path::PathBuf::from(w));
            }
        }
    }
    allowed_roots
        .iter()
        .any(|root| crate::permission::inside_workspace(root, p))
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
    if !within_allowed_roots(&state, &p).await {
        return bad_request("路径不在工作区或上传目录内，已拒绝定位");
    }
    #[cfg(windows)]
    {
        // explorer 的 /select, 后面必须是系统原生路径分隔符并带引号；
        // 旧写法拼成 `/select,C:/...` 会被 explorer 当成畸形参数，
        // 直接打开默认位置（桌面/文档）。
        use std::os::windows::process::CommandExt;
        let native = p.to_string_lossy().replace('/', "\\");
        let spawned = std::process::Command::new("explorer")
            .raw_arg(format!("/select,\"{native}\""))
            .spawn();
        return match spawned {
            Ok(_) => Json(json!({"ok": true})).into_response(),
            Err(e) => server_error(crate::error::HarnessError::Io(e)),
        };
    }
    #[cfg(target_os = "macos")]
    let spawned = std::process::Command::new("open")
        .arg("-R")
        .arg(&p)
        .spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let spawned = std::process::Command::new("xdg-open")
        .arg(p.parent().unwrap_or(std::path::Path::new("/")))
        .spawn();
    #[cfg(not(windows))]
    match spawned {
        Ok(_) => Json(json!({"ok": true})).into_response(),
        Err(e) => server_error(crate::error::HarnessError::Io(e)),
    }
}

/// 「用默认应用打开」等价于执行这些后缀的文件：这个入口不替用户按运行键，
/// 要跑请从资源管理器里自己打开。
const OPEN_BLOCKED_EXTS: &[&str] = &[
    "exe", "bat", "cmd", "com", "msi", "msp", "scr", "pif", "cpl", "hta", "lnk", "reg", "ps1",
    "vbs", "vbe", "js", "jse", "wsf", "wsh", "jar",
];

/// POST /api/files/open —— 用系统默认应用打开工作区（或上传目录）里的文件。
/// 文件卡片上的「打开」按钮走这里；打开的是文件本身，不会复制内容。
/// 与 /files/reveal 共用同一份允许根目录校验。
pub(crate) async fn open_file(
    State(state): State<SharedState>,
    Json(r): Json<RevealReq>,
) -> Response {
    let raw = r.path.trim();
    if raw.is_empty() {
        return bad_request("path is required");
    }
    let p = std::path::PathBuf::from(raw);
    if !p.exists() {
        return bad_request("file not found");
    }
    if !within_allowed_roots(&state, &p).await {
        return bad_request("路径不在工作区或上传目录内，已拒绝打开");
    }
    if p.is_file() {
        let ext = p
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        if OPEN_BLOCKED_EXTS.contains(&ext.as_str()) {
            return bad_request("可执行/脚本类文件不能从这里打开，请在文件夹中显示后手动打开");
        }
    }
    #[cfg(windows)]
    {
        // explorer.exe <文件> 只会打开该文件所在的文件夹，不会走文件关联；
        // 用 ShellExecuteW("open") 才是和双击一致的系统默认应用（.html → 浏览器）。
        use windows::core::{HSTRING, PCWSTR};
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let native = p.to_string_lossy().replace('/', "\\");
        let verb = HSTRING::from("open");
        let file = HSTRING::from(native.as_str());
        let r = unsafe {
            ShellExecuteW(
                None,
                PCWSTR::from_raw(verb.as_ptr()),
                PCWSTR::from_raw(file.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        let code = r.0 as isize;
        return if code > 32 {
            Json(json!({"ok": true})).into_response()
        } else {
            server_error(crate::error::HarnessError::Tool(format!(
                "无法用默认应用打开文件（ShellExecuteW 返回 {code}）"
            )))
        };
    }
    #[cfg(target_os = "macos")]
    let spawned = std::process::Command::new("open").arg(&p).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let spawned = std::process::Command::new("xdg-open").arg(&p).spawn();
    #[cfg(not(windows))]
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
/// 当前工作区（尚未配置工作区时退回进程 CWD）。
/// 注意：文件预览/读取如果来自某个历史会话，可以显式带 `root=<会话工作区>`，
/// 见 `allowed_workspace`；否则老会话里的相对路径文件卡片会被错误地解析到
/// 当前工作区，预览变成「只显示路径」、打开/定位报 file not found。
pub(crate) async fn workspace_root(state: &AppState) -> std::path::PathBuf {
    let ws = state.config.read().await.workspace.clone();
    if ws.is_empty() {
        std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."))
    } else {
        std::path::PathBuf::from(ws)
    }
}

/// 两个路径是否指向同一个根目录（Windows 大小写不敏感，兼容 `/` 与 `\`）。
fn same_root(a: &std::path::Path, b: &std::path::Path) -> bool {
    let ca = a.canonicalize().ok();
    let cb = b.canonicalize().ok();
    let aa = ca.as_deref().unwrap_or(a);
    let bb = cb.as_deref().unwrap_or(b);
    crate::permission::inside_workspace(aa, bb)
        && crate::permission::inside_workspace(bb, aa)
}

/// 校验前端显式传来的工作区根：只允许当前工作区或任一历史会话用过的工作区，
/// 避免把文件读取接口变成任意目录读取入口。与 `/files/open`、`/files/reveal`
/// 共用「历史会话工作区也在允许范围内」的口径。
async fn allowed_workspace(state: &SharedState, raw: &str) -> Option<std::path::PathBuf> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let p = std::path::PathBuf::from(raw);
    let cur = workspace_root(state).await;
    if same_root(&cur, &p) {
        return Some(p);
    }
    for s in state.store.list("").await {
        if !s.workspace.is_empty() && same_root(std::path::Path::new(&s.workspace), &p) {
            return Some(p);
        }
    }
    let cfg = state.config.read().await;
    if !cfg.workspace.is_empty() && same_root(std::path::Path::new(&cfg.workspace), &p) {
        return Some(p);
    }
    for w in &cfg.workspaces {
        if !w.is_empty() && same_root(std::path::Path::new(w), &p) {
            return Some(p);
        }
    }
    None
}

/// 读取预览请求的工作区根：未传 `root` 时沿用当前工作区。
async fn root_for_read(state: &SharedState, q: &std::collections::HashMap<String, String>) -> Result<std::path::PathBuf, Response> {
    match q.get("root").map(|s| s.trim()).filter(|s| !s.is_empty()) {
        Some(raw) => allowed_workspace(state, raw)
            .await
            .ok_or_else(|| bad_request("root is not an allowed workspace")),
        None => Ok(workspace_root(state).await),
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
    match tokio::task::spawn_blocking(move || crate::wsfs::tree(&ws, &path)).await {
        Ok(Ok(entries)) => Json(json!({"entries": entries})).into_response(),
        Ok(Err(e)) => ws_error(&e),
        Err(e) => server_error(e),
    }
}

/// GET /api/fs/file — read a text file.
pub(crate) async fn fs_file(
    State(state): State<SharedState>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let ws = match root_for_read(&state, &q).await {
        Ok(ws) => ws,
        Err(resp) => return resp,
    };
    let path = q.get("path").cloned().unwrap_or_default();
    let offset = q.get("offset").and_then(|v| v.parse().ok()).unwrap_or(1);
    let limit = q.get("limit").and_then(|v| v.parse().ok()).unwrap_or(500);
    match tokio::task::spawn_blocking(move || crate::wsfs::read(&ws, &path, offset, limit)).await {
        Ok(Ok(f)) => Json(json!({"file": f})).into_response(),
        Ok(Err(e)) => ws_error(&e),
        Err(e) => server_error(e),
    }
}

/// POST /api/fs/pick-folder — 弹系统原生的「选择文件夹」对话框。
///
/// 返回 `{"path": "..."}`；用户取消返回 `{"path": null}`。
///
/// 对话框是模态且阻塞的（用户要挑目录，可能几十秒），所以放到阻塞线程池上跑，
/// 不能占住 axum 的 worker —— 否则这段时间里整个 HTTP 服务都少一个可用连接。
/// 父窗口 hwnd 由前端传（桌面壳能拿到 Tauri 窗口句柄），让对话框挂在
/// Parable 窗口上而不是漂在任务栏里。
pub(crate) async fn fs_pick_folder(
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    // 浏览器直连没有桌面壳时不要弹一个没人能操作的原生对话框（请求会挂死）；
    // 前端收到 unsupported 后回退到内置输入框。
    if !crate::pick_folder::available() {
        return Json(json!({"path": null, "unsupported": true})).into_response();
    }
    let parent = q.get("parent").and_then(|v| v.parse::<i64>().ok());
    let picked = tokio::task::spawn_blocking(move || crate::pick_folder::pick_folder(parent)).await;
    match picked {
        Ok(Ok(path)) => Json(json!({"path": path})).into_response(),
        // 用户取消 = 对话框返回 HRESULT 取消码，不是错误：安静地回 null。
        Ok(Err(e)) if e.to_string().contains("dismissed") => {
            Json(json!({"path": null})).into_response()
        }
        Ok(Err(e)) => ws_error(&e),
        Err(e) => server_error(e),
    }
}

/// GET /api/fs/pick-folder/available — 这个进程能不能弹原生文件夹对话框。
///
/// 浏览器直连时没有桌面壳（没有主窗口），弹出来的系统对话框没人能操作，
/// 请求会一直挂着。前端据此决定用系统对话框还是退回内置的目录浏览器。
pub(crate) async fn fs_pick_folder_available() -> Response {
    Json(json!({"available": crate::pick_folder::available()})).into_response()
}

/// GET /api/fs/browse/roots — starting points for the workspace picker.
/// Read-only and token-guarded by the api layer like every other /api route.
pub(crate) async fn fs_browse_roots() -> Response {
    Json(json!({"roots": crate::wsfs::browse_roots()})).into_response()
}

/// GET /api/fs/browse?path=<absolute dir> — one level of an arbitrary directory,
/// for choosing a workspace before one exists. Empty/`~` means home.
pub(crate) async fn fs_browse(
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let path = q.get("path").cloned().unwrap_or_default();
    match tokio::task::spawn_blocking(move || crate::wsfs::browse(&path)).await {
        Ok(Ok((current, entries))) => Json(json!({"current": current, "entries": entries})).into_response(),
        Ok(Err(e)) => ws_error(&e),
        Err(e) => server_error(e),
    }
}

/// GET /api/fs/search — find files by name.
pub(crate) async fn fs_search(
    State(state): State<SharedState>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let ws = workspace_root(&state).await;
    let query = q.get("q").cloned().unwrap_or_default();
    match tokio::task::spawn_blocking(move || crate::wsfs::search(&ws, &query)).await {
        Ok(Ok(matches)) => Json(json!({"matches": matches})).into_response(),
        Ok(Err(e)) => ws_error(&e),
        Err(e) => server_error(e),
    }
}

/// GET /api/git/status — working-tree status of the workspace.
pub(crate) async fn git_status(State(state): State<SharedState>) -> Response {
    let ws = workspace_root(&state).await;
    // git 子进程 + wait_with_output 是阻塞调用，挪到阻塞线程池，避免压住 tokio worker。
    match tokio::task::spawn_blocking(move || crate::git::status(&ws)).await {
        Ok(Ok(s)) => Json(json!({"status": s})).into_response(),
        Ok(Err(e)) => ws_error(&e),
        Err(e) => server_error(e),
    }
}

/// GET /api/git/diff — diff for one file.
pub(crate) async fn git_diff(
    State(state): State<SharedState>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let ws = workspace_root(&state).await;
    let path = q.get("path").cloned().unwrap_or_default();
    let scope = q.get("scope").cloned().unwrap_or_default();
    match tokio::task::spawn_blocking(move || crate::git::diff_scope(&ws, &path, &scope)).await {
        Ok(Ok(d)) => Json(json!({"diff": d})).into_response(),
        Ok(Err(e)) => ws_error(&e),
        Err(e) => server_error(e),
    }
}



// ===== ported from main (restored during 2026-12-05 merge repair) =====

/// GET /api/fs/raw — stream a workspace image back to the pane / lightbox.
///
/// The text endpoint (`/fs/file`) is line-oriented and refuses anything that is
/// not UTF-8, so it cannot serve a picture. This one returns raw bytes with the
/// sniffed MIME type and `nosniff`, and only ever serves recognised images —
/// that restriction is what keeps it from becoming a generic file-exfil hole.
pub(crate) async fn fs_raw(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    if !check_auth(&headers, None, &state) {
        return unauthorized();
    }
    let ws = match root_for_read(&state, &q).await {
        Ok(ws) => ws,
        Err(resp) => return resp,
    };
    let path = q.get("path").cloned().unwrap_or_default();
    match crate::wsfs::read_image(&ws, &path) {
        Ok((bytes, mime, _name)) => {
            let mut resp = bytes.into_response();
            let h = resp.headers_mut();
            h.insert(
                axum::http::header::CONTENT_TYPE,
                HeaderValue::from_str(&mime)
                    .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
            );
            h.insert(
                axum::http::header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            );
            // 工作区里的文件随时可能被 agent 改写，缓存住会让面板一直显示旧图。
            h.insert(
                axum::http::header::CACHE_CONTROL,
                HeaderValue::from_static("no-store"),
            );
            resp
        }
        Err(e) => ws_error(&e),
    }
}

/// GET /api/fs/download — serve an image as an attachment download.
///
/// The lightbox's "download" used to build a `blob:` URL and click an
/// `<a download>` element. That works in a browser tab but does nothing in the
/// Tauri WebView2 shell: WebView2 only starts a download when a handler is
/// registered via `DownloadStarting`, otherwise the click is silently dropped
/// (the user sees the toast and no file). Serving a real URL with
/// `Content-Disposition: attachment` lets the native download flow run.
///
/// Accepts two roots: the workspace (relative or absolute) and the uploads
/// directory (absolute only). Uploads must be allowed because "save image"
/// first writes remote/data-URL images there — without this the download would
/// 400 on exactly the images that have no workspace file.
pub(crate) async fn fs_download(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    if !check_auth(&headers, None, &state) {
        return unauthorized();
    }
    let ws = workspace_root(&state).await;
    let path = q.get("path").cloned().unwrap_or_default();
    // 前端可以指定一个展示用的文件名（比如 ![](x.png) 的 alt），否则用真实文件名。
    let want_name = q.get("name").cloned().unwrap_or_default();

    // 绝对路径：先确认落在工作区或 uploads 内，再按绝对路径读取。
    // 相对路径：走工作区解析（与 /fs/raw 完全一致）。
    let uploads = crate::config::Config::uploads_dir();
    let looks_abs = std::path::Path::new(path.trim()).is_absolute();
    let loaded = if looks_abs {
        let p = std::path::PathBuf::from(path.trim());
        let inside = crate::permission::inside_workspace(&ws, &p)
            || crate::permission::inside_workspace(&uploads, &p);
        if !inside {
            return bad_request("路径不在工作区或上传目录内，已拒绝下载");
        }
        crate::wsfs::read_image_at(&p)
    } else {
        crate::wsfs::read_image(&ws, &path)
    };

    match loaded {
        Ok((bytes, mime, real_name)) => {
            let name = if want_name.trim().is_empty() {
                real_name
            } else {
                sanitize_filename(&want_name)
            };
            let mut resp = bytes.into_response();
            let h = resp.headers_mut();
            h.insert(
                axum::http::header::CONTENT_TYPE,
                HeaderValue::from_str(&mime)
                    .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
            );
            h.insert(
                axum::http::header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            );
            h.insert(
                axum::http::header::CACHE_CONTROL,
                HeaderValue::from_static("no-store"),
            );
            if let Ok(v) = HeaderValue::from_str(&format!(
                "attachment; filename=\"{}\"; filename*=UTF-8''{}",
                // ASCII 回退名：非 ASCII 字节换成 `_`，老客户端也能得到合法文件名。
                name.chars()
                    .map(|c| if c.is_ascii_alphanumeric() || ". -_()".contains(c) {
                        c
                    } else {
                        '_'
                    })
                    .collect::<String>(),
                disposition_filename(&name)
            )) {
                h.insert(axum::http::header::CONTENT_DISPOSITION, v);
            }
            resp
        }
        Err(e) => ws_error(&e),
    }
}

/// URL-safe percent-encoding for a `Content-Disposition` filename.
///
/// HTTP headers are latin-1 on the wire; a Chinese filename would either be
/// mangled or rejected by `HeaderValue::from_str`. RFC 5987 `filename*=UTF-8''…`
/// is what every modern client (including WebView2) honours, so non-ASCII names
/// survive intact. Characters that are unsafe *inside* the header (quotes,
/// backslashes, control chars) are percent-encoded rather than stripped.
pub(crate) fn disposition_filename(name: &str) -> String {
    let mut out = String::with_capacity(name.len() * 3);
    for b in name.as_bytes() {
        match *b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char)
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

/// POST /api/fs/save-image?name=<filename> — write image bytes to the uploads
/// directory and return the absolute path.
///
/// The lightbox has to be able to save images that have no workspace file:
/// a remote image loaded through `/api/img-proxy`, or a `data:` URL (tool
/// screenshots). Both are just bytes in the page, and neither can be turned
/// into a download URL on its own — the bytes have to come back to the server
/// first. Keeping them under `~/.parable/uploads/` means the existing
/// reveal/attachment plumbing already accepts the result.
pub(crate) async fn save_image_upload(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Query(q): Query<std::collections::HashMap<String, String>>,
    body: axum::body::Bytes,
) -> Response {
    if !check_auth(&headers, None, &state) {
        return unauthorized();
    }
    if body.is_empty() {
        return bad_request("empty image body");
    }
    if body.len() > MAX_UPLOAD_BYTES {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({ "error": format!("image too large: {} bytes (limit 20 MB)", body.len()) })),
        )
            .into_response();
    }
    // 只接受真的图片：这个接口会把字节写到磁盘，不校验就等于开了个任意写入口。
    let name_in = q.get("name").cloned().unwrap_or_default();
    let Some(mime) = crate::wsfs::image_mime(&name_in, &body) else {
        return bad_request("body is not a recognised image");
    };
    let dir = crate::config::Config::uploads_dir();
    let base = if name_in.trim().is_empty() {
        "image".to_string()
    } else {
        sanitize_filename(&name_in)
    };
    // 没扩展名就按嗅探出的 MIME 补一个，资源管理器里才认得出类型。
    let has_ext = std::path::Path::new(&base)
        .extension()
        .map(|e| !e.is_empty())
        .unwrap_or(false);
    let named = if has_ext {
        base
    } else {
        let ext = mime.strip_prefix("image/").unwrap_or("png").replace("jpeg", "jpg");
        format!("{base}.{ext}")
    };
    let fname = format!("{}-{}", crate::event::now_ms(), named);
    let path = dir.join(&fname);
    // 图片上传（上限 20MB）落盘放到阻塞线程池，不占 axum 的 tokio worker。
    let pw = path.clone();
    let body_w = body.clone();
    match tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        std::fs::create_dir_all(&dir)?;
        std::fs::write(&pw, &body_w)
    })
    .await
    {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return server_error(e),
        Err(e) => return server_error(e),
    }
    Json(json!({
        "path": path.to_string_lossy(),
        "name": named,
        "mime": mime,
        "size": body.len(),
    }))
    .into_response()
}
