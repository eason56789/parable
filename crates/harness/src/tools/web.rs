//! `web_fetch`: pull a URL and reduce it to readable text.
//!
//! Deliberately dependency-free: scripts, styles, and markup are stripped with a
//! small hand-rolled parser rather than a full HTML engine.

use super::*;
use futures::StreamExt;
use serde_json::Value;
use std::net::{IpAddr, SocketAddr};

/// 响应体硬上限:超过就停止下载,防止巨型响应拖垮内存。
const MAX_BODY_BYTES: usize = 10 * 1024 * 1024;

pub async fn fetch(a: &Value, ctx: &ToolCtx) -> Result<ToolOutcome, HarnessError> {
    let url = a["url"].as_str().unwrap_or("").to_string();
    if url.is_empty() {
        return Err(HarnessError::Tool("`url` is required".into()));
    }
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err(HarnessError::Tool(format!(
            "only http/https URLs are supported, got {url}"
        )));
    }
    let max_bytes = a["max_bytes"].as_u64().unwrap_or(20_000) as usize;

    ctx.authorize("web_fetch", &url, Risk::Network).await?;

    let mut current = url.clone();
    let mut resp = None;
    for _ in 0..6 {
        // DNS 重绑定防线（P1）：每一跳都独立「解析 → 校验 → 钉住」。
        // 只校验不钉住是不够的——reqwest 之后会再次独立解析,两次解析之间
        // DNS 记录可以被换掉,连接就会落到内网。校验通过的 IP 直接注入
        // client 的 resolve 覆盖表,连接只许落在已校验的地址上。
        let (host, port, addrs) = resolve_public_addrs(&current).await?;
        let client = pinned_client(&host, port, &addrs, 15, 45, "Parable-Harness/0.1")?;
        let r = client.get(&current).send().await?;
        let status = r.status();
        if status.is_redirection() {
            let loc = r
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string();
            current = resolve_redirect(&current, &loc).ok_or_else(|| {
                HarnessError::Tool(format!("unsupported redirect target `{loc}` from {current}"))
            })?;
            continue;
        }
        resp = Some(r);
        break;
    }
    let resp = resp.ok_or_else(|| HarnessError::Tool(format!("too many redirects fetching {url}")))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(HarnessError::Tool(format!("HTTP {status} fetching {url}")));
    }
    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    // 流式累积到上限即停,不给巨型响应整块进内存的机会
    let (body, clipped) = read_body_capped(resp, MAX_BODY_BYTES).await?;

    let text = if content_type.contains("json") {
        serde_json::from_str::<Value>(&body)
            .map(|v| serde_json::to_string_pretty(&v).unwrap_or_else(|_| body.clone()))
            .unwrap_or(body.clone())
    } else if content_type.contains("html") || body.trim_start().starts_with('<') {
        html_to_text(&body)
    } else {
        body.clone()
    };

    let text = if text.len() > max_bytes {
        let mut end = max_bytes;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}…\n[truncated]", &text[..end])
    } else {
        text
    };

    let text = if clipped {
        format!("{text}\n\n[response body truncated at the 10 MB download limit]")
    } else {
        text
    };

    Ok(ToolOutcome {
        ok: true,
        title: format!("Fetched {url} · {} chars", text.len()),
        display: DisplayKind::Plain(text.clone()),
        for_model: format!("Fetched {url} ({} bytes of text):\n\n{}", body.len(), text),
    })
}

/// 流式读取响应体,超过 cap 停止下载并返回截断标记。
async fn read_body_capped(
    resp: reqwest::Response,
    cap: usize,
) -> Result<(String, bool), HarnessError> {
    let (bytes, clipped) = read_bytes_capped(resp, cap).await?;
    Ok((String::from_utf8_lossy(&bytes).into_owned(), clipped))
}

/// 同 [`read_body_capped`],但保留原始字节——图片代理需要二进制而不是 lossy 文本。
async fn read_bytes_capped(
    resp: reqwest::Response,
    cap: usize,
) -> Result<(Vec<u8>, bool), HarnessError> {
    let mut out: Vec<u8> = Vec::new();
    let mut clipped = false;
    let mut stream = resp.bytes_stream();
    while let Some(item) = stream.next().await {
        let chunk = item?;
        if out.len() + chunk.len() > cap {
            let remain = cap.saturating_sub(out.len());
            out.extend_from_slice(&chunk[..remain.min(chunk.len())]);
            clipped = true;
            break;
        }
        out.extend_from_slice(&chunk);
    }
    Ok((out, clipped))
}

/// 远程图片下载上限:聊天里嵌入的图大多是截图/图表,4 MB 足够;超过就拒绝,
/// 不让一个指向巨型资源的 `![](…)` 把内存吃光。
const MAX_REMOTE_IMAGE_BYTES: usize = 4 * 1024 * 1024;

/// 抓一张远程图片(给 `/api/img-proxy` 用)。
///
/// 和 `web_fetch` 走同一套 SSRF 防线:每一跳都「解析 → 校验 → 钉住」,重定向
/// 手动跟随且每跳复检,连接只落在已校验地址上。只接受嗅探出来确实是图片的
/// 响应——把任意 URL 当图片转发等于开一个开放的读取代理。
pub async fn fetch_image(url: &str) -> Result<(Vec<u8>, String), HarnessError> {
    let mut current = url.to_string();
    for _ in 0..5 {
        let (host, port, addrs) = resolve_public_addrs(&current).await?;
        let client = pinned_client(&host, port, &addrs, 10, 20, "Parable-Harness/0.1")?;
        let r = client.get(&current).send().await?;
        let status = r.status();
        if status.is_redirection() {
            let loc = r
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string();
            current = resolve_redirect(&current, &loc).ok_or_else(|| {
                HarnessError::Tool(format!("unsupported redirect target `{loc}` from {current}"))
            })?;
            continue;
        }
        if !status.is_success() {
            return Err(HarnessError::Tool(format!("HTTP {status} fetching {url}")));
        }
        let (bytes, clipped) = read_bytes_capped(r, MAX_REMOTE_IMAGE_BYTES).await?;
        if clipped {
            return Err(HarnessError::Tool(format!(
                "image at {url} exceeds the 4 MB proxy limit"
            )));
        }
        let name = current
            .rsplit(['/', '?', '#'])
            .next()
            .unwrap_or("image");
        let Some(mime) = crate::wsfs::image_mime(name, &bytes) else {
            return Err(HarnessError::Tool(format!(
                "{url} did not return a recognised image"
            )));
        };
        return Ok((bytes, mime.to_string()));
    }
    Err(HarnessError::Tool(format!(
        "too many redirects fetching image {url}"
    )))
}

/// SSRF 防护 + DNS 重绑定防线:解析 URL 主机并检查每个解析结果的 IP,
/// 环回/私网/链路本地/未指定/唯一本地等一律拒绝;主机无法解析同样拒绝。
/// 与旧版 [`assert_remote_public`] 的区别:校验通过的地址**带端口返回**,
/// 调用方用 [`pinned_client`] 把它们注入 reqwest 的 resolve 覆盖表——
/// 「校验」与「连接」必须用同一份地址,否则 reqwest 再次独立解析时 DNS
/// 记录可被换掉(TOCTOU),连接就落到内网。DNS 放阻塞线程执行,避免卡住
/// 异步运行时。
async fn resolve_public_addrs(url: &str) -> Result<(String, u16, Vec<SocketAddr>), HarnessError> {
    let host = extract_host(url)
        .ok_or_else(|| HarnessError::Tool(format!("cannot parse host from {url}")))?;
    let port = extract_port(url);
    let value = host.clone();
    let addrs = tokio::task::spawn_blocking(move || {
        use std::net::ToSocketAddrs;
        (value.as_str(), 0u16)
            .to_socket_addrs()
            .map(|it| it.map(|a| a.ip()).collect::<Vec<_>>())
    })
    .await
    .map_err(|e| HarnessError::Tool(format!("host lookup failed: {e}")))?
    .map_err(|e| HarnessError::Tool(format!("cannot resolve host of {url}: {e}")))?;
    if addrs.is_empty() {
        return Err(HarnessError::Tool(format!(
            "host of {url} resolved to no addresses"
        )));
    }
    for ip in &addrs {
        if !is_public_ip(*ip) {
            return Err(HarnessError::Tool(format!(
                "refusing to fetch {url}: {ip} is a loopback/private/link-local address"
            )));
        }
    }
    let pinned: Vec<SocketAddr> = addrs.into_iter().map(|ip| SocketAddr::new(ip, port)).collect();
    Ok((host, port, pinned))
}

/// 用已校验地址构建 client:`resolve(host, addr)` 把 IP 写进 reqwest 的
/// DNS 覆盖表,连接阶段不再自行解析。每跳重建 client(ClientBuilder 不可
/// clone),超时/UA/关自动重定向等参数与原实现一致。
fn pinned_client(
    host: &str,
    port: u16,
    addrs: &[SocketAddr],
    connect_secs: u64,
    total_secs: u64,
    ua: &str,
) -> Result<reqwest::Client, HarnessError> {
    pinned_client_mode(host, port, addrs, connect_secs, total_secs, ua, false)
}

/// [`pinned_client`] 的直连/代理模式版本：`direct=true` 时显式绕过全局代理
/// （web_search 在代理失效时对单个引擎做直连回退用；固定公共搜索端点，
/// 仍走同一套 DNS 校验 + IP 钉住，不会变成任意 SSRF 通道）。
fn pinned_client_mode(
    host: &str,
    port: u16,
    addrs: &[SocketAddr],
    connect_secs: u64,
    total_secs: u64,
    ua: &str,
    direct: bool,
) -> Result<reqwest::Client, HarnessError> {
    let b = if direct {
        reqwest::Client::builder()
    } else {
        crate::config::apply_proxy(reqwest::Client::builder())
    };
    let mut b = b
        .connect_timeout(std::time::Duration::from_secs(connect_secs))
        .timeout(std::time::Duration::from_secs(total_secs))
        .user_agent(ua)
        // 关闭 reqwest 自动重定向:每一跳连网前都做 SSRF 复检。
        // 事后只查最终 URL 拦不住——内网连接在中间跳已经发生。
        .redirect(reqwest::redirect::Policy::none());
    for a in addrs {
        // 端口统一换成本跳 URL 的端口:resolve 的 SocketAddr 必须指向真实
        // 服务端口,解析返回的 0 端口只是占位。
        b = b.resolve(host, SocketAddr::new(a.ip(), port));
    }
    Ok(b.build()?)
}

/// URL 的显式端口;缺省按 scheme 回退(http 80 / https 443)。
fn extract_port(url: &str) -> u16 {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    let authority = rest
        .split(|c| c == '/' || c == '?' || c == '#')
        .next()
        .unwrap_or("");
    let authority = authority
        .rsplit_once('@')
        .map(|(_, h)| h)
        .unwrap_or(authority);
    if let Some(open) = authority.strip_prefix('[') {
        if let Some(close) = open.find(']') {
            if let Some(p) = open[close + 1..].strip_prefix(':') {
                if let Ok(n) = p.parse() {
                    return n;
                }
            }
        }
    } else if let Some((_, p)) = authority.rsplit_once(':') {
        if let Ok(n) = p.parse() {
            return n;
        }
    }
    if url.starts_with("https") { 443 } else { 80 }
}

/// 从 URL 里取主机名:去 scheme/userinfo/端口;IPv6 字面量取方括号内的部分。
fn extract_host(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let authority_end = rest
        .find(|c| c == '/' || c == '?' || c == '#')
        .unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let authority = authority
        .rsplit_once('@')
        .map(|(_, h)| h)
        .unwrap_or(authority);
    if let Some(open) = authority.strip_prefix('[') {
        let close = open.find(']')?;
        return Some(open[..close].to_string());
    }
    let host = authority.split(':').next()?;
    if host.is_empty() {
        None
    } else {
        Some(host.to_string())
    }
}

/// 目标 IP 校验:环回/私网/链路本地/未指定/唯一本地/CGNAT/组播保留段拒绝。
fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            !(
                v4.is_loopback() // 127.0.0.0/8
                || v4.is_private() // 10.0.0.0/8、172.16.0.0/12、192.168.0.0/16
                || v4.is_link_local() // 169.254.0.0/16
                || v4.is_unspecified() // 0.0.0.0
                || o[0] == 0 // 0.0.0.0/8 "本网络"段
                || (o[0] == 100 && (64..=127).contains(&o[1])) // 100.64.0.0/10 CGNAT
                || v4.is_multicast() // 224.0.0.0/4
                || v4.is_broadcast() // 255.255.255.255
                || o[0] >= 240 // 240.0.0.0/4 保留段
            )
        }
        IpAddr::V6(v6) => {
            // IPv4 映射地址按内嵌 IPv4 校验,防 `::ffff:10.0.0.1` 绕过
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public_ip(IpAddr::V4(v4));
            }
            let seg = v6.segments();
            !(
                v6.is_loopback() // ::1
                || v6.is_unspecified() // ::
                || (seg[0] & 0xfe00) == 0xfc00 // fc00::/7 唯一本地
                || (seg[0] & 0xffc0) == 0xfe80 // fe80::/10 链路本地
                || v6.is_multicast()
            )
        }
    }
}

/// 解析重定向 Location 为绝对 URL。处理绝对地址与根相对路径两种常见形态;
/// 其它形态罕见,直接拒绝以免拼出意外目标。
fn resolve_redirect(base: &str, loc: &str) -> Option<String> {
    let loc = loc.trim();
    if loc.is_empty() {
        return None;
    }
    if loc.starts_with("http://") || loc.starts_with("https://") {
        return Some(loc.to_string());
    }
    if let Some(path) = loc.strip_prefix('/') {
        let (scheme, rest) = base.split_once("://")?;
        let authority = rest
            .split(|c| c == '/' || c == '?' || c == '#')
            .next()?;
        return Some(format!("{scheme}://{authority}/{path}"));
    }
    None
}

/// Strip tags, drop script/style/noscript/svg, collapse whitespace.
pub fn html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 3);
    let mut in_skip = false;
    let mut skip_tag = String::new();
    let mut in_tag = false;
    let mut tag = String::new();
    // 属性引号状态:引号里的 '>' 是内容不是标签结束(如 title="a>b")
    let mut quote: Option<char> = None;
    let mut chars = html.chars().peekable();

    while let Some(c) = chars.next() {
        match c {
            '<' => {
                in_tag = true;
                tag.clear();
                quote = None;
            }
            '>' => {
                if in_tag && quote.is_none() {
                    in_tag = false;
                    // 自闭合写法(<br/>、<div />)容忍尾部的 '/'
                    let t = tag.trim().trim_end_matches('/').to_ascii_lowercase();
                    if in_skip {
                        if t.starts_with(&format!("/{skip_tag}")) {
                            in_skip = false;
                        }
                    } else if t.starts_with("script")
                        || t.starts_with("style")
                        || t.starts_with("noscript")
                        || t.starts_with("svg")
                        || t.starts_with("head")
                    {
                        in_skip = true;
                        skip_tag = t.split_whitespace().next().unwrap_or("").trim_start_matches('/').to_string();
                    } else if matches!(
                        t.split_whitespace().next().unwrap_or(""),
                        "p" | "div" | "br" | "li" | "tr" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
                            | "section" | "article" | "header" | "footer" | "blockquote"
                    ) {
                        out.push('\n');
                    }
                    tag.clear();
                } else if in_tag {
                    tag.push(c); // 引号内的 '>' 属于属性内容
                } else if !in_skip {
                    out.push(c);
                }
            }
            _ => {
                if in_tag {
                    if let Some(q) = quote {
                        if c == q {
                            quote = None;
                        }
                    } else if c == '"' || c == '\'' {
                        quote = Some(c);
                    }
                    tag.push(c);
                } else if !in_skip {
                    out.push(c);
                }
            }
        }
    }

    // Decode the entities that matter for readability (named + numeric forms).
    let out = decode_entities(&out);

    // Collapse runs of blank lines and trim trailing spaces per line.
    let mut result = String::new();
    let mut blank = 0usize;
    for line in out.lines() {
        let t = line.trim_end();
        if t.is_empty() {
            blank += 1;
            if blank > 1 {
                continue;
            }
        } else {
            blank = 0;
        }
        result.push_str(t);
        result.push('\n');
    }
    result.trim().to_string()
}

/// 解码 HTML 实体:常见命名实体 + 数字形式(&#NN; 十进制 / &#xHH; 十六进制)
/// 与 &apos;。未识别的实体原样保留。
fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '&' {
            out.push(c);
            continue;
        }
        // 收一个实体名(到 ';' 为止,最长 10 个字符);收不到就原样吐回
        let mut name = String::new();
        let mut found = false;
        while let Some(&n) = chars.peek() {
            if n == ';' {
                chars.next();
                found = true;
                break;
            }
            if !n.is_ascii_alphanumeric() && n != '#' && n != 'x' && n != 'X' {
                break;
            }
            if name.len() >= 10 {
                break;
            }
            name.push(n);
            chars.next();
        }
        if !found {
            out.push('&');
            out.push_str(&name);
            continue;
        }
        let decoded = if let Some(hex) = name.strip_prefix("#x").or_else(|| name.strip_prefix("#X")) {
            u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
        } else if let Some(dec) = name.strip_prefix('#') {
            dec.parse::<u32>().ok().and_then(char::from_u32)
        } else {
            match name.as_str() {
                "nbsp" => Some(' '),
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "mdash" => Some('—'),
                "hellip" => Some('…'),
                _ => None,
            }
        };
        match decoded {
            Some(ch) => out.push(ch),
            None => {
                out.push('&');
                out.push_str(&name);
                out.push(';');
            }
        }
    }
    out
}

const SEARCH_PER_PLATFORM_SECS: u64 = 12;
const SEARCH_ENGINE_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36";

#[derive(Debug, Clone)]
struct EngineSearchResult {
    text: String,
    items: Vec<SearchItem>,
}

struct AnySearchOutcome {
    count: usize,
    text: String,
    items: Vec<SearchItem>,
    err: Option<String>,
}

/// 单个搜索源的一次抓取：固定公共搜索 URL，手动 6 跳重定向，每跳独立
/// 「解析→校验→钉住 IP」。`direct=true` 时不走全局代理（单引擎容错回退）。
/// 除了给模型的纯文本，还会把 HTML 结果页解析成结构化条目，供界面统一渲染。
async fn search_engine_once(
    label: &str,
    url: &str,
    per_engine: usize,
    direct: bool,
) -> Result<EngineSearchResult, String> {
    let mut current = url.to_string();
    let mut resp = None;
    for _ in 0..6 {
        let (host, port, addrs) = resolve_public_addrs(&current)
            .await
            .map_err(|e| e.to_string())?;
        let client = pinned_client_mode(&host, port, &addrs, 6, 30, SEARCH_ENGINE_UA, direct)
            .map_err(|e| e.to_string())?;
        let r = client
            .get(&current)
            .send()
            .await
            .map_err(|e| format!("请求失败: {e}"))?;
        let status = r.status();
        if status.is_redirection() {
            let loc = r
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string();
            current = resolve_redirect(&current, &loc)
                .ok_or_else(|| format!("unsupported redirect target `{loc}` from {current}"))?;
            continue;
        }
        resp = Some(r);
        break;
    }
    let resp = resp.ok_or_else(|| "重定向次数过多".to_string())?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("HTTP {status}"));
    }
    let ctype = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    // P3 资源上限：响应体与 fetch 同一口径——10MB 流式截断。
    let (body, _) = read_body_capped(resp, MAX_BODY_BYTES)
        .await
        .map_err(|e| format!("读取失败: {e}"))?;
    let is_html = ctype.contains("html") || body.trim_start().starts_with('<');
    let text = if is_html { html_to_text(&body) } else { body.clone() };
    if is_blocked(&text) {
        return Err("该平台返回了反爬验证页，未取得结果".to_string());
    }
    let clipped = clip(&text, per_engine);
    if clipped.trim().is_empty() {
        return Err("无结果".to_string());
    }
    let items = if is_html { parse_engine_items(label, &body) } else { Vec::new() };
    Ok(EngineSearchResult { text: clipped, items })
}

/// 单个搜索源带容错：先按配置（可能走代理）尝试，失败且当前配置了代理时
/// 立刻直连重试一次。只影响这一个引擎，不影响其它引擎的并发结果。
async fn search_engine_attempt(
    label: &str,
    url: &str,
    per_engine: usize,
) -> Result<EngineSearchResult, String> {
    let url = url.to_string();
    let label = label.to_string();
    let run = |direct: bool, url: String| {
        let label = label.clone();
        async move {
            match tokio::time::timeout(
                std::time::Duration::from_secs(SEARCH_PER_PLATFORM_SECS),
                search_engine_once(&label, &url, per_engine, direct),
            )
            .await
            {
                Ok(v) => v,
                Err(_) => Err(format!("超时（>{SEARCH_PER_PLATFORM_SECS}s）")),
            }
        }
    };
    let first = run(false, url.clone()).await;
    if first.is_ok() || !crate::config::has_proxy() {
        return first;
    }
    match run(true, url).await {
        Ok(v) => Ok(v),
        Err(e2) => Err(format!(
            "{}；直连回退失败: {e2}",
            first.err().unwrap_or_default()
        )),
    }
}

/// AnySearch 聚合 API 的单次带容错调用（代理失败→直连回退）。
async fn anysearch_with_fallback(
    key: &str,
    query: &str,
) -> Option<AnySearchOutcome> {
    let once = |direct: bool, key: String, query: String| async move {
        let mut b = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(6))
            .timeout(std::time::Duration::from_secs(30));
        if !direct {
            b = crate::config::apply_proxy(b);
        }
        let ac = match b.build() {
            Ok(c) => c,
            Err(e) => return Err(e.to_string()),
        };
        match tokio::time::timeout(
            std::time::Duration::from_secs(SEARCH_PER_PLATFORM_SECS),
            anysearch_call_with_items(&ac, &key, &query, 8, "", "", "", None, false),
        )
        .await
        {
            Ok(Ok((n, text, items))) => Ok((n, text, items)),
            Ok(Err(e)) => Err(e.to_string()),
            Err(_) => Err(format!("超时（>{SEARCH_PER_PLATFORM_SECS}s）")),
        }
    };
    let first = once(false, key.to_string(), query.to_string()).await;
    let final_res = match first {
        Ok(v) => Ok(v),
        Err(e1) => {
            if crate::config::has_proxy() {
                match once(true, key.to_string(), query.to_string()).await {
                    Ok(v) => Ok(v),
                    Err(e2) => Err(format!("{e1}；直连回退失败: {e2}")),
                }
            } else {
                Err(e1)
            }
        }
    };
    match final_res {
        Ok((n, text, items)) => Some(AnySearchOutcome { count: n, text, items, err: None }),
        Err(e) => Some(AnySearchOutcome { count: 0, text: String::new(), items: Vec::new(), err: Some(e) }),
    }
}

/// AnySearch 调用一次同时产出渲染文本与结构化条目（供多平台统一卡片使用）。
async fn anysearch_call_with_items(
    client: &reqwest::Client,
    key: &str,
    query: &str,
    max_results: u32,
    tag: &str,
    zone: &str,
    language: &str,
    params: Option<&Value>,
    need_content: bool,
) -> Result<(usize, String, Vec<SearchItem>), HarnessError> {
    let v = anysearch_call_raw(client, key, query, max_results, tag, zone, language, params).await?;
    let items = parse_anysearch_items(&v, need_content)?;
    let n = items.len();
    let text = parse_anysearch(&v, need_content)?.1;
    Ok((n, text, items))
}

/// 搜索档位：`quick` = 轻量单次搜索（少量结果，够简单事实题直接作答）；
/// `deep` = 深度调研（更多结果 / 全引擎覆盖 / 可带正文）。
/// 缺省是 `quick` —— 常识型问题不应该被当成长篇调研来跑。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchDepth {
    Quick,
    Deep,
}

impl SearchDepth {
    pub fn as_str(self) -> &'static str {
        match self {
            SearchDepth::Quick => "quick",
            SearchDepth::Deep => "deep",
        }
    }

    pub fn is_deep(self) -> bool {
        matches!(self, SearchDepth::Deep)
    }
}

/// 解析 `depth` 参数：缺省/空 = quick；只认 quick / deep，其它值明确报错
/// 而不是悄悄当成 quick 或 deep 跑。
pub fn parse_search_depth(a: &Value) -> Result<SearchDepth, HarnessError> {
    let raw = a["depth"].as_str().unwrap_or("").trim().to_ascii_lowercase();
    match raw.as_str() {
        "" | "quick" => Ok(SearchDepth::Quick),
        "deep" => Ok(SearchDepth::Deep),
        other => Err(HarnessError::Tool(format!(
            "未知的 depth `{other}`；可选：quick（默认，简单事实题一次轻量搜索）/ deep（复杂调研，可同轮并行多次调用）"
        ))),
    }
}

/// quick 档（引擎抓取）只保留的两个源：Bing + DuckDuckGo，反爬少、返回快；
/// 不再 5 个平台全抓，避免一次常识搜索扫出上万字上下文。
const QUICK_ENGINES: [&str; 2] = ["必应 (Bing)", "DuckDuckGo"];

/// 引擎档位的查询目标：(label, search url)。deep = 5 个平台全抓；
/// quick = 只留 [`QUICK_ENGINES`] 里的 2 个。
fn engine_targets(query: &str, deep: bool) -> Vec<(&'static str, String)> {
    let all: Vec<(&'static str, String)> = vec![
        ("必应 (Bing)", format!("https://www.bing.com/search?q={}", urlencode(query))),
        ("百度 (Baidu)", format!("https://www.baidu.com/s?wd={}", urlencode(query))),
        ("360搜索", format!("https://www.so.com/s?q={}", urlencode(query))),
        ("DuckDuckGo", format!("https://html.duckduckgo.com/html/?q={}", urlencode(query))),
        ("搜狗 (Sogou)", format!("https://www.sogou.com/web?query={}", urlencode(query))),
    ];
    if deep {
        all
    } else {
        all.into_iter().filter(|(l, _)| QUICK_ENGINES.contains(l)).collect()
    }
}

/// Multi-engine web search.
///
/// Queries several public search endpoints in parallel, converts each results
/// page to text, and returns them concatenated with a per-platform header —
/// the same shape as a hand-run multi-platform search.
///
/// 单个引擎失败只影响它自己：每个源独立超时，配了代理时失败自动直连重试
/// 一次；当 `multi` 偏好下 5 个引擎全部失败，再用 AnySearch 聚合 API 兜底，
/// 不再出现代理一断就 0/5 全灭、什么结果都没有的情况。 Engines that block the request (Baidu's
/// anti-bot interstitial, for instance) are reported honestly as blocked rather
/// than dropped or faked.
///
/// 档位：quick 只抓 [`QUICK_ENGINES`] 里的 2 个源、单源字符上限压到 1200，
/// 不做 AnySearch 兜底；deep 才是 5 个源 full 抓取。
pub async fn multi_search(a: &Value, ctx: &ToolCtx) -> Result<ToolOutcome, HarnessError> {
    let query = a["query"].as_str().unwrap_or("").trim().to_string();
    if query.is_empty() {
        return Err(HarnessError::Tool("`query` is required".into()));
    }
    let depth = parse_search_depth(a)?;
    let deep = depth.is_deep();
    let per_engine = a["max_bytes"]
        .as_u64()
        .unwrap_or(if deep { 3500 } else { 1200 }) as usize;

    ctx.authorize("web_search", &query, Risk::Network).await?;

    // 偏好裁剪查询源：anysearch → 只查 AnySearch 聚合 API；multi → 只跑引擎
    // 抓取；其余（auto/deepseek/空）→ AnySearch 先行 + 引擎补齐。
    // AnySearch 匿名可调（服务端按 IP 限流），配了 key 走 bearer。2026-11 实测
    // /v1/search 不带 tag 即通用搜索、返回真实网络结果；老实现撞上的
    // 「裁判文书库」是当时 API 的默认垂直域行为，不再复现。
    let pref = ctx.search_pref.as_str();
    let anysearch_on = pref != "multi";
    let engines_on = pref != "anysearch";
    // (label, search url)
    let engines: Vec<(&str, String)> = if engines_on {
        engine_targets(&query, deep)
    } else {
        Vec::new()
    };

    // 每个平台独立超时：弱网下单个源拖到 30s，串行执行就会卡死在第一个慢
    // 平台上。12s 是「弱网还能回」与「别让人干等」的折中；超时的源如实
    // 标注，其它平台的结果照常返回。各引擎抓取走与 web_fetch 相同的手动
    // 重定向 + 逐跳钉 IP；AnySearch 走固定 API 端点（不接受模型给的 URL）。

    let total_platforms = engines.len() + usize::from(anysearch_on);
    let mut out = format!(
        "=== {} === 关键词: {query} 搜索平台: {} 个{}\n",
        if engines_on { "多平台搜索结果" } else { "AnySearch 搜索结果" },
        total_platforms,
        if deep { "" } else { "（quick 快速档）" }
    );
    let mut ok_count = 0usize;
    // 界面统一成结构化搜索卡片：每个平台最多取若干条，跨平台按 URL/标题去重。
    let per_engine_display = if deep { 5 } else { 3 };
    let mut display_items: Vec<SearchItem> = Vec::new();

    // AnySearch 与各引擎**并发**抓取，每个源独立超时；AnySearch 走带容错的
    // helper（代理失败自动直连回退）。
    let key = anysearch_key(ctx);
    let aq = query.clone();
    let anysearch_fut = async move {
        if !anysearch_on {
            return None;
        }
        anysearch_with_fallback(&key, &aq).await
    };

    let engine_futs = engines.into_iter().map(|(label, url)| {
        async move {
            let res = search_engine_attempt(label, &url, per_engine).await;
            (label, url, res)
        }
    });

    let (anysearch_res, engine_res) =
        tokio::join!(anysearch_fut, futures::future::join_all(engine_futs));

    if let Some(res) = anysearch_res {
        out.push_str("\n【AnySearch】\n");
        match res.err {
            None if res.count > 0 => {
                ok_count += 1;
                out.push_str(&res.text);
                out.push('\n');
                append_display_items(&mut display_items, res.items, "AnySearch", per_engine_display);
            }
            None => out.push_str("(无结果)\n"),
            Some(e) => out.push_str(&format!("(请求失败: {e})\n")),
        }
    }

    for (label, url, res) in engine_res {
        out.push_str(&format!("\n【{label}】\nURL: {url}\n"));
        match res {
            Ok(fetched) => {
                ok_count += 1;
                out.push_str(&fetched.text);
                out.push('\n');
                append_display_items(&mut display_items, fetched.items, label, per_engine_display);
            }
            Err(e) => out.push_str(&format!("({e})\n")),
        }
    }

    // multi 偏好下所有抓取引擎都失败（典型：共享代理断开/被拦）时，用
    // AnySearch 聚合 API 兜底一次，避免整次搜索 0 结果返回。
    // quick 档不兜底：轻量单搜就是要一次到齐，别偷偷扩成第二个供应商。
    if deep && ok_count == 0 && engines_on && !anysearch_on {
        let key2 = anysearch_key(ctx);
        if let Some(res) = anysearch_with_fallback(&key2, &query).await {
            out.push_str("\n【AnySearch · 兜底】\n");
            match res.err {
                None if res.count > 0 => {
                    ok_count += 1;
                    out.push_str(&res.text);
                    out.push('\n');
                    append_display_items(&mut display_items, res.items, "AnySearch", per_engine_display);
                }
                None => out.push_str("(无结果)\n"),
                Some(e) => out.push_str(&format!("(请求失败: {e})\n")),
            }
        }
    }

    out.push_str(&format!(
        "\n=== 结束 === 成功获取 {} / {} 个平台\n",
        ok_count,
        total_platforms
    ));

    let display = if display_items.is_empty() {
        DisplayKind::Plain(out.clone())
    } else {
        DisplayKind::Search {
            query: query.clone(),
            provider: if engines_on { "multi".into() } else { "anysearch".into() },
            depth: depth.as_str().into(),
            items: display_items,
        }
    };
    Ok(ToolOutcome {
        ok: ok_count > 0,
        title: format!("Searched “{query}” · {ok_count}/{total_platforms} platforms"),
        display,
        for_model: out,
    })
}

fn append_display_items(
    all: &mut Vec<SearchItem>,
    items: Vec<SearchItem>,
    source: &str,
    limit: usize,
) {
    let mut added = 0usize;
    for mut it in items {
        if added >= limit {
            break;
        }
        let url = clean_result_url(&it.url);
        let title = it.title.trim().to_string();
        if title.is_empty() || !is_http_url(&url) {
            continue;
        }
        let bare = url.trim_end_matches('/').to_lowercase();
        if all.iter().any(|x| x.url.trim_end_matches('/').to_lowercase() == bare) {
            continue;
        }
        it.title = title;
        it.url = url;
        it.source = source.to_string();
        all.push(it);
        added += 1;
    }
}

fn is_http_url(url: &str) -> bool {
    let u = url.trim().to_ascii_lowercase();
    u.starts_with("http://") || u.starts_with("https://")
}

fn clean_result_url(raw: &str) -> String {
    let u = decode_entities(raw.trim()).trim().to_string();
    if let Some(rest) = u.strip_prefix("//") {
        format!("https://{rest}")
    } else {
        u
    }
}

fn inline_text(fragment: &str) -> String {
    html_to_text(fragment)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn html_attr(tag: &str, name: &str) -> Option<String> {
    let pat = format!(
        r#"(?is)\b{}\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))"#,
        regex::escape(name)
    );
    let re = regex::Regex::new(&pat).ok()?;
    let caps = re.captures(tag)?;
    let raw = caps.get(1).or_else(|| caps.get(2)).or_else(|| caps.get(3))?.as_str();
    Some(decode_entities(raw).trim().to_string())
}

fn find_first_attr_value(html: &str, name: &str) -> Option<String> {
    let tag_re = regex::Regex::new(r#"(?is)<[a-zA-Z][^>]*>"#).ok()?;
    for m in tag_re.find_iter(html) {
        if let Some(v) = html_attr(m.as_str(), name) {
            if !v.is_empty() {
                return Some(v);
            }
        }
    }
    None
}

fn first_anchor_href_title(fragment: &str) -> Option<(String, String)> {
    let re = regex::Regex::new(r#"(?is)<a\b([^>]*)>(.*?)</a>"#).ok()?;
    for caps in re.captures_iter(fragment) {
        let attrs = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        let inner = caps.get(2).map(|m| m.as_str()).unwrap_or("");
        let Some(href) = html_attr(attrs, "href") else { continue; };
        if href.trim().is_empty() {
            continue;
        }
        let title = inline_text(inner);
        if !title.is_empty() {
            return Some((href, title));
        }
    }
    None
}

fn heading_anchor(block: &str) -> Option<(String, String)> {
    let re = regex::Regex::new(r#"(?is)<h[123]\b[^>]*>.*?</h[123]>"#).ok()?;
    for m in re.find_iter(block) {
        if let Some(x) = first_anchor_href_title(m.as_str()) {
            return Some(x);
        }
    }
    None
}

fn first_regex_text(html: &str, pat: &str) -> String {
    let Ok(re) = regex::Regex::new(pat) else { return String::new(); };
    for caps in re.captures_iter(html) {
        let inner = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        let text = inline_text(inner);
        if !text.is_empty() {
            return text;
        }
    }
    String::new()
}

fn percent_decode(s: &str) -> String {
    fn hex(b: u8) -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    }
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0usize;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        if b[i] == b'+' {
            out.push(b' ');
        } else {
            out.push(b[i]);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn ddg_real_url(href: &str) -> String {
    let h = clean_result_url(href);
    if let Some(idx) = h.find("uddg=") {
        let rest = &h[idx + 5..];
        let val = rest.split('&').next().unwrap_or("");
        if !val.is_empty() {
            return percent_decode(val);
        }
    }
    h
}

fn sogou_real_url(href: &str) -> String {
    let u = clean_result_url(href);
    if u.starts_with('/') {
        format!("https://www.sogou.com{u}")
    } else {
        u
    }
}

fn parse_engine_items(label: &str, html: &str) -> Vec<SearchItem> {
    let l = label.to_ascii_lowercase();
    if l.contains("bing") {
        parse_bing_results(html)
    } else if l.contains("baidu") || label.contains("百度") {
        parse_baidu_results(html)
    } else if label.contains("360") {
        parse_so_results(html)
    } else if l.contains("duckduckgo") {
        parse_ddg_results(html)
    } else if l.contains("sogou") || label.contains("搜狗") {
        parse_sogou_results(html)
    } else {
        Vec::new()
    }
}

fn parse_bing_results(html: &str) -> Vec<SearchItem> {
    let mut items = Vec::new();
    let Ok(start_re) = regex::Regex::new(r#"(?is)<li\b[^>]*class=["'][^"']*\bb_algo\b[^"']*["'][^>]*>"#) else {
        return items;
    };
    let starts: Vec<usize> = start_re.find_iter(html).map(|m| m.start()).collect();
    for (i, &s) in starts.iter().enumerate() {
        let e = starts.get(i + 1).copied().unwrap_or(html.len());
        let block = &html[s..e];
        let Some((href, title)) = heading_anchor(block) else { continue; };
        let url = clean_result_url(&href);
        if !is_http_url(&url) {
            continue;
        }
        let snippet = first_regex_text(block, r#"(?is)<p\b[^>]*>(.*?)</p>"#);
        items.push(SearchItem { title, url, source: String::new(), date: String::new(), snippet });
    }
    items
}

fn parse_baidu_results(html: &str) -> Vec<SearchItem> {
    let mut items = Vec::new();
    let Ok(card_re) = regex::Regex::new(r#"(?is)<div\b[^>]*\bmu=["']([^"']+)["'][^>]*>"#) else {
        return items;
    };
    let mut starts = Vec::new();
    let mut mus = Vec::new();
    for caps in card_re.captures_iter(html) {
        if let (Some(m), Some(u)) = (caps.get(0), caps.get(1)) {
            starts.push(m.start());
            mus.push(decode_entities(u.as_str()));
        }
    }
    for (i, &s) in starts.iter().enumerate() {
        let e = starts.get(i + 1).copied().unwrap_or(html.len());
        let block = &html[s..e];
        let Some((_href, title)) = heading_anchor(block) else { continue; };
        let land = find_first_attr_value(block, "data-landurl").unwrap_or_default();
        let raw_url = if !land.is_empty() { land } else { mus.get(i).cloned().unwrap_or_default() };
        let url = clean_result_url(&raw_url);
        if !is_http_url(&url) {
            continue;
        }
        let snippet = first_regex_text(
            block,
            r#"(?is)<div\b[^>]*class=["'][^"']*\bc-abstract\b[^"']*["'][^>]*>(.*?)</div>"#,
        );
        items.push(SearchItem { title, url, source: String::new(), date: String::new(), snippet });
    }
    items
}

fn parse_so_results(html: &str) -> Vec<SearchItem> {
    let mut items = Vec::new();
    let Ok(start_re) = regex::Regex::new(r#"(?is)<li\b[^>]*class=["'][^"']*\bres-list\b[^"']*["'][^>]*>"#) else {
        return items;
    };
    let starts: Vec<usize> = start_re.find_iter(html).map(|m| m.start()).collect();
    for (i, &s) in starts.iter().enumerate() {
        let e = starts.get(i + 1).copied().unwrap_or(html.len());
        let block = &html[s..e];
        let Some((href, title)) = heading_anchor(block) else { continue; };
        let md = find_first_attr_value(block, "data-mdurl").unwrap_or_default();
        let raw_url = if !md.is_empty() { md } else { href };
        let url = clean_result_url(&raw_url);
        if !is_http_url(&url) {
            continue;
        }
        let snippet = first_regex_text(
            block,
            r#"(?is)<span\b[^>]*class=["'][^"']*\bres-list-summary\b[^"']*["'][^>]*>(.*?)</span>"#,
        );
        items.push(SearchItem { title, url, source: String::new(), date: String::new(), snippet });
    }
    items
}

fn parse_ddg_results(html: &str) -> Vec<SearchItem> {
    let mut items = Vec::new();
    let Ok(re) = regex::Regex::new(
        r#"(?is)<a\b([^>]*\bclass=["'][^"']*\bresult__a\b[^"']*["'][^>]*)>(.*?)</a>"#,
    ) else {
        return items;
    };
    for caps in re.captures_iter(html) {
        let attrs = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        let inner = caps.get(2).map(|m| m.as_str()).unwrap_or("");
        let Some(href) = html_attr(attrs, "href") else { continue; };
        let url = ddg_real_url(&href);
        if !is_http_url(&url) {
            continue;
        }
        let title = inline_text(inner);
        if title.is_empty() {
            continue;
        }
        let snippet = first_regex_text(
            caps.get(0).map(|m| m.as_str()).unwrap_or(""),
            r#"(?is)<a\b[^>]*class=["'][^"']*\bresult__snippet\b[^"']*["'][^>]*>(.*?)</a>"#,
        );
        items.push(SearchItem { title, url, source: String::new(), date: String::new(), snippet });
    }
    items
}

fn parse_sogou_blocks(html: &str, pat: &str) -> Vec<SearchItem> {
    let mut items = Vec::new();
    let Ok(start_re) = regex::Regex::new(pat) else { return items; };
    let starts: Vec<usize> = start_re.find_iter(html).map(|m| m.start()).collect();
    for (i, &s) in starts.iter().enumerate() {
        let e = starts.get(i + 1).copied().unwrap_or(html.len());
        let block = &html[s..e];
        let Some((href, title)) = heading_anchor(block) else { continue; };
        let url = sogou_real_url(&href);
        if !is_http_url(&url) {
            continue;
        }
        let snippet = first_regex_text(block, r#"(?is)<p\b[^>]*>(.*?)</p>"#);
        items.push(SearchItem { title, url, source: String::new(), date: String::new(), snippet });
    }
    items
}

fn parse_sogou_results(html: &str) -> Vec<SearchItem> {
    let mut items = parse_sogou_blocks(
        html,
        r#"(?is)<div\b[^>]*class=["'][^"']*\bvrwrap\b[^"']*["'][^>]*>"#,
    );
    if items.is_empty() {
        items = parse_sogou_blocks(
            html,
            r#"(?is)<div\b[^>]*class=["'][^"']*\brb\b[^"']*["'][^>]*>"#,
        );
    }
    items
}

/// DeepSeek Search API (`POST /v1/tools/search`) — DeepSeek's in-house search
/// engine, returning ranked results with relevance scores and model-ready
/// summaries. Needs an API key set in Settings (`cfg.search_key`); without
/// one the tool refuses instead of silently degrading.
/// 从 URL 里取主机名（作为卡片上的「来源」兜底）。
fn host_of(url: &str) -> String {
    let rest = url.split("://").nth(1).unwrap_or(url);
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    host.trim_start_matches("www.").to_string()
}

/// 把结构化结果渲染成给模型的整齐文本：每条 = 标题 / 来源·日期 / URL / 摘要。
/// 界面端用同一份 items 渲染卡片，模型与用户看到的是同一份搜索结果。
fn render_search_text(provider: &str, query: &str, items: &[SearchItem]) -> String {
    let mut out = format!(
        "=== 搜索结果 === 关键词: {query} · 来源: {provider} · {} 条\n",
        items.len()
    );
    for (i, it) in items.iter().enumerate() {
        let source = if it.source.trim().is_empty() { host_of(&it.url) } else { it.source.trim().to_string() };
        out.push_str(&format!("\n{}. {}\n", i + 1, it.title.trim()));
        let mut meta: Vec<String> = Vec::new();
        if !source.is_empty() { meta.push(source); }
        if !it.date.trim().is_empty() { meta.push(it.date.trim().to_string()); }
        if !meta.is_empty() { out.push_str(&format!("   {}\n", meta.join(" · "))); }
        if !it.url.trim().is_empty() { out.push_str(&format!("   {}\n", it.url.trim())); }
        let sn = it.snippet.trim();
        if !sn.is_empty() {
            for line in sn.lines() {
                out.push_str(&format!("   {line}\n"));
            }
        }
    }
    if items.is_empty() { out.push_str("(无结果)\n"); }
    out
}

/// 统一搜索入口：`web_search(query, provider?, depth?)`。
/// provider = auto(默认，跟随用户配置) | anysearch | deepseek | engines。
/// depth = quick(默认，简单事实题轻量单搜) | deep(复杂调研)。
/// 三家实现仍各自独立（便于单测与旧工具名兼容），这里只做路由与档位校验。
pub async fn search(a: &Value, ctx: &ToolCtx) -> Result<ToolOutcome, HarnessError> {
    // 先校验 depth：非法值直接报错，别把用户/模型的笔误悄悄当成 quick 跑。
    parse_search_depth(a)?;
    let raw = a["provider"].as_str().unwrap_or("").trim().to_lowercase();
    let enabled: Vec<String> = if ctx.search_providers.is_empty() {
        vec!["anysearch".into(), "deepseek".into(), "engines".into()]
    } else {
        ctx.search_providers.clone()
    };
    let explicit = match raw.as_str() {
        "" | "auto" => None,
        "anysearch" => Some("anysearch"),
        "deepseek" => Some("deepseek"),
        "engines" | "multi" | "web" | "scrape" => Some("engines"),
        other => {
            return Err(HarnessError::Tool(format!(
                "未知的搜索供应商 `{other}`；可选：auto / anysearch / deepseek / engines"
            )));
        }
    };
    let provider = match explicit {
        Some(p) => p,
        None => {
            // auto：尊重设置里的默认（search_pref）与启用顺序；
            // deepseek 没 key 时自动退到下一个可用供应商，而不是空跑报错。
            let preferred = match ctx.search_pref.as_str() {
                "deepseek" => "deepseek",
                "anysearch" => "anysearch",
                "multi" => "engines",
                _ => if !ctx.search_key.trim().is_empty() { "deepseek" } else { "anysearch" },
            };
            let mut order: Vec<&str> = vec![preferred];
            for p in ["anysearch", "deepseek", "engines"] {
                if !order.contains(&p) { order.push(p); }
            }
            order
                .into_iter()
                .filter(|p| enabled.iter().any(|e| e == p))
                // deepseek 自动档位下没 key 直接跳过
                .find(|p| *p != "deepseek" || !ctx.search_key.trim().is_empty())
                .unwrap_or("anysearch")
        }
    };
    if !enabled.iter().any(|e| e == provider) {
        return Err(HarnessError::Tool(format!(
            "搜索供应商 `{provider}` 已在设置中禁用；当前可用：{}",
            enabled.join(", ")
        )));
    }
    match provider {
        "deepseek" => deepseek_search(a, ctx).await,
        "anysearch" => anysearch_search(a, ctx).await,
        _ => multi_search(a, ctx).await,
    }
}

pub async fn deepseek_search(a: &Value, ctx: &ToolCtx) -> Result<ToolOutcome, HarnessError> {
    if ctx.search_key.trim().is_empty() {
        return Err(HarnessError::Tool(
            "deepseek_search 未配置：请先在设置中填入 DeepSeek 搜索 API key".into(),
        ));
    }
    let query = a["query"].as_str().unwrap_or("").trim().to_string();
    if query.is_empty() || query.chars().count() > 128 {
        return Err(HarnessError::Tool("`query` 必填，1-128 字符".into()));
    }
    let depth = parse_search_depth(a)?;
    // quick：默认 3 条、最多 5 条、不带正文；deep：默认 8 条、最多 50 条。
    let (def_count, max_count) = if depth.is_deep() { (8, 50) } else { (3, 5) };
    let count = a["count"].as_u64().unwrap_or(def_count).clamp(1, max_count);
    let need_content = depth.is_deep() && a["need_content"].as_bool().unwrap_or(false);
    let ori_question = a["ori_question"].as_str().unwrap_or("").trim().to_string();

    ctx.authorize("deepseek_search", &query, Risk::Network).await?;

    let mut body = serde_json::json!({
        "query": query,
        "count": count,
        "need_content": need_content,
    });
    if !ori_question.is_empty() {
        body["ori_question"] = serde_json::json!(ori_question);
    }

    let client = crate::config::apply_proxy(reqwest::Client::builder())
        .connect_timeout(std::time::Duration::from_secs(12))
        .timeout(std::time::Duration::from_secs(30))
        .build()?;

    let resp = client
        .post("https://api.deepseek.com/v1/tools/search")
        .bearer_auth(ctx.search_key.trim())
        .json(&body)
        .send()
        .await?;
    let status = resp.status();
    let v: Value = resp.json().await.map_err(|e| {
        HarnessError::Tool(format!("deepseek_search 响应不是 JSON (HTTP {status}): {e}"))
    })?;
    if !status.is_success() {
        let msg = v
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("");
        return Err(HarnessError::Tool(format!(
            "deepseek_search HTTP {status}{}",
            if msg.is_empty() { String::new() } else { format!(": {msg}") }
        )));
    }

    let results = v.get("results").and_then(|r| r.as_array());
    let mut items: Vec<SearchItem> = Vec::new();
    if let Some(results) = results {
        for r in results.iter() {
            let title = r.get("title").and_then(|t| t.as_str()).unwrap_or("").trim().to_string();
            let url = r.get("url").and_then(|u| u.as_str()).unwrap_or("").trim().to_string();
            let site = r.get("site_name").and_then(|s| s.as_str()).unwrap_or("").trim().to_string();
            let date = r.get("date").and_then(|d| d.as_str()).unwrap_or("").trim().to_string();
            let summary = r.get("summary").and_then(|s| s.as_str()).unwrap_or("");
            let content = r.get("content").and_then(|c| c.as_str()).unwrap_or("");
            // need_content 打开时优先给正文，否则给面向模型的长摘要
            let body_text = if !content.trim().is_empty() { content } else { summary };
            let snippet = if body_text.trim().is_empty() {
                String::new()
            } else {
                clip(body_text, if need_content { 2500 } else { 1200 })
            };
            items.push(SearchItem {
                title: if title.is_empty() { url.clone() } else { title },
                source: if site.is_empty() { host_of(&url) } else { site },
                date,
                url,
                snippet,
            });
        }
    }
    let n = items.len();
    let out = render_search_text("DeepSeek", &query, &items);
    Ok(ToolOutcome {
        ok: n > 0,
        title: format!("Searched “{query}” · DeepSeek · {n} 条 · {}", depth.as_str()),
        display: DisplayKind::Search {
            query: query.clone(),
            provider: "deepseek".into(),
            depth: depth.as_str().into(),
            items,
        },
        for_model: out,
    })
}

/// AnySearch API key：设置里的 `anysearch_key` 优先，其次 `ANYSEARCH_API_KEY`
/// 环境变量；都没有则匿名调用（服务端按 IP 限流）。API 对错误 key 不回退
/// 匿名，所以只有非空 key 才带 Authorization 头。
fn anysearch_key(ctx: &ToolCtx) -> String {
    let k = ctx.anysearch_key.trim();
    if !k.is_empty() {
        return k.to_string();
    }
    std::env::var("ANYSEARCH_API_KEY").unwrap_or_default().trim().to_string()
}

/// 错误文本脱敏：AnySearch 402 匿名配额响应可能内嵌自动生成的凭据
/// （`username=` / `password=` / `api_key=`）。官方文档明确禁止把该原文
/// 写进日志或模型上下文，含凭据的行一律剪掉再呈现。
fn sanitize_anysearch_msg(msg: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for line in msg.lines() {
        let lower = line.to_lowercase();
        if lower.contains("api_key=") || lower.contains("password=") || lower.contains("username=") {
            continue;
        }
        out.push(line);
    }
    let joined = out.join("\n");
    if joined.trim().is_empty() {
        "<响应含凭据，已整体隐藏>".to_string()
    } else {
        joined
    }
}

/// One AnySearch call: `POST https://api.anysearch.com/v1/search`.
/// Returns (result count, rendered text). `tag` 是 `{domain}.{sub_domain}`
/// 垂直域能力标签（如 `finance.quote`），留空即通用搜索；`params` 是标签
/// 专属能力参数。`need_content` 打开时附清洗后的页面正文。
async fn anysearch_call_raw(
    client: &reqwest::Client,
    key: &str,
    query: &str,
    max_results: u32,
    tag: &str,
    zone: &str,
    language: &str,
    params: Option<&Value>,
) -> Result<Value, HarnessError> {
    let mut body = serde_json::json!({ "query": query, "max_results": max_results });
    if !tag.is_empty() {
        body["tag"] = serde_json::json!(tag);
    }
    if !zone.is_empty() {
        body["zone"] = serde_json::json!(zone);
    }
    if !language.is_empty() {
        body["language"] = serde_json::json!(language);
    }
    if let Some(p) = params {
        if p.as_object().map(|o| !o.is_empty()).unwrap_or(false) {
            body["params"] = p.clone();
        }
    }
    let mut req = client
        .post("https://api.anysearch.com/v1/search")
        .json(&body);
    if !key.is_empty() {
        req = req.bearer_auth(key);
    }
    let resp = req.send().await?;
    let status = resp.status();
    let v: Value = resp.json().await.map_err(|e| {
        HarnessError::Tool(format!("anysearch 响应不是 JSON (HTTP {status}): {e}"))
    })?;
    if !status.is_success() {
        let raw = v.get("message").and_then(|m| m.as_str()).unwrap_or("unknown error");
        let msg = sanitize_anysearch_msg(raw);
        let rid = v.get("request_id").and_then(|r| r.as_str()).unwrap_or("");
        let hint = match status.as_u16() {
            402 => "（匿名配额已用尽——可在设置中填入 AnySearch API key，或稍后重试）",
            429 => "（触发限流，请稍后重试）",
            401 | 403 => "（API key 无效或已过期，请检查设置）",
            _ => "",
        };
        return Err(HarnessError::Tool(format!(
            "anysearch HTTP {status}: {msg}{hint}{}",
            if rid.is_empty() { String::new() } else { format!(" [request_id: {rid}]") }
        )));
    }
    Ok(v)
}

async fn anysearch_call_items(
    client: &reqwest::Client,
    key: &str,
    query: &str,
    max_results: u32,
    tag: &str,
    zone: &str,
    language: &str,
    params: Option<&Value>,
    need_content: bool,
) -> Result<Vec<SearchItem>, HarnessError> {
    let v = anysearch_call_raw(client, key, query, max_results, tag, zone, language, params).await?;
    parse_anysearch_items(&v, need_content)
}

/// 结构化解析 AnySearch `/v1/search` 响应（标题/URL/摘要；need_content 时附正文）。
fn parse_anysearch_items(v: &Value, need_content: bool) -> Result<Vec<SearchItem>, HarnessError> {
    if v.get("code").and_then(|c| c.as_i64()) != Some(0) {
        let raw = v.get("message").and_then(|m| m.as_str()).unwrap_or("unknown error");
        return Err(HarnessError::Tool(format!("anysearch: {}", sanitize_anysearch_msg(raw))));
    }
    let mut items: Vec<SearchItem> = Vec::new();
    if let Some(results) = v.pointer("/data/results").and_then(|r| r.as_array()) {
        for r in results.iter() {
            let title = r.get("title").and_then(|t| t.as_str()).unwrap_or("").trim().to_string();
            let url = r.get("url").and_then(|u| u.as_str()).unwrap_or("").trim().to_string();
            let snippet = r.get("snippet").and_then(|s| s.as_str()).unwrap_or("");
            let content = r.get("content").and_then(|c| c.as_str()).unwrap_or("");
            let mut sn = String::new();
            if !snippet.trim().is_empty() { sn.push_str(&clip(snippet, 600)); }
            if need_content && !content.trim().is_empty() {
                if !sn.is_empty() { sn.push('\n'); }
                sn.push_str(&clip(content, 2500));
            }
            let date = r.get("date").or_else(|| r.get("published_at")).or_else(|| r.get("publish_time"))
                .and_then(|d| d.as_str()).unwrap_or("").trim().to_string();
            let source = r.get("source").or_else(|| r.get("site_name"))
                .and_then(|d| d.as_str()).unwrap_or("").trim().to_string();
            items.push(SearchItem {
                title: if title.is_empty() { url.clone() } else { title },
                source: if source.is_empty() { host_of(&url) } else { source },
                date,
                url,
                snippet: sn,
            });
        }
    }
    Ok(items)
}

/// Render an AnySearch `/v1/search` envelope into readable text.
/// 文档字段：`data.results[].{title,url,snippet,content}`、
/// `data.metadata.{total_results,search_time_ms}`。snippet 恒输出（截 600），
/// content 仅在 `need_content` 时输出（截 2500）。
fn parse_anysearch(v: &Value, need_content: bool) -> Result<(usize, String), HarnessError> {
    if v.get("code").and_then(|c| c.as_i64()) != Some(0) {
        let raw = v
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("unknown error");
        return Err(HarnessError::Tool(format!(
            "anysearch: {}",
            sanitize_anysearch_msg(raw)
        )));
    }
    let results = v.pointer("/data/results").and_then(|r| r.as_array());
    let n = results.map(|r| r.len()).unwrap_or(0);
    let mut out = String::new();
    if let Some(results) = results {
        for (i, r) in results.iter().enumerate() {
            let title = r.get("title").and_then(|t| t.as_str()).unwrap_or("");
            let url = r.get("url").and_then(|u| u.as_str()).unwrap_or("");
            let snippet = r.get("snippet").and_then(|s| s.as_str()).unwrap_or("");
            let content = r.get("content").and_then(|c| c.as_str()).unwrap_or("");
            out.push_str(&format!("\n{}. {}\nURL: {}\n", i + 1, title, url));
            if !snippet.trim().is_empty() {
                out.push_str(&clip(snippet, 600));
                out.push('\n');
            }
            if need_content && !content.trim().is_empty() {
                out.push_str(&clip(content, 2500));
                out.push('\n');
            }
        }
    }
    Ok((n, out))
}

/// AnySearch API (`POST /v1/search`) —— 面向智能体的聚合搜索，22+ 垂直域
/// （general/finance/code/legal/academic/…），结构化结果（title/url/snippet/
/// content）。匿名可用（按 IP 限流）；在设置里填 AnySearch API key 走配额。
/// `tag` 传完整 `{domain}.{sub_domain}` 能力标签（如 `finance.quote` 配
/// `params: {"type":"stock"}`）；留空即通用搜索。
pub async fn anysearch_search(a: &Value, ctx: &ToolCtx) -> Result<ToolOutcome, HarnessError> {
    let query = a["query"].as_str().unwrap_or("").trim().to_string();
    if query.is_empty() || query.chars().count() > 256 {
        return Err(HarnessError::Tool("`query` 必填，1-256 字符".into()));
    }
    let depth = parse_search_depth(a)?;
    // quick：默认 3 条、最多 4 条、不带正文；deep：默认 8 条、最多 10 条。
    let (def_count, max_count) = if depth.is_deep() { (8, 10) } else { (3, 4) };
    let count = a["count"].as_u64().unwrap_or(def_count).clamp(1, max_count) as u32;
    let tag = a["tag"].as_str().unwrap_or("").trim().to_string();
    let zone = a["zone"].as_str().unwrap_or("").trim().to_string();
    if !zone.is_empty() && zone != "cn" && zone != "intl" {
        return Err(HarnessError::Tool("`zone` 只能是 cn 或 intl".into()));
    }
    let language = a["language"].as_str().unwrap_or("").trim().to_string();
    let params = a.get("params");
    let need_content = depth.is_deep() && a["need_content"].as_bool().unwrap_or(false);

    ctx.authorize("anysearch_search", &query, Risk::Network).await?;

    let key = anysearch_key(ctx);
    let client = crate::config::apply_proxy(reqwest::Client::builder())
        .connect_timeout(std::time::Duration::from_secs(12))
        .timeout(std::time::Duration::from_secs(30))
        .build()?;

    let items = anysearch_call_items(
        &client, &key, &query, count,
        &tag, &zone, &language, params, need_content,
    )
    .await?;
    let n = items.len();
    let out = render_search_text("AnySearch", &query, &items);
    Ok(ToolOutcome {
        ok: n > 0,
        title: format!("Searched “{query}” · AnySearch · {n} 条 · {}", depth.as_str()),
        display: DisplayKind::Search {
            query: query.clone(),
            provider: "anysearch".into(),
            depth: depth.as_str().into(),
            items,
        },
        for_model: out,
    })
}

/// Anti-bot interstitials that carry no results.
fn is_blocked(text: &str) -> bool {
    const MARKERS: [&str; 6] = [
        "百度安全验证",
        "网络不给力，请稍后重试",
        "please verify you are a human",
        "unusual traffic",
        "captcha",
        "检测到有异常请求",
    ];
    let lower = text.to_lowercase();
    MARKERS.iter().any(|m| lower.contains(&m.to_lowercase())) && text.len() < 1200
}

fn clip(s: &str, max: usize) -> String {
    let t = s.trim();
    if t.len() <= max {
        return t.to_string();
    }
    let mut end = max;
    while end > 0 && !t.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…（本平台已截断）", &t[..end])
}

fn urlencode(s: &str) -> String {
    let mut out = String::new();
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 图片代理的 SSRF 防线：环回/私网必须被拒，公网地址放行。
    /// 这条断言守住的是「`/api/img-proxy` 不能被拿来当内网读取器」。
    #[test]
    fn image_proxy_ssrf_guard_rejects_private_targets() {
        use std::net::Ipv4Addr;
        for s in ["127.0.0.1", "10.1.2.3", "192.168.1.1", "172.16.0.9", "169.254.169.254", "0.0.0.0"] {
            let ip: IpAddr = s.parse().unwrap();
            assert!(!is_public_ip(ip), "{s} must be rejected");
        }
        assert!(is_public_ip(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1))));
        assert!(is_public_ip(IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))));
        // IPv4-mapped IPv6 不能绕过
        assert!(!is_public_ip("::ffff:127.0.0.1".parse().unwrap()));
        assert!(!is_public_ip("::ffff:10.0.0.1".parse().unwrap()));
        assert!(!is_public_ip("::1".parse().unwrap()));
    }

    #[test]
    fn urlencode_handles_chinese() {
        assert_eq!(urlencode("三角洲行动"), "%E4%B8%89%E8%A7%92%E6%B4%B2%E8%A1%8C%E5%8A%A8");
        assert_eq!(urlencode("a b-c"), "a%20b-c");
    }

    #[test]
    fn detects_baidu_antibot() {
        assert!(is_blocked("百度安全验证\n网络不给力，请稍后重试\n返回首页"));
        assert!(!is_blocked(&"三角洲行动 - 搜索\n约 109,000 条结果\n".repeat(20)));
    }

    #[test]
    fn clip_is_boundary_safe() {
        let s = "中文测试内容";
        let out = clip(s, 3);
        // 3 bytes falls mid-character for CJK, so clip must back off to a
        // boundary rather than panic on a bad slice.
        assert!(out.starts_with('中'), "got {out}");
        assert!(out.contains("已截断"), "got {out}");
        assert_eq!(clip("abc", 10), "abc", "under the limit is untouched");
    }

    #[test]
    fn strips_script_and_keeps_text() {
        let html = r#"<html><head><style>.a{}</style></head>
            <body><h1>Title</h1><script>alert(1)</script><p>Hello &amp; world</p></body></html>"#;
        let text = html_to_text(html);
        assert!(text.contains("Title"));
        assert!(text.contains("Hello & world"));
        assert!(!text.contains("alert"));
        assert!(!text.contains("a{}"));
    }

    #[test]
    fn ssrf_rejects_internal_targets() {
        use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
        let ok = IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34));
        let bad = [
            IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5)),
            IpAddr::V4(Ipv4Addr::new(172, 16, 1, 1)),
            IpAddr::V4(Ipv4Addr::new(172, 31, 255, 1)),
            IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1)),
            IpAddr::V4(Ipv4Addr::new(169, 254, 9, 9)),
            IpAddr::V4(Ipv4Addr::new(0, 0, 0, 0)),
            IpAddr::V6(Ipv6Addr::LOCALHOST),
            IpAddr::V6(Ipv6Addr::UNSPECIFIED),
            // 唯一本地 fc00::/7 与 IPv4 映射的内网地址
            "fc00::1".parse::<IpAddr>().unwrap(),
            "::ffff:10.0.0.1".parse::<IpAddr>().unwrap(),
        ];
        assert!(is_public_ip(ok));
        for b in bad {
            assert!(!is_public_ip(b), "must reject {b}");
        }
    }

    #[test]
    fn extract_host_covers_forms() {
        assert_eq!(extract_host("https://example.com/a?b=c"), Some("example.com".into()));
        assert_eq!(extract_host("http://example.com:8080/x"), Some("example.com".into()));
        assert_eq!(extract_host("https://user:pw@example.com/"), Some("example.com".into()));
        assert_eq!(extract_host("http://[::1]:9000/x"), Some("::1".into()));
        assert_eq!(extract_host("ftp://example.com/"), None);
        assert_eq!(extract_host("https:///nohost"), None);
    }

    #[test]
    fn extract_port_defaults_and_explicit() {
        assert_eq!(extract_port("https://example.com/a"), 443);
        assert_eq!(extract_port("http://example.com/"), 80);
        assert_eq!(extract_port("http://example.com:8080/x"), 8080);
        // IPv6 字面量的端口在方括号外
        assert_eq!(extract_port("https://[::1]:9000/x"), 9000);
        assert_eq!(extract_port("https://[::1]/x"), 443);
        assert_eq!(extract_port("http://u:p@example.com:1234/"), 1234);
    }

    #[test]
    fn redirect_targets_resolve() {
        assert_eq!(
            resolve_redirect("https://a.com/x?y=1", "https://b.com/z"),
            Some("https://b.com/z".into())
        );
        assert_eq!(
            resolve_redirect("https://a.com/x?y=1", "/next/page"),
            Some("https://a.com/next/page".into())
        );
        assert_eq!(resolve_redirect("https://a.com/", "relative"), None);
        assert_eq!(resolve_redirect("https://a.com/", ""), None);
    }

    #[test]
    fn html_self_closing_and_quoted_gt() {
        // 自闭合块级标签 + 属性里的 '>' 不能截断标签
        let html = r#"<div/><p>line1<br/>line2</p><a title="a>b">link</a><span>x</span>"#;
        let text = html_to_text(html);
        assert!(text.contains("line1"), "got {text:?}");
        assert!(text.contains("line2"), "got {text:?}");
        assert!(text.contains("link"), "got {text:?}");
        assert!(text.contains("x"), "got {text:?}");
        assert!(!text.contains("b\">"), "quoted '>' must not eat markup, got {text:?}");
    }

    #[test]
    fn html_numeric_and_apos_entities() {
        let text = html_to_text("<p>&#39;x&#x27;y &apos;z&apos; &copy; a&amp;b</p>");
        assert!(text.contains("'x'y 'z'"), "got {text:?}");
        assert!(text.contains("&copy;"), "unknown entity stays literal");
        assert!(text.contains("a&b"), "got {text:?}");
    }

    #[test]
    fn parses_anysearch_envelope() {
        let v = serde_json::json!({
            "code": 0, "message": "success",
            "request_id": "7d6f4e91-2a83-4c5b-9f10-6e8a3d27b541",
            "data": {
                "results": [
                    {"title": "Go 1.26 Release Notes", "url": "https://go.dev/doc/go1.26",
                     "snippet": "Go 1.26 is released."},
                    {"title": "Rust", "url": "https://www.rust-lang.org",
                     "snippet": "Rust is a language.", "content": "Rust content body."}
                ],
                "metadata": {"total_results": 2, "search_time_ms": 312}
            }
        });
        let (n, text) = parse_anysearch(&v, false).unwrap();
        assert_eq!(n, 2);
        assert!(text.contains("Go 1.26 Release Notes"));
        assert!(text.contains("https://www.rust-lang.org"));
        assert!(text.contains("Rust is a language."));
        // need_content=false 不带正文
        assert!(!text.contains("Rust content body."));
        let (_, text2) = parse_anysearch(&v, true).unwrap();
        assert!(text2.contains("Rust content body."));

        // 错误信封：code != 0 一律报错
        let bad = serde_json::json!({"code": -1, "message": "Query is required."});
        assert!(parse_anysearch(&bad, false).is_err());
    }

    #[test]
    fn anysearch_credentials_never_leak() {
        // 402 匿名配额响应可能内嵌自动生成的账号（官方警告：不得进日志/模型上下文）
        let msg = "Quota exhausted.\nusername=auto-user\npassword=hunter2\napi_key=sk-secret-123\ncontact: ops@example.com";
        let clean = sanitize_anysearch_msg(msg);
        assert!(!clean.contains("hunter2"), "password must be cut: {clean:?}");
        assert!(!clean.contains("sk-secret-123"), "api key must be cut: {clean:?}");
        assert!(!clean.contains("auto-user"), "username must be cut: {clean:?}");
        assert!(clean.contains("Quota exhausted."));
        assert!(clean.contains("contact: ops@example.com"));
        // 大小写变体同样被剪
        let clean2 = sanitize_anysearch_msg("API_KEY=abc");
        assert!(!clean2.contains("abc"), "got {clean2:?}");
        // 全是凭据行时给占位提示而不是空串
        let clean3 = sanitize_anysearch_msg("password=x");
        assert!(!clean3.trim().is_empty());
    }

    /// depth 缺省即 quick（简单事实题不默认跑大规模搜索）；quick/deep 都能识别，
    /// 大小写和前后空白容忍；非法值必须明确报错，不能被悄悄当成 quick/deep。
    #[test]
    fn depth_defaults_to_quick_and_rejects_unknown() {
        assert_eq!(parse_search_depth(&serde_json::json!({})).unwrap(), SearchDepth::Quick);
        assert_eq!(parse_search_depth(&serde_json::json!({"depth": ""})).unwrap(), SearchDepth::Quick);
        assert_eq!(parse_search_depth(&serde_json::json!({"depth": " Quick "})).unwrap(), SearchDepth::Quick);
        assert_eq!(parse_search_depth(&serde_json::json!({"depth": "DEEP"})).unwrap(), SearchDepth::Deep);
        let err = parse_search_depth(&serde_json::json!({"depth": "turbo"})).unwrap_err();
        assert!(err.to_string().contains("quick"), "got {err}");
        assert!(err.to_string().contains("deep"), "got {err}");
        assert_eq!(SearchDepth::Quick.as_str(), "quick");
        assert_eq!(SearchDepth::Deep.as_str(), "deep");
    }

    /// quick 档的引擎抓取只碰 Bing + DuckDuckGo 两个源，不再 5 平台全抓；
    /// deep 档才是完整的 5 个源。
    #[test]
    fn quick_engines_are_limited_and_deep_is_full() {
        let quick = engine_targets("1729", false);
        assert_eq!(quick.len(), 2, "quick must only hit 2 engines: {quick:?}");
        let labels: Vec<&str> = quick.iter().map(|(l, _)| *l).collect();
        assert_eq!(labels, vec!["必应 (Bing)", "DuckDuckGo"]);
        assert!(quick.iter().all(|(_, u)| u.contains("1729")), "query must be urlencoded into each engine url");
        let deep = engine_targets("1729", true);
        assert_eq!(deep.len(), 5, "deep keeps all 5 engines: {deep:?}");
        assert!(deep.iter().any(|(l, _)| *l == "百度 (Baidu)"));
        assert!(deep.iter().any(|(l, _)| *l == "搜狗 (Sogou)"));
    }

    /// web_search 的工具 schema 与描述必须把 depth 双档位讲清楚，且点明
    /// 「deep 时同轮并行发多个 web_search」——这是模型选档位的唯一依据。
    #[test]
    fn web_search_schema_documents_depth_and_parallel_deep() {
        let reg = crate::tools::Registry::new(std::path::PathBuf::from("."));
        let specs = reg.specs();
        let ws = specs
            .iter()
            .find(|s| s.name == "web_search")
            .expect("web_search spec must exist");
        assert!(
            ws.input_schema.pointer("/properties/depth").is_some(),
            "web_search schema must expose `depth`"
        );
        for needle in ["quick", "deep", "parallel", "SAME REPLY"] {
            assert!(
                ws.description.contains(needle),
                "web_search description must mention `{needle}`"
            );
        }
        let schema_txt = ws.input_schema.to_string();
        assert!(schema_txt.contains("quick") && schema_txt.contains("deep"));
    }

    /// 结构化搜索结果必须带上 depth 字段（前端据此渲染「快速/深度」徽标）。
    #[test]
    fn search_display_payload_carries_depth() {
        let d = DisplayKind::Search {
            query: "q".into(),
            provider: "anysearch".into(),
            depth: "quick".into(),
            items: vec![],
        };
        let p = d.to_payload();
        assert_eq!(p["kind"], "search");
        assert_eq!(p["depth"], "quick");
        assert_eq!(p["provider"], "anysearch");
    }

    #[test]
    fn multi_engine_parsers_extract_structured_items() {
        let bing = r#"<ol id="b_results"><li class="b_algo" data-id><h2><a href="https://df.qq.com/main.shtml">《<strong>三角洲行动</strong>》官网</a></h2><p class="b_lineclamp">第一段摘要</p></li><li class="b_algo"><h2><a href="https://baike.baidu.com/item/x">三角洲行动_百度百科</a></h2><p>第二段</p></li></ol>"#;
        let bi = parse_bing_results(bing);
        assert_eq!(bi.len(), 2);
        assert_eq!(bi[0].title, "《三角洲行动》官网");
        assert_eq!(bi[0].url, "https://df.qq.com/main.shtml");
        assert_eq!(bi[0].snippet, "第一段摘要");

        let baidu = r#"<div class="result c-container" mu="https://df.qq.com/main.shtml"><h3 class="t ec_title"><div><a href="http://www.baidu.com/baidu.php?url=x" data-landurl="https://df.qq.com/cp/a.html">《<font color=#CC0000>三角洲行动</font>》新赛季</a></div></h3><div class="dqc2rye c-abstract">百科摘要</div></div><div class="result c-container" mu="https://baike.baidu.com/item/%E4%B8%89%E8%A7%92"><h3 class="t"><a href="http://www.baidu.com/link?url=y">三角洲行动_百度百科</a></h3></div>"#;
        let bd = parse_baidu_results(baidu);
        assert_eq!(bd.len(), 2);
        assert_eq!(bd[0].url, "https://df.qq.com/cp/a.html");
        assert_eq!(bd[0].title, "《三角洲行动》新赛季");
        assert_eq!(bd[1].url, "https://baike.baidu.com/item/%E4%B8%89%E8%A7%92");

        let so = r#"<li class="res-list"><h3 class="res-title"><a href="https://www.so.com/link?m=1" data-mdurl="https://df.qq.com/">纵是棋子<em>三角洲行动</em></a></h3><span class="res-list-summary">360 摘要</span></li>"#;
        let si = parse_so_results(so);
        assert_eq!(si.len(), 1);
        assert_eq!(si[0].url, "https://df.qq.com/");
        assert_eq!(si[0].title, "纵是棋子三角洲行动");
        assert_eq!(si[0].snippet, "360 摘要");

        let ddg = r#"<a rel="nofollow" class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.com%2F%25E4%25B8%25AD%25E6%2596%2587&amp;rut=abc">DDG <b>title</b></a>"#;
        let di = parse_ddg_results(ddg);
        assert_eq!(di.len(), 1);
        assert_eq!(di[0].url, "https://example.com/%E4%B8%AD%E6%96%87");
        assert_eq!(di[0].title, "DDG title");

        let sogou = r#"<div class="vrwrap"><h3 class="vr-title"><a href="/link?url=abc">搜狗标题</a></h3><p class="str_info">搜狗摘要</p></div>"#;
        let gi = parse_sogou_results(sogou);
        assert_eq!(gi.len(), 1);
        assert_eq!(gi[0].url, "https://www.sogou.com/link?url=abc");
        assert_eq!(gi[0].title, "搜狗标题");
    }

    #[test]
    fn multi_display_items_dedupe_and_cap_per_engine() {
        let mk = |i: usize, host: &str| SearchItem {
            title: format!("T{i}"),
            url: format!("https://{host}/{i}"),
            source: String::new(),
            date: String::new(),
            snippet: String::new(),
        };
        let mut all = Vec::new();
        append_display_items(&mut all, vec![mk(1, "a"), mk(2, "b"), mk(3, "c")], "必应", 2);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].source, "必应");
        append_display_items(&mut all, vec![mk(1, "a"), mk(4, "d")], "百度", 2);
        assert_eq!(all.len(), 3, "duplicate URL should be dropped across engines");
        assert_eq!(all[2].url, "https://d/4");
    }
}
