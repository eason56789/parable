//! settings_core — port of legacy-js.txt lines 14005–14884.
//!
//! 设置页外壳与导航 / tab 切换 / 导航搜索高亮 / 推理档位滑条（星云 + 星尘）/
//! 权限规则页 / 极简模式 toggle / 模型胶囊。
//!
//! 跨模块符号（`models_page::open_set` / `close_set` / `load_providers` /
//! `load_models` / `model_label`、`pages_misc::panel`、`sp_core::sp_chrome_all`、
//! `chat_run::follow`）按旧名 snake_case 调用，集成阶段统一对齐签名。

use crate::api;
use crate::dom::{self, El};
use crate::i18n;
use crate::icons;
use crate::settings;
use crate::state;
use crate::ui_kit;
use crate::util::{esc, to_str, varr, vbool, vstr};
use serde_json::{json, Value};
use std::cell::Cell;
use std::rc::Rc;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

// --------------------------------------------------------------------- state

/// 旧 JS 全局 `MODELS`（/api/models 返回的模型清单）。
crate::gcell!(pub models: Vec<Value> = Vec::new());
/// 旧 JS 全局 `MPROV`（/api/providers 供应商清单，由 models_page 回填）。
crate::gcell!(pub mprov: Vec<Value> = Vec::new());
/// 旧 JS `tab`：设置页当前分类。
crate::gcell!(pub tab: String = "g".into());
/// 旧 JS `navQ`：导航搜索词。
crate::gcell!(nav_q: String = String::new());
/// 旧 JS `RULES`：{ allow, deny, ask } 规则列表。
crate::gcell!(rules: Value = json!({ "allow": [], "deny": [], "ask": [] }));
/// 旧 JS `rulesDirty`：用户改过未保存时不覆盖 DOM。
crate::gcell!(rules_dirty: bool = false);
// #comp 定位状态（旧 JS compLandH / compAnimating / compAnimT / compWasChat）。
crate::gcell!(comp_land_h: f64 = 0.0);
crate::gcell!(comp_animating: bool = false);
crate::gcell!(comp_anim_t: i32 = 0);
crate::gcell!(comp_was_chat: bool = false);

const PK: [&str; 3] = ["ask", "ws", "full"];
const FALLBACK_THINKING_LEVELS: [&str; 3] = ["low", "medium", "high"];

/// 旧 JS `RULE_TOOLS`。
const RULE_TOOLS: [&str; 10] = [
    "*",
    "bash",
    "read_file",
    "write_file",
    "edit_file",
    "list_dir",
    "glob",
    "grep",
    "web_fetch",
    "web_search",
];

// ------------------------------------------------------------------ helpers

fn prop_f64(el: &El, prop: &str) -> f64 {
    js_sys::Reflect::get(el, &JsValue::from_str(prop))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0)
}

fn prop_str(el: &El, prop: &str) -> String {
    js_sys::Reflect::get(el, &JsValue::from_str(prop))
        .ok()
        .and_then(|v| v.as_string())
        .unwrap_or_default()
}

/// 元素的可见性（HTML 元素没有 `display` 属性，必须读 `el.style.display`）。
fn style_display(el: &El) -> String {
    el.dyn_ref::<web_sys::HtmlElement>()
        .map(|h| h.style().get_property_value("display").unwrap_or_default())
        .unwrap_or_default()
}

fn ev_target(ev: &web_sys::Event) -> El {
    dom::target_el(ev).unwrap_or_else(|| dom::create("div"))
}

// ============================================================== 模型 / 推理档位

/** 当前模型自己的非 Off 推理等级（低→高，最多 3 档；由 /api/models 返回）。 */
fn model_levels(sel: Option<&str>) -> Vec<String> {
    let want = sel
        .map(|s| s.to_string())
        .unwrap_or_else(|| settings::s().model);
    let ms = models();
    let m = if want.is_empty() {
        None
    } else {
        ms.iter().find(|x| {
            let v = vstr(x, "value");
            v == want
                || (!want.contains('/')
                    && v.split('/').skip(1).collect::<Vec<_>>().join("/") == want)
        })
    };
    let raw = m.map(|x| varr(x, "levels")).unwrap_or_default();
    let mut lv: Vec<String> = raw
        .iter()
        .map(|x| to_str(x).trim().to_string())
        .filter(|x| {
            let k = x.to_lowercase();
            !x.is_empty() && !["off", "none", "disabled"].contains(&k.as_str())
        })
        .collect();
    lv.truncate(3);
    if lv.is_empty() {
        FALLBACK_THINKING_LEVELS.iter().map(|s| s.to_string()).collect()
    } else {
        lv
    }
}

/// 旧 JS `lvlTop()` — 非关闭档数量。
pub fn lvl_top() -> i32 {
    model_levels(None).len() as i32
}

/// 旧 JS `lvlCount()` — 含关闭档在内的总档数。
pub fn lvl_count() -> i32 {
    lvl_top() + 1
}

fn clamp_lvl_val(v: f64) -> i32 {
    v.clamp(0.0, lvl_top() as f64) as i32
}

/// 旧 JS `clampLvl(v)` — 档位夹到 [0, lvlTop]。
pub fn clamp_lvl() -> i32 {
    clamp_lvl_val(settings::s().lvl)
}

/// 旧 JS `lvlName(idx, sel)`。
fn lvl_name_with(idx: i32, sel: Option<&str>) -> String {
    let top = match sel {
        Some(s) => model_levels(Some(s)).len() as i32,
        None => lvl_top(),
    };
    let i = idx.clamp(0, top);
    if i == 0 {
        return i18n::t("l0");
    }
    let levels = model_levels(sel);
    let li = ((i - 1) as usize).min(levels.len().saturating_sub(1));
    let raw = levels
        .get(li)
        .map(|x| x.trim().to_string())
        .unwrap_or_default();
    let k = raw.to_lowercase();
    match k.as_str() {
        "low" => i18n::t("l1"),
        "medium" | "med" => i18n::t("l2"),
        "high" => i18n::t("l3"),
        "max" | "maximum" => i18n::t("lmax"),
        _ => {
            if raw.is_empty() {
                i18n::t(&format!("l{}", i.min(3)))
            } else {
                raw
            }
        }
    }
}

/// 旧 JS `lvlName(idx)`（当前模型）。
pub fn lvl_name(idx: i32) -> String {
    lvl_name_with(idx, None)
}

/// 旧 JS `lvlName(idx, sel)`（指定模型）。
pub fn lvl_name_model(idx: i32, sel: &str) -> String {
    lvl_name_with(idx, Some(sel))
}

/// 旧 JS `levelOptions()` — 0..=lvlTop。
pub fn level_options() -> Vec<i32> {
    (0..=lvl_top()).collect()
}

/// 旧 JS `modelOk()` — 当前 S.model 在清单里。
pub fn model_ok() -> bool {
    let cur = settings::s().model;
    models().iter().any(|x| vstr(x, "value") == cur)
}

/** 主输入框的模型胶囊：文案 + 「未选模型」的弱化样式。 */
pub fn refresh_model_chip() {
    let Some(el) = dom::by_id("ml") else { return };
    dom::text(&el, &crate::models_page::model_label());
    dom::cls(&el, "todo", !model_ok());
}

/// 旧 JS `cycleModel()` — 轮询下一个模型。
pub fn cycle_model() {
    let ms = models();
    if ms.is_empty() {
        ui_kit::toast(&i18n::t("noresult"));
        return;
    }
    let cur = settings::s().model;
    let i = ms
        .iter()
        .position(|x| vstr(x, "value") == cur)
        .unwrap_or(0);
    let next = &ms[(i + 1) % ms.len()];
    let next_val = vstr(next, "value");
    let next_label = vstr(next, "label");
    settings::set_s(|s| s.model = next_val);
    settings::apply(true);
    render_mm();
    ui_kit::toast(&next_label);
}

/// 旧 JS `loadModels()` — 拉取 /api/models 并刷新胶囊与滑条。
pub async fn load_models() {
    if let Ok(res) = api::get("/models").await {
        set_models(varr(&res, "models"));
        settings::set_s(|s| s.lvl = clamp_lvl() as f64);
        refresh_model_chip();
        render_mm();
    }
}

/// 回填模型清单（models_page::load_models 回填后调用）。
pub fn set_model_list(v: Vec<Value>) {
    set_models(v);
}

// ============================================================== 模型选择器（移植自 MeowCode ModelPopover）

/// 列表视图 / 强度滑杆视图。打开弹层时：有模型则默认强度滑杆（Codex 风格），否则先显示列表。
crate::gcell!(pk_list_view: bool = false);
/// 防止模型/供应商为空时反复请求 /api/models、/api/providers。
crate::gcell!(pk_loading: bool = false);

const MCP_THUMB: f64 = 30.0;
const MCP_TRACK_INSET: f64 = 3.0;
const MCP_PARTICLES: usize = 20;

fn pk_provider_value(pid: &str, fallback_name: &str) -> Value {
    let providers = mprov();
    if let Some(p) = providers.iter().find(|p| {
        let id = vstr(p, "id");
        id == pid || (!fallback_name.is_empty() && vstr(p, "name") == fallback_name)
    }) {
        return p.clone();
    }
    json!({
        "id": pid,
        "name": fallback_name,
        "color": "#4d6bfe",
        "icon": ""
    })
}

/// 当前选中模型的图标徽章（滑杆标题左侧）。
fn pk_current_model_badge() -> String {
    let cur = settings::s().model;
    if cur.trim().is_empty() {
        return String::new();
    }
    let Some(m) = models().into_iter().find(|m| vstr(m, "value") == cur) else {
        return String::new();
    };
    let val = vstr(&m, "value");
    let pid = val.split('/').next().unwrap_or("");
    let pname = vstr(&m, "provider");
    let p = pk_provider_value(pid, &pname);
    let mut label = vstr(&m, "label");
    if label.trim().is_empty() {
        label = val.split('/').skip(1).collect::<Vec<_>>().join("/");
    }
    let mid = val.splitn(2, '/').nth(1).unwrap_or("");
    crate::ai_icons::model_badge(&p, &label, mid, "", "")
}

fn mcp_thumb_left(fraction: f64) -> String {
    format!(
        "calc({:.1}px + {:.4} * (100% - {:.0}px))",
        MCP_THUMB / 2.0,
        fraction.clamp(0.0, 1.0),
        MCP_THUMB
    )
}

fn mcp_fill_width(fraction: f64) -> String {
    format!(
        "calc({:.1}px + {:.4} * (100% - {:.0}px))",
        MCP_THUMB / 2.0 - MCP_TRACK_INSET,
        fraction.clamp(0.0, 1.0),
        MCP_THUMB
    )
}

fn mcp_particles_html() -> String {
    (0..MCP_PARTICLES)
        .map(|i| {
            let seed = (i + 1) as f64;
            let rand = |salt: f64| -> f64 {
                let v = (seed * 12.9898 + salt * 78.233).sin() * 43758.5453;
                v - v.floor()
            };
            let duration = 2.8 + rand(6.0) * 1.8;
            let left = 4.0 + rand(1.0) * 92.0;
            let top = 16.0 + rand(2.0) * 68.0;
            let size = 1.4 + rand(3.0) * 1.5;
            let opacity = 0.35 + rand(4.0) * 0.55;
            let delay = -rand(5.0) * duration;
            format!(
                "<span class=\"mcp-slider__particle\" style=\"left:{left:.2}%;top:{top:.2}%;width:{size:.2}px;height:{size:.2}px;--o:{opacity:.2};animation-duration:{duration:.2}s;animation-delay:{delay:.2}s\"></span>"
            )
        })
        .collect()
}

fn pk_list_html() -> String {
    let cur_model = settings::s().model;
    let mut groups: Vec<(String, String, Vec<Value>)> = Vec::new();
    for m in models() {
        let val = vstr(&m, "value");
        if val.trim().is_empty() {
            continue;
        }
        let pid = val.split('/').next().unwrap_or("").to_string();
        let pname = vstr(&m, "provider");
        let key = if pid.is_empty() { pname.clone() } else { pid };
        if let Some(g) = groups.iter_mut().find(|(k, _, _)| k == &key) {
            g.2.push(m);
        } else {
            let name = if pname.trim().is_empty() {
                mprov()
                    .iter()
                    .find(|p| vstr(p, "id") == key)
                    .map(|p| vstr(p, "name"))
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| key.clone())
            } else {
                pname
            };
            groups.push((key, name, vec![m]));
        }
    }
    let mut rows = String::new();
    for (pid, pname, ms) in groups {
        let provider = pk_provider_value(&pid, &pname);
        rows.push_str(&format!(
            "<div class=\"mcp-group\"><div class=\"mcp-groupname\">{}</div>",
            esc(&pname)
        ));
        for m in ms {
            let val = vstr(&m, "value");
            let active = val == cur_model;
            let mut label = vstr(&m, "label");
            if label.trim().is_empty() {
                label = val.split('/').skip(1).collect::<Vec<_>>().join("/");
            }
            if label.trim().is_empty() {
                label = val.clone();
            }
            let mid = val.splitn(2, '/').nth(1).unwrap_or("");
            let badge = crate::ai_icons::model_badge(&provider, &label, mid, "", "");
            let check = if active {
                format!("<span class=\"mcp-check\">{}</span>", icons::ic("check"))
            } else {
                String::new()
            };
            rows.push_str(&format!(
                "<button type=\"button\" class=\"mcp-item\" data-m=\"{}\" data-active=\"{}\">{badge}<span class=\"mcp-itemname\">{}</span>{}</button>",
                esc(&val),
                if active { "true" } else { "false" },
                esc(&label),
                check,
            ));
        }
        rows.push_str("</div>");
    }
    if rows.is_empty() {
        rows.push_str(&format!(
            "<p class=\"mcp-empty\">{}</p>",
            esc(&i18n::t("mp_empty"))
        ));
    }
    format!(
        "<div class=\"mcp-list\">{rows}</div><div class=\"mcp-manage\"><button type=\"button\" class=\"mcp-managebtn\" data-pkmanage=\"1\"><span class=\"mcp-manageic\">{}</span><span>{}</span></button></div>",
        icons::ic("tune"),
        esc(&i18n::t("pk_manage")),
    )
}

fn pk_slider_html() -> String {
    let max = lvl_top().max(1);
    let cur = clamp_lvl().clamp(0, max);
    let fraction = if max > 0 { cur as f64 / max as f64 } else { 0.0 };
    let at_max = max > 0 && cur == max;
    let at = if at_max { "true" } else { "false" };
    let level = lvl_name(cur);
    let mut label = crate::models_page::model_label();
    if label.trim().is_empty() {
        label = i18n::t("select_model");
    }
    let dots: String = (0..=max)
        .map(|i| {
            let f = if max > 0 { i as f64 / max as f64 } else { 0.0 };
            format!(
                "<span class=\"mcp-slider__dot\" data-in=\"{}\" style=\"left:{}\"></span>",
                if i <= cur { "true" } else { "false" },
                mcp_thumb_left(f)
            )
        })
        .collect();
    let fill = mcp_fill_width(fraction);
    let thumb = mcp_thumb_left(fraction);
    let particles = mcp_particles_html();
    let back = esc(&i18n::t("modelT"));
    let cur_badge = pk_current_model_badge();
    let head_left = if cur_badge.is_empty() {
        "<span aria-hidden=\"true\"></span>".to_string()
    } else {
        cur_badge
    };
    format!(
        "<div class=\"mcp-head mcp-head--slider\">{head_left}<button type=\"button\" class=\"mcp-levelbtn\" data-pklist=\"1\" aria-label=\"{back}\" title=\"{back}\"><span class=\"mcp-level\" data-max=\"{at}\">{level}</span><span class=\"mcp-model\"><span class=\"mcp-truncate\">{label}</span><span class=\"mcp-modelchev\">{fwd}</span></span></button><span aria-hidden=\"true\"></span></div><div class=\"mcp-slider\" data-max=\"{at}\"><div class=\"mcp-slider__track\"></div><div class=\"mcp-slider__fill\" data-max=\"{at}\" style=\"left:3px;width:{fill}\"><span class=\"mcp-slider__particles\" data-active=\"{at}\">{particles}</span></div>{dots}<div class=\"mcp-slider__thumb\" style=\"left:{thumb}\"></div><input class=\"mcp-slider__input\" type=\"range\" min=\"0\" max=\"{max}\" step=\"1\" value=\"{cur}\" aria-label=\"{lvlT}\" aria-valuetext=\"{level}\"></div>",
        back = back,
        at = at,
        level = esc(&level),
        label = esc(&label),
        fwd = icons::ic("fwd"),
        fill = fill,
        dots = dots,
        thumb = thumb,
        particles = particles,
        max = max,
        cur = cur,
        lvlT = esc(&i18n::t("lvlT")),
    )
}

fn pk_html() -> String {
    let inner = if pk_list_view() || models().is_empty() {
        pk_list_html()
    } else {
        pk_slider_html()
    };
    format!("<div class=\"mcp\">{inner}</div>")
}

/// 拖动原生 range 时只更新滑杆本身的几何，不重建 DOM（避免拖拽中断）。
fn mcp_paint(root: &El, lv: i32) {
    let max = lvl_top().max(1);
    let cur = lv.clamp(0, max);
    let frac = if max > 0 { cur as f64 / max as f64 } else { 0.0 };
    let at_max = max > 0 && cur == max;
    let at = if at_max { "true" } else { "false" };
    let Some(sl) = dom::qs_in(root, ".mcp-slider") else { return };
    dom::set_data(&sl, "max", at);
    if let Some(fill) = dom::qs_in(&sl, ".mcp-slider__fill") {
        dom::set_data(&fill, "max", at);
        dom::style(&fill, "width", &mcp_fill_width(frac));
    }
    if let Some(particles) = dom::qs_in(&sl, ".mcp-slider__particles") {
        dom::set_data(&particles, "active", at);
    }
    if let Some(thumb) = dom::qs_in(&sl, ".mcp-slider__thumb") {
        dom::style(&thumb, "left", &mcp_thumb_left(frac));
    }
    for (i, dot) in dom::qsa_in(&sl, ".mcp-slider__dot").iter().enumerate() {
        dom::set_data(dot, "in", if i <= cur as usize { "true" } else { "false" });
    }
    if let Some(level_el) = dom::qs_in(root, ".mcp-level") {
        dom::text(&level_el, &lvl_name(cur));
        dom::set_data(&level_el, "max", at);
    }
    if let Some(inp) = dom::qs_in(&sl, ".mcp-slider__input") {
        dom::set_val(&inp, &cur.to_string());
        dom::attr(&inp, "aria-valuetext", &lvl_name(cur));
    }
}

fn pk_wire_slider(root: &El) {
    let Some(inp) = dom::qs_in(root, ".mcp-slider__input") else { return };
    let root_i = root.clone();
    dom::on_input(&inp, move |raw| {
        let n = raw.trim().parse::<f64>().unwrap_or(0.0).round() as i32;
        let lv = n.clamp(0, lvl_top().max(1));
        if lv != settings::s().lvl as i32 {
            settings::set_s(|s| s.lvl = lv as f64);
            settings::apply(true);
            refresh_model_chip();
            crate::sp_core::sp_chrome_all();
        }
        mcp_paint(&root_i, lv);
    });
}

fn ensure_pk_data() {
    if !models().is_empty() && !mprov().is_empty() {
        return;
    }
    if pk_loading() {
        return;
    }
    set_pk_loading(true);
    api::spawn(async move {
        let _ = crate::models_page::load_providers().await;
        let _ = crate::models_page::load_models().await;
        set_pk_loading(false);
        if let Some(mm) = dom::by_id("mm") {
            if dom::has_cls(&mm, "open") {
                render_mm();
            }
        }
    });
}

/** 渲染并绑定一个模型选择器（主输入框弹层 / 侧聊浮动菜单共用）。 */
pub fn pk_render_into(root: &El) {
    ensure_pk_data();
    dom::html(root, &pk_html());
    dom::raf(place_mm);

    let root_c = root.clone();
    dom::on_click(root, move |ev: web_sys::Event| {
        ev.stop_propagation();
        if dom::closest(&ev_target(&ev), "[data-pkmanage]").is_some() {
            if prop_str(&root_c, "id") == "mm" {
                dom::rm_cls(&root_c, "open");
            } else {
                dom::remove(&root_c);
            }
            crate::models_page::open_set("m");
            set_tab("m".to_string());
            nav();
            crate::pages_misc::panel();
            return;
        }
        if dom::closest(&ev_target(&ev), "[data-pklist]").is_some() {
            set_pk_list_view(true);
            pk_render_into(&root_c);
            return;
        }
        let Some(b) = dom::closest(&ev_target(&ev), "[data-m]") else { return };
        let val = dom::data(&b, "m");
        if val.is_empty() {
            return;
        }
        settings::set_s(|s| s.model = val);
        settings::apply(true);
        refresh_model_chip();
        crate::sp_core::sp_chrome_all();
        set_pk_list_view(false);
        if prop_str(&root_c, "id") == "mm" {
            pk_render_into(&root_c);
        } else {
            dom::remove(&root_c);
        }
    });

    pk_wire_slider(root);
}

/** 模型弹层摆位：以模型胶囊为锚点，水平居中夹进视口 8px，底部紧贴胶囊上方 10px。 */
pub fn place_mm() {
    let Some(m) = dom::by_id("mm") else { return };
    let Some(btn) = dom::by_id("mb") else { return };
    // #comp 在落地页带 transform，会把 position:fixed 的包含块从视口改成它自己；
    // 挂到 body 下才真的是视口 fixed。
    if dom::parent(&m).map(|p| p != dom::body()).unwrap_or(true) {
        dom::append(&dom::body(), &m);
    }
    let r = btn.get_bounding_client_rect();
    let pad = 8.0;
    let gap = 10.0;
    let w = prop_f64(&m, "offsetWidth");
    let w = if w > 0.0 { w } else { 280.0 };
    let iw = dom::win().inner_width().ok().and_then(|v| v.as_f64()).unwrap_or(0.0);
    let ih = dom::win().inner_height().ok().and_then(|v| v.as_f64()).unwrap_or(0.0);
    let mut left = r.left() + r.width() / 2.0 - w / 2.0;
    left = left.max(pad).min((iw - w - pad).max(pad));
    let bottom = ih - r.top() + gap;
    dom::style(&m, "left", &format!("{:.0}px", left));
    dom::style(&m, "right", "auto");
    dom::style(&m, "bottom", &format!("{:.0}px", bottom));
    dom::style(&m, "top", "auto");
}

/// 旧 JS `renderMM()`。
pub fn render_mm() {
    if let Some(mm) = dom::by_id("mm") {
        pk_render_into(&mm);
        place_mm();
    }
}

// ============================================================== 顶部权限/计划/极简弹层

/// 旧 JS `tpRender()`。
pub fn tp_render() {
    let s = settings::s();
    let items: String = PK
        .iter()
        .map(|k| {
            let sel = s.perm == *k;
            format!(
                "<div class=\"mi{danger}\" data-pk=\"{k}\"><div>{name}<small>{hint}</small></div>{ck}</div>",
                danger = if *k == "full" { " danger" } else { "" },
                k = k,
                name = esc(&i18n::t(&format!("p_{k}"))),
                hint = esc(&i18n::t(&format!("d_{k}"))),
                ck = if sel { icons::ic("check") } else { String::new() }
            )
        })
        .collect();
    let plan_on = s.plan;
    let min_on = s.minimal;
    let html = format!(
        "<div class=\"gl\">{permT}</div>{items}<div class=\"csep\" style=\"margin:6px 7px\"></div><div class=\"mi\" data-plan=\"1\"><div>{plan}<small>{planH}</small></div>{ckP}</div><div class=\"mi\" data-min=\"1\"><div>{minimal}<small>{minH}</small></div>{ckM}</div>",
        permT = esc(&i18n::t("permT")),
        items = items,
        plan = esc(&i18n::t("plan_mode")),
        planH = esc(&i18n::t("plan_mode_h")),
        ckP = if plan_on { icons::ic("check") } else { String::new() },
        minimal = esc(&i18n::t("minimal")),
        minH = esc(&i18n::t("minimal_h")),
        ckM = if min_on { icons::ic("check") } else { String::new() }
    );
    if let Some(tp) = dom::by_id("tp") {
        dom::html(&tp, &html);
    }
}

/// 极简模式：切换当前会话的极简开关，随会话落库。
pub fn toggle_minimal() {
    let minimal = !settings::s().minimal;
    settings::set_s(|s| s.minimal = minimal);
    if let Some(conv) = state::conv() {
        let cid = vstr(&conv, "id");
        if !cid.is_empty() {
            let convs = state::convs();
            let mut changed = false;
            let mut next: Vec<Value> = convs
                .into_iter()
                .map(|c| {
                    if vstr(&c, "id") == cid {
                        changed = true;
                        let mut c = c;
                        c["mn"] = json!(minimal);
                        c
                    } else {
                        c
                    }
                })
                .collect();
            if !changed {
                next.push(json!({ "id": cid, "mn": minimal }));
            }
            state::set_convs(next);
            let _ = api::patch(
                &format!("/sessions/{cid}"),
                json!({ "minimal_mode": minimal }),
            );
        }
    }
    settings::apply(true);
    tp_render();
    ui_kit::toast(&format!(
        "{} · {}",
        i18n::t("minimal"),
        if minimal { "ON" } else { "OFF" }
    ));
}

// ============================================================== #comp 定位（syncCompShift）

fn comp_el() -> Option<El> {
    dom::by_id("comp")
}

fn sync_comp_shift(measure_landing: bool) {
    let Some(comp) = comp_el() else { return };
    if measure_landing && !dom::body_has_cls("chat") {
        set_comp_land_h(prop_f64(&comp, "offsetHeight"));
    }
    if comp_land_h() <= 0.0 {
        set_comp_land_h(prop_f64(&comp, "offsetHeight"));
    }
    let main_h = dom::parent(&comp)
        .map(|p| dom::client_height(&p))
        .unwrap_or_else(|| dom::win().inner_height().ok().and_then(|v| v.as_f64()).unwrap_or(0.0));
    let shift = (main_h - comp_land_h()) / 2.0;
    dom::style(&comp, "--comp-shift", &format!("{:.0}px", shift.max(0.0)));
}

// ============================================================== 设置页导航 / 搜索过滤

/// 旧 JS `TGRP`：导航分组。
const TGRP: &[(&str, &[&str])] = &[
    ("s_base", &["g", "s", "v", "net", "ws", "phone"]),
    ("s_pers", &["a", "bg", "n"]),
    ("s_agent", &["sp", "inj", "m", "p", "mem", "mcp", "hk", "bh"]),
    ("s_data", &["u", "d", "arch"]),
    ("s_about", &["ab"]),
];

/// 旧 JS `TAB_KW`：分类搜索关键词（名称 + 说明 + 关键词，小写）。
const TAB_KW: &[(&str, &str)] = &[
    ("sp", "提示词 系统提示词 变量 占位符 模板 昵称 助手名 prompt system variable placeholder template"),
    ("inj", "注入 提示词注入 模式注入 优先级 位置 injection priority position mode"),
    ("g", "名字 语言 偏好 思考 思考强度 工具 工具调用 关闭 后台 托盘 退出 记住 name prompt lang tool think close background tray quit"),
    ("s", "搜索 密钥 key deepseek anysearch 供应商 搜索接口 pref"),
    ("v", "voice 语音 麦克风 转写 asr whisper sherpa sensevoice deepseek 录音 离线 云端"),
    ("a", "主题 深色 浅色 字体 字号 宽度 强调色 配色 侧栏 theme font size width accent"),
    ("m", "模型 供应商 api key base url provider anthropic deepseek ollama 智谱 model"),
    ("p", "权限 文件 工具 命令 规则 允许 禁止 permission mode 接管 电脑 desktop takeover 鼠标 键盘"),
    ("ws", "工作区 目录 文件夹 项目 切换 添加 workspace directory folder project switch add"),
    ("phone", "手机 配对 二维码 远程 连接 扫码 phone pairing qr remote connect"),
    ("n", "动画 流式 逐字 浮起 上移 位移 延迟 速度 模糊 原版 样式 animation stream blur stagger rise translate style"),
    ("bg", "背景 底图 壁纸 图片 模糊 亮度 透明度 缩放 wallpaper background image blur brightness opacity"),
    ("net", "网络 代理 proxy http https 证书"),
    ("d", "数据 保留 清理 删除 data retention cleanup"),
    ("arch", "归档 已归档 取消归档 恢复 archive archived restore unarchive"),
    ("mem", "记忆 偏好 记住 memory pref project fact 添加 删除"),
    ("u", "用量 统计 token 热力图 趋势 缓存 会话 活跃 usage"),
];

/// SC 行的搜索索引（仅 l / h 两个文案字段；完整 SC 由 pages_misc 维护）。
fn sc_rows(k: &str) -> &'static [(&'static str, Option<&'static str>)] {
    match k {
        "g" => &[
            ("name", None),
            ("lang", None),
            ("think", None),
            ("toolThink", Some("toolThinkH")),
            ("followupMode", Some("followupModeH")),
            ("enterMode", Some("enterModeH")),
            ("closeAction", Some("closeActionH")),
            ("notify", Some("notifyH")),
            ("notifySound", Some("notifySoundH")),
            ("autoArchive", Some("autoArchiveH")),
            ("prefs", Some("prefsh")),
            ("sp", None),
            ("rs", None),
        ],
        "s" => &[
            ("sprefT", Some("sprefH")),
            ("ask", Some("askh")),
            ("dsk", Some("dskh")),
        ],
        "a" => &[
            ("theme", None),
            ("font", None),
            ("size", None),
            ("uiSize", None),
            ("lineHeight", None),
            ("codeSize", None),
            ("density", None),
            ("w", None),
            ("accent", None),
            ("side", None),
            ("codeLN", Some("codeLNH")),
            ("codeWrap", Some("codeWrapH")),
        ],
        "bg" => &[
            ("bgOn", Some("bgOnH")),
            ("bg", None),
            ("bgSolid", Some("bgSolidH")),
        ],
        "p" => &[
            ("permT", Some("permH")),
            ("lvlT", None),
            ("pcAllow", Some("pcAllowH")),
            ("rulesT", Some("rulesH")),
            ("profT", Some("profH")),
        ],
        "n" => &[
            ("animOff", Some("animOffH")),
            ("blurOff", Some("blurOffH")),
            ("anim_text", None),
            ("stream", None),
            ("animRate", Some("animRateH")),
            ("charAnim", Some("charAnimH")),
            ("trStagger", Some("trStaggerH")),
            ("trDur", Some("trDurH")),
            ("trDist", Some("trDistH")),
            ("speed", None),
            ("cd", None),
            ("blur", None),
            ("sf", None),
            ("pv", None),
            ("anim_visual", None),
            ("glassOn", Some("glassOnH")),
            ("glassLevel", Some("glassLevelH")),
            ("anim_bgfx", None),
            ("bgOpacity", None),
            ("bgBlur", None),
            ("bgBright", None),
            ("bgZoom", None),
            ("bgX", None),
            ("bgY", None),
        ],
        "mcp" => &[("mcpT", Some("mcpH"))],
        "hk" => &[("hkT", Some("hkH"))],
        "bh" => &[
            ("cmpEn", Some("cmpEnH")),
            ("cmpPct", Some("cmpPctH")),
            ("askAuto", Some("askAutoH")),
            ("keepAwake", Some("keepAwakeH")),
            ("ctxWarn", Some("ctxWarnH")),
            ("bhHeadless", Some("bhHeadlessH")),
        ],
        "net" => &[
            ("proxy", Some("proxyH")),
            ("noProxy", Some("noProxyH")),
            ("mioLog", Some("mioLogH")),
        ],
        "d" => &[
            ("retention", Some("retentionH")),
            ("expAll", Some("expAllH")),
            ("dangerT", Some("dangerH")),
        ],
        "ab" => &[
            ("ab_app", Some("ab_apph")),
            ("ab_srv", Some("ab_srvh")),
            ("ab_upd", Some("ab_updh")),
        ],
        _ => &[],
    }
}

/// 旧 JS `tabIndex(k)` — 分类可搜索文本（名称 + 说明 + 关键词），小写。
fn tab_index(k: &str) -> String {
    let items: String = sc_rows(k)
        .iter()
        .map(|(l, h)| {
            let label = i18n::t(l);
            let hint = h.map(|x| i18n::t(x)).unwrap_or_default();
            format!("{label} {hint}")
        })
        .collect::<Vec<_>>()
        .join(" ");
    let kw = TAB_KW.iter().find(|(x, _)| *x == k).map(|(_, v)| *v).unwrap_or("");
    format!("{} {} {}", i18n::t(&format!("s_{k}")), items, kw).to_lowercase()
}

/// 旧 JS `nav()` — 渲染设置导航。
pub fn nav() {
    let z = settings::s().lang == "zh";
    let cur = tab();
    let btn = |k: &str| {
        let label = i18n::t(&format!("s_{k}"));
        format!(
            "<button data-t=\"{k}\" data-tab=\"{k}\" class=\"{on}\" data-label=\"{label}\">{label}</button>",
            on = if k == cur { "on" } else { "" },
            label = esc(&label)
        )
    };
    let groups: String = TGRP
        .iter()
        .map(|(k, tabs)| {
            let head = if tabs.len() > 1 {
                format!("<div class=\"sgrp\" data-grp=\"{k}\">{}</div>", esc(&i18n::t(k)))
            } else {
                String::new()
            };
            let body: String = tabs.iter().map(|t| btn(t)).collect();
            format!("{head}{body}")
        })
        .collect();
    let html = format!(
        "<div id=\"sback\" data-tauri-drag-region><button data-back title=\"{close}\">{back}</button><span class=\"sbx\"><b>{set}</b><span>{sub}</span></span></div><input id=\"sfind\" placeholder=\"{ph}\" spellcheck=\"false\" autocomplete=\"off\">{groups}",
        close = esc(&i18n::t("close")),
        back = icons::ic("back"),
        set = esc(&i18n::t("set")),
        sub = if z { "返回工作区" } else { "Back to workspace" },
        ph = if z { "搜索设置" } else { "Search settings" },
        groups = groups
    );
    let Some(f) = dom::by_id("snav") else { return };
    dom::html(&f, &html);
    if let Some(f) = dom::by_id("sfind") {
        // 重建后恢复搜索词（点击结果项时输入框会随 #snav 重建，不留空壳）。
        let q0 = nav_q();
        if !q0.is_empty() {
            dom::set_val(&f, &q0);
        }
        // 搜索框不随输入重建：重建会打断中文输入法（IME）的 composition。
        let comp = Rc::new(Cell::new(false));
        let comp_i = comp.clone();
        dom::on_input(&f, move |v: String| {
            if comp_i.get() {
                return;
            }
            set_nav_q(v);
            nav_filter();
        });
        let f_c = f.clone();
        let comp_c = comp.clone();
        let comp_c2 = comp.clone();
        dom::on_event(&f, "compositionstart", move |_ev: web_sys::Event| {
            comp_c.set(true);
        });
        dom::on_event(&f, "compositionend", move |_ev: web_sys::Event| {
            comp_c2.set(false);
            set_nav_q(dom::val(&f_c));
            nav_filter();
        });
    }
    nav_filter();
}

/// 旧 JS `navFilter()` — 按导航搜索词过滤分类按钮。
pub fn nav_filter() {
    let q = nav_q().trim().to_lowercase();
    let Some(snav) = dom::by_id("snav") else { return };
    let mut shown = 0;
    let buttons = dom::qsa_in(&snav, "button[data-t]");
    for b in &buttons {
        let hit = q.is_empty() || tab_index(&dom::data(b, "t")).contains(&q);
        dom::style(b, "display", if hit { "" } else { "none" });
        if hit {
            shown += 1;
        }
    }
    // 每个分组独立显示/隐藏：组内一个都没命中就把组标题也藏起来。
    for g in dom::qsa_in(&snav, ".sgrp") {
        let mut any = 0;
        let mut n = dom::next_sibling(&g);
        while let Some(sib) = n {
            if prop_str(&sib, "tagName") != "BUTTON" {
                break;
            }
            if style_display(&sib) != "none" {
                any += 1;
            }
            n = dom::next_sibling(&sib);
        }
        dom::style(&g, "display", if any > 0 { "" } else { "none" });
    }
    // 命中的分类自动切过去，免得还要再点一次。
    if !q.is_empty() && shown > 0 {
        let first = buttons.iter().find(|b| style_display(b) != "none");
        if let Some(first) = first {
            let t = dom::data(first, "t");
            if t != tab() {
                set_tab(t);
                for b in &buttons {
                    dom::cls(b, "on", b == first);
                }
                crate::pages_misc::panel();
            }
        }
    }
    mark_hits();
}

/// 旧 JS `markHits()` — 面板内命中项高亮 + 滚动定位。
pub fn mark_hits() {
    let Some(p) = dom::by_id("sp") else { return };
    let sel = ".sr,.card,.mp-field,.skr,.memc";
    for e in dom::qsa_in(&p, sel) {
        dom::rm_cls(&e, "hit");
    }
    let q = nav_q().trim().to_lowercase();
    if q.is_empty() {
        return;
    }
    let mut first: Option<El> = None;
    for e in dom::qsa_in(&p, sel) {
        if dom::get_text(&e).to_lowercase().contains(&q) {
            dom::add_cls(&e, "hit");
            if first.is_none() {
                first = Some(e);
            }
        }
    }
    if let Some(first) = first {
        dom::scroll_into_view(&first, "center");
    }
}

// ============================================================== 权限规则页

/// 旧 JS `rulesLoad()`。
pub async fn rules_load() {
    if let Ok(r) = api::get("/permissions").await {
        set_rules(json!({
            "allow": r.get("allow").cloned().unwrap_or(json!([])),
            "deny": r.get("deny").cloned().unwrap_or(json!([])),
            "ask": r.get("ask").cloned().unwrap_or(json!([])),
        }));
    }
}

/// 旧 JS `rulesSave()`。
pub async fn rules_save() {
    match api::post("/permissions", rules()).await {
        Ok(_) => {
            set_rules_dirty(false);
            ui_kit::toast(if settings::s().lang == "zh" { "规则已保存" } else { "Rules saved" });
        }
        Err(e) => ui_kit::toast(&e),
    }
}

fn rules_row(name: &str, list: &[Value], i: usize) -> String {
    let Some(r) = list.get(i) else { return String::new() };
    let tool = vstr(r, "tool");
    let path = vstr(r, "path");
    let cmd = vstr(r, "cmd");
    let exact = vbool(r, "exact", false);
    let z = settings::s().lang == "zh";
    let tool_opts: String = RULE_TOOLS
        .iter()
        .map(|x| {
            format!(
                "<option value=\"{x}\"{sel}>{x}</option>",
                x = x,
                sel = if tool == *x { " selected" } else { "" }
            )
        })
        .collect();
    format!(
        "<div class=\"rrow\" data-l=\"{name}\" data-i=\"{i}\"><select data-f=\"tool\">{tool_opts}</select><input data-f=\"path\" value=\"{path}\" placeholder=\"{ph}\" spellcheck=\"false\"><input data-f=\"cmd\" value=\"{cmd}\" placeholder=\"{cmph}\" spellcheck=\"false\" style=\"flex:1.2\"><select data-f=\"exact\"><option value=\"0\"{sel0}>{glob}</option><option value=\"1\"{sel1}>{exactL}</option></select><button class=\"btn rdel\" title=\"{del}\">{trash}</button></div>",
        name = name,
        i = i,
        tool_opts = tool_opts,
        path = esc(&path),
        ph = if z { "路径或 * 通配" } else { "path or * wildcard" },
        cmd = esc(&cmd),
        cmph = if z { "命令模式（可选，如 npm *）" } else { "cmd pattern (opt, e.g. npm *)" },
        sel0 = if !exact { " selected" } else { "" },
        glob = if z { "通配" } else { "glob" },
        sel1 = if exact { " selected" } else { "" },
        exactL = if z { "精确" } else { "exact" },
        del = if z { "删除" } else { "Delete" },
        trash = icons::ic("trash")
    )
}

/// 旧 JS `rulesRender(host)`。
pub fn rules_render(host: &El) {
    let z = settings::s().lang == "zh";
    let draw: Rc<dyn Fn(&El)> = Rc::new(move |host: &El| {
        let rules = rules();
        let allow = rules.get("allow").cloned().unwrap_or(json!([]));
        let deny = rules.get("deny").cloned().unwrap_or(json!([]));
        let ask = rules.get("ask").cloned().unwrap_or(json!([]));
        let allow_rows: String = allow
            .as_array()
            .unwrap_or(&vec![])
            .iter()
            .enumerate()
            .map(|(i, _)| rules_row("allow", allow.as_array().unwrap_or(&vec![]), i))
            .collect();
        let ask_rows: String = ask
            .as_array()
            .unwrap_or(&vec![])
            .iter()
            .enumerate()
            .map(|(i, _)| rules_row("ask", ask.as_array().unwrap_or(&vec![]), i))
            .collect();
        let deny_rows: String = deny
            .as_array()
            .unwrap_or(&vec![])
            .iter()
            .enumerate()
            .map(|(i, _)| rules_row("deny", deny.as_array().unwrap_or(&vec![]), i))
            .collect();
        let html = format!(
            "<div class=\"rsec\"><b>{allow}</b>{allow_rows}<button class=\"btn rapp\" data-a=\"allow\">{plus}{add}</button></div><div class=\"rsec\"><b>{ask}</b>{ask_rows}<button class=\"btn rapp\" data-a=\"ask\">{plus}{add}</button></div><div class=\"rsec\"><b>{deny}</b>{deny_rows}<button class=\"btn rapp\" data-a=\"deny\">{plus}{add}</button></div><div class=\"rfoot\"><span class=\"rfh\">{fh}</span><button class=\"btn pri\" data-save>{save}</button></div>",
            allow = if z { "允许" } else { "Allow" },
            allow_rows = allow_rows,
            ask = if z { "必须询问" } else { "Always ask" },
            ask_rows = ask_rows,
            deny = if z { "拒绝" } else { "Deny" },
            deny_rows = deny_rows,
            plus = icons::ic("plus"),
            add = if z { "添加" } else { "Add" },
            fh = if z { "优先级：拒绝 > 必须询问 > 允许 > 权限模式。命令模式只匹配命令串（如 bash + \"npm *\" 放行所有 npm 开头的命令）。" } else { "Priority: deny > ask > allow > mode. Cmd patterns match the command string only (bash + \"npm *\" allows every npm command)." },
            save = if z { "保存规则" } else { "Save rules" }
        );
        dom::html(host, &html);
    });
    draw(host);

    let on_input = move |ev: web_sys::Event| {
        let Some(target) = dom::target_el(&ev) else { return };
        let f = dom::data(&target, "f");
        if f.is_empty() {
            return;
        }
        let Some(row_el) = dom::closest(&target, ".rrow") else { return };
        let list_name = dom::data(&row_el, "l");
        let idx: usize = dom::data(&row_el, "i").parse().unwrap_or(0);
        let rules = rules();
        let Some(list) = rules.get(&list_name).cloned().and_then(|v| v.as_array().cloned()) else { return };
        let Some(r) = list.get(idx).cloned() else { return };
        let mut r = r;
        match f.as_str() {
            "tool" => r["tool"] = json!(dom::val(&target)),
            "path" => r["path"] = json!(dom::val(&target)),
            "cmd" => {
                let v = dom::val(&target);
                if v.is_empty() {
                    r["cmd"] = Value::Null;
                } else {
                    r["cmd"] = json!(v);
                }
            }
            "exact" => r["exact"] = json!(dom::val(&target) == "1"),
            _ => return,
        }
        let mut rules = rules;
        if let Some(arr) = rules.get_mut(&list_name).and_then(|v| v.as_array_mut()) {
            if idx < arr.len() {
                arr[idx] = r;
            }
        }
        set_rules(rules);
        set_rules_dirty(true);
    };
    dom::on_event(host, "input", on_input.clone());
    dom::on_event(host, "change", on_input);

    let host_c = host.clone();
    let draw_c = draw.clone();
    dom::on_click(host, move |ev: web_sys::Event| {
        let target = ev_target(&ev);
        if let Some(add) = dom::closest(&target, ".rapp") {
            let a = dom::data(&add, "a");
            let rules = rules();
            let mut next = rules;
            if let Some(arr) = next.get_mut(&a).and_then(|v| v.as_array_mut()) {
                arr.push(json!({ "tool": "*", "path": "", "action": a, "exact": false }));
            }
            set_rules(next);
            set_rules_dirty(true);
            draw_c(&host_c);
            return;
        }
        if let Some(del) = dom::closest(&target, ".rdel") {
            let Some(row_el) = dom::closest(&del, ".rrow") else { return };
            let list_name = dom::data(&row_el, "l");
            let idx: usize = dom::data(&row_el, "i").parse().unwrap_or(0);
            let rules = rules();
            let mut next = rules;
            if let Some(arr) = next.get_mut(&list_name).and_then(|v| v.as_array_mut()) {
                if idx < arr.len() {
                    arr.remove(idx);
                }
            }
            set_rules(next);
            set_rules_dirty(true);
            draw_c(&host_c);
            return;
        }
        if dom::closest(&target, "[data-save]").is_some() {
            let h = host_c.clone();
            api::spawn(async move {
                rules_save().await;
                let _ = h;
            });
        }
    });

    // 拉取现有规则（每次进入都拉，保证与 permissions.toml 一致）；
    // 用户已改过但没保存时不覆盖：dirty 时只更新内存，不重绘 DOM。
    let h = host.clone();
    let draw_h = draw.clone();
    api::spawn(async move {
        rules_load().await;
        if !rules_dirty() {
            draw_h(&h);
        }
    });
}

// ============================================================== 顶层接线（init）

/// 旧 JS 顶层语句：事件绑定 + 观察者。boot 按源码顺序调用。
pub fn init() {
    // 恢复上次设置页分类（旧 JS 14653–14654）。
    if let Some(st) = dom::ls_get("cd-settab") {
        if !sc_rows(&st).is_empty() || TAB_KW.iter().any(|(k, _)| *k == st) {
            set_tab(st);
        }
    }
    set_comp_was_chat(dom::body_has_cls("chat"));

    // ---- #tb2 权限/计划/极简弹层 ----
    if let Some(tb2) = dom::by_id("tb2") {
        let tb2_c = tb2.clone();
        dom::on_click(&tb2, move |ev: web_sys::Event| {
            ev.stop_propagation();
            let open = dom::by_id("tp")
                .map(|tp| dom::has_cls(&tp, "open"))
                .unwrap_or(false);
            for p in dom::qsa(".pop.open") {
                dom::rm_cls(&p, "open");
            }
            if !open {
                tp_render();
                if let Some(tp) = dom::by_id("tp") {
                    dom::add_cls(&tp, "open");
                }
            }
            let _ = &tb2_c;
        });
    }
    if let Some(tp) = dom::by_id("tp") {
        dom::on_click(&tp, move |ev: web_sys::Event| {
            ev.stop_propagation();
            let target = ev_target(&ev);
            // 计划模式开关：run() 会把 plan_mode 一并下发给 chat 请求
            if dom::closest(&target, "[data-plan]").is_some() {
                settings::set_s(|s| s.plan = !s.plan);
                settings::apply(true);
                tp_render();
                ui_kit::toast(&format!(
                    "{} · {}",
                    i18n::t("plan_mode"),
                    if settings::s().plan { "ON" } else { "OFF" }
                ));
                return;
            }
            if dom::closest(&target, "[data-min]").is_some() {
                toggle_minimal();
                return;
            }
            let Some(x) = dom::closest(&target, "[data-pk]") else { return };
            settings::set_s(|s| s.perm = dom::data(&x, "pk"));
            settings::apply(true);
            tp_render();
        });
    }
    if let Some(mf) = dom::by_id("minflag") {
        dom::on_click0(&mf, toggle_minimal);
    }

    // ---- #comp 定位观察者 ----
    sync_comp_shift(true);
    let win = dom::win();
    let win_r = win.clone();
    dom::on_event(&dom::body(), "resize", move |_ev: web_sys::Event| {
        let _ = &win_r;
        sync_comp_shift(!dom::body_has_cls("chat"));
    });

    // body 类名变化（chat ↔ 落地页）：动画期间过渡，结束后按最终布局重写 --comp-shift。
    let body = dom::body();
    let obs_cb = Closure::<dyn Fn(js_sys::Array, web_sys::MutationObserver)>::new(move |_records, _obs| {
        let chat_now = dom::body_has_cls("chat");
        if chat_now == comp_was_chat() {
            return;
        }
        set_comp_was_chat(chat_now);
        set_comp_animating(true);
        dom::add_cls(&dom::root_el(), "comp-anim");
        dom::clear_timeout(comp_anim_t());
        let animd = dom::win()
            .get_computed_style(&dom::root_el())
            .ok()
            .flatten()
            .and_then(|c| c.get_property_value("--animd").ok())
            .and_then(|v| v.trim().parse::<f64>().ok())
            .unwrap_or(0.0);
        let ms = (820.0 * (if animd > 0.0 { animd } else { 0.0 })).max(60.0) as i32;
        set_comp_anim_t(dom::set_timeout(ms, move || {
            set_comp_animating(false);
            dom::rm_cls(&dom::root_el(), "comp-anim");
            sync_comp_shift(true);
            if let Some(comp) = comp_el() {
                dom::style(&comp, "--ch", &format!("{}px", prop_f64(&comp, "offsetHeight")));
            }
        }));
    });
    if let Ok(obs) = web_sys::MutationObserver::new(obs_cb.as_ref().unchecked_ref::<js_sys::Function>()) {
        let opts = js_sys::Object::new();
        let _ = js_sys::Reflect::set(&opts, &JsValue::from_str("attributes"), &JsValue::TRUE);
        let arr = js_sys::Array::from(&JsValue::from_str("class"));
        let _ = js_sys::Reflect::set(&opts, &JsValue::from_str("attributeFilter"), &arr);
        let f = js_sys::Reflect::get(&obs, &JsValue::from_str("observe"))
            .ok()
            .and_then(|v| v.dyn_into::<js_sys::Function>().ok());
        if let Some(f) = f {
            let _ = f.call2(&obs, &body, &opts);
        }
        obs_cb.forget();
        std::mem::forget(obs);
    }

    // #comp 尺寸变化：下一帧重写 --ch；非动画期重新夹定位。
    if let Some(comp) = comp_el() {
        let ro_cb = Closure::<dyn Fn(js_sys::Array, web_sys::ResizeObserver)>::new(move |_entries, _obs| {
            dom::raf(|| {
                if let Some(c) = comp_el() {
                    dom::style(&c, "--ch", &format!("{}px", prop_f64(&c, "offsetHeight")));
                }
            });
            if !comp_animating() && !dom::body_has_cls("chat") {
                sync_comp_shift(true);
            }
            crate::chat_run::follow();
        });
        if let Ok(ro) = web_sys::ResizeObserver::new(ro_cb.as_ref().unchecked_ref::<js_sys::Function>()) {
            let f = js_sys::Reflect::get(&ro, &JsValue::from_str("observe"))
                .ok()
                .and_then(|v| v.dyn_into::<js_sys::Function>().ok());
            if let Some(f) = f {
                let _ = f.call1(&ro, &comp);
            }
            ro_cb.forget();
            std::mem::forget(ro);
        }
    }

    // ---- #mb 模型胶囊弹层 ----
    if let Some(mb) = dom::by_id("mb") {
        dom::on_click(&mb, move |ev: web_sys::Event| {
            ev.stop_propagation();
            let m = dom::by_id("mm");
            let open = m.as_ref().map(|x| dom::has_cls(x, "open")).unwrap_or(false);
            for p in dom::qsa(".pop.open") {
                dom::rm_cls(&p, "open");
            }
            for p in dom::qsa(".pickm") {
                dom::remove(&p);
            }
            if !open {
                set_pk_list_view(models().is_empty());
                render_mm();
                if let Some(mm) = dom::by_id("mm") {
                    dom::add_cls(&mm, "open");
                    dom::raf(place_mm);
                }
            }
        });
    }
    let win_r2 = win.clone();
    dom::on_event(&dom::body(), "resize", move |_ev: web_sys::Event| {
        let _ = &win_r2;
        if let Some(mm) = dom::by_id("mm") {
            if dom::has_cls(&mm, "open") {
                place_mm();
            }
        }
    });

    // ---- 设置导航点击 ----
    if let Some(snav) = dom::by_id("snav") {
        dom::on_click(&snav, move |ev: web_sys::Event| {
            let target = ev_target(&ev);
            if dom::closest(&target, "[data-back]").is_some() {
                crate::models_page::close_set();
                return;
            }
            let Some(b) = dom::closest(&target, "[data-t]") else { return };
            let t = dom::data(&b, "t");
            let had_q = !nav_q().trim().is_empty();
            if t == tab() && !had_q {
                return;
            }
            set_tab(t);
            if had_q {
                set_nav_q(String::new());
            }
            nav();
            if let Some(sp) = dom::by_id("sp") {
                dom::add_cls(&sp, "fo");
                let sp_c = sp.clone();
                let ms = settings::a_ms(220.0) as i32;
                dom::set_timeout(ms, move || {
                    crate::pages_misc::panel();
                    dom::rm_cls(&sp_c, "fo");
                });
            }
        });
    }
}
