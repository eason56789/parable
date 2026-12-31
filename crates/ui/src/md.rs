//! Markdown block / inline renderer + rich-inline (image-aware) inline writer.
//!
//! Port of legacy-js.txt 4520–4817 (`splitBlocks` / `mdInline` / `isTable` /
//! `tableCells` / `renderTable` / `renderList` / `renderCode` / `renderBlock` /
//! `renderBlockInner` / `renderBlocks` / `flash` / `numCode` / `paint`) and
//! 10443–10538 (`splitImages` / `mdImage` / `renderRichInline`).

use crate::dom::{self, El};
use crate::settings;
use crate::stream::{self, Ink};
use crate::util;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::rc::Rc;
use wasm_bindgen::JsCast;
use web_sys::{Element, HtmlImageElement};

// ------------------------------------------------------------------ inline

/// `mdInline(el, text, ink, noanim)` — render inline markup into `el`.
pub fn md_inline(el: &El, text: &str, ink: Option<Rc<Ink>>, noanim: bool) {
    let mut w = stream::mk_inline(el, ink, noanim);
    stream::iwrite(&mut w, text, None);
    stream::iflush(&mut w);
}

// ------------------------------------------------------------------ table

/// `tableCells(r)` — `| a | b |` / `a | b` -> ['a','b'], tolerant of trailing `|`.
pub fn table_cells(r: &str) -> Vec<String> {
    let mut s = r.trim();
    if s.starts_with('|') {
        s = &s[1..];
    }
    if s.ends_with('|') {
        s = &s[..s.len() - 1];
    }
    s.split('|').map(|c| c.trim().to_string()).collect()
}

fn table_sep_row(r: &str) -> bool {
    // TABLE_SEP = /^\|?[\s:|-]*-[\s:|-]*\|[\s:|-]*$/
    let t = r.trim();
    let mut body = t;
    if body.starts_with('|') {
        body = &body[1..];
    }
    let has_dash = body.contains('-');
    if !has_dash {
        return false;
    }
    let mut parts = body.split('|');
    let head = parts.next().unwrap_or("");
    let tail = parts.next_back().unwrap_or("");
    let ok_chars = |c: char| c == '-' || c == ':' || c == ' ' || c == '|';
    head.chars().all(ok_chars) && tail.chars().all(ok_chars)
}

/// `isTable(text)` — tolerant table detection, including still-streaming tables.
pub fn is_table(text: &str) -> bool {
    let ls: Vec<&str> = text.split('\n').map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
    if ls.len() < 2 {
        return false;
    }
    let pipey = ls.iter().filter(|l| l.starts_with('|')).count();
    let has_sep = ls.iter().any(|l| table_sep_row(l) && l.contains('-'));
    if has_sep {
        return pipey >= 2;
    }
    pipey >= 3 && (pipey as f64 / ls.len() as f64) >= 0.75
}

/// `renderTable(host, text)`.
pub fn render_table(host: &El, text: &str) {
    let rows: Vec<&str> = text.split('\n').map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
    let tbl = dom::create("table");
    let thead = dom::create("thead");
    let tbody = dom::create("tbody");
    let mut seen_data = false;
    for (i, r) in rows.iter().enumerate() {
        if table_sep_row(r) && r.contains('-') {
            continue;
        }
        let tr = dom::create("tr");
        let next_sep = rows.get(i + 1).map(|n| table_sep_row(n)).unwrap_or(false);
        let is_head = !seen_data && (i == 0 || rows.get(i + 1).is_none() || next_sep);
        for c in table_cells(r) {
            let cell = dom::create(if is_head { "th" } else { "td" });
            md_inline(&cell, &c, None, true);
            append_child(&tr, &cell);
        }
        append_child(if is_head { &thead } else { &tbody }, &tr);
        if !is_head {
            seen_data = true;
        }
    }
    append_child(&tbl, &thead);
    append_child(&tbl, &tbody);
    let wrap = dom::create("div");
    dom::add_cls(&wrap, "tblw");
    append_child(&wrap, &tbl);
    append_child(host, &wrap);
}

// ------------------------------------------------------------------ list

/// `renderList(host, text, ordered, ink, noanim)`.
pub fn render_list(host: &El, text: &str, ordered: bool, ink: Option<Rc<Ink>>, noanim: bool) {
    let el = dom::create(if ordered { "ol" } else { "ul" });
    for line in text.split('\n') {
        let m = list_prefix(line, ordered);
        let li = dom::create("li");
        let body = match m {
            Some(p) => line[p..].to_string(),
            None => line.trim().to_string(),
        };
        md_inline(&li, &body, ink.clone(), noanim);
        append_child(&el, &li);
    }
    append_child(host, &el);
}

fn list_prefix(line: &str, ordered: bool) -> Option<usize> {
    let t = line.trim_start_matches(|c: char| c == ' ' || c == '\t');
    if ordered {
        let digits = t.chars().take_while(|c| c.is_ascii_digit()).count();
        if digits == 0 {
            return None;
        }
        let rest = &t[digits..];
        let sep = rest.chars().next();
        if sep == Some('.') || sep == Some(')') {
            return Some(line.len() - t.len() + digits + 1);
        }
        None
    } else {
        let mut it = t.chars();
        match it.next() {
            Some('-') | Some('*') | Some('+') => Some(line.len() - t.len() + 1),
            _ => None,
        }
    }
}

// ------------------------------------------------------------------ code

/// `renderCode(host, text)`.
pub fn render_code(host: &El, text: &str) {
    let body = code_body(text);
    let d = dom::create("div");
    dom::add_cls(&d, "cb");
    let hd = dom::create("div");
    dom::add_cls(&hd, "ch2");
    let lang = code_lang(text);
    let copy = crate::i18n::t("copy");
    let wrap = crate::i18n::t("wrap");
    dom::html(
        &hd,
        &format!(
            r#"<span>{}</span><span class="cbh"><button class="cp" data-cp>{copy}</button><button class="cp" data-wr>{wrap}</button></span>"#,
            util::esc(&lang)
        ),
    );
    let pre = dom::create("pre");
    let s = settings::s();
    if s.code_wrap {
        dom::add_cls(&pre, "wrapit");
    }
    append_child(&d, &hd);
    append_child(&d, &pre);
    append_child(host, &d);

    let body2 = body.clone();
    let cp = hd.query_selector("[data-cp]").ok().flatten();
    if let Some(btn) = cp {
        let btn2 = btn.clone();
        dom::on_click(&btn, move |_ev| {
            let body = body2.clone();
            let b2 = btn2.clone();
            crate::api::spawn(async move {
                let ok = crate::chat_run::copy_text(&body, true).await;
                if ok {
                    stream::flash(&b2);
                }
            });
        });
    }
    let wr = hd.query_selector("[data-wr]").ok().flatten();
    if let Some(btn) = wr {
        let pre2 = pre.clone();
        dom::on_click0(&btn, move || {
            let on = dom::has_cls(&pre2, "wrapit");
            dom::cls(&pre2, "wrapit", !on);
        });
    }
    dom::text(&pre, &body);
    if settings::s().code_line_numbers {
        stream::num_code(&pre);
    }
}

fn code_body(text: &str) -> String {
    let mut out = text.to_string();
    if let Some(idx) = out.find("```") {
        let line_end = out[idx..].find('\n').map(|p| idx + p + 1).unwrap_or(out.len());
        out = out[line_end..].to_string();
    }
    out = out.trim_end_matches('`').trim_end_matches('\n').to_string();
    out
}

fn code_lang(text: &str) -> String {
    let head = text.split('\n').next().unwrap_or("");
    let t = head.trim_start_matches(|c: char| c == ' ' || c == '\t' || c == '`');
    let lang = t.trim_start_matches('`').trim();
    if lang.is_empty() {
        "code".to_string()
    } else {
        lang.to_string()
    }
}

// ------------------------------------------------------------------ blocks

fn fence_line(line: &str) -> bool {
    line.trim_start_matches(&[' ', '\t'][..]).starts_with("```")
}
fn is_ul(line: &str) -> bool {
    let t = line.trim_start_matches(|c: char| c == ' ' || c == '\t');
    matches!(t.chars().next(), Some('-') | Some('*') | Some('+')) && t.chars().nth(1) == Some(' ')
}
fn is_ol(line: &str) -> bool {
    let t = line.trim_start_matches(|c: char| c == ' ' || c == '\t');
    let digits = t.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 {
        return false;
    }
    matches!(t[digits..].chars().next(), Some('.') | Some(')'))
}
fn is_quote(line: &str) -> bool {
    let mut it = line.chars();
    it.next() == Some('>') && it.next().map(|c| c == ' ').unwrap_or(true)
}
fn is_hr(line: &str) -> bool {
    let t = line.trim();
    let dashes = t.chars().all(|c| c == '-') && t.len() >= 3;
    let stars = t.chars().all(|c| c == '*') && t.len() >= 3;
    let us = t.chars().all(|c| c == '_') && t.len() >= 3;
    dashes || stars || us
}

/// `renderBlock(host, text, ink, noanim)`.
pub fn render_block(host: &El, text: &str, ink: Option<Rc<Ink>>, noanim: bool) {
    let t0 = text.trim_matches('\n').to_string();
    if t0.trim().is_empty() {
        return;
    }
    // 整段就是一组本地文件链接：直接渲染成交付卡片网格。
    let pure = crate::tools_ui::pf_block_cards(&t0);
    if let Some(files) = pure {
        append_child(host, &crate::tools_ui::pf_card_grid(&files));
        return;
    }
    let before = dom::children(host).len();
    render_block_inner(host, &t0, ink, noanim);

    // 混合正文兜底：扫描本块新增子节点里的 a.pffile，去重后补挂卡片网格。
    let added: Vec<Element> = dom::children(host).into_iter().skip(before).collect();
    let mut seen: HashSet<String> = HashSet::new();
    let mut files: Vec<Value> = Vec::new();
    for n in added {
        for a in dom::qsa_in(&n, "a.pffile") {
            if dom::data(&a, "pfc") == "1" {
                continue;
            }
            let key = {
                let abs = dom::data(&a, "abs");
                let rel = dom::data(&a, "rel");
                let name = dom::data(&a, "name");
                if !abs.is_empty() {
                    abs
                } else if !rel.is_empty() {
                    rel
                } else {
                    name
                }
            };
            if key.is_empty() || seen.contains(&key) {
                continue;
            }
            seen.insert(key.clone());
            dom::set_data(&a, "pfc", "1");
            let rel = dom::data(&a, "rel");
            let abs = dom::data(&a, "abs");
            let root = dom::data(&a, "root");
            let name = dom::data(&a, "name");
            let label = dom::data(&a, "label");
            let title = dom::data(&a, "title");
            let mut f = json!({
                "rel": rel,
                "abs": abs,
                "root": root,
                "name": name,
                "previewable": crate::tools_ui::pf_can_preview(&name),
                "label": label,
                "title": title,
            });
            let desc = crate::tools_ui::pf_desc(&f, &label, &title);
            f["desc"] = Value::String(desc);
            files.push(f);
        }
    }
    if !files.is_empty() {
        append_child(host, &crate::tools_ui::pf_card_grid(&files));
    }
}

/// `renderBlockInner(host, text, ink, noanim)`.
pub fn render_block_inner(host: &El, text: &str, ink: Option<Rc<Ink>>, noanim: bool) {
    let t0 = text.trim_matches('\n').to_string();
    if t0.trim().is_empty() {
        return;
    }
    if t0.starts_with("```") {
        let lns: Vec<&str> = t0.split('\n').collect();
        let mut close: Option<usize> = None;
        for k in 1..lns.len() {
            if fence_line(lns[k]) {
                close = Some(k);
                break;
            }
        }
        if let Some(close) = close {
            if close < lns.len() - 1 {
                render_code(host, &lns[0..=close].join("\n"));
                render_block(host, &lns[close + 1..].join("\n"), ink, noanim);
                return;
            }
        }
        render_code(host, &t0);
        return;
    }
    if is_table(&t0) {
        render_table(host, &t0);
        return;
    }

    let lines: Vec<&str> = t0.split('\n').collect();

    // A leading heading line splits off on its own.
    if let Some(h) = heading_parts(lines[0]) {
        let n = h.0;
        let el = dom::create(&format!("h{}", n.min(4)));
        md_inline(&el, &h.1, ink.clone(), noanim);
        append_child(host, &el);
        let rest = lines[1..].join("\n");
        if !rest.trim().is_empty() {
            render_block(host, &rest, ink, noanim);
        }
        return;
    }

    let mut i = 0usize;
    while i < lines.len() {
        let ul = is_ul(lines[i]);
        let ol = is_ol(lines[i]);
        if ul || ol {
            let mut grp: Vec<&str> = Vec::new();
            while i < lines.len() && (if ul { is_ul(lines[i]) } else { is_ol(lines[i]) }) {
                grp.push(lines[i]);
                i += 1;
            }
            render_list(host, &grp.join("\n"), !ul, ink.clone(), noanim);
            continue;
        }
        if is_quote(lines[i]) {
            let mut grp: Vec<&str> = Vec::new();
            while i < lines.len() && is_quote(lines[i]) {
                grp.push(lines[i].trim_start_matches('>').trim_start_matches(' '));
                i += 1;
            }
            let bq = dom::create("blockquote");
            md_inline(&bq, &grp.join("\n"), ink.clone(), noanim);
            append_child(host, &bq);
            continue;
        }
        if is_hr(lines[i]) {
            append_child(host, &dom::create("hr"));
            i += 1;
            continue;
        }
        if fence_line(lines[i]) {
            let mut grp: Vec<&str> = Vec::new();
            grp.push(lines[i]);
            i += 1;
            while i < lines.len() {
                let l = lines[i];
                grp.push(l);
                i += 1;
                if fence_line(l) {
                    break;
                }
            }
            render_code(host, &grp.join("\n"));
            continue;
        }
        // 表格出现在块中间：按行再判一次。
        if lines[i].trim().starts_with('|') {
            let mut grp: Vec<&str> = Vec::new();
            while i < lines.len() && (lines[i].trim().starts_with('|') || lines[i].trim().is_empty()) {
                grp.push(lines[i]);
                i += 1;
            }
            let tbl_text = grp.join("\n").trim().to_string();
            if is_table(&tbl_text) {
                render_table(host, &tbl_text);
                continue;
            }
            let p = dom::create("p");
            md_inline(&p, &tbl_text, ink.clone(), noanim);
            append_child(host, &p);
            continue;
        }
        // Prose run (stops at list / quote / hr / fence openers).
        let mut grp: Vec<&str> = Vec::new();
        while i < lines.len()
            && !is_ul(lines[i])
            && !is_ol(lines[i])
            && !is_quote(lines[i])
            && !fence_line(lines[i])
            && !is_hr(lines[i])
        {
            grp.push(lines[i]);
            i += 1;
        }
        let p = dom::create("p");
        render_rich_inline(&p, &grp.join("\n"), ink.clone(), noanim);
        append_child(host, &p);
    }
}

fn heading_parts(line: &str) -> Option<(usize, String)> {
    let mut n = 0usize;
    let mut it = line.chars();
    while it.clone().next() == Some('#') {
        n += 1;
        it.next();
    }
    if n < 1 || n > 6 {
        return None;
    }
    if it.next() != Some(' ') {
        return None;
    }
    Some((n, line[n + 1..].to_string()))
}

/// `renderBlocks(host, text)` — render a whole markdown document into `host`.
pub fn render_blocks(host: &El, text: &str) {
    let text = text.trim_end_matches(|c: char| c.is_whitespace()).to_string();
    for b in stream::split_blocks(&text) {
        render_block(host, &b, Some(Ink::new()), true);
    }
}

// ------------------------------------------------------------------ images

/// One segment produced by `splitImages`: either plain text or an image.
pub struct ImgSeg {
    pub text: Option<String>,
    pub alt: String,
    pub src: String,
    pub title: String,
}

/// `splitImages(text)` — split markdown on `![alt](src "title")` occurrences.
pub fn split_images(text: &str) -> Vec<ImgSeg> {
    let mut out: Vec<ImgSeg> = Vec::new();
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut last = 0usize;
    let mut k = 0usize;
    while k < chars.len() {
        if chars[k].1 == '!' && k + 1 < chars.len() && chars[k + 1].1 == '[' {
            let start = chars[k].0;
            let Some(close_b) = chars[k + 2..].iter().position(|(_, c)| *c == ']') else {
                break;
            };
            let alt_start = chars[k + 2].0;
            let alt_end = chars[k + 2 + close_b].0;
            let after_b = k + 2 + close_b;
            if after_b >= chars.len() || chars[after_b].1 != '(' {
                k += 1;
                continue;
            }
            let mut p = after_b + 1;
            while p < chars.len() && chars[p].1.is_whitespace() {
                p += 1;
            }
            if p < chars.len() && chars[p].1 == '<' {
                p += 1;
            }
            let src_start = chars[p].0;
            let mut src_end = p;
            while src_end < chars.len() {
                let c = chars[src_end].1;
                if c == ')' || c.is_whitespace() || c == '>' {
                    break;
                }
                src_end += 1;
            }
            let src_end_off = chars[src_end].0;
            let mut rest = src_end;
            if rest < chars.len() && chars[rest].1 == '>' {
                rest += 1;
            }
            while rest < chars.len() && chars[rest].1.is_whitespace() {
                rest += 1;
            }
            let mut title = String::new();
            if rest < chars.len() && chars[rest].1 == '"' {
                let q0 = rest + 1;
                if let Some(q1) = chars[q0..].iter().position(|(_, c)| *c == '"') {
                    title = text[chars[q0].0..chars[q0 + q1].0].to_string();
                    rest = q0 + q1 + 1;
                }
            }
            while rest < chars.len() && chars[rest].1.is_whitespace() {
                rest += 1;
            }
            if rest >= chars.len() || chars[rest].1 != ')' {
                k += 1;
                continue;
            }
            let end = chars[rest].0 + 1;
            let alt = text[alt_start..alt_end].to_string();
            let src = text[src_start..src_end_off].trim_matches('>').to_string();
            if last < start {
                out.push(ImgSeg {
                    text: Some(text[last..start].to_string()),
                    alt: String::new(),
                    src: String::new(),
                    title: String::new(),
                });
            }
            out.push(ImgSeg { text: None, alt, src, title });
            last = end;
            k = rest + 1;
            continue;
        }
        k += 1;
    }
    if last < text.len() {
        out.push(ImgSeg {
            text: Some(text[last..].to_string()),
            alt: String::new(),
            src: String::new(),
            title: String::new(),
        });
    }
    out
}

/// `mdImage(host, alt, src, title, group)` — one markdown image in a skeleton wrapper.
pub fn md_image(host: &El, alt: &str, src: &str, title: &str, group: &[Value]) {
    let w = dom::create("span");
    dom::add_cls(&w, "mdimgw");
    dom::add_cls(&w, "loading");
    let im: HtmlImageElement = dom::doc()
        .create_element("img")
        .expect("img")
        .unchecked_into::<HtmlImageElement>();
    im.set_alt(alt);
    if !title.is_empty() {
        dom::attr(&im, "title", title);
    }
    im.set_decoding("async");
    let w2 = w.clone();
    let im2 = im.clone();
    dom::on_event(&im, "load", move |_ev| {
        dom::rm_cls(&w2, "loading");
        let nw = im2.natural_width();
        if nw > 0 && nw < 160 {
            dom::style(&im2, "max-width", &format!("{nw}px"));
        }
    });
    let fallback = {
        let host2 = host.clone();
        let alt2 = alt.to_string();
        let src2 = src.to_string();
        let w2f = w.clone();
        move || {
            dom::rm_cls(&w2f, "loading");
            dom::remove(&w2f);
            let a = dom::create("a");
            dom::add_cls(&a, "mdimglink");
            dom::attr(&a, "href", "#");
            dom::text(&a, &if alt2.is_empty() { &src2 } else { &alt2 });
            let src3 = src2.clone();
            dom::on_click(&a, move |ev| {
                dom::prevent(&ev);
                crate::sp_core::open_external(&src3);
            });
            append_child(&host2, &a);
        }
    };
    let im3 = im.clone();
    let w3 = w.clone();
    dom::on_event(&im, "error", move |_ev| fallback());
    let idx = group.iter().position(|g| util::vstr(g, "src") == src);
    let group2 = group.to_vec();
    let src4 = src.to_string();
    dom::on_click(&im, move |_ev| {
        crate::image::open_image(group2.clone(), idx.unwrap_or(0));
        let _ = src4;
    });
    append_child(&w, &im);
    append_child(host, &w);

    // 同 ivRender：先 fetch 成 blob URL 再赋 src（鉴权头带不了）。
    let w4 = w.clone();
    let im4 = im.clone();
    let src5 = src.to_string();
    let host2 = host.clone();
    let alt2 = alt.to_string();
    crate::api::spawn(async move {
        match crate::image::img_load(&src5).await {
            Ok(u) => {
                if w4.is_connected() {
                    im4.set_src(&u);
                }
            }
            Err(_) => {
                // 与 onerror 同路径：去掉骨架，退化成可点链接文本。
                dom::rm_cls(&w4, "loading");
                dom::remove(&w4);
                let a = dom::create("a");
                dom::add_cls(&a, "mdimglink");
                dom::attr(&a, "href", "#");
                dom::text(&a, &if alt2.is_empty() { &src5 } else { &alt2 });
                let src6 = src5.clone();
                dom::on_click(&a, move |ev| {
                    dom::prevent(&ev);
                    crate::sp_core::open_external(&src6);
                });
                append_child(&host2, &a);
            }
        }
    });
}

/// `renderRichInline(host, text, ink, noanim)` — image-aware inline render.
pub fn render_rich_inline(host: &El, text: &str, ink: Option<Rc<Ink>>, noanim: bool) {
    let segs = split_images(text);
    if segs.len() == 1 && segs[0].text.is_some() {
        md_inline(host, text, ink, noanim);
        return;
    }
    let group: Vec<Value> = segs
        .iter()
        .filter(|s| !s.src.is_empty())
        .map(|s| {
            let rel = crate::image::img_workspace_path(&s.src);
            let base_name = rel
                .split(|c: char| c == '?' || c == '#')
                .next()
                .unwrap_or("")
                .rsplit('/')
                .next()
                .unwrap_or("")
                .to_string();
            let decoded = js_sys::decode_uri_component(&base_name)
                .map(|j| j.as_string().unwrap_or_default())
                .unwrap_or_default();
            let name = if !s.alt.trim().is_empty() {
                s.alt.trim().to_string()
            } else if !decoded.is_empty() {
                decoded
            } else {
                "image".to_string()
            };
            let path = if rel.is_empty() {
                String::new()
            } else {
                crate::workspace::r2_abs_path(&rel)
            };
            json!({ "src": s.src, "name": name, "path": path, "size": 0 })
        })
        .collect();
    for s in segs {
        if let Some(t) = s.text {
            if !t.trim().is_empty() {
                let sp = dom::create("span");
                md_inline(&sp, &t, ink.clone(), noanim);
                append_child(host, &sp);
            }
            continue;
        }
        md_image(host, &s.alt, &s.src, &s.title, &group);
    }
}

// ------------------------------------------------------------------ helpers

fn append_child(parent: &Element, child: &Element) {
    dom::append(parent, child);
}

/// Module init (legacy top-level statements owned by this module).
pub fn init() {}
