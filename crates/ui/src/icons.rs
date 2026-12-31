//! Icon set (`IC` map + `ic(name)` + `[data-ic]` hydration), ported from the legacy JS.

use wasm_bindgen::JsCast;
use web_sys::Element;

#[path = "icons_data.rs"]
mod icons_data;

/// `ic(name)` — the `<svg>` markup for an icon.
pub fn ic(name: &str) -> String {
    let parts = icons_data::IC_PARTS
        .iter()
        .find(|(k, _)| *k == name)
        .map(|(_, v)| *v)
        .unwrap_or(icons_data::IC_PARTS[0].1);
    format!(
        r#"<svg viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">{parts}</svg>"#
    )
}

/// Replace every `[data-ic]` descendant of `root` (including `root` itself) with its SVG.
pub fn hydrate_icons(root: &Element) {
    hydrate_one(root);
    if let Ok(list) = root.query_selector_all("[data-ic]") {
        for i in 0..list.length() {
            if let Some(n) = list.item(i) {
                if let Ok(e) = n.dyn_into::<Element>() {
                    hydrate_one(&e);
                }
            }
        }
    }
}
fn hydrate_one(e: &Element) {
    if let Some(name) = e.get_attribute("data-ic") {
        e.set_inner_html(&ic(&name));
    }
}

/// Replace every `[data-ic]` in the whole document (boot-time `document.querySelectorAll('[data-ic]')`).
pub fn hydrate_all() {
    if let Some(root) = crate::dom::root_el().into() {
        hydrate_icons(&root);
    }
}

/// `thinkHeadHTML(title)` — header row for a reasoning block.
pub fn think_head_html(title: &str) -> String {
    format!(
        r#"<button class="thh"><span class="tico">{}</span>{}<span class="thchev">{}</span></button>"#,
        ic("atom"),
        title,
        ic("chev")
    )
}