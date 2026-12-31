//! SSE pump: `GET /api/events?token=…&since=…` → parse `data:` JSON frames → `apply_event`.
//!
//! Reconnects automatically; resuming from the last seen `seq` lets the harness replay the
//! gap from its ring buffer (`hello` carries `replay` / `latest`, `events.lost` means the
//! ring could not cover the gap and the client should re-sync from the store).

use crate::events;
use crate::net;
use crate::state::*;
use crate::util::*;
use futures_util::StreamExt;
use serde_json::Value;

pub fn spawn_pump() {
    net::spawn(async {
        pump_loop().await;
    });
}

async fn pump_loop() {
    let mut backoff = 400u64;
    loop {
        match pump_once().await {
            Ok(()) => {
                backoff = 400;
            }
            Err(e) => {
                tracing::debug!("sse disconnected: {}", e);
            }
        }
        with_mut(|st| st.sse_connected = false);
        net::repaint();
        tokio::time::sleep(std::time::Duration::from_millis(backoff)).await;
        backoff = (backoff * 2).min(4000);
    }
}

async fn pump_once() -> Result<(), String> {
    let base = net::base();
    let token = net::token();
    if base.is_empty() {
        return Err("no base url".into());
    }
    let since = with(|st| st.last_seq);
    let url = if since > 0 {
        format!("{}/api/events?token={}&since={}", base, net::urlencode(&token), since)
    } else {
        format!("{}/api/events?token={}", base, net::urlencode(&token))
    };
    let client = reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(std::time::Duration::from_secs(4))
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client
        .get(&url)
        .header("Accept", "text/event-stream")
        .header("X-Parable-Token", token.as_str())
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("status {}", resp.status()));
    }
    let mut stream = resp.bytes_stream();
    let mut buf = String::new();
    while let Some(chunk) = stream.next().await {
        let bytes = chunk.map_err(|e| e.to_string())?;
        buf.push_str(&String::from_utf8_lossy(&bytes));
        loop {
            let Some(pos) = buf.find('\n') else { break };
            let line = buf[..pos].trim_end_matches('\r').to_string();
            buf.drain(..=pos);
            let line = line.trim();
            if line.is_empty() || line.starts_with(':') {
                continue;
            }
            if let Some(data) = line.strip_prefix("data:") {
                let data = data.trim();
                if data.is_empty() {
                    continue;
                }
                if let Ok(v) = serde_json::from_str::<Value>(data) {
                    handle_event(v);
                }
            }
        }
    }
    Ok(())
}

/// Dispatch one decoded SSE frame: dedupe by seq → `apply_event` → follow-up reloads.
pub fn handle_event(v: Value) {
    let kind = vstr(&v, "type");
    if kind.is_empty() {
        return;
    }
    let seq = vu64(&v, "seq");
    let mut follow: Vec<&'static str> = Vec::new();
    with_mut(|st| {
        if kind != "hello" && seq > 0 && seq <= st.last_seq {
            return;
        }
        if kind == "events.lost" {
            // The ring buffer could not cover the gap: resync from the store.
            let zh = crate::i18n::is_zh();
            st.toast(if zh { "连接中断，正在重新同步…" } else { "Stream gap — resyncing…" });
            let cur = st.current_sid.clone();
            if !cur.is_empty() {
                follow.push("reload");
            }
            follow.push("sessions");
            return;
        }
        events::apply_event(st, &v);
        let sid = vstr(&v, "sessionId");
        let cur = st.current_sid.clone();
        let is_cur = !cur.is_empty() && sid == cur;
        match kind.as_str() {
            "turn.end" => {
                if is_cur {
                    follow.push("reload");
                }
                follow.push("sessions");
            }
            "turn.start" | "session.start" | "session.archived" => follow.push("sessions"),
            _ => {}
        }
    });
    for f in follow {
        match f {
            "reload" => {
                let sid = with(|st| st.current_sid.clone());
                events::reload_messages(&sid);
            }
            "sessions" => events::refresh_sessions(),
            _ => {}
        }
    }
    net::repaint();
}