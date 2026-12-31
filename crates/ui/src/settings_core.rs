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
/// 旧 JS `PKP.sel`：当前选中的供应商分组 id。
crate::gcell!(pkp_sel: Option<String> = None);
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
const PK_STARS: i32 = 22;
const PK_ENERGY_START: f64 = 1.0 / 4.0;
const PK_R: i32 = 14;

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

// ============================================================== 供应商分组（pk*）

/** 按供应商分组（模型清单里 value 形如 provider/model）。 */
fn pk_groups() -> Vec<Value> {
    let mut map: Vec<(String, String, Vec<Value>)> = Vec::new();
    for m in models() {
        let id = vstr(&m, "value").split('/').next().unwrap_or("").to_string();
        if id.is_empty() {
            continue;
        }
        match map.iter_mut().find(|(k, _, _)| k == &id) {
            Some(g) => g.2.push(m),
            None => {
                let name = vstr(&m, "provider");
                map.push((id.clone(), name, vec![m]));
            }
        }
    }
    map.into_iter()
        .map(|(id, name, ms)| json!({ "id": id, "name": name, "models": ms }))
        .collect()
}

fn pk_html() -> String {
    let gs = pk_groups();
    if gs.is_empty() {
        return format!(
            "<div class=\"pkempty\">{}</div><button class=\"pkmanage\" data-pkmanage=\"1\">{}</button>",
            esc(&i18n::t("mp_empty")),
            esc(&i18n::t("pk_manage"))
        );
    }
    let cur_sel = pkp_sel();
    let has_sel = cur_sel
        .as_deref()
        .map(|s| gs.iter().any(|g| vstr(g, "id") == s))
        .unwrap_or(false);
    let cur_model = settings::s().model;
    let sel = if !has_sel {
        gs.iter()
            .find(|g| {
                g["models"]
                    .as_array()
                    .unwrap_or(&vec![])
                    .iter()
                    .any(|m| vstr(m, "value") == cur_model)
            })
            .map(|g| vstr(g, "id"))
            .unwrap_or_else(|| vstr(&gs[0], "id"))
    } else {
        cur_sel.unwrap_or_default()
    };
    let g = gs
        .iter()
        .find(|x| vstr(x, "id") == sel)
        .cloned()
        .unwrap_or_else(|| gs[0].clone());

    let providers = mprov();
    let left: String = gs
        .iter()
        .map(|x| {
            let p = providers
                .iter()
                .find(|q| vstr(q, "id") == vstr(x, "id"))
                .cloned()
                .unwrap_or(Value::Null);
            let color = vstr(&p, "color");
            let color = if color.is_empty() { "#4d6bfe".to_string() } else { color };
            let icon = vstr(&p, "icon");
            let icon = if icon.is_empty() {
                vstr(x, "name")
                    .chars()
                    .next()
                    .map(|c| c.to_uppercase().to_string())
                    .unwrap_or("S".into())
            } else {
                icon
            };
            let active = vstr(x, "id") == vstr(&g, "id");
            let checked = g["models"]
                .as_array()
                .unwrap_or(&vec![])
                .iter()
                .any(|m| vstr(m, "value") == cur_model);
            format!(
                "<button class=\"pkp{on}\" data-pkp=\"{id}\"><span class=\"mp-ic\" style=\"background:{color}\">{icon}</span><b>{name}</b><span class=\"pkapi\">{api}</span>{ck}</button>",
                on = if active { " on" } else { "" },
                id = esc(&vstr(x, "id")),
                color = esc(&color),
                icon = esc(&icon),
                name = esc(&vstr(x, "name")),
                api = esc(&i18n::t("pk_api")),
                ck = if checked { icons::ic("check") } else { String::new() }
            )
        })
        .collect();

    let right: String = g["models"]
        .as_array()
        .unwrap_or(&vec![])
        .iter()
        .map(|m| {
            let val = vstr(m, "value");
            let active = val == cur_model;
            let vision = vbool(m, "vision", false);
            let thinking = vbool(m, "thinking", false);
            format!(
                "<button class=\"pkm{on}\" data-m=\"{val}\"><span class=\"pknm\">{label}</span>{v}{t}{ck}</button>",
                on = if active { " on" } else { "" },
                val = esc(&val),
                label = esc(&vstr(m, "label")),
                v = if vision {
                    format!("<span class=\"pkbd\">{}</span>", esc(&i18n::t("pk_vision")))
                } else {
                    String::new()
                },
                t = if thinking {
                    format!("<span class=\"pkbd\">{}</span>", esc(&i18n::t("pk_think")))
                } else {
                    String::new()
                },
                ck = if active { icons::ic("check") } else { String::new() }
            )
        })
        .collect();

    format!(
        "<div class=\"pk\"><div class=\"pkl\"><div class=\"pklst\">{left}</div><button class=\"pkmanage\" data-pkmanage=\"1\">{manage}</button></div><div class=\"pkr\"><div class=\"gl\">{modelT}</div><div class=\"pkml\">{right}</div><div class=\"pklv\"><div class=\"pklt\"><span>{lvlT}</span><b data-pklvtx>{name}</b><span class=\"pkchev\">{chev}</span></div>{sl}</div></div></div>",
        left = left,
        manage = esc(&i18n::t("pk_manage")),
        modelT = esc(&i18n::t("modelT")),
        right = right,
        lvlT = esc(&i18n::t("lvlT")),
        name = esc(&lvl_name(clamp_lvl())),
        chev = icons::ic("chev"),
        sl = pksl_html()
    )
}

// ============================================================== 推理强度滑条

/** 位置 → 能量（0..1）。起点前移到 1/4：只要不是关闭档就有星光。 */
fn pksl_energy(p: f64) -> f64 {
    let e = p.clamp(0.0, 1.0);
    if e <= PK_ENERGY_START {
        0.0
    } else {
        (e - PK_ENERGY_START) / (1.0 - PK_ENERGY_START)
    }
}

/** 确定性伪随机：同一颗粒子每次渲染位置一致，不能用 Math.random。 */
fn pk_hash(i: i32, salt: i32) -> f64 {
    let mut x: u32 = (i as u32).wrapping_mul(salt as u32) ^ (salt as u32).wrapping_mul(2654435761);
    x = x.wrapping_mul(x ^ (x >> 16)).wrapping_mul(2246822507);
    x = x.wrapping_mul(x ^ (x >> 13)).wrapping_mul(3266489909);
    ((x ^ (x >> 16)) as f64) / 4294967296.0
}

/** 档位名颜色：关闭档交还主题色，其余在蓝 → 紫之间按位置插值。 */
fn pksl_level_color(level: i32) -> String {
    if level == 0 {
        return String::new();
    }
    let p = (level as f64 / lvl_top().max(1) as f64).clamp(0.0, 1.0);
    let blue = [63, 140, 255];
    let violet = [168, 85, 247];
    let indigo = [109, 124, 247];
    let a: [u32; 3];
    let b: [u32; 3];
    let seg: f64;
    if p <= 0.5 {
        a = blue;
        b = indigo;
        seg = p / 0.5;
    } else {
        a = indigo;
        b = violet;
        seg = (p - 0.5) / 0.5;
    }
    let c: Vec<u32> = a
        .iter()
        .enumerate()
        .map(|(i, v)| (*v as f64 + (b[i] as f64 - *v as f64) * seg).round() as u32)
        .collect();
    format!("rgb({},{},{})", c[0], c[1], c[2])
}

/** 第 i 颗星尘：固定泳道、大小、亮度、时长、相位。 */
fn pk_star_style(i: i32) -> String {
    let top = 15 + ((pk_hash(i, 0x51ab) * 8.0).floor() as i32 % 8) * 10;
    let size = 1.1 + pk_hash(i, 0x99) * 1.1;
    let op = 0.42 + pk_hash(i, 0xaa) * 0.4;
    let dur = 1.2 + pk_hash(i, 0x77) * 0.9;
    let delay = -(pk_hash(i, 53) * dur);
    format!(
        "top:{}%;width:{:.2}px;height:{:.2}px;--o:{:.2};--d:{:.2}s;--del:{:.2}s",
        top, size, size, op, dur, delay
    )
}

fn pksl_left(p: f64) -> String {
    let t = p.clamp(0.0, 1.0);
    format!(
        "calc({r}px + {t:.4} * (100% - {r2}px))",
        r = PK_R,
        r2 = PK_R * 2,
        t = t
    )
}

fn pksl_fill_frac(p: f64) -> f64 {
    p.clamp(0.0, 1.0)
}

fn pksl_html() -> String {
    let top = lvl_top().max(1);
    let cur = clamp_lvl();
    let pct = (cur as f64 / top as f64).clamp(0.0, 1.0);
    let stars: String = (0..PK_STARS)
        .map(|i| format!("<span class=\"pkstar\" style=\"{}\"></span>", pk_star_style(i)))
        .collect();
    let ticks: String = level_options()
        .iter()
        .enumerate()
        .map(|(i, _)| {
            let p = i as f64 / top as f64;
            format!(
                "<span class=\"pktick{hit}\" style=\"left:{left}\"></span>",
                hit = if i <= cur as usize { " hit" } else { "" },
                left = pksl_left(p)
            )
        })
        .collect();
    let init_stars = (pksl_energy(pct) * PK_STARS as f64).round() as i32;
    format!(
        "<div class=\"pksl{off}\" role=\"slider\" tabindex=\"0\" aria-label=\"{lvlT}\" aria-valuemin=\"0\" aria-valuemax=\"{top}\" aria-valuenow=\"{cur}\" aria-valuetext=\"{txt}\" data-stars=\"{stars}\"><div class=\"pktrack\"></div><div class=\"pkfill{off}\" style=\"left:0;width:calc({r}px + (100% - {r2}px) * {frac:.4})\"><div class=\"pkneb\"></div><div class=\"pkstars\">{star}</div></div>{ticks}<span class=\"pkknob\" style=\"left:{left}\"></span></div>",
        off = if cur == 0 { " off" } else { "" },
        lvlT = esc(&i18n::t("lvlT")),
        top = top,
        cur = cur,
        txt = esc(&lvl_name(cur)),
        stars = init_stars,
        r = PK_R,
        r2 = PK_R * 2,
        frac = pksl_fill_frac(pct),
        star = stars,
        ticks = ticks,
        left = pksl_left(pct)
    )
}

/** 把当前档位画到 DOM 上（拖动过程中 pct 传入临时值，松手后吸附）。 */
fn pksl_paint(root: &El, pct: f64) {
    let Some(sl) = dom::qs_in(root, ".pksl") else { return };
    let p = pct.clamp(0.0, 1.0);
    let top = lvl_top().max(1);
    let lv = (p * top as f64).round() as i32;
    let fill = dom::qs_in(&sl, ".pkfill");
    let knob = dom::qs_in(&sl, ".pkknob");

    let want = (pksl_energy(p) * PK_STARS as f64).round() as i32;
    let stars_now: f64 = js_sys::Reflect::get(&sl, &JsValue::from_str("__stars"))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(-1.0);
    if stars_now as i32 != want {
        let _ = js_sys::Reflect::set(&sl, &JsValue::from_str("__stars"), &JsValue::from_f64(want as f64));
        dom::set_data(&sl, "stars", &want.to_string());
    }
    if let Some(fill) = &fill {
        let span = pksl_fill_frac(p);
        let width = if lv == 0 {
            "0px".to_string()
        } else {
            format!(
                "calc({r}px + (100% - {r2}px) * {span:.4})",
                r = PK_R,
                r2 = PK_R * 2,
                span = span
            )
        };
        dom::style(&fill, "left", "0px");
        dom::style(&fill, "width", &width);
    }
    if let Some(knob) = knob {
        dom::style(&knob, "left", &pksl_left(p));
    }
    let lv_now: f64 = js_sys::Reflect::get(&sl, &JsValue::from_str("__lv"))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(-1.0);
    if lv_now as i32 != lv {
        let _ = js_sys::Reflect::set(&sl, &JsValue::from_str("__lv"), &JsValue::from_f64(lv as f64));
        dom::cls(&sl, "off", lv == 0);
        if let Some(fill) = &fill {
            dom::cls(&fill, "off", lv == 0);
        }
        for (i, tk) in dom::qsa_in(&sl, ".pktick").iter().enumerate() {
            dom::cls(tk, "hit", i <= lv as usize);
        }
        dom::attr(&sl, "aria-valuenow", &lv.to_string());
        dom::attr(&sl, "aria-valuetext", &lvl_name(lv));
        let tx = dom::qs_in(root, "[data-pklvtx]");
        if let Some(tx) = tx {
            dom::text(&tx, &lvl_name(lv));
            let col = pksl_level_color(lv);
            dom::style(&tx, "color", if col.is_empty() { "" } else { &col });
        }
    }
}

/** 把滑条接上指针事件：点击跳档、拖动跟手、松手吸附最近档位、键盘可调。 */
fn pksl_wire(root: &El, on_change: Rc<dyn Fn()>) {
    let Some(sl) = dom::qs_in(root, ".pksl") else { return };
    let dragging = Rc::new(Cell::new(false));

    let pct_of = |sl: &El, ev: &web_sys::PointerEvent| -> f64 {
        let r = sl.get_bounding_client_rect();
        let x = (ev.client_x() as f64 - r.left() - PK_R as f64) / (r.width() - PK_R as f64 * 2.0).max(1.0);
        x.clamp(0.0, 1.0)
    };

    let commit = |lv: i32, oc: &Rc<dyn Fn()>| {
        if lv == settings::s().lvl as i32 {
            return;
        }
        settings::set_s(|s| s.lvl = lv as f64);
        settings::apply(true);
        oc();
    };

    let sl_d = sl.clone();
    let root_d = root.clone();
    let dragging_d = dragging.clone();
    dom::on_event(&sl, "pointerdown", move |ev: web_sys::Event| {
        let Some(p) = ev.dyn_ref::<web_sys::PointerEvent>() else { return };
        if p.button() != 0 {
            return;
        }
        ev.prevent_default();
        dragging_d.set(true);
        dom::add_cls(&sl_d, "drag");
        let _ = sl_d.set_pointer_capture(p.pointer_id());
        pksl_paint(&root_d, pct_of(&sl_d, p));
    });

    let sl_m = sl.clone();
    let root_m = root.clone();
    let dragging_m = dragging.clone();
    dom::on_event(&sl, "pointermove", move |ev: web_sys::Event| {
        if !dragging_m.get() {
            return;
        }
        let Some(p) = ev.dyn_ref::<web_sys::PointerEvent>() else { return };
        ev.prevent_default();
        pksl_paint(&root_m, pct_of(&sl_m, p));
    });

    let end = {
        let sl_e = sl.clone();
        let root_e = root.clone();
        let dragging_e = dragging.clone();
        let oc_e = on_change.clone();
        move |ev: web_sys::Event| {
            if !dragging_e.get() {
                return;
            }
            dragging_e.set(false);
            dom::rm_cls(&sl_e, "drag");
            let Some(p) = ev.dyn_ref::<web_sys::PointerEvent>() else { return };
            let _ = sl_e.release_pointer_capture(p.pointer_id());
            let top = lvl_top().max(1);
            let lv = (pct_of(&sl_e, p) * top as f64).round() as i32;
            settings::set_s(|s| s.lvl = lv as f64);
            pksl_paint(&root_e, lv as f64 / top as f64);
            commit(lv, &oc_e);
            dom::focus(&sl_e);
            let focus_visible: bool = js_sys::Reflect::get(&sl_e, &JsValue::from_str("matches"))
                .ok()
                .and_then(|f| f.dyn_into::<js_sys::Function>().ok())
                .and_then(|f| f.call1(&sl_e, &JsValue::from_str(":focus-visible")).ok())
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if focus_visible {
                dom::blur(&sl_e);
            }
        }
    };
    dom::on_event(&sl, "pointerup", end.clone());
    dom::on_event(&sl, "pointercancel", end);

    let root_k = root.clone();
    let oc_k = on_change.clone();
    dom::on_keydown(&sl, move |e: web_sys::KeyboardEvent| {
        let mut lv = settings::s().lvl as i32;
        let top = lvl_top().max(1);
        match e.key().as_str() {
            "ArrowLeft" | "ArrowDown" => lv = (lv - 1).max(0),
            "ArrowRight" | "ArrowUp" => lv = (lv + 1).min(top),
            "Home" => lv = 0,
            "End" => lv = top,
            _ => return,
        }
        e.prevent_default();
        pksl_paint(&root_k, lv as f64 / top as f64);
        commit(lv, &oc_k);
    });

    pksl_paint(root, clamp_lvl() as f64 / lvl_top().max(1) as f64);
}

/** 渲染并绑定一个模型选择器（主输入框弹层 / 侧聊浮动菜单共用）。 */
pub fn pk_render_into(root: &El) {
    if mprov().is_empty() {
        let root_p = root.clone();
        api::spawn(async move {
            let _ = crate::models_page::load_providers().await;
            let _ = root_p;
        });
    }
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
        if let Some(p) = dom::closest(&ev_target(&ev), "[data-pkp]") {
            set_pkp_sel(Some(dom::data(&p, "pkp")));
            pk_render_into(&root_c);
            return;
        }
        let Some(b) = dom::closest(&ev_target(&ev), "[data-m]") else { return };
        settings::set_s(|s| s.model = dom::data(&b, "m"));
        settings::apply(true);
        refresh_model_chip();
        crate::sp_core::sp_chrome_all();
        if prop_str(&root_c, "id") == "mm" {
            dom::rm_cls(&root_c, "open");
        } else {
            dom::remove(&root_c);
        }
    });

    let root_w = root.clone();
    pksl_wire(
        root,
        Rc::new(move || {
            crate::sp_core::sp_chrome_all();
            if let Some(cmd) = dom::by_id("mb") {
                dom::rm_cls(&cmd, "lvlbump");
            }
            let _ = &root_w;
        }),
    );
}

/** 模型弹层摆位：贴在模型胶囊上方，但四边都夹进视口。 */
pub fn place_mm() {
    let Some(m) = dom::by_id("mm") else { return };
    let Some(btn) = dom::by_id("mb") else { return };
    // #comp 在落地页带 transform，会把 position:fixed 的包含块从视口改成它自己；
    // 挂到 body 下才真的是视口 fixed。
    if dom::parent(&m).map(|p| p != dom::body()).unwrap_or(true) {
        dom::append(&dom::body(), &m);
    }
    let r = btn.get_bounding_client_rect();
    let box_el = dom::closest(&btn, ".box").unwrap_or_else(|| btn.clone());
    let top0 = box_el.get_bounding_client_rect().top();
    let pad = 8.0;
    let gap = 6.0;
    // 弹层自身还有 padding+边框（约 12px）：下限只保 96px。
    let avail = (top0 - gap - pad - 12.0).max(96.0);
    dom::style(&m, "--pkmax", &format!("{avail}px"));
    let w = prop_f64(&m, "offsetWidth").max(480.0);
    let h = prop_f64(&m, "offsetHeight").max(320.0);
    let iw = dom::win().inner_width().ok().and_then(|v| v.as_f64()).unwrap_or(0.0);
    let mut left = r.right() - w;
    left = left.max(pad).min(iw - w - pad);
    let mut top = top0 - gap - h;
    top = top.max(pad);
    dom::style(&m, "left", &format!("{left}px"));
    dom::style(&m, "top", &format!("{top}px"));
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
            if prop_str(&sib, "display") != "none" {
                any += 1;
            }
            n = dom::next_sibling(&sib);
        }
        dom::style(&g, "display", if any > 0 { "" } else { "none" });
    }
    // 命中的分类自动切过去，免得还要再点一次。
    if !q.is_empty() && shown > 0 {
        let first = buttons.iter().find(|b| prop_str(b, "display") != "none");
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
            if t == tab() {
                return;
            }
            set_tab(t);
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
