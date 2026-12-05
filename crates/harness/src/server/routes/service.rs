//! 本模块由 `server.rs` 拆分而来：只放 HTTP handler 与它们的请求/响应类型。
//! 鉴权已由 `crate::server::auth_guard` 在路由层统一完成，这里不再各自校验 token。

use crate::server::*;


/// POST /api/files/reveal:在系统文件管理器里打开文件所在位置
/// （Windows 资源管理器定位到文件、macOS Finder、Linux 目录管理器）。
/// 附件芯片点击用——文件在 `~/.parable/uploads/` 或工作区内。
#[derive(Debug, Deserialize)]
pub(crate) struct OpenUrlReq {
    /// 要交给系统浏览器的完整地址（已带 token）。
    url: String,
}

/// POST /api/service/open —— 用系统默认浏览器打开本服务的页面。
///
/// 设置 → 关于 →「在浏览器中打开」用它：桌面壳里的内嵌 WebView 与浏览器标签
/// 是两个独立前端，用户想在浏览器里用同一份会话时不需要自己去翻端口号。
/// C-05：回环地址判定——解析 authority 取 host 比较，显式拒绝带 userinfo
///（`user:pass@host`）的形似回环地址，避免 `http://127.0.0.1:80@evil.com/`
/// 这类前缀绕过。
pub(crate) fn is_loopback_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://").or_else(|| url.strip_prefix("https://")) else {
        return false;
    };
    // authority 到第一个 /、?、# 结束（"?token=..." 直接跟在 host:port 后时
    // 没有 path，旧实现 split('/') 会把 query 一起算进 authority）。
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    if authority.contains('@') {
        return false;
    }
    // 剥端口：旧实现 rsplit(':').next() 取到的是端口号而不是主机名——
    // 桌面壳的 location.origin 永远带端口（127.0.0.1:7789），于是 host 被
    // 解析成 "7789"，回环校验恒失败，「在浏览器中打开」点了没反应。
    let host = if let Some(stripped) = authority.strip_prefix('[') {
        stripped.split(']').next().unwrap_or(stripped).to_string()
    } else {
        match authority.rsplit_once(':') {
            Some((h, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => {
                h.to_string()
            }
            _ => authority.to_string(),
        }
    };
    let host = host.to_ascii_lowercase();
    matches!(host.as_str(), "localhost" | "::1")
        || host
            .parse::<std::net::Ipv4Addr>()
            .map(|ip| ip.is_loopback())
            .unwrap_or(false)
        || host
            .parse::<std::net::Ipv6Addr>()
            .map(|ip| ip.is_loopback())
            .unwrap_or(false)
}

pub(crate) async fn service_open(
    Json(r): Json<OpenUrlReq>,
) -> Response {
    let url = r.url.trim();
    // 只允许打开本机地址：这个接口是「打开发布页」，不是通用 URL 启动器。
    if !is_loopback_url(url) {
        return bad_request("only loopback URLs may be opened from here");
    }
    match crate::computer::spawn_system_browser(url) {
        Ok(_) => Json(json!({"ok": true})).into_response(),
        Err(e) => server_error(e),
    }
}

/// POST /api/open-external —— 用户点外链时交给系统默认浏览器。
///
/// 与 `service_open` 的区别是这里接受任意 http/https 地址：它是 WebView
/// 打不开新标签（没有 new-window handler）时的唯一出路。仍然只认
/// http/https，避免这个接口被当成任意命令启动器使用。
pub(crate) async fn open_external(
    Json(r): Json<OpenUrlReq>,
) -> Response {
    let url = r.url.trim();
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return bad_request("only http(s) URLs may be opened");
    }
    // 控制字符会把 cmd /C start 拆成多条命令，必须在拼进 shell 前挡掉。
    if url.chars().any(|c| c.is_control()) {
        return bad_request("invalid URL");
    }
    match crate::computer::spawn_system_browser(url) {
        Ok(_) => Json(json!({"ok": true})).into_response(),
        Err(e) => server_error(e),
    }
}

/// POST /api/shutdown —— 停掉本地服务进程。
///
/// 先回响应再退出：直接 `exit` 会让客户端拿到连接被重置而不是「已停止」。
pub(crate) async fn shutdown_service(
) -> Response {
    tracing::info!("shutdown requested from the UI");
    tokio::spawn(async {
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        std::process::exit(0);
    });
    Json(json!({"ok": true})).into_response()
}

