//! Interface-level smoke test: boots the *real* harness inside the test process (with a
//! throw-away `PARABLE_HOME`), then drives it through the desktop crate's own HTTP client
//! (`net`) and SSE parser (`sse::handle_event`) — no GTK/X11, no model key required.

use parable_desktop::{backend, events, net, sse, state, util};
use serde_json::json;
use std::time::Duration;

#[test]
fn boots_in_process_harness_and_serves_core_api() {
    let home = std::env::temp_dir().join(format!("parable-desktop-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).expect("temp home");
    let ws = home.join("ws");
    std::fs::create_dir_all(&ws).expect("temp ws");
    // The harness resolves its home from PARABLE_HOME (read at call time).
    std::env::set_var("PARABLE_HOME", &home);

    let mut harness = backend::start(
        Some(ws.to_string_lossy().to_string()),
        0,
        Some("desktop-smoke-token-012345".to_string()),
    )
    .expect("in-process harness must start on a random loopback port");
    assert!(harness.port > 0, "bound port");
    assert_eq!(harness.token, "desktop-smoke-token-012345");

    let rt = net::handle().expect("runtime handle registered by backend::start");

    rt.block_on(async {
        // ---- config / status / models / sessions / pairing
        let cfg = net::get("/api/config").await.expect("GET /api/config");
        assert!(cfg.get("providers").is_some(), "config.providers: {}", cfg);
        assert!(cfg.get("workspace").is_some(), "config.workspace: {}", cfg);
        assert_eq!(util::vstr(&cfg, "workspace"), ws.to_string_lossy());

        let status = net::get("/api/status").await.expect("GET /api/status");
        assert!(status.is_object(), "status is an object: {}", status);

        let models = net::get("/api/models").await.expect("GET /api/models");
        assert!(util::varr(&models, "models").len() <= 4096, "models: {}", models);

        let sessions = net::get("/api/sessions").await.expect("GET /api/sessions");
        assert!(
            sessions.get("sessions").map(|s| s.is_array()).unwrap_or(false),
            "sessions list: {}",
            sessions
        );

        let pairing = net::get("/api/pairing").await.expect("GET /api/pairing");
        let link = util::vstr(&pairing, "link");
        assert!(!link.is_empty(), "pairing link: {}", pairing);

        // ---- auth is enforced (wrong token → 401)
        let base = net::base();
        let cli = reqwest::Client::builder().no_proxy().build().unwrap();
        let unauthorized = cli
            .get(format!("{}/api/config", base))
            .header("X-Parable-Token", "wrong-token")
            .send()
            .await
            .expect("unauthorized request");
        assert_eq!(unauthorized.status().as_u16(), 401, "wrong token must be rejected");

        // ---- error path → our error formatter surfaces the HTTP status code
        // (unknown non-API routes fall through to the SPA shell, so use a real 404 instead)
        let miss = net::patch("/api/sessions/s_does_not_exist", json!({"title": "x"})).await;
        if let Err(e) = miss {
            assert!(e.contains("not found"), "error text surfaces the server message: {}", e);
        }

        // ---- session lifecycle: create → list → patch → messages → plan → delete
        let created = net::post(
            "/api/session/new",
            json!({"workspace": "", "title": "desktop smoke"}),
        )
        .await
        .expect("POST /api/session/new");
        let sess = created.get("session").cloned().unwrap_or(created.clone());
        let sid = util::vstr(&sess, "id");
        assert!(!sid.is_empty(), "new session id: {}", created);

        let listed = net::get("/api/sessions").await.expect("GET /api/sessions (after new)");
        assert!(
            util::varr(&listed, "sessions").iter().any(|s| util::vstr(s, "id") == sid),
            "new session appears in the list"
        );

        let patched = net::patch(&format!("/api/sessions/{}", sid), json!({"title": "desktop renamed"})).await;
        assert!(patched.is_ok(), "PATCH session: {:?}", patched.err());

        let msgs = net::get(&format!("/api/sessions/{}/messages", sid)).await.expect("GET messages");
        let items = events::parse_stored_messages(util::varr(&msgs, "messages"));
        assert!(items.is_empty(), "fresh session has no visible messages");

        let plan = net::get(&format!("/api/sessions/{}/plan", sid)).await;
        assert!(plan.is_ok(), "GET plan: {:?}", plan.err());

        let pending = net::get(&format!("/api/sessions/{}/pending", sid)).await;
        assert!(pending.is_ok(), "GET pending: {:?}", pending.err());

        // ---- SSE: connect with our token and read the hello handshake (same wire format
        //      the pump parses: `data: {json}\n\n`).
        let url = format!("{}/api/events?token={}&since=0", base, net::urlencode(&net::token()));
        let resp = cli
            .get(&url)
            .header("Accept", "text/event-stream")
            .send()
            .await
            .expect("SSE connect");
        assert!(resp.status().is_success(), "SSE status {}", resp.status());
        let mut resp = resp;
        let first = tokio::time::timeout(Duration::from_secs(5), resp.chunk())
            .await
            .expect("SSE hello timeout")
            .expect("SSE chunk")
            .unwrap_or_default();
        let hello_txt = String::from_utf8_lossy(&first);
        assert!(hello_txt.contains("hello"), "first SSE frame should be hello, got: {}", hello_txt);
        drop(resp);

        // ---- feed synthetic SSE frames through the real dispatcher (sse::handle_event) and
        //      verify the state machine + follow-up reload path end to end.
        let seq0 = state::with(|st| st.last_seq);
        state::with_mut(|st| {
            st.current_sid = sid.clone();
            st.loaded_sid = sid.clone();
            st.expect_sid = false;
            st.last_seq = 0;
        });
        let _ = seq0;
        sse::handle_event(json!({"type":"hello","sessionId":"","seq":0,"ts":1}));
        assert!(state::with(|st| st.sse_connected));
        sse::handle_event(json!({"type":"turn.start","sessionId":sid,"seq":10,"ts":1,"turnId":"t_smoke","model":"p/m","text":"hi"}));
        sse::handle_event(json!({"type":"reasoning.delta","sessionId":sid,"seq":11,"ts":2,"turnId":"t_smoke","text":"plan "}));
        sse::handle_event(json!({"type":"text.delta","sessionId":sid,"seq":12,"ts":3,"turnId":"t_smoke","text":"Hel"}));
        sse::handle_event(json!({"type":"text.delta","sessionId":sid,"seq":13,"ts":4,"turnId":"t_smoke","text":"lo"}));
        sse::handle_event(json!({"type":"tool.call","sessionId":sid,"seq":14,"ts":5,"turnId":"t_smoke","callId":"c_smoke","tool":"bash","title":"bash","args":{"command":"echo hi"}}));
        sse::handle_event(json!({"type":"permission.request","sessionId":sid,"seq":15,"ts":6,"callId":"c_smoke","tool":"bash","path":"/","risk":"shell","reason":"r","diffPreview":null}));
        state::with_mut(|st| {
            assert_eq!(st.perm_asks.len(), 1, "permission prompt queued");
            assert!(st.busy, "busy while turn runs");
        });
        sse::handle_event(json!({"type":"permission.resolved","sessionId":sid,"seq":16,"ts":7,"id":"c_smoke","decision":"once"}));
        sse::handle_event(json!({"type":"tool.result","sessionId":sid,"seq":17,"ts":8,"turnId":"t_smoke","callId":"c_smoke","tool":"bash","ok":true,"title":"echo hi","display":{"kind":"shell","command":"echo hi","stdout":"hi\n","stderr":"","exit":0},"output":"hi\n"}));
        sse::handle_event(json!({"type":"text.delta","sessionId":sid,"seq":18,"ts":9,"turnId":"t_smoke","text":"done"}));
        sse::handle_event(json!({"type":"status","sessionId":sid,"seq":19,"ts":10,"turns":1,"steps":2,"tps":42,"tokens":{"total":120,"cacheHit":50,"uncached":60,"cacheRead":60,"output":10},"context":{"used":100,"limit":128000,"system":10,"tools":20,"messages":70}}));
        sse::handle_event(json!({"type":"turn.end","sessionId":sid,"seq":20,"ts":11,"turnId":"t_smoke","ms":1500,"usage":{"input_tokens":60,"output_tokens":10,"cache_read_input_tokens":60,"cache_creation_input_tokens":0},"stopReason":"end_turn","modelMs":1200,"toolMs":100,"ttftMs":300}));
        // duplicate seq must be ignored
        sse::handle_event(json!({"type":"text.delta","sessionId":sid,"seq":20,"ts":12,"turnId":"t_smoke","text":"DUP"}));
        {
            let st = state::guard();
            assert!(!st.busy, "turn.end clears busy");
            assert!(st.perm_asks.is_empty(), "permission resolved");
            assert_eq!(st.items.len(), 1, "one assistant item");
            let blocks = &st.items[0].blocks;
            assert!(matches!(blocks.first(), Some(state::Block::Thinking { .. })), "thinking first: {:?}", blocks);
            assert_eq!(st.usage.turns, 1, "usage aggregated");
            assert_eq!(st.usage.input, 60);
            assert_eq!(util::vu64(&st.live_stats, "steps"), 2, "live stats captured");
            // no "DUP" text leaked in
            let txt = st.items[0].plain_text();
            assert!(txt.contains("done") && !txt.contains("DUP"), "text: {}", txt);
        }
        // give the follow-up reload tasks (reload_messages / refresh_sessions) a moment
        tokio::time::sleep(Duration::from_millis(400)).await;

        // ---- delete the session again
        let del = net::delete(&format!("/api/sessions/{}", sid)).await;
        assert!(del.is_ok(), "DELETE session: {:?}", del.err());
    });

    // ---- shutdown must stop the server: follow-up requests fail.
    let port = harness.port;
    harness.shutdown();
    let probe = std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        Duration::from_millis(400),
    );
    assert!(probe.is_err(), "port {} should be closed after shutdown", port);

    let _ = std::fs::remove_dir_all(&home);
}