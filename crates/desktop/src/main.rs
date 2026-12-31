//! Parable desktop — native Rust desktop client (egui / eframe).
//!
//! One process: the existing harness server (`harness::server::serve`) runs on a local
//! tokio runtime on 127.0.0.1:<random port> with a per-launch token, and the egui GUI is a
//! plain HTTP + SSE client of that server (same API the web UI uses). Agent loop, tools,
//! providers, stores, permissions, pairing — all reused untouched.

use clap::Parser;
use parable_desktop::{backend, ui};

#[derive(Parser, Debug, Clone)]
#[command(
    name = "parable-desktop",
    version,
    about = "Parable native desktop client (egui/eframe) with the harness embedded in-process"
)]
struct Args {
    /// Port for the in-process harness on 127.0.0.1 (0 = pick a random free port)
    #[arg(long, default_value_t = 0)]
    port: u16,
    /// Workspace directory override for new sessions (defaults to the configured workspace)
    #[arg(long)]
    workspace: Option<String>,
    /// API token override (default: fresh random token each launch)
    #[arg(long)]
    token: Option<String>,
    /// Hidden smoke-test hook: close the window automatically after N painted frames
    #[arg(long, hide = true)]
    smoke_frames: Option<u32>,
}

/// Procedurally drawn 64×64 window icon (accent rounded square with a chat bubble).
fn app_icon() -> egui::IconData {
    let (w, h) = (64u32, 64u32);
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    let accent = (217u8, 119u8, 87u8);
    let paper = (250u8, 249u8, 246u8);
    let rrect = |fx: f32, fy: f32, hw: f32, hh: f32, r: f32| -> f32 {
        let cx = (fx - hw).abs() - (hw - r);
        let cy = (fy - hh).abs() - (hh - r);
        (cx.max(0.0) * cx.max(0.0) + cy.max(0.0) * cy.max(0.0)).sqrt() + cx.max(cy).min(0.0) - r
    };
    for y in 0..h {
        for x in 0..w {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            if rrect(fx, fy, 32.0, 32.0, 15.0) < 0.0 {
                let mut col = accent;
                if rrect(fx, fy - 28.0, 18.0, 10.0, 7.0) < 0.0 {
                    col = paper;
                    for dx in [-7.0f32, 0.0, 7.0] {
                        let ddx = fx - (32.0 + dx);
                        let ddy = fy - 28.0;
                        if (ddx * ddx + ddy * ddy).sqrt() < 2.5 {
                            col = accent;
                        }
                    }
                }
                let i = ((y * w + x) * 4) as usize;
                rgba[i] = col.0;
                rgba[i + 1] = col.1;
                rgba[i + 2] = col.2;
                rgba[i + 3] = 255;
            }
        }
    }
    egui::IconData { rgba, width: w, height: h }
}

fn main() -> anyhow::Result<()> {
    let args = Args::parse();

    // Keep the runtime small: the harness only needs a couple of worker threads.
    std::env::set_var("TOKIO_WORKER_THREADS", "2");
    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        tracing_subscriber::EnvFilter::new(
            "info,egui=warn,eframe=warn,wgpu=warn,winit=warn,hyper=warn,hyper_util=warn,reqwest=warn",
        )
    });
    tracing_subscriber::fmt().with_env_filter(filter).with_target(false).init();

    // 1) start the existing harness in-process (random loopback port + token)
    let mut harness = backend::start(args.workspace.clone(), args.port, args.token.clone())?;
    tracing::info!(
        "parable-desktop {} ready: harness on http://127.0.0.1:{}",
        env!("CARGO_PKG_VERSION"),
        harness.port
    );

    // 2) run the egui shell
    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Parable")
            .with_app_id("parable-desktop")
            .with_inner_size([1280.0, 820.0])
            .with_min_inner_size([860.0, 560.0])
            .with_icon(std::sync::Arc::new(app_icon())),
        ..Default::default()
    };
    let smoke = args.smoke_frames;
    let result = eframe::run_native(
        "Parable",
        native_options,
        Box::new(move |cc| Ok(Box::new(ui::App::new(cc, smoke)))),
    );

    // 3) window closed → stop the in-process harness (cancels server + in-flight turns)
    tracing::info!("parable-desktop: shutting down harness");
    harness.shutdown();
    result.map_err(|e| anyhow::anyhow!("eframe exited with error: {}", e))
}