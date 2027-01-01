#![recursion_limit = "512"]
//! Parable frontend — Rust + WebAssembly.
//!
//! Replaces the legacy single-file `web/index.html` inline JavaScript (764 functions).
//! The static DOM + CSS remain the visual layer; every behaviour lives here.
//!
//! Module map (legacy JS line ranges refer to the archived `legacy-js.txt`):
//!   kernel      dom / util / icons / i18n / settings / api / ui_kit / state
//!   features    stream, md, chat_msg, tools_ui, chat_perm, chat_queue, chat_run, events,
//!               image, msg_edit, voice, sidebar, session, session_ops, cmdk,
//!               settings_core, mcp, pages_misc, models_page, memory_skills, prompt_archive,
//!               usage_page, dk_panel, sp_core, sp_git, sp_browser, sp_sidechat, sp_agent,
//!               select_enh, workspace, plan, shell_init, pages_auto_plugins, pages_team, tnav
//!   orchestration  boot

pub mod dom;
pub mod util;
pub mod icons;
pub mod ai_icons;
pub mod ai_icons_data;
pub mod i18n;
pub mod settings;
pub mod api;
pub mod ui_kit;
pub mod state;
pub mod boot;

pub mod pages_auto_plugins;
pub mod pages_team;
pub mod tnav;
pub mod stream;
pub mod md;
pub mod chat_msg;
pub mod tools_ui;
pub mod chat_perm;
pub mod chat_queue;
pub mod events;
pub mod chat_run;
pub mod image;
pub mod msg_edit;
pub mod voice;
pub mod sidebar;
pub mod session;
pub mod session_ops;
pub mod cmdk;
pub mod settings_core;
pub mod mcp;
pub mod pages_misc;
pub mod models_page;
pub mod memory_skills;
pub mod prompt_archive;
pub mod usage_page;
pub mod dk_panel;
pub mod sp_core;
pub mod sp_git;
pub mod sp_browser;
pub mod sp_sidechat;
pub mod sp_agent;
pub mod select_enh;
pub mod workspace;
pub mod plan;
pub mod shell_init;

use wasm_bindgen::prelude::*;

/// WASM entry point (loaded by the `web/index.html` shell via `init()`).
#[wasm_bindgen(start)]
pub fn start() -> Result<(), JsValue> {
    // Surface Rust panics in the devtools console / `window.__parablePanics`
    // instead of dying silently as `RuntimeError: unreachable`.
    std::panic::set_hook(Box::new(|info| {
        let msg = format!("[parable panic] {info}");
        web_sys::console::error_1(&JsValue::from_str(&msg));
        if let Some(w) = web_sys::window() {
            let arr = js_sys::Reflect::get(&w, &JsValue::from_str("__parablePanics"))
                .ok()
                .and_then(|v| v.dyn_into::<js_sys::Array>().ok());
            match arr {
                Some(a) => {
                    a.push(&JsValue::from_str(&msg));
                }
                None => {
                    let a = js_sys::Array::new();
                    a.push(&JsValue::from_str(&msg));
                    let _ = js_sys::Reflect::set(&w, &JsValue::from_str("__parablePanics"), &a);
                }
            }
        }
    }));
    crate::boot::boot();
    Ok(())
}