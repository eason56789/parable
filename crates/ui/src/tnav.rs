//! 顶部轮次导航条（legacy-js.txt 3732–3877）。
//!
//! 会话轨道：每条用户提问一根短条。当前视口落在哪一轮，那根变亮；悬停时按
//! 距离放大成「山形」并弹出问 + 答摘要；点击平滑滚到那一轮。顶位缓存进
//! `items[].top`，滚动时只做比较，不逐条量布局。

use crate::dom;
use crate::state;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::JsCast;
use wasm_bindgen::JsValue;

pub type El = dom::El;

/// 一条轨道项：用户气泡、配对的助手气泡、缓存的顶位、是否为折叠快照轮次。
#[derive(Clone)]
pub struct NavItem {
    pub el: Option<El>,
    pub a: Option<El>,
    pub top: f64,
    pub folded: bool,
}

crate::gcell!(items: Vec<NavItem> = Vec::new());
crate::gcell!(active: i32 = -1);
crate::gcell!(hover: i32 = -1);
crate::gcell!(timer: i32 = 0);
// 折叠早期轮次快照（旧 `FOLD.items`），由 session 模块在折叠/展开/丢弃时回填。
crate::gcell!(fold_items: Vec<NavItem> = Vec::new());
crate::gcell!(fold_attached: bool = false);

fn feed() -> Option<El> {
    dom::by_id("feed")
}
fn chat_el() -> Option<El> {
    dom::by_id("chat")
}

fn prop_f64(el: &El, k: &str) -> f64 {
    js_sys::Reflect::get(el, &JsValue::from_str(k))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0)
}

/** 建目录：只记节点与轮次顶位；摘要文字在悬停时现算，流式期间不反复读全文。 */
pub fn tnav_build() {
    // 真折叠的早期轮次不在 DOM 里：从折叠快照补进轨道，top 记 0（占位条位置），
    // 点击时先展开再定位。
    let pre = if fold_attached() { fold_items() } else { Vec::new() };
    let us: Vec<NavItem> = feed()
        .map(|f| {
            dom::children(&f)
                .into_iter()
                .filter(|n| dom::has_cls(n, "u"))
                .map(|u| {
                    let mut a: Option<El> = None;
                    let mut sib = dom::next_sibling(&u);
                    while let Some(n) = sib {
                        if dom::has_cls(&n, "u") {
                            break;
                        }
                        if dom::has_cls(&n, "a") {
                            a = Some(n.clone());
                        }
                        sib = dom::next_sibling(&n);
                    }
                    NavItem {
                        top: prop_f64(&u, "offsetTop"),
                        el: Some(u),
                        a,
                        folded: false,
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    set_items(pre.into_iter().chain(us).collect());
    tnav_paint();
    tnav_track();
}

pub fn tnav_paint() {
    let Some(wrap) = dom::by_id("tnav") else { return };
    let Some(rail) = dom::by_id("tnav-rail") else { return };
    let cur = items();
    let n = cur.len();
    let show = n >= 2 && !state::conv_id().is_empty();
    dom::cls(&wrap, "on", show);
    if !show {
        if !dom::children(&rail).is_empty() {
            dom::html(&rail, "");
        }
        return;
    }
    if dom::children(&rail).len() != n {
        dom::html(&rail, "");
        for (i, _) in cur.iter().enumerate() {
            let b = dom::create("button");
            let _ = b.set_attribute("type", "button");
            dom::cls(&b, "tn", true);
            dom::set_data(&b, "i", &i.to_string());
            let label = crate::i18n::tf("tnav_jump", &[("n", &(i + 1).to_string())]);
            dom::attr(&b, "aria-label", &label);
            dom::html(&b, "<i></i>");
            dom::append(&rail, &b);
        }
    }
    // 两种形态：
    // 1) 未悬停：所有条等长，只有「当前视口所在的那一轮」亮起。
    // 2) 悬停：以鼠标所指为峰，相邻几根按距离放大。
    let hovering = hover() >= 0;
    let h = hover();
    let act = active();
    for (i, b) in dom::children(&rail).into_iter().enumerate() {
        if let Some(i0) = dom::first_child(&b) {
            if hovering {
                let d = (i as i32 - h).abs();
                let (scale, op) = match d {
                    0 => (2.6, 1.0),
                    1 => (1.7, 0.86),
                    2 => (1.25, 0.72),
                    _ => (1.0, 0.58),
                };
                dom::style(&i0, "transform", &format!("scaleX({})", scale));
                dom::style(&i0, "opacity", &format!("{}", op));
            } else {
                dom::style(&i0, "transform", "none");
                dom::style(
                    &i0,
                    "opacity",
                    if i as i32 == act { "1" } else { ".42" },
                );
            }
        }
        dom::cls(&b, "on", i as i32 == act);
    }
}

/** 视口顶部落在哪一轮，哪根条就是「当前」；轮次多时轨道自己跟着滚。 */
pub fn tnav_track() {
    if items().is_empty() {
        return;
    }
    let Some(chat) = chat_el() else { return };
    let probe = dom::scroll_top(&chat) + 72.0;
    let mut idx = 0usize;
    for (i, it) in items().iter().enumerate() {
        if it.top <= probe {
            idx = i;
        }
    }
    if idx as i32 == active() {
        return;
    }
    set_active(idx as i32);
    tnav_paint();
    let Some(rail) = dom::by_id("tnav-rail") else { return };
    let Some(b) = dom::children(&rail).get(idx).cloned() else { return };
    let rt = dom::scroll_top(&rail);
    let rb = rt + dom::client_height(&rail);
    let bt = prop_f64(&b, "offsetTop");
    let bb = bt + prop_f64(&b, "offsetHeight");
    if bt < rt {
        dom::set_scroll_top(&rail, (bt - 6.0).max(0.0));
    } else if bb > rb {
        dom::set_scroll_top(&rail, bb - dom::client_height(&rail) + 6.0);
    }
}

/** 悬停摘要：现读这一轮的问与答（折叠不影响正文，.ab 一直在）。 */
pub fn tnav_preview(i: usize) -> (String, String) {
    let Some(it) = items().get(i).cloned() else { return (String::new(), String::new()) };
    let Some(el) = it.el.clone() else { return (String::new(), String::new()) };
    let raw = el.get_attribute("data-raw");
    let user = match raw {
        Some(v) => v,
        None => dom::qs_in(&el, ".ub")
            .map(|ub| dom::get_text(&ub))
            .unwrap_or_default(),
    };
    let user = user.trim().to_string();
    let user = if user.is_empty() {
        crate::i18n::t("tnav_noq")
    } else {
        user
    };
    let mut asst = String::new();
    if let Some(a) = it.a.clone() {
        let ab = dom::qs_in(&a, ".ab");
        asst = ab
            .map(|x| dom::get_text(&x).trim().to_string())
            .unwrap_or_default();
        if asst.is_empty() {
            let running = dom::qs_in(&a, ".wktop.on").is_some();
            asst = crate::i18n::t(if running { "tnav_run" } else { "tnav_empty" });
        }
    }
    if asst.is_empty() {
        asst = crate::i18n::t("tnav_empty");
    }
    (user, asst)
}

pub fn tnav_card(i: i32, open: bool) {
    let Some(card) = dom::by_id("tnav-card") else { return };
    let rail = dom::by_id("tnav-rail");
    let b = rail
        .as_ref()
        .and_then(|r| dom::children(r).get(i as usize).cloned());
    if !open || b.is_none() {
        dom::rm_cls(&card, "on");
        return;
    }
    let b = b.unwrap();
    let (user, asst) = tnav_preview(i as usize);
    if let Some(u) = dom::qs_in(&card, ".tnu") {
        dom::text(&u, &user.chars().take(220).collect::<String>());
    }
    if let Some(a) = dom::qs_in(&card, ".tna") {
        dom::text(&a, &asst.chars().take(320).collect::<String>());
    }
    dom::add_cls(&card, "on");
    let r = b.get_bounding_client_rect();
    let w_raw = prop_f64(&card, "offsetWidth");
    let h_raw = prop_f64(&card, "offsetHeight");
    let w = if w_raw > 0.0 { w_raw } else { 320.0 };
    let h = if h_raw > 0.0 { h_raw } else { 90.0 };
    let iw = dom::win()
        .inner_width()
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let ih = dom::win()
        .inner_height()
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let left = (r.right() + 10.0).min(iw - w - 8.0).max(8.0);
    let top = (r.top() + r.height() / 2.0 - h / 2.0)
        .min(ih - h - 8.0)
        .max(8.0);
    dom::style(&card, "left", &format!("{}px", left));
    dom::style(&card, "top", &format!("{}px", top));
}

/// 回填折叠快照（旧 `FOLD.items` / `FOLD.box.isConnected`）。session 模块调用。
pub fn set_fold(items: Vec<NavItem>, attached: bool) {
    set_fold_items(items);
    set_fold_attached(attached);
}

/// 丢弃折叠持有的快照（旧 `discardFold`）。session 模块调用。
pub fn clear_fold() {
    set_fold_items(Vec::new());
    set_fold_attached(false);
}

/// 会话渲染/流式追加/轮次折叠都会改 DOM：节流重建目录（每 400ms 至多一次）。
pub fn tnav_schedule() {
    if timer() != 0 {
        return;
    }
    let id = dom::set_timeout(400, || {
        set_timer(0);
        tnav_build();
    });
    set_timer(id);
}

fn scroll_to_turn(chat: &El, el: &El) {
    let top = (prop_f64(el, "offsetTop") - 16.0).max(0.0);
    let opts = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&opts, &JsValue::from_str("top"), &JsValue::from_f64(top));
    let _ = js_sys::Reflect::set(
        &opts,
        &JsValue::from_str("behavior"),
        &JsValue::from_str("smooth"),
    );
    let f = js_sys::Reflect::get(chat, &JsValue::from_str("scrollTo"))
        .ok()
        .and_then(|v| v.dyn_into::<js_sys::Function>().ok());
    if let Some(f) = f {
        let _ = f.call1(chat, &opts);
    }
}

fn observe_mutation(root: &El) {
    let cb = Closure::<dyn Fn(js_sys::Array, web_sys::MutationObserver)>::new(
        move |_records, _obs| tnav_schedule(),
    );
    let Ok(obs) = web_sys::MutationObserver::new(cb.as_ref().unchecked_ref::<js_sys::Function>())
    else {
        return;
    };
    let opts = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&opts, &JsValue::from_str("childList"), &JsValue::TRUE);
    let _ = js_sys::Reflect::set(&opts, &JsValue::from_str("subtree"), &JsValue::TRUE);
    let f = js_sys::Reflect::get(&obs, &JsValue::from_str("observe"))
        .ok()
        .and_then(|v| v.dyn_into::<js_sys::Function>().ok());
    if let Some(f) = f {
        let _ = f.call2(&obs, root, &opts);
    }
    cb.forget();
    std::mem::forget(obs);
}

fn observe_resize(root: &El) {
    let cb = Closure::<dyn Fn(js_sys::Array, web_sys::ResizeObserver)>::new(
        move |_entries, _obs| tnav_schedule(),
    );
    let Ok(obs) = web_sys::ResizeObserver::new(cb.as_ref().unchecked_ref::<js_sys::Function>())
    else {
        return;
    };
    let f = js_sys::Reflect::get(&obs, &JsValue::from_str("observe"))
        .ok()
        .and_then(|v| v.dyn_into::<js_sys::Function>().ok());
    if let Some(f) = f {
        let _ = f.call1(&obs, root);
    }
    cb.forget();
    std::mem::forget(obs);
}

/// 顶层接线：轨道事件、滚动监听、DOM/尺寸观察者。boot 按源码顺序调用。
pub fn init() {
    let Some(rail) = dom::by_id("tnav-rail") else { return };

    dom::on_event(&rail, "pointerover", move |ev: web_sys::Event| {
        let Some(t) = dom::target_el(&ev) else { return };
        let Some(b) = dom::closest(&t, ".tn") else { return };
        let i: i32 = dom::data(&b, "i").parse().unwrap_or(-1);
        if i == hover() {
            return;
        }
        set_hover(i);
        tnav_paint();
        tnav_card(i, true);
    });

    dom::on_event(&rail, "pointerleave", move |_ev: web_sys::Event| {
        set_hover(-1);
        tnav_paint();
        tnav_card(0, false);
    });

    dom::on_event(&rail, "click", move |ev: web_sys::Event| {
        let Some(t) = dom::target_el(&ev) else { return };
        let Some(b) = dom::closest(&t, ".tn") else { return };
        let i: i32 = dom::data(&b, "i").parse().unwrap_or(-1);
        let Some(it) = items().get(i as usize).cloned() else { return };
        crate::chat_run::set_stick(false);
        // 折叠轮次先展开再定位：detach 的节点 offsetTop 无意义，展开后同序号即原位。
        if it.folded && crate::session::expand_folded() {
            tnav_build();
            let el2 = items()
                .get(i as usize)
                .and_then(|x| x.el.clone());
            if let Some(el2) = el2 {
                if let Some(chat) = chat_el() {
                    scroll_to_turn(&chat, &el2);
                }
                return;
            }
        }
        if let Some(el) = it.el.clone() {
            if let Some(chat) = chat_el() {
                scroll_to_turn(&chat, &el);
            }
        }
    });

    // 滚动只读缓存里的顶位，不触发布局。
    if let Some(chat) = chat_el() {
        dom::on_event(&chat, "scroll", move |_ev: web_sys::Event| tnav_track());
    }

    if let Some(f) = feed() {
        observe_mutation(&f);
        observe_resize(&f);
    }
    if let Some(main) = dom::by_id("main") {
        observe_resize(&main);
    }
}
