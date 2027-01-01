//! Port of legacy-js.txt lines 16316–16692: settings → model providers page
//! (`openSet` `mpCur` `mpName` `loadProviders` `mpRow` `mpList` `mpDetail`
//! `renderModelPage` `mpOpenEditor` `mpFetchUpstream` `mpPickUpstream`
//! `pushProvider` `refreshModelCatalog`).

use crate::api;
use crate::dom::{self, El};
use crate::i18n;
use crate::icons;
use crate::settings;
use crate::ui_kit;
use crate::util::{self, esc, vbool, vnum, varr, vstr};
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::JsCast;

// ------------------------------------------------------------------ state
crate::gcell!(mp_prov: Vec<Value> = Vec::new());
crate::gcell!(mp_sel: Option<String> = None);
// Model selector list from `/api/models` (legacy `MODELS`, shared with settings_core).
crate::gcell!(mp_models: Vec<Value> = Vec::new());

thread_local! {
    /// 供应商字段输入防抖定时器（对应旧 JS `mpDetail.tm`）。
    static MP_SAVE_TIMER: Cell<i32> = const { Cell::new(0) };
    /// 供应商图标选择面板是否展开。
    static MP_ICON_PICK: Cell<bool> = const { Cell::new(false) };
}

/// 就地修改当前选中的供应商，并同步 `mp_prov` 与聊天选择器的 `MPROV` 副本。
fn update_local_provider<F: FnOnce(&mut Value)>(f: F) -> Option<Value> {
    let cur = mp_cur()?;
    let id = vstr(&cur, "id");
    let mut all = mp_prov();
    let mut updated = None;
    for p in all.iter_mut() {
        if vstr(p, "id") == id {
            f(p);
            updated = Some(p.clone());
            break;
        }
    }
    if updated.is_some() {
        set_mp_prov(all.clone());
        crate::settings_core::set_mprov(all);
    }
    updated
}

fn clear_save_timer() {
    MP_SAVE_TIMER.with(|t| {
        let old = t.get();
        if old != 0 {
            dom::clear_timeout(old);
            t.set(0);
        }
    });
}

fn debounce_push_provider(body: Value) {
    clear_save_timer();
    let id = dom::set_timeout(600, move || {
        MP_SAVE_TIMER.with(|t| t.set(0));
        push_provider(body);
    });
    MP_SAVE_TIMER.with(|t| t.set(id));
}

const MP_API: &[(&str, &str)] = &[
    ("anthropic", "Anthropic Messages (/v1/messages)"),
    ("openai", "OpenAI Chat Completions (/v1/chat/completions)"),
    ("responses", "OpenAI Responses (/v1/responses)"),
    ("opencode-free", "OpenCode 免费模型（免密钥 / opencode.ai）"),
];

/// Legacy `kfmt` (8806): <1000 原样，否则 /1000 加 K。
fn kfmt(v: f64) -> String {
    if v < 1000.0 {
        format!("{}", v as i64)
    } else {
        let k = v / 1000.0;
        let s = if v < 10000.0 {
            format!("{:.1}", k)
        } else {
            format!("{:.0}", k)
        };
        format!("{s}K")
    }
}

/// Minimal `encodeURIComponent` for unreserved chars.
fn encode_uri(s: &str) -> String {
    let mut out = String::new();
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char)
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

// ------------------------------------------------------------------ openSet / closeSet

/// Legacy `openSet(t)` — open the settings modal on the given tab.
pub fn open_set(t: &str) {
    MP_ICON_PICK.with(|c| c.set(false));
    let tab = if t.is_empty() { "g" } else { t };
    crate::settings_core::set_tab(tab.to_string());
    // settings_core owns the shared `tab`; nav()/panel() re-render the shell + page.
    crate::settings_core::nav();
    crate::pages_misc::panel();
    if let Some(m) = dom::by_id("modal") {
        dom::add_cls(&m, "open");
    }
    // 毛玻璃下设置页半透明：把背后的应用界面藏掉，否则透出聊天页而非桌面。
    dom::body_cls("setopen", true);
    // 原生子 webview 在最上层：先冻一帧顶住，再让它让位，避免淡入瞬间白闪。
    crate::sp_core::spb_freeze();
    if let Some(dock) = dom::by_id("dock") {
        dom::add_cls(&dock, "set-hide");
    }
    for p in dom::qsa(".pop.open") {
        dom::rm_cls(&p, "open");
    }
}

/// Legacy `closeSet` — close the settings modal.
pub fn close_set() {
    MP_ICON_PICK.with(|c| c.set(false));
    // legacy clearVPoll(): stop the voice-status poller (voice module owns its timers).
    if let Some(m) = dom::by_id("modal") {
        dom::rm_cls(&m, "open");
    }
    dom::body_cls("setopen", false);
    if let Some(dock) = dom::by_id("dock") {
        dom::rm_cls(&dock, "set-hide");
    }
    crate::sp_core::spb_apply_rect();
}

// ------------------------------------------------------------------ provider list

/// Legacy `mpCur()` — currently selected provider, falling back to the first one.
pub fn mp_cur() -> Option<Value> {
    let prov = mp_prov();
    let sel = mp_sel();
    let found = sel.and_then(|s| prov.iter().find(|x| vstr(x, "id") == s).cloned());
    found.or_else(|| prov.first().cloned())
}

/// Legacy `mpName(p)` — provider display name, falling back to the new-provider label.
pub fn mp_name(p: &Value) -> String {
    let n = vstr(p, "name");
    if n.is_empty() {
        i18n::t("mp_newp")
    } else {
        n
    }
}

/// Legacy `loadProviders()` — GET /api/providers, refresh the list + detail pane.
pub async fn load_providers() {
    if let Ok(res) = api::get("/providers").await {
        let list = res
            .get("providers")
            .cloned()
            .unwrap_or(Value::Null)
            .as_array()
            .cloned()
            .unwrap_or_default();
        set_mp_prov(list.clone());
        // 模型选择器（settings_core）读的是另一份 MPROV 状态；同步过去，
        // 否则聊天页模型弹层会一直显示“还没有模型”。
        crate::settings_core::set_mprov(list.clone());
        if mp_sel().is_none() && !list.is_empty() {
            set_mp_sel(Some(vstr(&list[0], "id")));
        }
        if dom::by_id("mpl").is_some() {
            mp_list();
            mp_detail();
        }
        // 弹层若正开着（首次打开模型选择器时才懒加载供应商），刷新图标与配色。
        if dom::by_id("mm").is_some() {
            crate::settings_core::render_mm();
        }
    }
}

/// 供应商图标选择面板：自动匹配 + 全部导入的 RikkaHub 图标。
fn icon_picker_html(p: &Value) -> String {
    let cur = vstr(p, "icon");
    let cur_trim = cur.trim();
    let auto_on = !crate::ai_icons::is_library_icon(cur_trim);
    let auto_badge = crate::ai_icons::provider_badge(p, "", "");
    let auto_label = i18n::t("mp_icon_auto");
    let mut grid = format!(
        "<button type=\"button\" class=\"icpk-it{}\" data-icpick=\"__auto__\" data-iclabel=\"{}\" title=\"{}\"><span class=\"icpk-ic\">{}</span><span class=\"icpk-l\">{}</span></button>",
        if auto_on { " on" } else { "" },
        esc(&format!("{auto_label} 自动匹配 auto")),
        esc(&auto_label),
        auto_badge,
        esc(&auto_label),
    );
    for (file, label) in crate::ai_icons_data::CATALOG {
        let on = if cur_trim == *file { " on" } else { "" };
        let search = format!("{label} {file}").to_lowercase();
        let badge = crate::ai_icons::library_badge(file);
        grid.push_str(&format!(
            "<button type=\"button\" class=\"icpk-it{}\" data-icpick=\"{}\" data-iclabel=\"{}\" title=\"{}\"><span class=\"icpk-ic\">{}</span><span class=\"icpk-l\">{}</span></button>",
            on,
            esc(file),
            esc(&search),
            esc(label),
            badge,
            esc(label),
        ));
    }
    format!(
        "<div class=\"icpk\" id=\"icpk\">\
         <div class=\"icpk-h\"><b>{}</b><span class=\"icpk-n\">RikkaHub · {}</span>\
         <button type=\"button\" class=\"ib icpk-x\" data-icpkclose=\"1\" title=\"{}\">×</button></div>\
         <input class=\"mp-in icpk-q\" data-icpksearch=\"1\" placeholder=\"{}\" spellcheck=\"false\" autocomplete=\"off\">\
         <div class=\"icpk-grid\">{grid}</div></div>",
        esc(&i18n::t("mp_icon_pick")),
        crate::ai_icons_data::CATALOG.len(),
        esc(&i18n::t("close")),
        esc(&i18n::t("mp_icon_search")),
    )
}

/// Legacy `mpRow(p)`.
fn mp_row(p: &Value) -> String {
    let sel = mp_sel().unwrap_or_default();
    let on = if vstr(p, "id") == sel { " on" } else { "" };
    let badge = crate::ai_icons::provider_badge(p, "", "");
    let enabled = vbool(p, "enabled", true);
    let dot = if enabled { "on" } else { "off" };
    format!(
        "<button class=\"mp-item{on}\" data-mpsel=\"{}\">{}<b>{}</b><span class=\"mp-dot {}\"></span></button>",
        esc(&vstr(p, "id")),
        badge,
        esc(&mp_name(p)),
        dot
    )
}

/// Legacy `mpList()` — render the provider sidebar list.
pub fn mp_list() {
    let Some(el) = dom::by_id("mpl") else { return };
    let html = mp_prov().iter().map(|p| mp_row(p)).collect::<Vec<_>>().join("");
    dom::html(&el, &html);
}

/// Legacy `mpDetail()` — render the provider detail pane.
pub fn mp_detail() {
    let Some(el) = dom::by_id("mpd") else { return };
    let Some(p) = mp_cur() else {
        dom::html(&el, &format!("<div class=\"mp-empty\">{}</div>", i18n::t("mp_empty")));
        return;
    };
    let models = varr(&p, "models");
    let rows = if models.is_empty() {
        format!("<div class=\"mp-empty\">{}</div>", i18n::t("mp_empty"))
    } else {
        models
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let name = vstr(m, "name");
                let name = if name.is_empty() { vstr(m, "id") } else { name };
                let ctx = vnum(m, "context", 0.0);
                let vision = vbool(m, "vision", false);
                let enabled = vbool(m, "enabled", true);
                let mut badges = String::new();
                if ctx > 0.0 {
                    badges.push_str(&format!("<span class=\"mp-badge\">{}</span>", esc(&kfmt(ctx))));
                }
                if vision {
                    badges.push_str(&format!("<span class=\"mp-badge\">{}</span>", i18n::t("mp_vision")));
                }
                format!(
                    "<div class=\"mp-row\"><span class=\"mp-mn\">{}</span>{badges}<span class=\"fl\"></span>\
                    <button class=\"ib\" data-mpmtest=\"{i}\" title=\"{}\">{}</button>\
                    <button class=\"ib\" data-mpmedit=\"{i}\" title=\"{}\">{}</button>\
                    <button class=\"ib danger\" data-mpmdel=\"{i}\" title=\"{}\">{}</button>\
                    <button class=\"tg{}\" data-mpm=\"{i}\" title=\"{}\"></button></div>",
                    esc(&name),
                    i18n::t("mp_test"),
                    icons::ic("plug"),
                    i18n::t("mp_edit"),
                    icons::ic("edit"),
                    i18n::t("mp_del"),
                    icons::ic("trash"),
                    if enabled { " on" } else { "" },
                    i18n::t("mp_enabled")
                )
            })
            .collect::<Vec<_>>()
            .join("")
    };

    // OpenCode 免费通道：匿名可用，Base URL / API Key 都没有意义，隐藏这两个字段。
    let is_free = vstr(&p, "api") == "opencode-free";
    let enabled = vbool(&p, "enabled", true);
    let picker_open = MP_ICON_PICK.with(|c| c.get());
    let icon_btn = crate::ai_icons::provider_badge(
        &p,
        if picker_open { " mp-icbtn on" } else { " mp-icbtn" },
        &format!(
            "data-mpicpick=\"1\" role=\"button\" tabindex=\"0\" title=\"{}\"",
            esc(&i18n::t("mp_icon_change"))
        ),
    );
    let picker = if picker_open { icon_picker_html(&p) } else { String::new() };

    let base_field = if is_free {
        String::new()
    } else {
        format!(
            "<div class=\"mp-field\"><label>{}</label>\
            <input class=\"mp-in\" data-mpf=\"baseUrl\" value=\"{}\" placeholder=\"https://api.example.com/v1\" spellcheck=\"false\"></div>",
            i18n::t("mp_base"),
            esc(&vstr(&p, "base_url"))
        )
    };

    let api_options = MP_API
        .iter()
        .map(|(v, l)| {
            let sel = if vstr(&p, "api") == *v { " selected" } else { "" };
            format!("<option value=\"{v}\"{sel}>{l}</option>")
        })
        .collect::<Vec<_>>()
        .join("");

    let key_field = if is_free {
        format!("<div class=\"mp-field mp-freenote\">{}</div>", i18n::t("mp_free_note"))
    } else {
        format!(
            "<div class=\"mp-field\"><label><span>API Key</span><a href=\"#\" data-mpgetkey=\"1\">{}</a></label>\
            <div class=\"mp-key\"><input class=\"mp-in\" type=\"password\" data-mpf=\"key\" value=\"{}\" placeholder=\"sk-...\" spellcheck=\"false\">\
            <button class=\"mp-eye\" data-mpeye=\"1\" title=\"API Key\">{}</button></div></div>",
            i18n::t("mp_getkey"),
            esc(&vstr(&p, "key")),
            icons::ic("eye")
        )
    };

    let free_badge = if is_free {
        format!("<span class=\"mp-badge mp-free\">{}</span>", i18n::t("mp_free_badge"))
    } else {
        String::new()
    };

    let html = format!(
        "<div class=\"mp-ph\">\
            {icon_btn}\
            <h3 id=\"mpname\">{}</h3>{free_badge}\
            <button class=\"ib\" data-mpren title=\"{}\">{}</button>\
            <button class=\"ib danger\" data-mppdel=\"1\" title=\"{}\">{}</button>\
            <button class=\"tg{}\" data-mpp=\"1\" title=\"{}\"></button>\
        </div>{picker}\
        {base_field}\
        <div class=\"mp-field\"><label>{}</label>\
            <select class=\"mp-in\" data-mpf=\"api\">{api_options}</select></div>\
        {key_field}\
        <div class=\"mp-field\"><label>{}</label>\
            <input class=\"mp-in\" data-mpf=\"name\" value=\"{}\" placeholder=\"{}\"></div>\
        <div style=\"display:flex;gap:8px;margin:14px 0\">\
            <button class=\"btn\" data-mptest=\"1\">{}</button>\
            <button class=\"btn\" data-mprefresh=\"1\">{}</button>\
        </div>\
        <div class=\"mp-models\"><div class=\"mp-mh\"><span>{}</span>\
            <button class=\"mp-up\" data-mpup=\"1\">{}</button>\
            <button data-mpaddm=\"1\">{}</button></div>\
            <div class=\"mp-rows\">{rows}</div></div>",
        esc(&mp_name(&p)),
        i18n::t("mp_rename"),
        icons::ic("edit"),
        i18n::t("mp_del"),
        icons::ic("trash"),
        if enabled { " on" } else { "" },
        i18n::t("mp_enabled"),
        i18n::t("mp_api"),
        i18n::t("mp_name"),
        esc(&mp_name(&p)),
        i18n::t("mp_sample"),
        i18n::t("mp_test"),
        i18n::t("mp_refresh"),
        i18n::t("mp_models"),
        i18n::t("mp_upstream"),
        icons::ic("plus"),
    );
    dom::html(&el, &html);
}

/// Legacy `renderModelPage(host)` — render the whole providers page into `host`.
pub fn render_model_page(host: &El) {
    dom::html(
        host,
        &format!(
            "<div class=\"mp\"><div class=\"mp-h\"><div><h2>{}</h2><p>{}</p></div>\
            <div class=\"mp-ha\"><button class=\"mp-add\" data-mpaddp=\"1\">{}<span>{}</span></button></div></div>\
            <div class=\"mp-shell\"><aside class=\"mp-list\" id=\"mpl\"></aside>\
            <section class=\"mp-detail\" id=\"mpd\"></section></div></div>",
            i18n::t("mp_title"),
            i18n::t("mp_desc"),
            icons::ic("plus"),
            i18n::t("mp_addp")
        ),
    );
    api::spawn(async move {
        load_providers().await;
        mp_list();
        mp_detail();
    });
}

// ------------------------------------------------------------------ model editor

#[derive(Clone)]
struct EditorDraft {
    id: String,
    name: String,
    context: f64,
    max_output: f64,
    vision: bool,
    tools: bool,
    thinking: bool,
    structured: bool,
    native_search: bool,
    levels: Vec<String>,
    mapping: String,
}

const MAPPING_PH: &str =
    "{\"thinking\":{\"type\":\"enabled\"},\"reasoning_effort\":\"{level}\"}";

fn lv_html(d: &EditorDraft) -> String {
    let mut s = String::new();
    for (i, l) in d.levels.iter().enumerate() {
        s.push_str(&format!(
            "<input data-lv=\"{i}\" value=\"{}\" spellcheck=\"false\" placeholder=\"low\">\
            <button class=\"ib\" data-lvdel=\"{i}\" title=\"remove\">{}</button>",
            esc(l),
            icons::ic("trash")
        ));
    }
    s.push_str(&format!("<button class=\"ib\" data-lvadd title=\"add\">{}</button>", icons::ic("plus")));
    s
}

fn ck_btn(on: bool, k: &str, label: &str, icon: &str) -> String {
    format!(
        "<button class=\"ck{}\" data-ck=\"{k}\">{}{label}</button>",
        if on { " on" } else { "" },
        icons::ic(icon)
    )
}

fn editor_html(d: &EditorDraft, is_new: bool) -> String {
    let title = if is_new { i18n::t("mp_addm") } else { i18n::t("mp_edit") };
    let ck_vision = ck_btn(d.vision, "vision", &i18n::t("mp_vision2"), "check");
    let ck_tools = ck_btn(d.tools, "tools", &i18n::t("mp_tools"), "check");
    let ck_thinking = ck_btn(d.thinking, "thinking", &i18n::t("mp_thinking"), "check");
    let ck_structured = ck_btn(d.structured, "structured", &i18n::t("mp_structured"), "check");
    let ck_native = ck_btn(d.native_search, "native_search", &i18n::t("mp_natsearch"), "check");
    format!(
        "<div class=\"mdlc\"><div class=\"mdlh\"><h3>{}</h3>\
        <button class=\"ib\" data-x title=\"close\">{}</button></div>\
        <div class=\"mdlb\">\
            <div class=\"mp-field\"><label>{}</label>\
                <input class=\"mp-in\" data-f=\"id\" value=\"{}\" placeholder=\"glm-5.3\" spellcheck=\"false\" style=\"font-family:var(--mono)\"></div>\
            <div class=\"mp-field\"><label>{}</label>\
                <input class=\"mp-in\" data-f=\"name\" value=\"{}\" placeholder=\"display name\"></div>\
            <div class=\"mp-field\"><label>{}</label>\
                <input class=\"mp-in\" type=\"number\" min=\"1\" data-f=\"context\" value=\"{}\"></div>\
            <div class=\"mp-field\"><label>{}</label>\
                <input class=\"mp-in\" type=\"number\" min=\"0\" data-f=\"max_output\" value=\"{}\" placeholder=\"{}\"></div>\
            <div class=\"mp-field\"><label>{}</label><div class=\"cks\">\
                {}\
                {}\
                {}\
                {}\
                {}\
            </div></div>\
            <div class=\"mp-field\"><label>{}</label><div class=\"lvs\" id=\"lvs\">{}</div></div>\
            <div class=\"mp-field\"><label>{}</label>\
                <textarea class=\"mp-in js\" data-f=\"mapping\" spellcheck=\"false\" placeholder=\"{MAPPING_PH}\">{}</textarea></div>\
        </div>\
        <div class=\"mderr\" id=\"mderr\"></div>\
        <div class=\"mdlf\"><span class=\"fl\"></span>\
            <button class=\"btn\" data-x>{}</button>\
            <button class=\"btn pri\" data-save>{}</button></div></div>",
        title,
        icons::ic("x"),
        i18n::t("mp_model_id"),
        esc(&d.id),
        i18n::t("mp_model_name"),
        esc(&d.name),
        i18n::t("mp_ctx"),
        d.context as i64,
        i18n::t("mp_maxout"),
        d.max_output as i64,
        i18n::t("mp_maxout_ph"),
        i18n::t("mp_cap"),
        ck_vision,
        ck_tools,
        ck_thinking,
        ck_structured,
        ck_native,
        i18n::t("mp_levels"),
        lv_html(d),
        i18n::t("mp_mapping"),
        esc(&d.mapping),
        i18n::t("mp_cancel"),
        i18n::t("mp_save"),
    )
}

/// Legacy `mpOpenEditor(idx)` — full model info dialog (new when `idx < 0`).
pub fn mp_open_editor(idx: i32) {
    let Some(p) = mp_cur() else { return };
    let models = varr(&p, "models");
    let is_new = idx < 0;
    let src = if is_new {
        Value::Null
    } else {
        models.get(idx as usize).cloned().unwrap_or(Value::Null)
    };
    let src_id = vstr(&src, "id");
    let src_name = vstr(&src, "name");

    let hint = format!("{} {} {}", vstr(&p, "id"), vstr(&p, "name"), vstr(&p, "base_url"))
        .to_lowercase();
    let ds_prov = hint.contains("deepseek") || src_id.to_lowercase().contains("deepseek");
    let levels: Vec<String> = {
        let raw = varr(&src, "levels");
        if !raw.is_empty() {
            raw.iter().map(util::to_str).collect()
        } else if ds_prov {
            vec!["low", "high", "max"].iter().map(|s| s.to_string()).collect()
        } else {
            vec!["low", "medium", "high"].iter().map(|s| s.to_string()).collect()
        }
    };
    let tools = match src.get("tools") {
        Some(Value::Bool(b)) => *b,
        _ => true,
    };
    let draft = EditorDraft {
        id: src_id.clone(),
        name: if src_name.is_empty() { src_id.clone() } else { src_name },
        context: vnum(&src, "context", 128000.0),
        max_output: vnum(&src, "max_output", 0.0),
        vision: vbool(&src, "vision", false),
        tools,
        thinking: vbool(&src, "thinking", false),
        structured: vbool(&src, "structured", false),
        native_search: vbool(&src, "native_search", false),
        levels,
        mapping: vstr(&src, "mapping"),
    };

    let ov = dom::create("div");
    dom::attr(&ov, "class", "mdl");
    dom::append(&dom::body(), &ov);

    let key_holder: Rc<RefCell<Option<Closure<dyn Fn(web_sys::KeyboardEvent)>>>> =
        Rc::new(RefCell::new(None));
    let close: Rc<dyn Fn()> = {
        let ov = ov.clone();
        let kh = key_holder.clone();
        Rc::new(move || {
            if let Some(k) = kh.borrow_mut().take() {
                let _ = dom::doc_off("keydown", k.as_ref());
            }
            dom::remove(&ov);
        })
    };

    // Esc closes the dialog (capture phase, like the legacy listener).
    let close_kd = close.clone();
    let kd: Closure<dyn Fn(web_sys::KeyboardEvent)> = Closure::new(move |e: web_sys::KeyboardEvent| {
        if e.key() == "Escape" {
            e.stop_propagation();
            close_kd();
        }
    });
    let _ = dom::doc().add_event_listener_with_callback_and_bool(
        "keydown",
        kd.as_ref().unchecked_ref(),
        true,
    );
    *key_holder.borrow_mut() = Some(kd);

    let draft: Rc<RefCell<EditorDraft>> = Rc::new(RefCell::new(draft));
    let pid = vstr(&p, "id");

    let draw = {
        let ov = ov.clone();
        let draft = draft.clone();
        move || {
            let d = draft.borrow();
            dom::html(&ov, &editor_html(&d, is_new));
        }
    };
    draw();

    let err_box: Rc<dyn Fn(String)> = {
        let ov = ov.clone();
        Rc::new(move |msg: String| {
            if let Some(e) = dom::qs_in(&ov, "#mderr") {
                dom::text(&e, &msg);
            }
        })
    };

    // ---- click delegation inside the dialog
    let close_c = close.clone();
    let draft_c = draft.clone();
    let ov_c = ov.clone();
    dom::on_click(&ov, move |ev| {
        let target = dom::target_el(&ev);
        let g = |sel: &str| target.as_ref().and_then(|t| dom::closest(t, sel));

        if g("[data-x]").is_some() {
            close_c();
            return;
        }
        if g("[data-lvadd]").is_some() {
            draft_c.borrow_mut().levels.push(String::new());
            if let Some(lvs) = dom::qs_in(&ov_c, "#lvs") {
                dom::html(&lvs, &lv_html(&draft_c.borrow()));
            }
            let ins = dom::qsa_in(&ov_c, "#lvs input");
            if let Some(i) = ins.last() {
                dom::focus(i);
            }
            return;
        }
        if let Some(del) = g("[data-lvdel]") {
            let i: usize = dom::data(&del, "lvdel").parse().unwrap_or(0);
            let mut d = draft_c.borrow_mut();
            if i < d.levels.len() {
                d.levels.remove(i);
            }
            if let Some(lvs) = dom::qs_in(&ov_c, "#lvs") {
                dom::html(&lvs, &lv_html(&d));
            }
            return;
        }
        if let Some(ck) = g("[data-ck]") {
            let k = dom::data(&ck, "ck");
            let mut d = draft_c.borrow_mut();
            let on = match k.as_str() {
                "vision" => {
                    d.vision = !d.vision;
                    d.vision
                }
                "tools" => {
                    d.tools = !d.tools;
                    d.tools
                }
                "thinking" => {
                    d.thinking = !d.thinking;
                    d.thinking
                }
                "structured" => {
                    d.structured = !d.structured;
                    d.structured
                }
                "native_search" => {
                    d.native_search = !d.native_search;
                    d.native_search
                }
                _ => false,
            };
            dom::cls(&ck, "on", on);
            return;
        }
        if g("[data-save]").is_none() {
            return;
        }

        // ---- save + validate
        let d = draft_c.borrow_mut();
        let id = d.id.trim().to_string();
        let name = d.name.trim().to_string();
        let name = if name.is_empty() { id.clone() } else { name };
        if id.is_empty() {
            err_box(i18n::t("mp_err_id"));
            return;
        }
        if name.is_empty() {
            err_box(i18n::t("mp_err_name"));
            return;
        }
        let dup = models
            .iter()
            .enumerate()
            .filter(|(j, _)| *j != idx as usize)
            .any(|(_, x)| vstr(x, "id") == id);
        if dup {
            err_box(i18n::t("mp_err_dup"));
            return;
        }
        let ctx = d.context;
        if !(ctx > 0.0) {
            err_box(i18n::t("mp_err_ctx"));
            return;
        }
        let out = d.max_output;
        if !(out >= 0.0) {
            err_box(i18n::t("mp_err_out"));
            return;
        }
        let mapping = d.mapping.trim().to_string();
        if !mapping.is_empty() && util::parse_json(&mapping).is_null() {
            err_box(format!("{}{}", i18n::t("mp_err_map"), "invalid JSON"));
            return;
        }
        let levels: Vec<String> = d
            .levels
            .iter()
            .map(|x| x.trim().to_string())
            .filter(|x| !x.is_empty())
            .collect();

        let enabled = if is_new {
            true
        } else {
            src.get("enabled")
                .map(|x| x.as_bool().unwrap_or(true))
                .unwrap_or(true)
        };
        let mut m = json!({
            "id": id,
            "name": name,
            "context": ctx,
            "max_output": out,
            "vision": d.vision,
            "tools": d.tools,
            "thinking": d.thinking,
            "structured": d.structured,
            "native_search": d.native_search,
            "levels": levels,
            "mapping": mapping,
            "enabled": enabled,
        });
        // 改 id 等于改名：带上 oldId，后端才会摘掉旧条目而不是新增一条。
        if !is_new && !src_id.is_empty() && src_id != id {
            m["oldId"] = json!(src_id);
        }
        let mut models_new = models.clone();
        if is_new {
            models_new.push(m);
        } else {
            models_new[idx as usize] = m;
        }
        let body = json!({ "providers": [{ "id": pid, "models": models_new }] });

        let close_f = close_c.clone();
        let err_f = err_box.clone();
        api::spawn(async move {
            match api::patch("/config", body).await {
                Ok(_) => {
                    close_f();
                    refresh_model_catalog().await;
                    ui_kit::toast(&i18n::t("mp_save"));
                }
                Err(e) => err_f(e),
            }
        });
    });

    // ---- input delegation: text fields + level inputs
    let draft_i = draft.clone();
    let ov_i = ov.clone();
    dom::on_event(&ov, "input", move |ev| {
        let Some(el) = dom::target_el(&ev) else { return };
        let f = dom::data(&el, "f");
        let val = dom::val(&el);
        if !f.is_empty() {
            let mut d = draft_i.borrow_mut();
            match f.as_str() {
                "id" => d.id = val.clone(),
                "name" => d.name = val.clone(),
                "context" => d.context = val.parse().unwrap_or(0.0),
                "max_output" => d.max_output = val.parse().unwrap_or(0.0),
                "mapping" => d.mapping = val.clone(),
                _ => {}
            }
        }
        let lv = dom::data(&el, "lv");
        if !lv.is_empty() {
            if let Ok(i) = lv.parse::<usize>() {
                let mut d = draft_i.borrow_mut();
                if i < d.levels.len() {
                    d.levels[i] = val;
                }
            }
        }
        if let Some(e) = dom::qs_in(&ov_i, "#mderr") {
            dom::text(&e, "");
        }
    });

    dom::set_timeout(40, move || {
        if let Some(f) = dom::qs_in(&ov, "[data-f=id]") {
            dom::focus(&f);
        }
    });
}

// ------------------------------------------------------------------ upstream picker

/// Legacy `mpFetchUpstream()` — ask the backend for the provider's upstream catalog.
pub fn mp_fetch_upstream() {
    let Some(p) = mp_cur() else { return };
    ui_kit::toast(&i18n::t("mp_upstreaming"));
    let pid = vstr(&p, "id");
    api::spawn(async move {
        let path = format!("/providers/{}/models", encode_uri(&pid));
        match api::get(&path).await {
            Ok(r) => {
                let list = r
                    .get("models")
                    .cloned()
                    .unwrap_or(Value::Null)
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                if list.is_empty() {
                    ui_kit::toast(&i18n::t("mp_upstream_none"));
                } else {
                    mp_pick_upstream(list);
                }
            }
            Err(e) => ui_kit::toast(&e),
        }
    });
}

/// Legacy `mpPickUpstream(list)` — pick upstream models to import into the provider.
pub fn mp_pick_upstream(list: Vec<Value>) {
    let Some(p) = mp_cur() else { return };
    let have: HashSet<String> = varr(&p, "models").iter().map(|m| vstr(m, "id")).collect();
    let picked: Rc<RefCell<HashSet<String>>> = Rc::new(RefCell::new(
        list.iter()
            .filter(|m| !have.contains(&vstr(m, "id")))
            .map(|m| vstr(m, "id"))
            .collect(),
    ));

    let ov = dom::create("div");
    dom::attr(&ov, "class", "mdl");
    dom::append(&dom::body(), &ov);

    let key_holder: Rc<RefCell<Option<Closure<dyn Fn(web_sys::KeyboardEvent)>>>> =
        Rc::new(RefCell::new(None));
    let close: Rc<dyn Fn()> = {
        let ov = ov.clone();
        let kh = key_holder.clone();
        Rc::new(move || {
            if let Some(k) = kh.borrow_mut().take() {
                let _ = dom::doc_off("keydown", k.as_ref());
            }
            dom::remove(&ov);
        })
    };
    let close_kd = close.clone();
    let kd: Closure<dyn Fn(web_sys::KeyboardEvent)> = Closure::new(move |e: web_sys::KeyboardEvent| {
        if e.key() == "Escape" {
            e.stop_propagation();
            close_kd();
        }
    });
    let _ = dom::doc().add_event_listener_with_callback_and_bool(
        "keydown",
        kd.as_ref().unchecked_ref(),
        true,
    );
    *key_holder.borrow_mut() = Some(kd);

    let draw = {
        let ov = ov.clone();
        let picked = picked.clone();
        let list = list.clone();
        move || {
            let picked_b = picked.borrow();
            let mut h = String::new();
            for m in &list {
                let mid = vstr(m, "id");
                let dis = have.contains(&mid);
                let on = picked_b.contains(&mid);
                let name = vstr(m, "name");
                let name = if name.is_empty() { mid.clone() } else { name };
                let ctx = vnum(m, "context", 0.0);
                let vision = vbool(m, "vision", false);
                let thinking = vbool(m, "thinking", false);
                let mut small = String::new();
                if ctx > 0.0 {
                    small.push_str(&format!(" <small>{}</small>", esc(&kfmt(ctx))));
                }
                if vision {
                    small.push_str(&format!(" <small>{}</small>", i18n::t("mp_vision")));
                }
                if thinking {
                    small.push_str(&format!(" <small>{}</small>", i18n::t("mp_thinking")));
                }
                h.push_str(&format!(
                    "<button class=\"ck{}\" data-pick=\"{}\"{}>{}{name}{small}</button>",
                    if on { " on" } else { "" },
                    esc(&mid),
                    if dis { " disabled" } else { "" },
                    icons::ic(if on { "check" } else { "plus" })
                ));
            }
            dom::html(
                &ov,
                &format!(
                    "<div class=\"mdlc\"><div class=\"mdlh\"><h3>{}</h3>\
                    <button class=\"ib\" data-x title=\"close\">{}</button></div>\
                    <div class=\"mdlb\"><div class=\"cks\">{h}</div></div>\
                    <div class=\"mdlf\"><span class=\"fl\"></span>\
                    <button class=\"btn\" data-x>{}</button>\
                    <button class=\"btn pri\" data-save>{}</button></div></div>",
                    i18n::tf("mp_fetched", &[("n", &list.len().to_string())]),
                    icons::ic("x"),
                    i18n::t("mp_cancel"),
                    i18n::t("mp_import")
                ),
            );
        }
    };
    draw();

    let close_c = close.clone();
    let picked_c = picked.clone();
    let list_c = list.clone();
    let pid = vstr(&p, "id");
    dom::on_click(&ov, move |ev| {
        let target = dom::target_el(&ev);
        let g = |sel: &str| target.as_ref().and_then(|t| dom::closest(t, sel));
        if g("[data-x]").is_some() {
            close_c();
            return;
        }
        if let Some(pk) = g("[data-pick]") {
            let id = dom::data(&pk, "pick");
            let mut set = picked_c.borrow_mut();
            if set.contains(&id) {
                set.remove(&id);
            } else {
                set.insert(id);
            }
            drop(set);
            draw();
            return;
        }
        if g("[data-save]").is_none() {
            return;
        }
        let picked_b = picked_c.borrow().clone();
        let add: Vec<Value> = list_c
            .iter()
            .filter(|m| picked_b.contains(&vstr(m, "id")))
            .map(|m| {
                let mid = vstr(m, "id");
                let name = vstr(m, "name");
                let name = if name.is_empty() { mid.clone() } else { name };
                let raw_levels = varr(m, "levels");
                let levels: Vec<Value> = raw_levels.iter().map(|x| json!(util::to_str(x))).collect();
                json!({
                    "id": mid,
                    "name": name,
                    "context": vnum(m, "context", 0.0),
                    "vision": vbool(m, "vision", false),
                    "tools": true,
                    "thinking": vbool(m, "thinking", false),
                    "enabled": true,
                    "max_output": 0,
                    "levels": levels,
                    "mapping": vstr(m, "mapping"),
                    "structured": false,
                    "native_search": false,
                })
            })
            .collect();
        if add.is_empty() {
            close_c();
            return;
        }
        let models_new = varr(&p, "models")
            .into_iter()
            .chain(add.iter().cloned())
            .collect::<Vec<_>>();
        let body = json!({ "providers": [{ "id": pid, "models": models_new }] });
        let n = add.len();
        let close_f = close_c.clone();
        api::spawn(async move {
            match api::patch("/config", body).await {
                Ok(_) => {
                    close_f();
                    refresh_model_catalog().await;
                    ui_kit::toast(&i18n::tf("mp_imp_done", &[("n", &n.to_string())]));
                }
                Err(e) => ui_kit::toast(&e),
            }
        });
    });
}

// ------------------------------------------------------------------ catalog refresh

/// Legacy `pushProvider(p)` — PATCH /api/config with one provider patch, then refresh.
pub fn push_provider(p: Value) {
    api::spawn(async move {
        let body = json!({ "providers": [p] });
        match api::patch("/config", body).await {
            Ok(_) => refresh_model_catalog().await,
            Err(e) => ui_kit::toast(&e),
        }
    });
}

/**
 * Legacy `refreshModelCatalog()` — settings list (MPROV) and chat selector (MODELS)
 * are two separate copies; refresh both, otherwise "settings has it, selector
 * doesn't" until a provider rename happens to reload the selector.
 */
pub async fn refresh_model_catalog() {
    load_providers().await;
    load_models().await;
    if dom::by_id("mpl").is_some() {
        mp_list();
        mp_detail();
    }
}

// ------------------------------------------------------------------ selector models

/// Legacy `loadModels()` — GET /api/models, refresh the selector list + chip.
pub async fn load_models() {
    if let Ok(res) = api::get("/models").await {
        let list = res
            .get("models")
            .cloned()
            .unwrap_or(Value::Null)
            .as_array()
            .cloned()
            .unwrap_or_default();
        set_mp_models(list.clone());
        // 同步给聊天页模型选择器（settings_core::models）；两处曾各持一份
        // thread_local 副本，启动只刷新这一份导致弹层模型列表为空。
        crate::settings_core::set_models(list);
        let lvl = crate::settings_core::clamp_lvl();
        settings::set_s(|s| s.lvl = lvl as f64);
        let _ = crate::settings_core::refresh_model_chip();
        let _ = crate::settings_core::render_mm();
    }
}

/// Legacy `modelLabel()` — current selector label, fallback to "pick a model".
pub fn model_label() -> String {
    let want = settings::s().model;
    let m = mp_models().into_iter().find(|x| vstr(x, "value") == want);
    match m {
        Some(v) => vstr(&v, "label"),
        None => i18n::t("select_model"),
    }
}

// ------------------------------------------------------------------ page events

/// 旧 JS `[data-mpren]`：供应商标题就地编辑。
fn start_rename() {
    let Some(p) = mp_cur() else { return };
    let Some(h) = dom::by_id("mpname") else { return };
    let old_name = mp_name(&p);
    let pid = vstr(&p, "id");
    let inp = dom::create("input");
    dom::attr(&inp, "class", "mp-in");
    dom::set_val(&inp, &old_name);
    dom::style(&inp, "max-width", "260px");
    let _ = h.replace_with_with_node_1(&inp);
    dom::focus(&inp);
    dom::select_all(&inp);

    let done = Rc::new(Cell::new(false));
    let fin: Rc<dyn Fn(bool)> = {
        let inp = inp.clone();
        let pid = pid.clone();
        let old_name = old_name.clone();
        let done = done.clone();
        Rc::new(move |ok: bool| {
            if done.get() {
                return;
            }
            done.set(true);
            let nn = dom::val(&inp).trim().to_string();
            if ok && !nn.is_empty() && nn != old_name {
                let mut icon = String::new();
                if let Some(cur) = mp_cur() {
                    if vstr(&cur, "icon").is_empty() {
                        icon = nn
                            .chars()
                            .take(1)
                            .collect::<String>()
                            .to_uppercase();
                    }
                }
                let name_local = nn.clone();
                let icon_local = icon.clone();
                update_local_provider(move |p| {
                    p["name"] = json!(name_local);
                    if !icon_local.is_empty() {
                        p["icon"] = json!(icon_local);
                    }
                });
                let mut body = json!({ "id": pid, "name": nn });
                if !icon.is_empty() {
                    body["icon"] = json!(icon);
                }
                push_provider(body);
            } else {
                mp_detail();
            }
        })
    };

    let fin_k = fin.clone();
    dom::on_keydown(&inp, move |e: web_sys::KeyboardEvent| {
        if e.key() == "Enter" {
            e.prevent_default();
            fin_k(true);
        } else if e.key() == "Escape" {
            e.prevent_default();
            fin_k(false);
        }
    });
    let fin_b = fin.clone();
    dom::on_event(&inp, "blur", move |_| fin_b(true));
}

/// 单个模型连通性测试。
fn test_one_model(btn: El, pid: String, mid: String) {
    dom::add_cls(&btn, "busy");
    api::spawn(async move {
        match api::post("/providers/test", json!({ "provider_id": pid, "model": mid })).await {
            Ok(r) => {
                dom::rm_cls(&btn, "busy");
                let ok = r.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
                dom::cls(&btn, "ok", ok);
                dom::cls(&btn, "bad", !ok);
                let base = i18n::t(if ok { "mp_test_ok" } else { "mp_test_fail" });
                let msg = vstr(&r, "message");
                let text = if msg.is_empty() {
                    base
                } else {
                    format!("{base} · {msg}")
                };
                ui_kit::toast(&text);
            }
            Err(e) => {
                dom::rm_cls(&btn, "busy");
                dom::add_cls(&btn, "bad");
                ui_kit::toast(&e);
            }
        }
    });
}

/// 供应商整体测试连接。
fn test_provider(btn: El) {
    let Some(p) = mp_cur() else { return };
    let pid = vstr(&p, "id");
    dom::set_disabled(&btn, true);
    let old = dom::get_text(&btn);
    dom::text(&btn, "…");
    api::spawn(async move {
        match api::post("/providers/test", json!({ "provider_id": pid })).await {
            Ok(r) => {
                let ok = r.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
                let msg = vstr(&r, "message");
                let latency = r.get("latency_ms").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let mut text = format!("{} {}", if ok { "✓" } else { "✗" }, msg);
                if latency > 0.0 {
                    text.push_str(&format!(" · {}ms", latency as i64));
                }
                ui_kit::toast(&text);
                let ids: Vec<String> = r
                    .get("models")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect())
                    .unwrap_or_default();
                if !ids.is_empty() {
                    if let Some(p2) = mp_cur() {
                        if varr(&p2, "models").is_empty() {
                            let list: Vec<Value> = ids
                                .iter()
                                .map(|id| {
                                    json!({
                                        "id": id,
                                        "name": id,
                                        "context": 128000,
                                        "vision": false,
                                        "thinking": false,
                                        "enabled": true
                                    })
                                })
                                .collect();
                            push_provider(json!({ "id": pid, "models": list }));
                        }
                    }
                }
            }
            Err(e) => ui_kit::toast(&format!("✗ {e}")),
        }
        dom::set_disabled(&btn, false);
        dom::text(&btn, &old);
    });
}

/// 刷新当前供应商的模型目录。
fn refresh_current() {
    let Some(p) = mp_cur() else { return };
    if vstr(&p, "api") == "opencode-free" {
        ui_kit::toast(&i18n::t("mp_upstreaming"));
        let pid = vstr(&p, "id");
        let have: HashSet<String> = varr(&p, "models").iter().map(|m| vstr(m, "id")).collect();
        let path = format!("/providers/{}/models", encode_uri(&pid));
        api::spawn(async move {
            match api::get(&path).await {
                Ok(r) => {
                    let list = r
                        .get("models")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    if list.is_empty() {
                        ui_kit::toast(&i18n::t("mp_upstream_none"));
                        return;
                    }
                    let add: Vec<Value> = list
                        .iter()
                        .filter(|m| !have.contains(&vstr(m, "id")))
                        .map(|m| {
                            let id = vstr(m, "id");
                            let name = {
                                let n = vstr(m, "name");
                                if n.is_empty() { id.clone() } else { n }
                            };
                            let ctx = {
                                let c = vnum(m, "context", 0.0);
                                if c > 0.0 { c } else { 128000.0 }
                            };
                            let raw_levels = varr(m, "levels");
                            let levels: Vec<Value> =
                                raw_levels.iter().map(|x| json!(util::to_str(x))).collect();
                            json!({
                                "id": id,
                                "name": name,
                                "context": ctx,
                                "vision": vbool(m, "vision", false),
                                "tools": true,
                                "thinking": vbool(m, "thinking", false),
                                "enabled": true,
                                "max_output": 0,
                                "levels": levels,
                                "mapping": vstr(m, "mapping"),
                                "structured": false,
                                "native_search": false,
                            })
                        })
                        .collect();
                    if add.is_empty() {
                        ui_kit::toast(&i18n::t("mp_refreshed"));
                        return;
                    }
                    push_provider(json!({ "id": pid, "models": add }));
                    ui_kit::toast(&i18n::t("mp_refreshed"));
                }
                Err(e) => ui_kit::toast(&e),
            }
        });
    } else {
        api::spawn(async {
            refresh_model_catalog().await;
            ui_kit::toast(&i18n::t("mp_refreshed"));
        });
    }
}

/// 设置页点击事件委托（旧 JS `$('#sp').addEventListener('click', ...)`，仅模型页生效）。
fn on_sp_click(ev: web_sys::Event) {
    if crate::settings_core::tab() != "m" {
        return;
    }
    let Some(target) = dom::target_el(&ev) else { return };
    let g = |sel: &str| dom::closest(&target, sel);

    if let Some(sel) = g("[data-mpsel]") {
        set_mp_sel(Some(dom::data(&sel, "mpsel")));
        MP_ICON_PICK.with(|c| c.set(false));
        mp_list();
        mp_detail();
        return;
    }

    if g("[data-mpicpick]").is_some() {
        MP_ICON_PICK.with(|c| c.set(!c.get()));
        mp_detail();
        return;
    }

    if g("[data-icpkclose]").is_some() {
        MP_ICON_PICK.with(|c| c.set(false));
        mp_detail();
        return;
    }

    if let Some(icb) = g("[data-icpick]") {
        let picked = dom::data(&icb, "icpick");
        let new_icon = if picked == "__auto__" { String::new() } else { picked };
        let local_icon = new_icon.clone();
        update_local_provider(move |p| {
            p["icon"] = json!(local_icon);
        });
        MP_ICON_PICK.with(|c| c.set(false));
        if let Some(p) = mp_cur() {
            let pid = vstr(&p, "id");
            push_provider(json!({ "id": pid, "icon": new_icon }));
        }
        mp_list();
        mp_detail();
        if dom::by_id("mm").is_some() {
            crate::settings_core::render_mm();
        }
        return;
    }

    if let Some(eye) = g("[data-mpeye]") {
        if let Some(inp) = eye.parent_element().and_then(|par| dom::qs_in(&par, "input")) {
            let show = dom::get_attr(&inp, "type").as_deref() == Some("password");
            dom::attr(&inp, "type", if show { "text" } else { "password" });
            dom::html(&eye, &icons::ic(if show { "eyeoff" } else { "eye" }));
        }
        return;
    }

    if let Some(mt) = g("[data-mpm]") {
        let idx = dom::data(&mt, "mpm").parse::<usize>().unwrap_or(usize::MAX);
        let Some(p) = mp_cur() else { return };
        let models = varr(&p, "models");
        let Some(m) = models.get(idx) else { return };
        let mid = vstr(m, "id");
        let cur = m.get("enabled").and_then(|v| v.as_bool()).unwrap_or(false);
        let next = !cur;
        update_local_provider(move |p| {
            if let Some(arr) = p.get_mut("models").and_then(|v| v.as_array_mut()) {
                if let Some(mm) = arr.get_mut(idx) {
                    mm["enabled"] = json!(next);
                }
            }
        });
        push_provider(json!({
            "id": vstr(&p, "id"),
            "models": [{ "id": mid, "enabled": next }]
        }));
        return;
    }

    if let Some(me) = g("[data-mpmedit]") {
        let idx = dom::data(&me, "mpmedit").parse::<i32>().unwrap_or(-1);
        mp_open_editor(idx);
        return;
    }

    if let Some(md) = g("[data-mpmdel]") {
        let idx = dom::data(&md, "mpmdel").parse::<usize>().unwrap_or(usize::MAX);
        let Some(p) = mp_cur() else { return };
        let models = varr(&p, "models");
        let Some(m) = models.get(idx) else { return };
        let name = {
            let n = vstr(m, "name");
            if n.is_empty() { vstr(m, "id") } else { n }
        };
        let msg = i18n::tf("mp_del_model", &[("n", &name)]);
        let pid = vstr(&p, "id");
        let mid = vstr(m, "id");
        ui_kit::confirm_box(&msg, move |ok| {
            if ok {
                push_provider(json!({
                    "id": pid,
                    "models": [{ "id": mid, "deleted": true }]
                }));
            }
        });
        return;
    }

    if g("[data-mppdel]").is_some() {
        let Some(p) = mp_cur() else { return };
        let msg = i18n::tf("mp_del_confirm", &[("n", &mp_name(&p))]);
        let pid = vstr(&p, "id");
        ui_kit::confirm_box(&msg, move |ok| {
            if !ok {
                return;
            }
            let pid = pid.clone();
            api::spawn(async move {
                match api::patch(
                    "/config",
                    json!({ "providers": [{ "id": pid, "deleted": true }] }),
                )
                .await
                {
                    Ok(_) => {
                        set_mp_sel(None);
                        ui_kit::toast(&i18n::t("mp_deleted"));
                        load_providers().await;
                        load_models().await;
                        mp_list();
                        mp_detail();
                    }
                    Err(e) => ui_kit::toast(&e),
                }
            });
        });
        return;
    }

    if g("[data-mpgetkey]").is_some() {
        dom::prevent(&ev);
        let Some(p) = mp_cur() else { return };
        let api_fmt = {
            let a = vstr(&p, "api");
            if a.is_empty() { "anthropic".to_string() } else { a }
        };
        let host = web_sys::Url::new(&vstr(&p, "base_url"))
            .ok()
            .map(|u| u.hostname().to_lowercase())
            .unwrap_or_default();
        let is_deepseek = vstr(&p, "id") == "deepseek"
            || host == "deepseek.com"
            || host.ends_with(".deepseek.com");
        let url = if is_deepseek {
            "https://platform.deepseek.com/api_keys"
        } else if api_fmt == "anthropic" {
            "https://console.anthropic.com/settings/keys"
        } else if api_fmt == "opencode-free" {
            "https://opencode.ai/docs"
        } else {
            "https://platform.openai.com/api-keys"
        };
        crate::sp_core::open_external(url);
        return;
    }

    if g("[data-mpp]").is_some() {
        let Some(p) = mp_cur() else { return };
        let cur = p.get("enabled").and_then(|v| v.as_bool()).unwrap_or(false);
        let next = !cur;
        update_local_provider(move |p| p["enabled"] = json!(next));
        push_provider(json!({ "id": vstr(&p, "id"), "enabled": next }));
        return;
    }

    if g("[data-mpren]").is_some() {
        start_rename();
        return;
    }

    if let Some(mt) = g("[data-mpmtest]") {
        let idx = dom::data(&mt, "mpmtest").parse::<usize>().unwrap_or(usize::MAX);
        let Some(p) = mp_cur() else { return };
        let models = varr(&p, "models");
        let Some(m) = models.get(idx) else { return };
        test_one_model(mt, vstr(&p, "id"), vstr(m, "id"));
        return;
    }

    if g("[data-mpaddm]").is_some() {
        mp_open_editor(-1);
        return;
    }

    if g("[data-mpup]").is_some() {
        mp_fetch_upstream();
        return;
    }

    if g("[data-mpaddp]").is_some() {
        MP_ICON_PICK.with(|c| c.set(false));
        let id = format!("p{}", dom::now_ms() as i64);
        let id2 = id.clone();
        let body = json!({
            "providers": [{
                "id": id,
                "name": i18n::t("mp_newp"),
                "color": "#64748b",
                "icon": "+",
                "enabled": true,
                "base_url": "",
                "api": "anthropic",
                "key": "",
                "models": []
            }]
        });
        api::spawn(async move {
            match api::patch("/config", body).await {
                Ok(_) => {
                    set_mp_sel(Some(id2));
                    refresh_model_catalog().await;
                }
                Err(e) => ui_kit::toast(&e),
            }
        });
        return;
    }

    if let Some(test) = g("[data-mptest]") {
        test_provider(test);
        return;
    }

    if g("[data-mprefresh]").is_some() {
        refresh_current();
        return;
    }
}

/// 设置页输入事件委托（旧 JS `$('#sp').addEventListener('input', ...)`）。
fn on_sp_input(ev: web_sys::Event) {
    if crate::settings_core::tab() != "m" {
        return;
    }
    let Some(target) = dom::target_el(&ev) else { return };
    if dom::closest(&target, "[data-icpksearch]").is_some() {
        let q = dom::val(&target).trim().to_lowercase();
        for it in dom::qsa(".icpk-it") {
            let label = dom::data(&it, "iclabel").to_lowercase();
            dom::set_hidden(&it, !q.is_empty() && !label.contains(&q));
        }
        return;
    }
    let Some(f) = dom::closest(&target, "[data-mpf]") else { return };
    let k = dom::data(&f, "mpf");
    if k.is_empty() {
        return;
    }
    let val = dom::val(&f);
    let Some(p) = mp_cur() else { return };
    let pid = vstr(&p, "id");
    let val_local = val.clone();
    let k_local = k.clone();
    update_local_provider(move |p| {
        p[k_local.as_str()] = Value::String(val_local);
    });
    if k == "name" {
        if let Some(h) = dom::by_id("mpname") {
            let shown = if val.is_empty() { i18n::t("mp_newp") } else { val.clone() };
            dom::text(&h, &shown);
        }
        mp_list();
    }
    let mut body = json!({ "id": pid });
    body[k.as_str()] = Value::String(val);
    debounce_push_provider(body);
}

/// 设置页 change 事件委托（旧 JS `$('#sp').addEventListener('change', ...)`）。
fn on_sp_change(ev: web_sys::Event) {
    if crate::settings_core::tab() != "m" {
        return;
    }
    let Some(target) = dom::target_el(&ev) else { return };
    let Some(f) = dom::closest(&target, "[data-mpf]") else { return };
    let k = dom::data(&f, "mpf");
    if k.is_empty() {
        return;
    }
    let val = dom::val(&f);
    let Some(p) = mp_cur() else { return };
    let pid = vstr(&p, "id");
    let val_local = val.clone();
    let k_local = k.clone();
    update_local_provider(move |p| {
        p[k_local.as_str()] = Value::String(val_local);
    });
    clear_save_timer();
    let mut body = json!({ "id": pid });
    body[k.as_str()] = Value::String(val);
    push_provider(body);
}

// ------------------------------------------------------------------ init

pub fn init() {
    // 点击遮罩空白处关闭设置弹窗（target 必须是 #modal 本身）。
    if let Some(m) = dom::by_id("modal") {
        dom::on_click(&m, move |ev| {
            let id = dom::target_el(&ev)
                .and_then(|e| dom::get_attr(&e, "id"))
                .unwrap_or_default();
            if id == "modal" {
                close_set();
            }
        });
    }
    // 模型设置页：整个设置内容区做事件委托，页面每次重绘都无需重新绑定。
    if let Some(sp) = dom::by_id("sp") {
        dom::on_event(&sp, "click", on_sp_click);
        dom::on_event(&sp, "input", on_sp_input);
        dom::on_event(&sp, "change", on_sp_change);
    }
}
