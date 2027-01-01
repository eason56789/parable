//! Settings model (`S` / `DEF` / `sanitizeSettings`), persistence (`cd-s` localStorage + PATCH /api/config),
//! `applyBg()` and `apply()` — ported from the legacy JS.

use crate::dom;
use crate::util::{parse_json, vstr};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::cell::RefCell;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct VoiceSettings {
    pub engine: String,
    pub language: String,
    pub preset: String,
    pub base_url: String,
    pub model: String,
    pub key: String,
    pub auto_send: bool,
}
impl Default for VoiceSettings {
    fn default() -> Self {
        VoiceSettings {
            engine: "local".into(),
            language: "zh".into(),
            preset: "openai".into(),
            base_url: String::new(),
            model: String::new(),
            key: String::new(),
            auto_send: false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub lang: String,
    pub name: String,
    pub theme: String,
    pub font: String,
    pub size: f64,
    pub w: f64,
    pub accent: String,
    pub ui_size: f64,
    pub line_height: f64,
    pub code_size: f64,
    pub density: String,
    pub ink_on: bool,
    pub bg_img: String,
    pub bg_on: bool,
    pub bg_opacity: f64,
    pub bg_blur: f64,
    pub bg_bright: f64,
    pub bg_zoom: f64,
    pub bg_x: f64,
    pub bg_y: f64,
    pub bg_fixed: bool,
    pub bg_color: String,
    pub glass: bool,
    pub glass_level: f64,
    pub speed: f64,
    pub cd: f64,
    pub blur: f64,
    pub sf: f64,
    pub tr_stagger: f64,
    pub tr_dur: f64,
    pub tr_dist: f64,
    pub char_anim: String,
    pub anim: f64,
    pub anim_off: bool,
    pub blur_off: bool,
    pub stream: bool,
    pub think: bool,
    pub tool_think: bool,
    pub side: bool,
    pub prefs: String,
    pub system_prompt: String,
    pub system_prompt_raw: String,
    pub model: String,
    pub perm: String,
    pub lvl: f64,
    pub injections: Vec<Value>,
    pub builtin_template: String,
    pub user_nickname: String,
    pub assistant_name: String,
    pub locale: String,
    pub independent_prompt: bool,
    pub search_key: String,
    pub anysearch_key: String,
    pub spref: String,
    pub plan: bool,
    pub minimal: bool,
    pub mem: bool,
    pub mem_auto: bool,
    pub followup_mode: String,
    pub search_providers: Vec<Value>,
    pub compaction_enabled: bool,
    pub compaction_pct: f64,
    pub ask_auto_resolve: bool,
    pub keep_awake: bool,
    pub ctx_warn_pct: f64,
    pub notify: bool,
    pub notify_sound: bool,
    pub auto_archive_days: f64,
    pub code_line_numbers: bool,
    pub code_wrap: bool,
    pub http_proxy: String,
    pub http_no_proxy: String,
    pub model_io_log: bool,
    pub enter_mode: String,
    pub browser_headless: bool,
    pub link_target: String,
    pub desktop_allow: bool,
    pub close_action: String,
    pub session_retention_days: f64,
    pub hooks: Vec<Value>,
    pub profiles: Vec<Value>,
    pub active_profile: String,
    pub voice: VoiceSettings,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            lang: "zh".into(),
            name: String::new(),
            theme: "auto".into(),
            font: "serif".into(),
            size: 16.0,
            w: 760.0,
            accent: "#d97757".into(),
            ui_size: 13.0,
            line_height: 1.5,
            code_size: 13.0,
            density: "cozy".into(),
            ink_on: true,
            bg_img: String::new(),
            bg_on: true,
            bg_opacity: 55.0,
            bg_blur: 0.0,
            bg_bright: 100.0,
            bg_zoom: 100.0,
            bg_x: 50.0,
            bg_y: 50.0,
            bg_fixed: true,
            bg_color: "#1e1e1e".into(),
            glass: true,
            glass_level: 35.0,
            speed: 22.0,
            cd: 650.0,
            blur: 8.0,
            sf: 1.5,
            tr_stagger: 45.0,
            tr_dur: 880.0,
            tr_dist: 26.0,
            char_anim: "rise".into(),
            anim: 1.0,
            anim_off: false,
            blur_off: false,
            stream: true,
            think: true,
            tool_think: false,
            side: true,
            prefs: String::new(),
            system_prompt: String::new(),
            system_prompt_raw: String::new(),
            model: String::new(),
            perm: "ask".into(),
            lvl: 2.0,
            injections: Vec::new(),
            builtin_template: String::new(),
            user_nickname: String::new(),
            assistant_name: String::new(),
            locale: String::new(),
            independent_prompt: false,
            search_key: String::new(),
            anysearch_key: String::new(),
            spref: "auto".into(),
            plan: false,
            minimal: false,
            mem: true,
            mem_auto: true,
            followup_mode: "queue".into(),
            search_providers: vec![
                json!({"kind":"anysearch","name":"AnySearch","enabled":true}),
                json!({"kind":"deepseek","name":"DeepSeek","enabled":true}),
                json!({"kind":"engines","name":"多引擎抓取","enabled":true}),
            ],
            compaction_enabled: true,
            compaction_pct: 85.0,
            ask_auto_resolve: false,
            keep_awake: false,
            ctx_warn_pct: 80.0,
            notify: true,
            notify_sound: false,
            auto_archive_days: 0.0,
            code_line_numbers: true,
            code_wrap: false,
            http_proxy: String::new(),
            http_no_proxy: String::new(),
            model_io_log: false,
            enter_mode: "enter".into(),
            browser_headless: true,
            link_target: "system".into(),
            desktop_allow: false,
            close_action: "ask".into(),
            session_retention_days: 0.0,
            hooks: Vec::new(),
            profiles: Vec::new(),
            active_profile: String::new(),
            voice: VoiceSettings::default(),
        }
    }
}

thread_local! {
    static SETTINGS: RefCell<Settings> = RefCell::new({
        let mut s = Settings::default();
        // localStorage cache first (sanitized), like the legacy `S = {...DEF, ...sanitizeSettings(JSON.parse(localStorage.getItem('cd-s')))}`
        if let Some(raw) = dom::ls_get("cd-s") {
            let cached = parse_json(&raw);
            merge_settings(&mut s, &cached);
            // 语音 key 只留在内存：本地缓存里读回的 voice 剥掉 key
            s.voice.key.clear();
        }
        s
    });
}

pub fn s() -> Settings {
    SETTINGS.with(|c| c.borrow().clone())
}

/// Cheap read-only accessor: clone only the `lang` string instead of the whole Settings.
pub fn lang() -> String {
    SETTINGS.with(|c| c.borrow().lang.clone())
}

/// Run a closure against an immutable borrow of the settings without cloning the struct.
pub fn with<R>(f: impl FnOnce(&Settings) -> R) -> R {
    SETTINGS.with(|c| f(&c.borrow()))
}
pub fn set_s<F: FnOnce(&mut Settings)>(f: F) {
    SETTINGS.with(|c| f(&mut c.borrow_mut()));
}
/// Replace the whole settings struct (boot after merging /api/config).
pub fn take_s() -> Settings {
    SETTINGS.with(|c| c.borrow().clone())
}
pub fn put_s(v: Settings) {
    SETTINGS.with(|c| *c.borrow_mut() = v);
}

/// Merge a JSON object (cached or server config) over `s`. Unknown keys ignored; camelCase names.
pub fn merge_settings(s: &mut Settings, src: &Value) {
    let Value::Object(map) = src else { return };
    let mut cur = serde_json::to_value(&*s).unwrap_or(Value::Null);
    if let Value::Object(ref mut m) = cur {
        for (k, v) in map {
            if v.is_null() {
                continue;
            }
            m.insert(k.clone(), v.clone());
        }
    }
    if let Ok(next) = serde_json::from_value::<Settings>(cur) {
        *s = next;
    }
}

/// `sanitizeSettings(S)` — JSON object for localStorage: strips secrets & session-only keys.
pub fn sanitize_settings(s: &Settings) -> Value {
    let mut v = serde_json::to_value(s).unwrap_or(Value::Null);
    if let Value::Object(ref mut m) = v {
        m.remove("searchKey");
        m.remove("anysearchKey");
        m.remove("minimal");
        if let Some(Value::Array(profs)) = m.get_mut("profiles") {
            for p in profs.iter_mut() {
                if let Value::Object(pm) = p {
                    pm.remove("key");
                }
            }
        }
        if let Some(Value::Object(vm)) = m.get_mut("voice") {
            vm.remove("key");
        }
    }
    v
}

pub fn save_local() {
    let v = sanitize_settings(&s());
    dom::ls_set("cd-s", &v.to_string());
}

/// Body for `PATCH /api/config` (`settingsPatch()` in legacy JS).
pub fn settings_patch() -> Value {
    let s = s();
    let v = &s.voice;
    json!({
        "lang": s.lang, "name": s.name, "theme": s.theme, "font": s.font, "size": s.size,
        "width": s.w, "accent": s.accent, "speed": s.speed, "cd": s.cd, "blur": s.blur,
        "sf": s.sf, "trStagger": s.tr_stagger, "trDur": s.tr_dur, "trDist": s.tr_dist,
        "charAnim": s.char_anim, "anim": s.anim, "animOff": s.anim_off, "blurOff": s.blur_off,
        "stream": s.stream, "think": s.think, "side": s.side,
        "uiSize": s.ui_size, "lineHeight": s.line_height, "codeSize": s.code_size, "density": s.density,
        "bgColor": s.bg_color,
        "prefs": s.prefs, "systemPrompt": s.system_prompt, "systemPromptRaw": s.system_prompt_raw,
        "injections": s.injections, "builtinTemplate": s.builtin_template,
        "userNickname": s.user_nickname, "assistantName": s.assistant_name, "locale": s.locale,
        "compactionEnabled": s.compaction_enabled, "compactionPct": s.compaction_pct,
        "askAutoResolve": s.ask_auto_resolve, "keepAwake": s.keep_awake, "ctxWarnPct": s.ctx_warn_pct,
        "notify": s.notify, "notifySound": s.notify_sound, "autoArchiveDays": s.auto_archive_days,
        "codeLineNumbers": s.code_line_numbers, "codeWrap": s.code_wrap,
        "httpProxy": s.http_proxy, "httpNoProxy": s.http_no_proxy, "modelIoLog": s.model_io_log,
        "enterMode": s.enter_mode, "browserHeadless": s.browser_headless, "linkTarget": s.link_target,
        "desktopAllow": s.desktop_allow,
        "sessionRetentionDays": s.session_retention_days, "hooks": s.hooks, "profiles": s.profiles,
        "activeProfile": s.active_profile,
        "voice": { "engine": v.engine, "language": v.language, "preset": v.preset, "base_url": v.base_url, "model": v.model, "key": v.key, "auto_send": false }
    })
}

/// `A(ms)` — animation-scaled duration.
pub fn a_ms(ms: f64) -> f64 {
    let a = s().anim;
    let a = if a == 0.0 { 1.0 } else { a };
    (ms / a).round().max(1.0)
}

pub fn font_css(font: &str) -> &'static str {
    match font {
        "sans" => "var(--sans)",
        "mono" => "var(--mono)",
        _ => "var(--serif)",
    }
}

/// `greet()` — greeting line for the new-chat empty state.
pub fn greet() -> String {
    let h = js_sys::Date::new_0().get_hours() as i32;
    let idx = if h < 5 {
        0
    } else if h < 12 {
        1
    } else if h < 18 {
        2
    } else {
        3
    };
    let g = crate::i18n::t_arr("g");
    let s = g.get(idx).cloned().unwrap_or_default();
    let name = s_name();
    if !name.is_empty() {
        format!("{s}{name}")
    } else {
        s.trim_end_matches(|c| c == '，' || c == ',').trim().to_string()
    }
}
fn s_name() -> String {
    s().name
}

thread_local! {
    static SAVE_TIMER: RefCell<i32> = const { RefCell::new(0) };
    static LAST_LANG: RefCell<String> = const { RefCell::new(String::new()) };
    static LAST_CHIPS: RefCell<String> = const { RefCell::new(String::new()) };
}

/// `applyBg()` — background image / solid colour layer.
pub fn apply_bg() {
    let (Some(layer), Some(img)) = (dom::by_id("bg"), dom::by_id("bg-img")) else {
        return;
    };
    let s = s();
    let root = dom::root_el();
    let on = s.bg_on && !s.bg_img.is_empty();
    let glass = dom::window_truthy("__PARABLE_DESKTOP") && s.glass;
    let had_glass = dom::body_has_cls("glass");
    dom::body_cls("glass", glass);
    if had_glass != glass {
        let _ = js_sys::eval("window.__parableGlassKick && window.__parableGlassKick()");
    }
    let solid = if is_hex_color(&s.bg_color) { s.bg_color.clone() } else { "#1e1e1e".to_string() };
    dom::style(&root, "--bg-solid", &solid);
    dom::set_hidden(&layer, false);
    dom::style(&layer, "background", if on || glass { "transparent" } else { &solid });
    dom::body_cls("has-bg", true);
    let o = s.bg_opacity.clamp(0.0, 100.0);
    let bright = s.bg_bright.clamp(20.0, 200.0);
    dom::style(&root, "--bg-bright", &format!("brightness({}%)", bright as i64));
    let gl = s.glass_level.clamp(0.0, 100.0);
    let a = if glass {
        (88.0 - gl * 0.34).round()
    } else {
        (96.0 - o * 0.5).round()
    };
    dom::style(&root, "--bg-a", &format!("{}%", a as i64));
    dom::style(
        &root,
        "--bg-a-fill",
        &format!("color-mix(in srgb,var(--bg) {}%,transparent)", a as i64),
    );

    if glass && dom::window_truthy("__parableGlassNative") {
        dom::style(&img, "background-image", "");
        dom::style(&img, "opacity", "0");
        dom::style(&img, "filter", "");
        dom::style(&img, "transform", "none");
        dom::style(&root, "--bg-img", "none");
        return;
    }

    if !on {
        if !glass {
            dom::style(&img, "background-image", "");
            dom::style(&img, "opacity", "0");
            dom::style(&img, "filter", "");
            dom::style(&img, "transform", "none");
        }
        dom::style(&root, "--bg-img", "none");
        let sa = if glass { a } else { a.max(88.0) };
        dom::style(&root, "--bg-a", &format!("{}%", sa as i64));
        dom::style(
            &root,
            "--bg-a-fill",
            &format!("color-mix(in srgb,var(--bg) {}%,transparent)", sa as i64),
        );
        return;
    }

    dom::style(&img, "opacity", "");
    dom::style(&img, "background-image", &format!("url(\"{}\")", s.bg_img));
    dom::style(&img, "background-size", "cover");
    dom::style(&img, "background-position", &format!("{}% {}%", s.bg_x as i64, s.bg_y as i64));
    dom::style(&img, "opacity", &format!("{}", s.bg_opacity.clamp(0.0, 100.0) / 100.0));
    let blur_part = if s.blur_off {
        String::new()
    } else {
        format!("blur({}px) ", s.bg_blur.clamp(0.0, 40.0) as i64)
    };
    dom::style(&img, "filter", &format!("{}brightness({}%)", blur_part, bright as i64));
    let z = s.bg_zoom.clamp(100.0, 300.0) / 100.0;
    dom::style(&img, "transform", &if z != 1.0 { format!("scale({:.3})", z) } else { "none".to_string() });
    dom::style(&root, "--bg-img", &format!("url(\"{}\")", s.bg_img));
    dom::style(&root, "--bg-pos", &format!("{}% {}%", s.bg_x as i64, s.bg_y as i64));
    dom::style(&root, "--bg-filter", &format!("{}brightness({}%)", blur_part, bright as i64));
}

fn is_hex_color(s: &str) -> bool {
    s.len() == 7 && s.starts_with('#') && s[1..].chars().all(|c| c.is_ascii_hexdigit())
}

/// `apply(pushToServer)` — push S onto CSS variables, labels, classes, then debounce-save.
pub fn apply(push_to_server: bool) {
    // S.lvl = clampLvl();
    let lvl = crate::settings_core::clamp_lvl();
    set_s(|s| s.lvl = lvl as f64);
    let s = self::s();
    let r = dom::root_el();
    dom::attr(&r, "data-theme", &s.theme);
    dom::attr(&r, "lang", if s.lang == "zh" { "zh-CN" } else { "en" });
    dom::style(&r, "--accent", &s.accent);
    dom::style(&r, "--chat", font_css(&s.font));
    dom::style(&r, "--fs", &format!("{}px", fmt_num(s.size)));
    dom::style(&r, "--ui", &format!("{}px", fmt_num(if s.ui_size > 0.0 { s.ui_size } else { 13.0 })));
    dom::style(&r, "--lh", &fmt_num(if s.line_height > 0.0 { s.line_height } else { 1.5 }));
    dom::style(&r, "--cfs", &format!("{}px", fmt_num(if s.code_size > 0.0 { s.code_size } else { 13.5 })));
    dom::style(
        &r,
        "--dens",
        match s.density.as_str() {
            "compact" => ".72",
            "airy" => "1.28",
            _ => "1",
        },
    );
    dom::body_cls("dens-airy", s.density == "airy");
    dom::body_cls("dens-compact", s.density == "compact");
    dom::style(&r, "--w", &format!("{}px", fmt_num(s.w)));
    let blur_v = if s.blur_off { "0px".to_string() } else { format!("{}px", fmt_num(s.blur)) };
    dom::style(&r, "--blur", &blur_v);
    dom::style(&r, "--sf", &fmt_num(s.sf));
    let tr_rate = if s.anim != 0.0 { s.anim } else { 1.0 };
    let tr_stagger = (s.tr_stagger / tr_rate).round().max(0.0);
    let tr_dur = (s.tr_dur / tr_rate).round().max(1.0);
    let tr_dist = s.tr_dist.max(0.0);
    let char_style = if s.char_anim == "blur" { "blur" } else { "rise" };
    dom::style(&r, "--tr-stagger", &format!("{}ms", tr_stagger as i64));
    dom::style(&r, "--tr-dur", &if s.anim_off { "0ms".to_string() } else { format!("{}ms", tr_dur as i64) });
    dom::style(&r, "--tr-dist", &format!("{}px", tr_dist as i64));
    dom::style(&r, "--char-anim", if char_style == "blur" { "pop" } else { "charRise" });
    let char_dur = if s.anim_off {
        0.0
    } else if char_style == "blur" {
        (s.cd / tr_rate).round().max(1.0)
    } else {
        tr_dur
    };
    dom::style(&r, "--char-dur", &format!("{}ms", char_dur as i64));
    dom::style(
        &r,
        "--char-ease",
        if char_style == "blur" { "cubic-bezier(.16,.84,.3,1)" } else { "cubic-bezier(.2,.86,.24,1)" },
    );
    let cd = (s.cd / tr_rate).round().max(1.0);
    dom::style(&r, "--cd", &if s.anim_off { "0ms".to_string() } else { format!("{}ms", cd as i64) });
    dom::style(&r, "--anim", &fmt_num(s.anim));
    dom::style(&r, "--animd", &if s.anim_off { "0".to_string() } else { fmt_num(1.0 / tr_rate) });
    dom::style(&r, "--animd-keep", &fmt_num(1.0 / tr_rate));
    dom::body_cls("noanim", s.anim_off);
    dom::body_cls("noblur", s.blur_off);
    apply_bg();

    // language-dependent labels
    let lang_changed = LAST_LANG.with(|c| {
        let mut g = c.borrow_mut();
        if *g != s.lang {
            *g = s.lang.clone();
            true
        } else {
            false
        }
    });
    if lang_changed {
        for e in dom::qsa("[data-i]") {
            let k = dom::data(&e, "i");
            dom::text(&e, &crate::i18n::t(&k));
        }
        crate::sidebar::refresh_times();
    }
    if let Some(ta) = dom::by_id("ta") {
        let key = if dom::body_has_cls("chat") { "ph2" } else { "ph" };
        dom::attr(&ta, "placeholder", &crate::i18n::t(key));
    }
    if let Some(ml) = dom::by_id("ml") {
        dom::text(&ml, &crate::models_page::model_label());
    }
    if let Some(pml) = dom::by_id("pml") {
        dom::text(&pml, &crate::i18n::t(&format!("p_{}", s.perm)));
    }
    if let Some(tb2) = dom::by_id("tb2") {
        dom::style(&tb2, "color", if s.perm == "full" { "var(--danger-text)" } else { "" });
    }
    if let Some(pf) = dom::by_id("planflag") {
        dom::style(&pf, "display", if s.plan { "inline-flex" } else { "none" });
        dom::text(&pf, &crate::i18n::t("plan_badge"));
    }
    if let Some(mf) = dom::by_id("minflag") {
        dom::cls(&mf, "on", s.minimal);
        dom::attr(&mf, "title", &crate::i18n::t("minimal_h"));
        dom::html(
            &mf,
            &format!("{}<span class=\"minlab\">{}</span>", crate::icons::ic("bolt"), crate::i18n::t("minimal_badge")),
        );
    }
    let chips: Vec<String> = crate::i18n::t_arr("chips");
    let cj: String = chips
        .iter()
        .enumerate()
        .map(|(i, c)| format!("<button data-p=\"{i}\">{c}</button>"))
        .collect();
    let chips_changed = LAST_CHIPS.with(|c| {
        let mut g = c.borrow_mut();
        if *g != cj {
            *g = cj.clone();
            true
        } else {
            false
        }
    });
    if chips_changed {
        if let Some(el) = dom::by_id("chips") {
            dom::html(&el, &cj);
        }
    }
    // 未在打字动画时更新问候语（greet_anim 由 stream 模块接管）
    crate::stream::refresh_greet_if_idle();
    crate::workspace::pb_render();

    // debounce save + PATCH
    SAVE_TIMER.with(|c| {
        let old = *c.borrow();
        dom::clear_timeout(old);
        let id = dom::set_timeout(300, move || {
            save_local();
            if push_to_server {
                crate::api::spawn_patch_config();
            }
        });
        *c.borrow_mut() = id;
    });
}

/// `flushSettings()` — write localStorage + PATCH immediately.
pub fn flush_settings() {
    SAVE_TIMER.with(|c| {
        let old = *c.borrow();
        dom::clear_timeout(old);
        *c.borrow_mut() = 0;
    });
    save_local();
    crate::api::spawn_patch_config();
}

/// Format a number the way JS template interpolation would (`16` not `16.0`).
pub fn fmt_num(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        let s = format!("{v}");
        s
    }
}

/// `beep()` — short 880Hz blip for notifications (best-effort, silently ignored on failure).
pub fn beep() {
    let js = r#"(function(){
        try{
            var C = window.AudioContext || window.webkitAudioContext; if(!C) return;
            var ac = window.__beepAc || (window.__beepAc = new C());
            var o = ac.createOscillator(), g = ac.createGain();
            o.frequency.value = 880; o.connect(g); g.connect(ac.destination);
            g.gain.setValueAtTime(0.08, ac.currentTime);
            g.gain.exponentialRampToValueAtTime(0.0001, ac.currentTime + 0.25);
            o.start(); o.stop(ac.currentTime + 0.26);
        }catch(e){}
    })()"#;
    let _ = js_sys::eval(js);
}

/// Read a string field from a settings-like JSON object (used by pages that PATCH partial settings).
pub fn _unused(v: &Value) -> String {
    vstr(v, "")
}
/// `bootUpdateCheck()` — silent GitHub release check at most once per 6 hours (foreground tabs only).
pub fn boot_update_check() {
    if let Some(at) = dom::ls_get("cd-upd-at") {
        if let Ok(t) = at.parse::<f64>() {
            if dom::now_ms() - t < 6.0 * 3600_000.0 {
                return;
            }
        }
    }
    let vis = js_sys::Reflect::get(&dom::doc(), &wasm_bindgen::JsValue::from_str("visibilityState"))
        .ok()
        .and_then(|v| v.as_string())
        .unwrap_or_default();
    if vis != "visible" {
        return;
    }
    dom::set_timeout(2500, || {
        crate::api::spawn(async { check_update(false).await });
    });
}

/// `checkUpdate(manual)` — compare the running version with GitHub releases/latest.
/// Best-effort: failures are silent unless `manual`.
pub async fn check_update(manual: bool) {
    let cur = {
        let mut v = crate::dom::window_str("__PARABLE_VER");
        if v.is_empty() {
            if let Ok(st) = crate::api::get("/status").await {
                v = st.get("version").and_then(|x| x.as_str()).unwrap_or("").to_string();
            }
        }
        v
    };
    let box_el = dom::by_id("abt-upd");
    let show = |m: String| {
        if let Some(b) = &box_el {
            dom::set_hidden(b, false);
            dom::html(b, &m);
        }
        if manual {
            let plain = regex_strip_tags(&m);
            crate::ui_kit::toast(&plain);
        }
    };
    if cur.is_empty() && !manual {
        return;
    }
    let url = "https://api.github.com/repos/eason56789/parable/releases/latest";
    let init = web_sys::RequestInit::new();
    init.set_method("GET");
    let headers = web_sys::Headers::new().ok();
    if let Some(h) = &headers {
        let _ = h.set("accept", "application/vnd.github+json");
    }
    if let Some(h) = headers {
        init.set_headers(&h);
    }
    let fetched = dom::win().fetch_with_str_and_init(url, &init);
    let text = {
        match wasm_bindgen_futures::JsFuture::from(fetched).await {
            Ok(r) => match wasm_bindgen::JsCast::dyn_into::<web_sys::Response>(r) {
                Ok(resp) if resp.ok() => match resp.text() {
                    Ok(tp) => match wasm_bindgen_futures::JsFuture::from(tp).await {
                        Ok(v) => v.as_string().unwrap_or_default(),
                        Err(_) => String::new(),
                    },
                    Err(_) => String::new(),
                },
                _ => String::new(),
            },
            Err(_) => String::new(),
        }
    };
    if text.is_empty() {
        if manual {
            show(crate::i18n::t("upd_fail"));
        }
        return;
    }
    let j: serde_json::Value = serde_json::from_str(&text).unwrap_or(serde_json::Value::Null);
    let tag = j.get("tag_name").and_then(|v| v.as_str()).unwrap_or("").trim_start_matches('v').to_string();
    if tag.is_empty() || cur.is_empty() {
        if manual {
            show(crate::i18n::t("upd_fail"));
        }
        return;
    }
    if cmp_ver(&tag, &cur) > 0 {
        let html_url = j.get("html_url").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let msg = crate::i18n::t("upd_new").replace("{v}", &crate::util::esc(&tag)).replace("{cur}", &crate::util::esc(&cur))
            + " <a href=\"" + &crate::util::esc(&html_url) + "\" target=\"_blank\" rel=\"noopener\">" + &crate::util::esc(&crate::i18n::t("upd_get")) + "</a>";
        show(msg);
    } else {
        show(crate::i18n::t("upd_latest").replace("{v}", &crate::util::esc(&cur)));
    }
    dom::ls_set("cd-upd-at", &format!("{}", dom::now_ms()));
}

/// `cmpVer(a, b)` — numeric per-segment comparison.
pub fn cmp_ver(a: &str, b: &str) -> i32 {
    let pa: Vec<i64> = a.split('.').map(|x| x.parse::<i64>().unwrap_or(0)).collect();
    let pb: Vec<i64> = b.split('.').map(|x| x.parse::<i64>().unwrap_or(0)).collect();
    let n = pa.len().max(pb.len());
    for i in 0..n {
        let d = *pa.get(i).unwrap_or(&0) - *pb.get(i).unwrap_or(&0);
        if d != 0 {
            return if d > 0 { 1 } else { -1 };
        }
    }
    0
}

fn regex_strip_tags(s: &str) -> String {
    let mut out = String::new();
    let mut depth = 0;
    for c in s.chars() {
        match c {
            '<' => depth += 1,
            '>' => {
                if depth > 0 {
                    depth -= 1;
                }
            }
            _ => {
                if depth == 0 {
                    out.push(c);
                }
            }
        }
    }
    out
}
