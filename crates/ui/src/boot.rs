//! Boot orchestration — port of the legacy `boot()` (legacy-js.txt lines 24149–24261)
//! plus the ordered `init()` calls of every feature module (legacy top-level statements).

use crate::api;
use crate::settings;
use crate::state;
use crate::util::vstr;
use serde_json::Value;
use wasm_bindgen::JsValue;

/// Called once from `#[wasm_bindgen(start)]`.
pub fn boot() {
    api::init_token();
    crate::icons::hydrate_all();

    // ---- module init() calls, in legacy source order ----
    crate::stream::init();
    crate::tnav::init();
    crate::md::init();
    crate::chat_msg::init();
    crate::tools_ui::init();
    crate::chat_perm::init();
    crate::chat_queue::init();
    crate::chat_run::init();
    crate::events::init();
    crate::image::init();
    crate::msg_edit::init();
    crate::voice::init();
    crate::sidebar::init();
    crate::session::init();
    crate::session_ops::init();
    crate::cmdk::init();
    crate::settings_core::init();
    crate::mcp::init();
    crate::pages_misc::init();
    crate::models_page::init();
    crate::memory_skills::init();
    crate::prompt_archive::init();
    crate::usage_page::init();
    crate::dk_panel::init();
    crate::sp_core::init();
    crate::sp_git::init();
    crate::sp_browser::init();
    crate::sp_sidechat::init();
    crate::sp_agent::init();
    crate::select_enh::init();
    crate::workspace::init();
    crate::plan::init();
    crate::shell_init::init();
    // legacy top-level calls right after the select enhancer IIFE (24145–24147)
    crate::sp_core::sp_init_drag();
    crate::sp_core::sp_restore();
    wire_shell_ids();
    init_global_listeners();

    // ---- async boot (config merge → apply → connect SSE → load data) ----
    api::spawn(async_main());
    dom_interval();
    crate::settings::boot_update_check();
}

/// Document-level listeners ported from legacy-js.txt 1820–1874:
/// modal focus trap (#medit / #modal) and the global click delegation
/// (`[data-toast]`, `[data-pg]`, `[data-p]`, closing `.pop.open`).
fn init_global_listeners() {
    // 通用弹层焦点陷阱：#modal（设置）与 #medit（模型编辑）打开时 Tab 只在框内循环。
    dom::on_keydown(&dom::root_el(), |e| {
        if e.key() != "Tab" {
            return;
        }
        let Some(overlay) = dom::qs("#medit.open, #modal.open") else { return };
        let sel = "button, [href], input, select, textarea, [tabindex]:not([tabindex=\"-1\"])";
        let items: Vec<dom::El> = dom::qsa_in(&overlay, sel)
            .into_iter()
            .filter(|n| !dom::disabled(n))
            .filter(|n| {
                js_sys::Reflect::get(n, &JsValue::from_str("offsetParent"))
                    .map(|v| !v.is_null())
                    .unwrap_or(false)
            })
            .collect();
        if items.is_empty() {
            e.prevent_default();
            return;
        }
        let first = &items[0];
        let last = &items[items.len() - 1];
        let ae = dom::active_element();
        let same = |a: &dom::El, b: &dom::El| dom::contains(a, b) && dom::contains(b, a);
        let inside = ae.as_ref().map(|a| dom::contains(&overlay, a)).unwrap_or(false);
        let is_first = ae.as_ref().map(|a| same(a, first)).unwrap_or(false);
        let is_last = ae.as_ref().map(|a| same(a, last)).unwrap_or(false);
        if e.shift_key() && (!inside || is_first) {
            e.prevent_default();
            dom::focus(last);
        } else if !e.shift_key() && (!inside || is_last) {
            e.prevent_default();
            dom::focus(first);
        }
    });
    // global click delegation: [data-toast] / [data-pg] / [data-p], and closing .pop.open
    dom::listen_click(&dom::body(), move |ev| {
        let Some(t) = dom::target_el(&ev) else { return };
        if let Some(x) = dom::closest(&t, "[data-toast]") {
            crate::ui_kit::toast(&dom::data(&x, "toast"));
        }
        if let Some(g) = dom::closest(&t, "[data-pg]") {
            let pg = dom::data(&g, "pg");
            crate::ui_kit::go_spawn(if pg.is_empty() { None } else { Some(pg.as_str()) }, false);
            if state::is_narrow() {
                dom::body_cls("sc", true);
            }
        }
        if let Some(p) = dom::closest(&t, "[data-p]") {
            let idx: usize = dom::data(&p, "p").parse().unwrap_or(0);
            let cp = crate::i18n::t_arr("cp");
            if let Some(ta) = dom::by_id("ta") {
                dom::set_val(&ta, cp.get(idx).map(|s| s.as_str()).unwrap_or(""));
                crate::chat_run::fit();
                dom::focus(&ta);
                crate::chat_run::sync();
            }
        }
        for p in dom::qsa(".pop.open") {
            dom::rm_cls(&p, "open");
        }
    });
}

fn dom_interval() {
    dom::set_interval(60_000, || crate::sidebar::refresh_times());
}

use crate::dom;

async fn async_main() {
    // Server holds the authoritative config; merge it over the local cache.
    let mut cfg = match api::get("/config").await {
        Ok(v @ Value::Object(_)) => v,
        _ => Value::Null,
    };
    if !cfg.is_object() {
        cfg = Value::Null;
    }
    if cfg.is_object() {
        // Map server config keys (snake_case) onto settings field names (camelCase).
        let mapped = map_config_to_settings(&cfg);
        settings::set_s(move |s| {
            settings::merge_settings(s, &mapped);
            s.link_target = "system".into();
        });
    }
    // `link_target` is always forced to system (legacy comment: external links always go to the OS browser)
    settings::set_s(|s| s.link_target = "system".into());

    if state::is_narrow() || !settings::s().side {
        dom::body_cls("sc", true);
    }
    if settings::s().followup_mode != "queue" && settings::s().followup_mode != "steer" {
        settings::set_s(|s| s.followup_mode = "queue".into());
    }

    settings::apply(false);
    crate::chat_run::sync();
    crate::events::reset_status();
    crate::dk_panel::dk_init();
    crate::events::connect_events();
    crate::workspace::r2_init();
    crate::stream::greet_anim();
    // 60s 会话时间刷新定时器已由 boot() 里的 dom_interval() 注册一次；这里原先重复注册
    // 了第二个同周期定时器（永不清理），删掉重复项。

    // await Promise.all([loadSessions(true), loadModels(), loadServerStatus()])
    let (_, _, _) = futures_join3(
        crate::sidebar::load_sessions(true),
        crate::models_page::load_models(),
        crate::events::load_server_status(),
    )
    .await;

    if !crate::sp_core::sp_tabs_empty() {
        crate::sp_core::sp_render();
    } else {
        crate::sp_core::sp_hide();
    }
}

/// tiny join3 (no `futures` dependency in the wasm crate).
async fn futures_join3<A, B, C>(a: A, b: B, c: C) -> (A::Output, B::Output, C::Output)
where
    A: std::future::Future,
    B: std::future::Future,
    C: std::future::Future,
{
    let mut a = std::pin::pin!(a);
    let mut b = std::pin::pin!(b);
    let mut c = std::pin::pin!(c);
    let mut ra = None;
    let mut rb = None;
    let mut rc = None;
    std::future::poll_fn(|cx| {
        if ra.is_none() {
            if let std::task::Poll::Ready(v) = a.as_mut().poll(cx) {
                ra = Some(v);
            }
        }
        if rb.is_none() {
            if let std::task::Poll::Ready(v) = b.as_mut().poll(cx) {
                rb = Some(v);
            }
        }
        if rc.is_none() {
            if let std::task::Poll::Ready(v) = c.as_mut().poll(cx) {
                rc = Some(v);
            }
        }
        if ra.is_some() && rb.is_some() && rc.is_some() {
            std::task::Poll::Ready((ra.take().unwrap(), rb.take().unwrap(), rc.take().unwrap()))
        } else {
            std::task::Poll::Pending
        }
    })
    .await
}

/// The server's `/api/config` uses snake_case keys while the frontend `S` uses camelCase
/// (legacy boot() mapped every key by hand; see legacy-js.txt 24149–24220).
fn map_config_to_settings(c: &Value) -> Value {
    let mut out = serde_json::Map::new();
    macro_rules! put {
        ($k:expr, $src:expr) => {
            if let Some(v) = c.get($src) {
                if !v.is_null() {
                    out.insert($k.to_string(), v.clone());
                }
            }
        };
    }
    put!("lang", "lang"); put!("name", "name"); put!("theme", "theme"); put!("font", "font");
    put!("size", "size"); put!("w", "width"); put!("accent", "accent"); put!("speed", "speed");
    put!("cd", "cd"); put!("blur", "blur"); put!("sf", "sf");
    put!("trStagger", "tr_stagger"); put!("trDur", "tr_dur"); put!("trDist", "tr_dist");
    put!("charAnim", "char_anim"); put!("anim", "anim"); put!("animOff", "anim_off"); put!("blurOff", "blur_off");
    put!("stream", "stream"); put!("think", "think"); put!("side", "side"); put!("prefs", "prefs");
    put!("systemPrompt", "system_prompt"); put!("systemPromptRaw", "system_prompt_raw");
    put!("injections", "injections"); put!("builtinTemplate", "builtin_template");
    put!("userNickname", "user_nickname"); put!("assistantName", "assistant_name"); put!("locale", "locale");
    put!("independentPrompt", "independent_prompt"); put!("searchKey", "search_key"); put!("anysearchKey", "anysearch_key");
    put!("spref", "search_pref");
    if let Some(Value::Array(sp)) = c.get("search_providers") {
        if !sp.is_empty() {
            out.insert("searchProviders".into(), Value::Array(sp.clone()));
        }
    }
    put!("followupMode", "followup_mode"); put!("model", "model"); put!("perm", "permission_mode");
    put!("lvl", "thinking_level"); put!("uiSize", "ui_size"); put!("lineHeight", "line_height");
    put!("codeSize", "code_size"); put!("density", "density"); put!("compactionEnabled", "compaction_enabled");
    put!("compactionPct", "compaction_pct"); put!("askAutoResolve", "ask_auto_resolve"); put!("keepAwake", "keep_awake");
    put!("ctxWarnPct", "ctx_warn_pct"); put!("notify", "notify"); put!("notifySound", "notify_sound");
    put!("autoArchiveDays", "auto_archive_days"); put!("codeLineNumbers", "code_line_numbers"); put!("codeWrap", "code_wrap");
    put!("httpProxy", "http_proxy"); put!("httpNoProxy", "http_no_proxy"); put!("modelIoLog", "model_io_log");
    put!("enterMode", "enter_mode"); put!("browserHeadless", "browser_headless"); put!("linkTarget", "link_target");
    put!("desktopAllow", "desktop_takeover_allowed"); put!("sessionRetentionDays", "session_retention_days");
    put!("hooks", "hooks"); put!("profiles", "profiles"); put!("activeProfile", "active_profile");
    if let Some(Value::Object(voice)) = c.get("voice") {
        let mut v = voice.clone();
        if let Some(bu) = v.remove("baseUrl") {
            v.entry("base_url").or_insert(bu);
        }
        if let Some(asd) = v.remove("autoSend") {
            v.entry("auto_send").or_insert(asd);
        }
        out.insert("voice".into(), Value::Object(v));
    }
    Value::Object(out)
}

/// `bootUpdateCheck` uses `vstr` indirectly in logs; keep the import referenced.
pub fn _touch() {
    let _ = vstr(&Value::Null, "");
}
/// 旧 JS 顶层散落的 `$('#id').onclick = ...` 绑定（legacy-js.txt 11052 / 13904 /
/// 13912-13913 / 13970 / 25683 / 25695）。各自功能模块的 init() 里没有覆盖这些 id，
/// 这里统一补上，避免「新对话」品牌按钮、折叠侧栏、附件回形针、侧栏加号、
/// 右栏刷新/遮罩在 Rust UI 里点了没反应。
fn wire_shell_ids() {
    use wasm_bindgen::JsCast;

    // #nc 新对话（旧 `$('#nc').onclick = newChat`）
    if let Some(n) = dom::by_id("nc") {
        dom::on_click0(&n, crate::session_ops::new_chat);
    }
    // #tgl 折叠/展开侧栏；#scr 点移动端遮罩收起抽屉
    if let Some(t) = dom::by_id("tgl") {
        dom::on_click0(&t, || {
            let on = dom::has_cls(&dom::body(), "sc");
            dom::body_cls("sc", !on);
        });
    }
    if let Some(s) = dom::by_id("scr") {
        dom::on_click0(&s, || dom::body_cls("sc", true));
    }
    // #spadd 侧栏面板新标签页（旧 spAddTab）
    if let Some(b) = dom::by_id("spadd") {
        dom::on_click0(&b, crate::sp_core::sp_add_tab);
    }
    // #spbtn 顶栏右侧「侧边栏」开关（打开/折叠 #sdp；此前没绑点击，按钮点了没反应）
    if let Some(b) = dom::by_id("spbtn") {
        dom::on_click0(&b, || {
            if dom::body_has_cls("sp0") {
                crate::sp_core::sp_show();
            } else {
                crate::sp_core::sp_hide();
            }
        });
    }
    // #r2-ws-btn / #r2-env-btn 顶栏工作区面板 / Environment 面板开关（之前缺点击绑定）
    if let Some(b) = dom::by_id("r2-ws-btn") {
        dom::on_click0(&b, || crate::workspace::r2_toggle("ws"));
    }
    if let Some(b) = dom::by_id("r2-env-btn") {
        dom::on_click0(&b, || crate::workspace::r2_toggle("env"));
    }
    // #r2-scr 点右栏遮罩关闭工作区/环境栏（旧 r2CloseAll）
    if let Some(s) = dom::by_id("r2-scr") {
        dom::on_click0(&s, crate::workspace::r2_close_all);
    }
    // #r2-ws-ref 刷新文件树 + git 徽记
    if let Some(b) = dom::by_id("r2-ws-ref") {
        dom::on_click0(&b, crate::workspace::r2_ws_refresh_all);
    }
    // 附件：点回形针触发 #fileIn；选中后走 addFiles 并清空 value（同一文件可再次选中）
    if let Some(btn) = dom::by_id("attbtn") {
        dom::on_click0(&btn, || {
            if let Some(f) = dom::by_id("fileIn") {
                if let Some(h) = f.dyn_ref::<web_sys::HtmlElement>() {
                    h.click();
                }
            }
        });
    }
    if let Some(fi) = dom::by_id("fileIn") {
        let fi2 = fi.clone();
        dom::on_change(&fi, move |_v| {
            if let Some(i) = fi2.dyn_ref::<web_sys::HtmlInputElement>() {
                let files = i.files().map(|f| JsValue::from(f)).unwrap_or(JsValue::UNDEFINED);
                crate::voice::add_files(files);
                i.set_value("");
            }
        });
    }
}
