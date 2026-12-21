//! 本模块由 `server.rs` 拆分而来：只放 HTTP handler 与它们的请求/响应类型。
//! 鉴权已由 `crate::server::auth_guard` 在路由层统一完成，这里不再各自校验 token。

use crate::server::*;


pub(crate) async fn health(State(state): State<SharedState>) -> Response {
    Json(json!({"ok": true, "uptimeMs": crate::event::now_ms().saturating_sub(state.started_at)}))
        .into_response()
}

pub(crate) async fn status(State(state): State<SharedState>) -> Response {
    let cfg = state.config.read().await;
    Json(json!({
        // 前端 loadServerStatus / loadAppVer 读 r.version 填 About 页的版本号；
        // 之前这里漏了这个字段，关于页只能显示成 "v…"。
        "version": env!("CARGO_PKG_VERSION"),
        "uptimeMs": crate::event::now_ms().saturating_sub(state.started_at),
        "model": cfg.model,
        "permissionMode": cfg.permission_mode,
        "thinkingLevel": cfg.thinking_level,
        "workspace": cfg.workspace,
    }))
    .into_response()
}

/// 真实主机名：优先 `COMPUTERNAME`（Windows），退 `HOSTNAME`，再退 `unknown`。
/// 不引入 hostname crate 这类重依赖。
pub(crate) fn real_hostname() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "unknown".to_string())
}

/// 粗略估算一段会话最近一次请求的上下文占用。
///
/// 只在「内存没有最近请求、落盘也没有 `ctx_used`」时兜底（旧会话 / 重启后）。
/// 两条下界取大：① 消息正文估算（不含 system prompt / 工具 schema，只偏小）；
/// ② 累计输入 token ÷ 模型调用次数（调用次数 ≈ steps + turns，含每轮首调）。
/// 后者能补上体积很大的系统提示词与工具定义，但仍标注为估算。
pub(crate) fn estimate_context_tokens(sess: &crate::session::Session) -> u64 {
    fn walk(v: &Value) -> u64 {
        match v {
            Value::String(s) => crate::token::estimate(s) as u64,
            Value::Array(a) => a.iter().map(walk).sum(),
            Value::Object(o) => o.values().map(walk).sum(),
            _ => 0,
        }
    }
    let history: u64 = sess.messages.iter().map(|m| walk(&m.parts)).sum();
    let calls = (sess.usage.steps + sess.usage.turns).max(1);
    let avg = sess.usage.input_tokens / calls;
    history.max(avg)
}

/// GET /api/environment —— Environment 面板的只读环境快照（契约 §2.1）。
///
/// 全部取真实值：主机名 / 系统 / 架构 / 版本 / pid / workspace / home 都来自
/// 运行时与 `Config`；`context.used` 取最近活动会话**最后一次请求**的上下文
/// 占用（不是会话累计计费 token），无会话为 0 且 `estimated:false`。
pub(crate) async fn environment(
    State(state): State<SharedState>,
) -> Response {
    let (model_json, ctx_limit, workspace, permission_mode, sandbox_mode, fallback_chain) = {
        let cfg = state.config.read().await;
        let (model_json, limit) = match cfg.active_model() {
            Some((p, m)) => (
                json!({
                    "provider": p.id,
                    "model": m.id,
                    "label": m.name,
                    "thinkingLevel": cfg.thinking_level,
                    "contextLimit": m.context,
                }),
                m.context,
            ),
            None => (
                json!({
                    "provider": "",
                    "model": "",
                    "label": "",
                    "thinkingLevel": cfg.thinking_level,
                    "contextLimit": 0,
                }),
                0u64,
            ),
        };
        (
            model_json,
            limit,
            cfg.workspace.clone(),
            cfg.permission_mode.clone(),
            cfg.sandbox.mode.clone(),
            cfg.fallback_chain.clone(),
        )
    };

    // context.used：最近活动会话（list 已按置顶 + updated_at 倒序）**最近一次
    // 请求**的上下文占用。此前误用会话累计 input+output，一轮十几次工具调用会
    // 堆到窗口的数倍（200K 窗口显示 197%）。内存 stats 有最近请求就优先用，
    // 进程重启后回退到落盘的 `usage.ctx_used`。
    let recent = state.store.list("").await.into_iter().next();
    let used: u64 = match recent {
        Some(s) => {
            let live = state.agent.stats_snapshot(&s.id).await;
            let live_used = live.ctx_system + live.ctx_tools + live.ctx_messages;
            if live_used > 0 {
                live_used
            } else {
                match state.store.load(&s.id).await {
                    Some(full) => {
                        if full.usage.ctx_used > 0 {
                            full.usage.ctx_used
                        } else {
                            estimate_context_tokens(&full)
                        }
                    }
                    None => 0,
                }
            }
        }
        None => 0,
    };
    let pct = if ctx_limit > 0 {
        used as f64 / ctx_limit as f64
    } else {
        0.0
    };

    // MCP：与 /api/mcp 同一份状态表，按 id 对齐配置与运行状态。
    let servers_cfg = state.config.read().await.mcp_servers.clone();
    let status = state.agent.mcp.list_status().await;
    let mut connected = 0u64;
    let mut failed = 0u64;
    let mut out_servers = Vec::with_capacity(servers_cfg.len());
    for s in &servers_cfg {
        let st = status.iter().find(|x| x.id == s.id);
        let (status_str, error) = if !s.enabled {
            ("disabled", Value::Null)
        } else {
            match st {
                Some(x) if x.connected => {
                    connected += 1;
                    ("connected", Value::Null)
                }
                // list_status 在握手锁未抢到/进行中时填 "(连接中…)"。
                Some(x) if x.error == "(连接中…)" => ("connecting", Value::Null),
                Some(x) => {
                    failed += 1;
                    let err = if x.error.is_empty() {
                        Value::Null
                    } else {
                        Value::String(x.error.clone())
                    };
                    ("failed", err)
                }
                // 已启用但尚未登记连接（启动后还没握手）：归为 connecting。
                None => ("connecting", Value::Null),
            }
        };
        out_servers.push(json!({
            "id": s.id,
            "name": s.name,
            "transport": if s.r#type == "http" { "http" } else { "stdio" },
            "status": status_str,
            "error": error,
        }));
    }

    Json(json!({
        "hostname": real_hostname(),
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "version": env!("CARGO_PKG_VERSION"),
        "pid": std::process::id(),
        "workspace": workspace,
        "home": Config::home_dir(),
        "model": model_json,
        "context": {"used": used, "limit": ctx_limit, "pct": pct, "estimated": false},
        "mcp": {
            "connected": connected,
            "failed": failed,
            "total": servers_cfg.len(),
            "servers": out_servers,
        },
        "permissionMode": permission_mode,
        "sandbox": {"mode": sandbox_mode, "policy": "v1"},
        // 备用链来自 config（PATCH /api/config 可写）；「自动选模型」已移除。
        "auto": {"fallbackChain": fallback_chain},
    }))
    .into_response()
}

/// GET /api/telemetry?session=<id> —— 单会话遥测（契约 §2.2）。
///
/// 会话不存在 / 未开始也返回 200（全零 + tps.value=null），不 500。TPS 取最近
/// 10s 滑动窗口内的真实输出采样；cache 仅在 provider usage 真给过读/写字段
/// （累计 > 0）时 `supported:true`，否则前端显示 `—`。
pub(crate) async fn telemetry(
    State(state): State<SharedState>,
    Query(q): Query<SessionQuery>,
) -> Response {
    let sid = q.session.unwrap_or_default();
    let now = crate::event::now_ms();

    let exists = !sid.is_empty() && state.store.exists(&sid).await;
    let sess = if exists { state.store.load(&sid).await } else { None };
    let live = state.agent.stats_snapshot(&sid).await;
    let running = state.agent.is_running(&sid).await;
    let started_at = state
        .agent
        .turn_started_at(&sid)
        .await
        .or_else(|| sess.as_ref().map(|s| s.meta.created_at))
        .unwrap_or(0);

    let u = sess.as_ref().map(|s| &s.usage);
    // 内存 stats 在进程启动时会用落盘 usage 回填（hydrate_stats），若直接相加，
    // 重启后同一份历史会被算两遍（实测 192K 变 384K）。取两者较大值：重启后
    // 两者相等；运行中 live 已含「历史 + 本轮新增」，也不会重复。
    let prompt = u
        .map(|x| x.input_tokens)
        .unwrap_or(0)
        .max(live.tokens.input_tokens);
    let completion = u
        .map(|x| x.output_tokens)
        .unwrap_or(0)
        .max(live.tokens.output_tokens);
    let cache_read = u
        .map(|x| x.cache_read)
        .unwrap_or(0)
        .max(live.tokens.cache_read_input_tokens);
    let cache_write = u
        .map(|x| x.cache_write)
        .unwrap_or(0)
        .max(live.tokens.cache_creation_input_tokens);
    let rounds = live.turns.max(u.map(|x| x.turns).unwrap_or(0));
    let steps = live.steps.max(u.map(|x| x.steps).unwrap_or(0));
    let elapsed_ms = if running {
        now.saturating_sub(started_at)
    } else {
        u.map(|x| x.wall_ms).unwrap_or(0)
    };

    let (window_tps, samples) = live.tps_window(now);
    // 窗口里没有近期采样（回合结束超过 10s / 进程重启）时回退到落盘的
    // 会话平滑 TPS；两者都没有才返回 null，前端显示 — 而不是伪造 0。
    let persisted_tps = u.map(|x| x.tps).unwrap_or(0.0).max(live.tps);
    let tps_value = match window_tps {
        Some(v) if v.is_finite() && v > 0.0 => Some(v),
        _ if persisted_tps.is_finite() && persisted_tps > 0.0 => Some(persisted_tps),
        _ => None,
    };

    // 计时字段：优先实时内存统计，重启后回退到随会话落盘的累计值。
    let model_ms = live.model_ms.max(u.map(|x| x.model_ms).unwrap_or(0));
    let tool_ms = live.tool_ms.max(u.map(|x| x.tool_ms).unwrap_or(0));
    let ttft_ms = live.ttft_ms.max(u.map(|x| x.ttft_ms).unwrap_or(0));

    // cache：口径与 DSH 一致 —— input_tokens = 未缓存输入，
    // 分母 promptTokens = prompt + read + write，hitRate = min(1, read / promptTokens)；
    // 没有任何 prompt 输入时才没有读数（null → 前端显示 —）。供应商从不报缓存时
    // 就是 0%（DSH 的整段日志投影把未上报的 cacheRead 记 0，同样显示 0%），
    // `supported` 仅保留给需要区分「供应商报过缓存」的展示用。
    let cache_supported = cache_read > 0 || cache_write > 0;
    let cache_denom = prompt
        .saturating_add(cache_read)
        .saturating_add(cache_write);
    let cache_hit_rate = if cache_denom > 0 {
        Some((cache_read as f64 / cache_denom as f64).min(1.0))
    } else {
        None
    };
    let total_tokens = prompt
        .saturating_add(completion)
        .saturating_add(cache_read)
        .saturating_add(cache_write);

    let (ctx_limit, model_json) = {
        let cfg = state.config.read().await;
        let sel = sess
            .as_ref()
            .map(|s| s.meta.model.as_str())
            .filter(|m| !m.is_empty())
            .unwrap_or(cfg.model.as_str());
        match cfg.resolve_model(sel) {
            Some((p, m)) => (m.context, json!({"provider": p.id, "model": m.id})),
            None => (
                cfg.active_model().map(|(_, m)| m.context).unwrap_or(0),
                json!({"provider": "", "model": ""}),
            ),
        }
    };
    // 上下文占用 = 最近一次请求的 system + tools + messages 估计；取不到时
    // 回退到落盘值。绝不能用 prompt+completion——那是整轮累加的计费 token。
    let live_used = live.ctx_system + live.ctx_tools + live.ctx_messages;
    let used = if live_used > 0 {
        live_used
    } else if let Some(x) = u.map(|x| x.ctx_used).filter(|x| *x > 0) {
        x
    } else {
        sess.as_ref()
            .map(estimate_context_tokens)
            .unwrap_or(0)
    };
    let (ctx_system, ctx_tools, ctx_messages) = if live_used > 0 {
        (live.ctx_system, live.ctx_tools, live.ctx_messages)
    } else if let Some(x) = u {
        if x.ctx_system + x.ctx_tools + x.ctx_messages > 0 {
            (x.ctx_system, x.ctx_tools, x.ctx_messages)
        } else {
            (0, 0, 0)
        }
    } else {
        (0, 0, 0)
    };
    let pct = if ctx_limit > 0 {
        used as f64 / ctx_limit as f64
    } else {
        0.0
    };

    Json(json!({
        "session": sid,
        "turn": {
            "rounds": rounds,
            "steps": steps,
            "startedAt": started_at,
            "elapsedMs": elapsed_ms,
            "running": running,
            // 计时/TPS/上下文细分会随会话 usage 落盘，进程重启或切回历史会话时
    // 仍返回真实累计值（旧会话没有这些字段时才会是 0）。
            "modelMs": model_ms,
            "toolMs": tool_ms,
            "ttftMs": ttft_ms,
        },
        // prompt = 未缓存输入（与 status 事件的 uncached 同口径），
        // total 包含 cache read/write，和实时状态栏的 tokens.total 一致。
        "tokens": {"prompt": prompt, "completion": completion, "total": total_tokens},
        "tps": {"value": tps_value, "windowSec": 10, "samples": samples},
        "cache": {
            "hitRate": cache_hit_rate,
            "read": cache_read,
            "write": cache_write,
            "supported": cache_supported,
        },
        // 上下文细分：运行中用实时值，重启后回退到落盘值。
        "context": {
            "used": used, "limit": ctx_limit, "pct": pct,
            "system": ctx_system, "tools": ctx_tools, "messages": ctx_messages,
        },
        "model": model_json,
    }))
    .into_response()
}

/// Aggregate usage statistics for the 设置 → 使用统计 page.
///
/// `range` scopes the chart series (`all` | `7d` | `30d`); the summary
/// strip and the heatmap are always all-time.
pub(crate) async fn get_usage(
    State(state): State<SharedState>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let range = match q.get("range").map(|s| s.as_str()) {
        Some("7d") => "7d",
        Some("30d") => "30d",
        _ => "all",
    };
    let sessions_root = Config::sessions_dir();
    let mut snap = state.usage.snapshot(range, &sessions_root).await;
    // The journal only knows session ids; the title lives in the session
    // file. Enrich the "top sessions" list so the UI can show something
    // meaningful instead of a raw id.
    if let Some(list) = snap.get_mut("topSessions").and_then(|v| v.as_array_mut()) {
        let summaries = state.store.list("").await;
        let titles: std::collections::HashMap<&str, &str> = summaries
            .iter()
            .map(|s| (s.id.as_str(), s.title.as_str()))
            .collect();
        for item in list.iter_mut() {
            let Some(id) = item.get("sessionId").and_then(|v| v.as_str()) else {
                continue;
            };
            let title = titles.get(id).copied().unwrap_or("");
            if let Some(o) = item.as_object_mut() {
                o.insert("title".to_string(), json!(title));
            }
        }
    }
    Json(snap).into_response()
}

pub(crate) async fn tools(State(state): State<SharedState>, headers: HeaderMap) -> Response {
    // Same search-preference tailoring as a real turn, so the UI listing
    // matches what the model actually gets.
    let (pref, key, akey) = {
        let cfg = state.config.read().await;
        (cfg.search_pref.clone(), cfg.search_key.clone(), cfg.anysearch_key.clone())
    };
    let reg = crate::tools::Registry::new(std::path::PathBuf::from(".")).with_search(&pref, &key, &akey);
    // 阶段四：强 ETag（schema 版本 + 插件数量 + MCP 数量/世代 + search_pref）。
    // 命中 If-None-Match 返回 304，不序列化工具 body。
    let etag = reg.schema_etag();
    let etag_value = HeaderValue::from_str(&etag).unwrap_or_else(|_| HeaderValue::from_static(""));
    if let Some(incoming) = headers
        .get(axum::http::header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
    {
        if incoming.trim() == etag {
            return (
                StatusCode::NOT_MODIFIED,
                [(axum::http::header::ETAG, etag_value)],
            )
                .into_response();
        }
    }
    let specs = reg.specs();
    let mut resp = Json(json!({"tools": specs.as_ref()})).into_response();
    resp.headers_mut()
        .insert(axum::http::header::ETAG, etag_value);
    resp
}



// ===== ported from main (restored during 2026-12-05 merge repair) =====

/// 解析 `Last-Event-ID` 请求头为 u64 seq；头缺失、非 UTF-8 或非数字时返回 None。
pub(crate) fn parse_last_event_id(value: Option<&HeaderValue>) -> Option<u64> {
    let text = value.and_then(|v| v.to_str().ok())?.trim();
    text.parse::<u64>().ok()
}


/// GET /api/pairing?host=<optional> — 手机配对信息：深链 + SVG 二维码。
///
/// 桌面壳自己绑在 127.0.0.1，手机连不上；要配对时用户先在「手机连接」页
/// 点「开启远程访问」，服务端会把 bind_addr/allowed_hosts 改成对局域网开放，
/// 然后这里用同样的地址生成二维码。token 用本次运行的那个——能扫到码的人
/// 就能连，所以这张码只对当前这次运行有效。
pub(crate) async fn pairing(
    State(state): State<SharedState>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let cfg = state.config.read().await;
    // 桌面壳开了 OpenTunnel 隧道时，直接用它的公网 HTTPS 地址——手机在任何
    // 网络都能连，且 host_guard 已放行这个域名（见下方 allowed_hosts 注入）。
    let public_url = state.public_url.read().await.clone();
    if let Some(url) = public_url {
        // 隧道 URL 已带 https:// 和域名。深链里额外带一个 url 参数，
        // 手机端优先用它做 baseUrl（现有 host/port 是 http 直连，撑不住 https）。
        let link = format!(
            "parable://connect?host={}&port=443&token={}&name={}&url={}",
            crate::pairing::urlencode(&url),
            crate::pairing::urlencode(&state.token),
            crate::pairing::urlencode(&cfg.name),
            crate::pairing::urlencode(&url),
        );
        let svg = match crate::pairing::render_svg(&link) {
            Ok(s) => s,
            Err(e) => return server_error(e),
        };
        return Json(json!({
            "host": url,
            "port": 443,
            "name": cfg.name,
            "link": link,
            "svg": svg,
            "remoteEnabled": true,
            "allowedHosts": cfg.allowed_hosts,
        }))
        .into_response();
    }

    // 没有隧道时退回局域网地址（同一 WiFi 可用）。
    let host = q.get("host").map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
        .or_else(|| {
            let b = cfg.bind_addr.trim();
            if b.is_empty() || b == "0.0.0.0" || b == "::" || b == "127.0.0.1" || b == "localhost" {
                None
            } else {
                Some(b.to_string())
            }
        })
        .or_else(|| crate::pairing::pairing_host(None).ok());
    let Some(host) = host else {
        return bad_request("cannot determine a host for the phone; pass ?host=<ip>");
    };
    // 没开远程访问时给出明确提示，而不是给一张手机扫了也连不上的码。
    let remote = cfg.bind_addr != "127.0.0.1" && cfg.bind_addr != "localhost";
    let info = crate::pairing::PairingInfo {
        host: host.clone(),
        port: state.port.load(std::sync::atomic::Ordering::Relaxed),
        token: state.token.clone(),
        name: cfg.name.clone(),
    };
    let link = info.deep_link();
    let svg = match crate::pairing::render_svg(&link) {
        Ok(s) => s,
        Err(e) => return server_error(e),
    };
    Json(json!({
        "host": host,
        "port": state.port.load(std::sync::atomic::Ordering::Relaxed),
        "name": cfg.name,
        "link": link,
        "svg": svg,
        "remoteEnabled": remote,
        "allowedHosts": cfg.allowed_hosts,
    }))
    .into_response()
}


/// POST /api/pairing/public-url — 桌面壳把 OpenTunnel 的公网地址写进来。
///
/// 隧道在桌面壳进程里建立，服务端在 harness 里，两者通过这一个字段交接。
/// body `{"url": "https://<route>.<hostname>"}`；`{"url": null}` 表示关闭远程。
pub(crate) async fn set_public_url(
    State(state): State<SharedState>,
    Json(v): Json<Value>,
) -> Response {
    let url = v.get("url").and_then(|x| x.as_str()).map(|s| s.trim().to_string());
    *state.public_url.write().await = url.filter(|s| !s.is_empty());
    Json(json!({"ok": true})).into_response()
}
