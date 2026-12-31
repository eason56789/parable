//! Parable Desktop library crate: everything the `parable-desktop` binary uses is exposed
//! here so integration tests (and future embedders) can drive the same in-process harness
//! + HTTP client + state machine headlessly.
//!
//! - `backend`: starts `harness::server::serve` on 127.0.0.1:<random port> inside this process
//! - `net` / `sse`: HTTP + SSE client over the harness REST API
//! - `events`: pure SSE event state machine (`apply_event`) + session/send orchestration
//! - `state`: the single `AppState` behind a mutex (`with` / `with_mut`)
//! - `theme` / `i18n` / `qr` / `util`: fonts & visuals, zh/en strings, QR painting, helpers
//! - `ui`: egui/eframe widgets and pages

pub mod backend;
pub mod events;
pub mod i18n;
pub mod net;
pub mod qr;
pub mod sse;
pub mod state;
pub mod theme;
pub mod ui;
pub mod util;
