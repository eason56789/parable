//! Starts the existing harness server in-process (127.0.0.1, random port, bearer token)
//! and wires the HTTP client to it. The agent loop, tools, stores, providers and pairing
//! server are all the very same code the Tauri shell uses — nothing is re-implemented here.

use harness::config::Config;
use std::sync::Arc;
use tokio::sync::RwLock;

pub struct Harness {
    pub port: u16,
    pub token: String,
    rt: Option<tokio::runtime::Runtime>,
}

impl Harness {
    /// Stop the harness: cancels every server task and in-flight agent turn running on the
    /// runtime. Called on window close / app quit.
    pub fn shutdown(&mut self) {
        if let Some(rt) = self.rt.take() {
            rt.shutdown_timeout(std::time::Duration::from_millis(1200));
        }
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub fn start(
    workspace_override: Option<String>,
    port: u16,
    token_override: Option<String>,
) -> anyhow::Result<Harness> {
    let _ = harness::config::Config::ensure_home();
    let mut cfg = Config::load();
    if let Some(ws) = workspace_override {
        if !ws.trim().is_empty() {
            cfg.workspace = ws;
        }
    }
    if cfg.workspace.trim().is_empty() {
        let workspace = Config::home_dir().join("workspace");
        let _ = std::fs::create_dir_all(&workspace);
        cfg.workspace = workspace.to_string_lossy().to_string();
    }
    // Desktop shell always binds loopback only: the GUI is a local client. The Tauri shell
    // (crates/app) remains the pairing/remote entry point.
    cfg.bind_addr = "127.0.0.1".to_string();
    let config = Arc::new(RwLock::new(cfg));

    let token = match token_override {
        Some(t) if !t.trim().is_empty() => t,
        _ => {
            let t = uuid::Uuid::new_v4().simple().to_string();
            t[..24].to_string()
        }
    };
    let short = token.chars().take(6).collect::<String>();

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .thread_name("parable-rt")
        .build()?;

    tracing::info!("parable-desktop: starting in-process harness on 127.0.0.1 port={} token={}…", port, short);
    let (bound_port, _state, _task) = rt
        .block_on(harness::server::serve(token.clone(), config, port))
        .map_err(|e| anyhow::anyhow!("failed to start harness server: {:#}", e))?;

    let base = format!("http://127.0.0.1:{}", bound_port);
    // Create the HTTP client *inside* the runtime context (reqwest binds its connector to
    // the ambient tokio runtime).
    {
        let handle = rt.handle().clone();
        let base2 = base.clone();
        let token2 = token.clone();
        rt.block_on(async move {
            crate::net::set_runtime(handle);
            crate::net::init(&base2, &token2);
        });
    }
    tracing::info!("parable-desktop: harness ready on {}", base);

    Ok(Harness {
        port: bound_port,
        token,
        rt: Some(rt),
    })
}