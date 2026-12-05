//! `parable` — headless entry point. Starts the local harness server and prints
//! the URL the desktop shell (or a browser) should load.

use clap::Parser;
use harness::config::Config;
use harness::server;
use std::sync::Arc;
use tokio::sync::RwLock;

#[derive(Parser, Debug)]
#[command(
    name = "parable",
    about = "Parable AI harness — local agent server with a web UI"
)]
struct Args {
    /// Directory the agent works in. Defaults to the configured workspace.
    #[arg(long)]
    workspace: Option<String>,

    /// Print the URL and exit immediately after binding (used by the desktop shell).
    #[arg(long)]
    port_file: Option<String>,

    /// Bind a fixed port instead of a random one (0 = random). Keeps the
    /// browser tab usable across restarts.
    #[arg(long, default_value_t = 0)]
    port: u16,

    /// Address to bind. Defaults to 127.0.0.1 (this machine only). Set it to
    /// 0.0.0.0 or a specific interface IP to let another device reach the
    /// server — pair it with --allow-host and a fixed --token.
    #[arg(long)]
    bind: Option<String>,

    /// Extra Host header accepted by the DNS-rebinding guard, e.g. the
    /// Tailscale IP or MagicDNS name of this machine. Repeatable. Without it
    /// only 127.0.0.1 / localhost are accepted.
    #[arg(long = "allow-host")]
    allow_host: Vec<String>,

    /// Print a pairing QR code for the phone, then exit. The code carries
    /// the host, port and token, so scanning it fills the phone's connection
    /// form. Use it together with --bind and --allow-host.
    #[arg(long)]
    qr: bool,

    /// Address the phone should reach — what goes into the QR code. Defaults
    /// to the Tailscale address when there is one, else the first non-loopback
    /// IPv4 on this machine.
    #[arg(long)]
    qr_host: Option<String>,

    /// Use a fixed auth token instead of a random per-run one. Only pass this
    /// for local development — the default regenerates on every start.
    #[arg(long)]
    token: Option<String>,

    /// Run a single prompt headless and print the result (no UI).
    #[arg(short = 'p', long)]
    prompt: Option<String>,

    /// Headless (-p) overall timeout in seconds, guarding against hangs.
    #[arg(long, default_value_t = 1800)]
    headless_timeout_secs: u64,

    /// Resume an existing session by id. Exits non-zero if it does not exist;
    /// never silently creates a new session.
    #[arg(long = "session-id")]
    session_id: Option<String>,

    /// Repeatable: extra directories the agent may access outside the workspace.
    #[arg(long = "add-dir")]
    add_dir: Vec<String>,

    /// Emit NDJSON events on stdout (`{"kind","session","ts","payload"}`) and
    /// suppress all human-readable decorative output.
    #[arg(long)]
    json: bool,

    /// Permission mode: `ask` | `ws` | `full`. An invalid value exits non-zero.
    #[arg(long = "permission-mode")]
    permission_mode: Option<String>,
}

/// Validate a `--permission-mode` value against the known modes.
fn validate_permission_mode(mode: &str) -> Result<(), String> {
    if harness::config::PERMISSION_MODES.contains(&mode) {
        Ok(())
    } else {
        Err(format!(
            "invalid permission-mode `{mode}`; expected one of: {}",
            harness::config::PERMISSION_MODES.join(", ")
        ))
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let args = Args::parse();
    let _ = Config::ensure_home();

    let mut cfg = Config::load();
    if let Some(ws) = &args.workspace {
        cfg.workspace = ws.clone();
    }
    if let Some(pm) = &args.permission_mode {
        validate_permission_mode(pm)
            .map_err(|e| anyhow::anyhow!(e))?;
        cfg.permission_mode = pm.clone();
    }
    for d in &args.add_dir {
        cfg.extra_dirs.push(d.clone());
    }
    // 远程访问：--bind 改监听地址，--allow-host 放行 Host 头。
    // 两者都只影响本次运行，不写进 config.toml——远程开关是一次性的决定，
    // 不该在用户下次只想本机用时还留着。
    if let Some(b) = &args.bind {
        if !b.trim().is_empty() {
            cfg.bind_addr = b.trim().to_string();
        }
    }
    if !args.allow_host.is_empty() {
        for h in &args.allow_host {
            let h = h.trim();
            if !h.is_empty() && !cfg.allowed_hosts.iter().any(|x| x == h) {
                cfg.allowed_hosts.push(h.to_string());
            }
        }
    }
    cfg.normalize();
    let cfg_bind = cfg.bind_addr.clone();
    let cfg_hosts = cfg.allowed_hosts.clone();
    let cfg_name = cfg.name.clone();
    if cfg.workspace.is_empty() {
        cfg.workspace = std::env::current_dir()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
    }
    let config = Arc::new(RwLock::new(cfg));

    let token = args.token.clone().filter(|t| !t.is_empty()).unwrap_or_else(generate_token);
    let (port, state, _handle) = server::serve(token.clone(), config.clone(), args.port).await?;
    let url = format!("http://127.0.0.1:{port}/?token={token}");

    if let Some(pf) = &args.port_file {
        let _ = std::fs::write(pf, format!("{port}\n{token}\n"));
    }

    // --json 模式下不打印人类可读的监听横幅，stdout 只留给 NDJSON 事件。
    if !args.json {
        println!("Parable harness listening on {url}");
        // 对外监听时把手机要用的地址也打出来，省得用户自己拼。
        let bind = cfg_bind.clone();
        if bind != "127.0.0.1" && bind != "localhost" {
            println!(
                "  remote access enabled — bind={bind}, allowed hosts: {}",
                if cfg_hosts.is_empty() {
                    "(none — remote requests will be rejected)".to_string()
                } else {
                    cfg_hosts.join(", ")
                }
            );
            // 0.0.0.0 意味着所有网卡（含公共 Wi-Fi、咖啡厅热点）都能连上，
            // 只靠 token 挡着。绑到具体网卡 IP（哪怕是 Tailscale 的 100.x）
            // 能把暴露面缩到那一张网卡上——这是更该推荐的用法。
            if bind == "0.0.0.0" || bind == "::" {
                println!(
                    "  tip: bind to a specific interface address instead of 0.0.0.0 \
(e.g. your Tailscale IP) to limit who can reach this port."
                );
            }
        }
    }

    // --qr：把连接信息画成二维码，手机扫一下就能填好连接页。
    if args.qr {
        let host = pairing_host(args.qr_host.as_deref())
            .map_err(|e| anyhow::anyhow!(e))?;
        let info = harness::pairing::PairingInfo {
            host: host.clone(),
            port,
            token: token.clone(),
            // A blank name makes the phone show an empty row; fall back to
            // the host so there is always something recognisable.
            name: if cfg_name.trim().is_empty() {
                host.clone()
            } else {
                cfg_name.clone()
            },
        };
        match harness::pairing::render_pairing_block(&info) {
            Ok(block) => {
                println!("{block}");
                // The Host guard must accept this address, or the phone will
                // be refused at the door. Say so rather than let the user
                // discover it by scanning and failing.
                if !cfg_hosts.iter().any(|h| h == &host || h.split(':').next() == Some(host.as_str())) {
                    println!(
                        "  note: --allow-host {host} is missing — the phone's request will be \
rejected by the Host guard."
                    );
                }
            }
            Err(e) => {
                eprintln!("cannot render the pairing QR code: {e}");
            }
        }
    }

    if let Some(prompt) = args.prompt {
        run_headless(&state, &prompt, args.headless_timeout_secs, args.session_id, args.json).await?;
        return Ok(());
    }

    // Keep the process alive until Ctrl+C.
    tokio::signal::ctrl_c().await?;
    tracing::info!("shutting down");
    Ok(())
}

async fn run_headless(
    state: &server::SharedState,
    prompt: &str,
    timeout_secs: u64,
    session_id: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    use harness::agent::TurnOptions;
    let sid = match session_id {
        Some(id) => {
            // 续跑：会话必须已存在；不存在直接报错退出，不静默新建。
            if !state.store.exists(&id).await {
                anyhow::bail!("session `{id}` does not exist; refusing to create a new one");
            }
            id
        }
        None => {
            let cfg = state.config.read().await;
            let ws = cfg.workspace.clone();
            state.store.create(&ws, "headless").await.meta.id
        }
    };
    // 先订阅、后 start_turn：反过来会在 turn 启动瞬间丢掉最早的事件
    // （text.delta 竞态，输出缺开头）。
    let mut rx = state.hub.subscribe();
    let turn_id = state
        .agent
        .start_turn(&sid, prompt, vec![], TurnOptions::default())
        .await?;
    tracing::info!("headless turn {turn_id} on session {sid} started");

    // Drain the event hub until the turn ends, echoing text to stdout.
    // 整体带超时（默认 30 分钟，--headless-timeout-secs 可调），防挂死。
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(timeout_secs);
    loop {
        match tokio::time::timeout_at(deadline, rx.recv()).await {
            Err(_) => {
                if !json {
                    eprintln!("\n[timeout] headless run exceeded {timeout_secs}s; giving up");
                }
                break;
            }
            Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(n))) => {
                // 消费端一时跟不上：跳过缺失继续，不能直接退出。
                if !json {
                    eprintln!("\n[warn] event bus lagged, skipped {n} events");
                }
                continue;
            }
            Ok(Err(_)) => break, // channel closed
            Ok(Ok(ev)) => {
                if ev.session_id != sid {
                    continue;
                }
                if json {
                    // NDJSON：一行一个事件对象，payload 原样内嵌；不做人类装饰。
                    let line = serde_json::json!({
                        "kind": ev.kind,
                        "session": ev.session_id,
                        "ts": ev.ts,
                        "payload": ev.payload,
                    });
                    println!("{line}");
                    if ev.kind == "turn.end" {
                        break;
                    }
                    continue;
                }
                match ev.kind.as_str() {
                    "text.delta" => {
                        if let Some(t) = ev.payload.get("text").and_then(|x| x.as_str()) {
                            print!("{t}");
                            use std::io::Write;
                            let _ = std::io::stdout().flush();
                        }
                    }
                    "tool.result" => {
                        eprintln!(
                            "\n[tool] {}",
                            ev.payload.get("title").and_then(|x| x.as_str()).unwrap_or("")
                        );
                    }
                    "error" => {
                        eprintln!(
                            "\n[error] {}",
                            ev.payload.get("message").and_then(|x| x.as_str()).unwrap_or("")
                        );
                    }
                    "turn.end" => {
                        println!();
                        break;
                    }
                    _ => {}
                }
            }
        }
    }
    Ok(())
}

/// 启动期访问令牌（页面注入 + SSE 的 `?token=`）。
///
/// 以前是「时间戳 + pid 过一遍 DefaultHasher，再拼 12 个 hex」。问题在于
/// `DefaultHasher::new()` 用的是固定 key，输入（启动时刻的纳秒、pid）又都在
/// 几十 bit 的可猜范围内，等于随机性全靠那 48 bit。现在直接取系统随机源：
/// 两条 v4 UUID 拼接，244 bit，长度 64 个 hex 字符。
fn generate_token() -> String {
    let mut token = uuid::Uuid::new_v4().simple().to_string();
    token.push_str(&uuid::Uuid::new_v4().simple().to_string());
    token
}

/// 挑一个手机够得着的地址。
///
/// 优先级：用户指定的 `--qr-host` > Tailscale 的 100.x 网段 > 其它非回环
/// IPv4。Tailscale 排第一是因为组网里的地址只在你自己的 tailnet 内可达，
/// 暴露面比局域网地址小。
fn pairing_host(explicit: Option<&str>) -> Result<String, String> {
    if let Some(h) = explicit {
        let h = h.trim();
        if !h.is_empty() {
            return Ok(h.to_string());
        }
    }
    // Tailscale's CGNAT range (100.64.0.0/10) is the giveaway.
    if let Some(ts) = tailscale_ipv4() {
        return Ok(ts);
    }
    // Fall back to the first non-loopback IPv4 on this machine.
    if let Some(ip) = first_non_loopback_ipv4() {
        return Ok(ip);
    }
    Err(
        "cannot tell which address the phone should use — pass --qr-host <ip> explicitly"
            .to_string(),
    )
}

/// Read Tailscale's IPv4 by asking its local API, then the CLI.
///
/// The API is a local unix socket / named pipe; on Windows it is a named
/// pipe. The CLI is the fallback and needs no platform-specific code.
fn tailscale_ipv4() -> Option<String> {
    let out = std::process::Command::new("tailscale")
        .args(["ip", "-4"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let ip = text.split_whitespace().next()?.trim().to_string();
    if ip.is_empty() {
        return None;
    }
    // Only the CGNAT range counts: a Tailscale node's address is always in
    // 100.64.0.0/10.
    let octets: Vec<&str> = ip.split('.').collect();
    if octets.len() != 4 {
        return None;
    }
    let a: u32 = octets[0].parse().ok()?;
    let b: u32 = octets[1].parse().ok()?;
    if (100..=127).contains(&a) && (64..=191).contains(&b) {
        Some(ip)
    } else {
        None
    }
}

/// The first non-loopback IPv4 on this machine, from the OS.
///
/// Bind to "any" and then reach out: the socket's local address after a
/// connect is the address of the interface the OS would actually route
/// through — which is the address a phone on the same network would use.
/// Binding to 0.0.0.0 and reading local_addr does not work: it always
/// reports the unspecified address.
fn first_non_loopback_ipv4() -> Option<String> {
    let sock = std::net::UdpSocket::bind(("0.0.0.0", 0)).ok()?;
    // No packets are sent by UDP connect, but it still picks the route.
    sock.connect(("192.0.2.1", 9)).ok()?;
    let ip = sock.local_addr().ok()?.ip();
    if ip.is_loopback() || ip.is_unspecified() {
        return None;
    }
    Some(ip.to_string())
}

#[cfg(test)]
mod cli_tests {
    use super::*;

    #[test]
    fn parse_defaults() {
        let args = Args::try_parse_from(["parable"]).expect("parse defaults");
        assert!(args.session_id.is_none());
        assert!(args.add_dir.is_empty());
        assert!(!args.json);
        assert!(args.permission_mode.is_none());
    }

    #[test]
    fn parse_session_json_mode_and_repeatable_add_dir() {
        let args = Args::try_parse_from([
            "parable",
            "--session-id",
            "sess-123",
            "--json",
            "--permission-mode",
            "ws",
            "--add-dir",
            "C:/data/a",
            "--add-dir",
            "C:/data/b",
        ])
        .expect("parse flags");
        assert_eq!(args.session_id.as_deref(), Some("sess-123"));
        assert!(args.json);
        assert_eq!(args.permission_mode.as_deref(), Some("ws"));
        assert_eq!(args.add_dir, vec!["C:/data/a", "C:/data/b"]);
    }

    #[test]
    fn permission_mode_validation() {
        for m in ["ask", "ws", "full"] {
            assert!(validate_permission_mode(m).is_ok(), "mode {m} should be valid");
        }
        assert!(validate_permission_mode("yolo").is_err());
        assert!(validate_permission_mode("").is_err());
    }

    #[test]
    fn clap_rejects_unknown_flag() {
        assert!(Args::try_parse_from(["parable", "--no-such-flag"]).is_err());
    }
}
