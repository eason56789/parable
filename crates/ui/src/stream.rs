//! Streaming writer + inline-writer state machine.
//!
//! Port of legacy-js.txt 3877–4517 (`inline` / `mkInline` / `iwrite` / `iflush` /
//! `mkStream` / `scanBoundary` / `swrite` / `scheduleRebuild` / `codeText` /
//! `streamCode` / `commitBlock` / `rebuildBlock` / `sflush` / `classifyBlock` /
//! `blankBoundary` / `splitBlocks` / `mdInline`) plus 4800–4815 (`flash` / `numCode` /
//! `paint`) and the greeting animation (`greetAnim`).

use crate::dom::{self, El};
use crate::settings;
use crate::tools_ui::PfFile;
use crate::util;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use wasm_bindgen::JsCast;
use web_sys::{Element, Node, Text};

// ------------------------------------------------------------------ constants

/// 单个块最多给多少字符加逐字入场动画 (`ANIM_BUDGET`).
const ANIM_BUDGET: i32 = 900;
/// 非散文块（列表/表格）整块重渲的最小间隔（ms）(`REBUILD_MS`).
const REBUILD_MS: i32 = 120;

// 全局性能降级开关 (`PERF.slow`). Legacy `PERF = { slow: false, turn: 0 }`;
// `turn` is never read, kept out.
crate::gcell!(perf_slow: bool = false);

// ------------------------------------------------------------------ shared types

/// `{ stop: false }` race token passed to the async `inline()` writer.
#[derive(Default)]
pub struct Sig {
    pub stop: Cell<bool>,
}
impl Sig {
    pub fn new() -> Rc<Sig> {
        Rc::new(Sig { stop: Cell::new(false) })
    }
}

/// Shared stagger counter `{ n: 0 }` for a whole batch render (list / table / commit).
pub struct Ink {
    pub n: Cell<u32>,
}
impl Ink {
    pub fn new() -> Rc<Ink> {
        Rc::new(Ink { n: Cell::new(0) })
    }
}

// ------------------------------------------------------------------ inline writer

/// Incremental *inline* writer state (`mkInline(host, ink, noanim)`).
pub struct InlineWriter {
    pub host: El,
    pub cur: El,
    pub ih: El,
    pub inl: Option<El>,
    pub word: Option<El>,
    pub pend: String,
    pub ink: Option<Rc<Ink>>,
    pub noanim: bool,
    /// linkState: None | Some("label") | Some("url")
    pub link_state: Option<String>,
    pub link_label: String,
    pub link_url: String,
    pub anim_left: Option<i32>,
}

fn mk_anchor(label: &str, href: &str) -> El {
    let a = dom::create("a");
    dom::attr(&a, "href", href);
    dom::text(&a, label);
    dom::attr(&a, "rel", "noopener");
    a
}

/// Local file anchor (`a.pffile`). `f` is the JSON returned by `pfLocalLink`.
fn mk_pffile(label: &str, href: &str, f: &PfFile) -> El {
    let a = dom::create("a");
    dom::add_cls(&a, "pffile");
    dom::attr(&a, "href", href);
    dom::attr(&a, "data-pffile", "1");
    dom::attr(&a, "data-rel", &f.rel);
    dom::attr(&a, "data-abs", &f.abs);
    dom::attr(&a, "data-root", &f.root);
    dom::attr(&a, "data-name", &f.name);
    dom::attr(&a, "data-label", label);
    if !f.title.is_empty() {
        dom::attr(&a, "data-title", &f.title);
    }
    dom::text(&a, label);
    a
}

fn tr_delay(n: u32, tr_step: i32) -> i32 {
    let n = n as i32;
    (n.max(0) * tr_step).min(900)
}

impl InlineWriter {
    fn in_code(&self) -> bool {
        matches!(&self.inl, Some(e) if e.tag_name() == "CODE")
    }

    fn append_node(&mut self, node: El) {
        if self.inl.is_some() {
            self.cur = self.ih.clone();
            self.inl = None;
        }
        append_child(&self.ih, &node);
        self.cur = self.ih.clone();
        self.word = None;
    }

    /// `mk(ch)`: animation budget exhausted -> coalesced text node; else a `.c` span.
    fn mk(&mut self, ch: &str, an: bool, char_style: &str, tr_step: i32, chunk_idx: &mut u32) -> El {
        if !an || self.anim_left.map(|l| l <= 0).unwrap_or(false) {
            return text_coalesce(&self.cur, ch);
        }
        if let Some(l) = self.anim_left.as_mut() {
            *l -= 1;
        }
        let e = dom::create("span");
        dom::add_cls(&e, "c");
        dom::text(&e, ch);
        if let Some(ink) = &self.ink {
            let n = ink.n.get();
            ink.n.set(n + 1);
            if char_style == "rise" {
                let d = tr_delay(n, tr_step);
                if d > 0 {
                    dom::style(&e, "animation-delay", &format!("{d}ms"));
                }
            } else {
                dom::style(&e, "animation-delay", &format!("{}ms", (n * 7).min(420)));
            }
        } else if char_style == "rise" {
            let d = tr_delay(*chunk_idx, tr_step);
            *chunk_idx += 1;
            if d > 0 {
                dom::style(&e, "animation-delay", &format!("{d}ms"));
            }
        }
        e
    }
}

/// `mkInline(host, ink, noanim)`.
pub fn mk_inline(host: &El, ink: Option<Rc<Ink>>, noanim: bool) -> InlineWriter {
    InlineWriter {
        host: host.clone(),
        cur: host.clone(),
        ih: host.clone(),
        inl: None,
        word: None,
        pend: String::new(),
        ink,
        noanim,
        link_state: None,
        link_label: String::new(),
        link_url: String::new(),
        anim_left: None,
    }
}

/// `/[\s　-〿＀-￯]/` — whitespace or CJK / fullwidth punctuation.
fn is_fullwidth_or_ws(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch as u32, 0x3000..=0x303F | 0xFF00..=0xFFEF)
}

fn http_link(href: &str) -> bool {
    let h = href.to_ascii_lowercase();
    h.starts_with("http://") || h.starts_with("https://")
}

/// `iwrite(st, text, sig)` — feed a chunk into the incremental inline writer.
pub fn iwrite(st: &mut InlineWriter, text: &str, sig: Option<&Sig>) {
    let s = format!("{}{}", st.pend, text);
    st.pend = String::new();

    let (an, char_style, tr_step) = crate::settings::with(|s0| {
        let an = s0.stream && !s0.anim_off && !st.noanim && !perf_slow();
        let char_style = if s0.char_anim == "blur" { "blur" } else { "rise" };
        let tr_step = ((s0.tr_stagger / (if s0.anim == 0.0 { 1.0 } else { s0.anim })).round() as i32).max(0);
        (an, char_style, tr_step)
    });

    let units = s.encode_utf16().collect::<Vec<u16>>();
    let mut i = 0usize;
    let mut chunk_idx: u32 = 0;

    while i < units.len() {
        if sig.map(|sg| sg.stop.get()).unwrap_or(false) {
            break;
        }
        // ── link state machine: label ──────────────────────────────────
        if st.link_state.as_deref() == Some("label") {
            let ch = u16_char(units[i]);
            if st.in_code() {
                for c in format!("[{}{}", st.link_label, ch).chars() {
                    let node = st.mk(&c.to_string(), an, char_style, tr_step, &mut chunk_idx);
                    append_child(&st.cur, &node);
                }
                st.link_state = None;
                st.link_label = String::new();
                st.link_url = String::new();
                i += 1;
                continue;
            }
            if ch == ']' {
                st.link_state = Some("url".to_string());
                st.link_url = String::new();
                i += 1;
                continue;
            }
            if ch == '[' || ch == '\n' {
                for c in format!("[{}{}", st.link_label, ch).chars() {
                    let node = st.mk(&c.to_string(), an, char_style, tr_step, &mut chunk_idx);
                    append_child(&st.cur, &node);
                }
                st.link_state = None;
                st.link_label = String::new();
                st.link_url = String::new();
                i += 1;
                continue;
            }
            st.link_label.push(ch);
            i += 1;
            continue;
        }
        if st.link_state.as_deref() == Some("url") {
            let ch = u16_char(units[i]);
            if st.in_code() {
                for c in format!("[{}]{}{}", st.link_label, st.link_url, ch).chars() {
                    let node = st.mk(&c.to_string(), an, char_style, tr_step, &mut chunk_idx);
                    append_child(&st.cur, &node);
                }
                st.link_state = None;
                st.link_label = String::new();
                st.link_url = String::new();
                i += 1;
                continue;
            }
            if st.link_url.is_empty() {
                if ch == '(' {
                    st.link_url = "(".to_string();
                    i += 1;
                    continue;
                }
                for c in format!("[{}]{}", st.link_label, ch).chars() {
                    let node = st.mk(&c.to_string(), an, char_style, tr_step, &mut chunk_idx);
                    append_child(&st.cur, &node);
                }
                st.link_state = None;
                st.link_label = String::new();
                st.link_url = String::new();
                i += 1;
                continue;
            }
            if ch == ')' {
                let raw_tgt = st.link_url.trim_start_matches('(').trim().to_string();
                let (href, title) = crate::tools_ui::parse_md_link_target(&raw_tgt);
                let label = if st.link_label.is_empty() { href.clone() } else { st.link_label.clone() };
                let loc = crate::tools_ui::pf_local_link(&href);
                match loc {
                    Some(mut f) => {
                        f.title = title;
                        f.label = label.clone();
                        st.append_node(mk_pffile(&label, &href, &f));
                    }
                    None if http_link(&href) => st.append_node(mk_anchor(&label, &href)),
                    None => {
                        for c in format!("[{}]({})", label, raw_tgt).chars() {
                            let node = st.mk(&c.to_string(), an, char_style, tr_step, &mut chunk_idx);
                            append_child(&st.cur, &node);
                        }
                    }
                }
                st.link_state = None;
                st.link_label = String::new();
                st.link_url = String::new();
                i += 1;
                continue;
            }
            if ch == '\n' {
                for c in format!("[{}]{}\n", st.link_label, st.link_url).chars() {
                    let node = st.mk(&c.to_string(), an, char_style, tr_step, &mut chunk_idx);
                    append_child(&st.cur, &node);
                }
                st.link_state = None;
                st.link_label = String::new();
                st.link_url = String::new();
                i += 1;
                continue;
            }
            st.link_url.push(ch);
            i += 1;
            continue;
        }

        // surrogate pair: emit one codepoint as a single char
        let scc = units[i];
        if (0xD800..=0xDBFF).contains(&scc) && i + 1 < units.len() {
            let slc = units[i + 1];
            if (0xDC00..=0xDFFF).contains(&slc) {
                let cp = pair_str(scc, slc);
                i += 2;
                let cp_char = cp.chars().next().unwrap_or('\u{FFFD}');
                if !an || is_fullwidth_or_ws(cp_char) {
                    st.word = None;
                    let node = st.mk(&cp, an, char_style, tr_step, &mut chunk_idx);
                    append_child(&st.cur, &node);
                } else {
                    let word = take_word(&st.cur, &mut st.word);
                    let node = st.mk(&cp, an, char_style, tr_step, &mut chunk_idx);
                    append_child(&word, &node);
                }
                follow();
                continue;
            }
        }

        if scc == b'[' as u16 && !st.in_code() {
            st.link_state = Some("label".to_string());
            st.link_label = String::new();
            i += 1;
            continue;
        }
        let is_bold = i + 1 < units.len() && units[i] == b'*' as u16 && units[i + 1] == b'*' as u16;
        let is_code = scc == b'`' as u16;
        // A marker may straddle two chunks: hold a lone trailing `*` / backtick.
        if (scc == b'*' as u16 || scc == b'`' as u16) && i == units.len() - 1 {
            st.pend = u16_char(scc).to_string();
            break;
        }
        if is_bold || is_code {
            let tag = if is_bold { "strong" } else { "code" };
            let close = match &st.inl {
                Some(e) => e.tag_name().to_lowercase() == tag,
                None => false,
            };
            if close {
                st.cur = st.ih.clone();
                st.inl = None;
            } else {
                let el = dom::create(tag);
                append_child(&st.ih, &el);
                st.inl = Some(el.clone());
                st.cur = el;
            }
            if is_bold {
                i += 1;
            }
            st.word = None;
            i += 1;
            continue;
        }
        let ch = u16_char(scc);
        if ch == '\n' {
            if st.inl.is_some() {
                st.cur = st.ih.clone();
                st.inl = None;
            }
            let br = dom::create("br");
            append_child(&st.cur, &br);
            st.word = None;
            i += 1;
            continue;
        }
        if !an || is_fullwidth_or_ws(ch) {
            st.word = None;
            let node = st.mk(&ch.to_string(), an, char_style, tr_step, &mut chunk_idx);
            append_child(&st.cur, &node);
        } else {
            let word = take_word(&st.cur, &mut st.word);
            let node = st.mk(&ch.to_string(), an, char_style, tr_step, &mut chunk_idx);
            append_child(&word, &node);
        }
        if !ch.is_whitespace() {
            follow();
        }
        i += 1;
    }
}

/// `iflush(st)` — paragraph收尾：吐出未闭合的 pend 与半截链接，修剪行尾空格。
pub fn iflush(st: &mut InlineWriter) {
    if st.pend.is_empty() && st.link_state.is_none() {
        return;
    }
    let p = st.pend.clone();
    if p.is_empty() && st.link_state.is_none() {
        return;
    }
    st.pend = String::new();
    if st.link_state.is_some() {
        let raw = if st.link_state.as_deref() == Some("url") {
            format!("[{}]({}", st.link_label, st.link_url)
        } else {
            format!("[{}", st.link_label)
        };
        st.link_state = None;
        st.link_label = String::new();
        st.link_url = String::new();
        if st.inl.is_some() {
            st.cur = st.ih.clone();
            st.inl = None;
        }
        let t = dom::doc().create_text_node(&raw);
        let _ = st.cur.unchecked_ref::<Node>().append_child(&t);
        st.word = None;
    }
    if p.is_empty() {
        return;
    }
    iwrite(st, &format!("{p} "), None);
    let last = st.cur.unchecked_ref::<Node>().last_child();
    if let Some(n) = last {
        if n.node_type() == 3 {
            let t = n.unchecked_into::<Text>();
            let d = t.data();
            if d.ends_with(' ') {
                t.set_data(&d[..d.len() - 1]);
            }
        } else if let Some(m) = n.last_child() {
            if let Some(tc) = m.text_content() {
                if tc.ends_with(' ') {
                    m.set_text_content(Some(&tc[..tc.len() - 1]));
                }
            }
        }
    }
}

// ------------------------------------------------------------------ block helpers

fn fence_line(line: &str) -> bool {
    line.trim_start_matches(&[' ', '\t'][..]).starts_with("```")
}
fn blank_line(line: &str) -> bool {
    line.chars().all(|c| c == ' ' || c == '\t')
}

/// `classifyBlock(s)`.
pub fn classify_block(s: &str) -> &'static str {
    let t = s.trim_start_matches(|c: char| c == ' ' || c == '\t' || c == '\n');
    if t.starts_with("```") {
        return "code";
    }
    if heading_re(t) {
        return "heading";
    }
    if ul_re(t) {
        return "ul";
    }
    if ol_re(t) {
        return "ol";
    }
    if t.starts_with('>') {
        return "quote";
    }
    if t.starts_with('|') {
        return "table";
    }
    "p"
}

fn heading_re(s: &str) -> bool {
    let mut n = 0;
    let mut it = s.chars();
    while it.clone().next() == Some('#') {
        n += 1;
        it.next();
    }
    (1..=6).contains(&n) && it.next() == Some(' ')
}
fn ul_re(s: &str) -> bool {
    let t = s.trim_start_matches(|c: char| c == ' ' || c == '\t');
    let mut it = t.chars();
    match it.next() {
        Some('-') | Some('*') | Some('+') => it.next() == Some(' '),
        _ => false,
    }
}
fn ol_re(s: &str) -> bool {
    let t = s.trim_start_matches(|c: char| c == ' ' || c == '\t');
    let digits = t.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 {
        return false;
    }
    let sep = t[digits..].chars().next();
    sep == Some('.') || sep == Some(')')
}

/// `blankBoundary(s)` — index of the next blank-line boundary, or -1.
pub fn blank_boundary(s: &str) -> i32 {
    let mut pos = 0usize;
    let mut open = false;
    for line in s.split('\n') {
        if fence_line(line) {
            open = !open;
        } else if !open && blank_line(line) && pos > 0 {
            return (pos - 1) as i32;
        }
        pos += line.len() + 1;
    }
    -1
}

/// `splitBlocks(text)` — split markdown on blank lines, fence-aware.
pub fn split_blocks(text: &str) -> Vec<String> {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut open = false;
    for i in 0..lines.len() {
        if fence_line(lines[i]) {
            open = !open;
        } else if !open && blank_line(lines[i]) {
            let done = lines[start..i].join("\n");
            if !done.trim().is_empty() {
                out.push(done);
            }
            start = i + 1;
        }
    }
    let tail = lines[start..].join("\n");
    if !tail.trim().is_empty() {
        out.push(tail);
    }
    out
}

/// `codeText(buf)` — strip opening/closing fences from a code block buffer.
pub fn code_text(buf: &str) -> String {
    let mut out = buf.to_string();
    // .replace(/^[ \t]*```[^\n]*\n?/, '')
    if let Some(idx) = out.find("```") {
        let line_end = out[idx..].find('\n').map(|p| idx + p + 1).unwrap_or(out.len());
        out = out[line_end..].to_string();
    }
    // .replace(/\n?[ \t]*```[ \t]*$/, '')
    let trimmed = out.trim_end_matches(|c: char| c == ' ' || c == '\t' || c == '\n');
    if let Some(idx) = trimmed.rfind("```") {
        out = trimmed[..idx].trim_end_matches('\n').to_string();
    } else {
        out = trimmed.to_string();
    }
    out
}

// ------------------------------------------------------------------ stream state

/// `mkStream(host)` state.
pub struct Stream {
    pub host: El,
    pub buf: String,
    pub rendered: String,
    pub el: Option<El>,
    pub kind: String,
    pub inline: Option<Box<InlineWriter>>,
    pub fence: bool,
    pub line_start: usize,
    pub anim_left: i32,
    pub pre: Option<El>,
    pub code_lines: i32,
    pub code_lang: String,
    pub dirty: bool,
    pub timer: i32,
    pub last_build: f64,
}

pub type StreamRc = Rc<RefCell<Stream>>;

/// `mkStream(host)`.
pub fn mk_stream(host: &El) -> StreamRc {
    Rc::new(RefCell::new(Stream {
        host: host.clone(),
        buf: String::new(),
        rendered: String::new(),
        el: None,
        kind: String::new(),
        inline: None,
        fence: false,
        line_start: 0,
        anim_left: ANIM_BUDGET,
        pre: None,
        code_lines: -1,
        code_lang: String::new(),
        dirty: false,
        timer: 0,
        last_build: 0.0,
    }))
}

/// `scanBoundary(st)` — advance the fence-aware boundary scanner from the last line.
fn scan_boundary(s: &mut Stream) -> i32 {
    let buf = s.buf.clone();
    let mut i = s.line_start;
    while i < buf.len() {
        if buf.as_bytes()[i] != b'\n' {
            i += 1;
            continue;
        }
        let line = &buf[s.line_start..i];
        if fence_line(line) {
            s.fence = !s.fence;
        } else if !s.fence && blank_line(line) {
            if !buf[..s.line_start].trim().is_empty() {
                return (s.line_start - 1) as i32;
            }
        }
        s.line_start = i + 1;
        i += 1;
    }
    -1
}

/// `swrite(st, text, sig)`.
pub fn swrite(st: &StreamRc, text: &str, sig: Option<&Sig>) {
    st.borrow_mut().buf.push_str(text);

    let mut guard = 0;
    loop {
        let i = {
            let mut s = st.borrow_mut();
            scan_boundary(&mut s)
        };
        if i < 0 {
            break;
        }
        guard += 1;
        if guard > 400 {
            break;
        }
        let done = {
            let mut s = st.borrow_mut();
            let done = s.buf[..i as usize].to_string();
            let rest = s.buf[i as usize..]
                .trim_start_matches(|c: char| c == '\n' || c == ' ' || c == '\t')
                .to_string();
            s.buf = rest;
            s.line_start = 0;
            s.fence = false;
            s.rendered = String::new();
            done
        };
        commit_block(st, &done);
        let mut s = st.borrow_mut();
        s.el = None;
        s.inline = None;
        s.kind = String::new();
        s.pre = None;
        s.code_lines = -1;
    }

    {
        let s = st.borrow();
        if s.buf.trim().is_empty() {
            if let Some(el) = s.el.as_ref() {
                dom::remove(el);
            }
            return;
        }
    }
    let cleared_el = {
        let mut s = st.borrow_mut();
        if let Some(el) = s.el.take() {
            dom::remove(&el);
            s.inline = None;
            true
        } else {
            false
        }
    };
    let _ = cleared_el;

    let k = classify_block(&st.borrow().buf);
    if k == "code" {
        stream_code(st);
        return;
    }
    let prose_delta = {
        let s = st.borrow();
        k == "p" && s.el.is_some() && s.kind == "p" && s.inline.is_some()
    };
    if prose_delta {
        let has_link = crate::tools_ui::pf_has_local_md_link(&st.borrow().buf);
        if has_link {
            st.borrow_mut().dirty = true;
            // release the guard before schedule_rebuild() borrows `st` again
            schedule_rebuild(st);
            return;
        }
        let (delta, rendered) = {
            let s = st.borrow();
            (s.buf[s.rendered.len()..].to_string(), s.rendered.clone())
        };
        if !delta.is_empty() {
            if let Some(w) = st.borrow_mut().inline.as_mut() {
                iwrite(w, &delta, sig);
            }
        }
        let buf = st.borrow().buf.clone();
        st.borrow_mut().rendered = buf;
        let _ = rendered;
        return;
    }
    {
        let mut s = st.borrow_mut();
        s.dirty = true;
    }
    schedule_rebuild(st);
}

/// `scheduleRebuild(st)` — debounced per-frame rebuild, throttled to REBUILD_MS.
pub fn schedule_rebuild(st: &StreamRc) {
    if st.borrow().timer != 0 {
        return;
    }
    let gap = (REBUILD_MS as f64 - (dom::now_ms() - st.borrow().last_build)).max(0.0);
    let st2 = st.clone();
    let run = move || {
        let dirty = {
            let mut s = st2.borrow_mut();
            s.timer = 0;
            s.dirty
        };
        if dirty {
            {
                let mut s = st2.borrow_mut();
                s.dirty = false;
                s.last_build = dom::now_ms();
            }
            rebuild_block(&st2);
        }
    };
    if gap > 0.0 {
        let id = dom::set_timeout(gap as i32, run);
        st.borrow_mut().timer = id;
    } else {
        dom::raf(run);
        st.borrow_mut().timer = 1; // raf has no numeric handle; 1 marks "armed"
    }
}

/// `streamCode(st)` — incremental code block render.
pub fn stream_code(st: &StreamRc) {
    let text = code_text(&st.borrow().buf);
    let lang = lang_of(&st.borrow().buf);
    let fresh = {
        let s = st.borrow();
        s.el.is_none() || s.kind != "code"
    };
    if fresh {
        if let Some(el) = st.borrow_mut().el.take() {
            dom::remove(&el);
        }
        let d = dom::create("div");
        dom::add_cls(&d, "cb");
        let hd = dom::create("div");
        dom::add_cls(&hd, "ch2");
        let copy = crate::i18n::t("copy");
        let wrap = crate::i18n::t("wrap");
        dom::html(
            &hd,
            &format!(
                r#"<span class="cb-lang"></span><span class="cbh"><button class="cp" data-cp>{copy}</button><button class="cp" data-wr>{wrap}</button></span>"#
            ),
        );
        let pre = dom::create("pre");
        append_child(&d, &hd);
        append_child(&d, &pre);
        append_child(&st.borrow().host, &d);
        st.borrow_mut().el = Some(d.clone());
        st.borrow_mut().kind = "code".to_string();
        st.borrow_mut().pre = Some(pre.clone());
        st.borrow_mut().code_lines = 0;
        st.borrow_mut().code_lang = String::new();

        let body = code_text(&st.borrow().buf);
        let cp = hd.query_selector("[data-cp]").ok().flatten();
        if let Some(btn) = cp {
            let btn2 = btn.clone();
            dom::on_click(&btn, move |_ev| {
                let body = body.clone();
                let b2 = btn2.clone();
                crate::api::spawn(async move {
                    let ok = crate::chat_run::copy_text(&body, true).await;
                    if ok {
                        flash(&b2);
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
    }
    {
        let mut s = st.borrow_mut();
        if s.code_lang != lang {
            s.code_lang = lang.clone();
        }
    }
    if let Some(el) = &st.borrow().el {
        if let Some(lang_el) = el.query_selector(".cb-lang").ok().flatten() {
            dom::text(&lang_el, &lang);
        }
    }
    let lines: Vec<&str> = text.split('\n').collect();
    {
        let mut s = st.borrow_mut();
        if s.code_lines > lines.len() as i32 {
            if let Some(pre) = &s.pre {
                dom::html(pre, "");
            }
            s.code_lines = 0;
        }
    }
    {
        let s = st.borrow();
        if lines.len() as i32 == s.code_lines && s.code_lines > 0 {
            if let Some(pre) = &s.pre {
                let last = pre.last_element_child();
                if let Some(last) = last {
                    if let Some(sp) = last.first_element_child() {
                        dom::text(&sp, lines[lines.len() - 1]);
                    }
                }
            }
            return;
        }
    }
    for i in st.borrow().code_lines.max(0) as usize..lines.len() {
        let row = dom::create("div");
        dom::add_cls(&row, "cl");
        let sp = dom::create("span");
        dom::text(&sp, lines[i]);
        append_child(&row, &sp);
        if let Some(pre) = &st.borrow().pre {
            append_child(pre, &row);
        }
    }
    st.borrow_mut().code_lines = lines.len() as i32;
}

fn lang_of(buf: &str) -> String {
    let head = buf.split('\n').next().unwrap_or("");
    let t = head.trim_start_matches(|c: char| c == ' ' || c == '\t' || c == '`');
    let lang = t.trim_start_matches('`').trim();
    if lang.is_empty() {
        "code".to_string()
    } else {
        lang.to_string()
    }
}

/// `commitBlock(st, text)` — render a completed block and drop the live element.
pub fn commit_block(st: &StreamRc, text: &str) {
    // NOTE: never hold a `Ref`/`RefMut` guard across another `st.borrow*()` or
    // across DOM rendering — `if let Some(el) = st.borrow_mut().el.take() { …
    // st.borrow_mut() … }` keeps the first guard alive for the whole block and
    // panics with "RefCell already borrowed" (wasm trap -> UI freezes mid-turn).
    let took = st.borrow_mut().el.take();
    if let Some(el) = took {
        dom::remove(&el);
        st.borrow_mut().inline = None;
    }
    if text.trim().is_empty() {
        return;
    }
    let host = st.borrow().host.clone();
    crate::md::render_block(&host, text, Some(Ink::new()), true);
}

/// `rebuildBlock(st)` — rebuild the whole current block off-screen, swap in atomically.
pub fn rebuild_block(st: &StreamRc) {
    {
        let mut s = st.borrow_mut();
        s.pre = None;
        s.code_lines = -1;
    }
    let empty = st.borrow().buf.trim().is_empty();
    if empty {
        let took = st.borrow_mut().el.take();
        if let Some(el) = took {
            dom::remove(&el);
        }
        return;
    }
    let wrapper = dom::create("div");
    dom::add_cls(&wrapper, "mblk");
    let buf = st.borrow().buf.clone();
    crate::md::render_block(&wrapper, &buf, None, true);
    let host = st.borrow().host.clone();
    let swap = {
        let s = st.borrow();
        match &s.el {
            Some(el) => el
                .parent_node()
                .map(|p| p.is_same_node(Some(host.unchecked_ref::<Node>())))
                .unwrap_or(false),
            None => false,
        }
    };
    if swap {
        let cur_el = st.borrow().el.clone();
        if let Some(el) = cur_el {
            let _ = el.replace_with_with_node_1(&wrapper);
        }
    } else {
        let host = st.borrow().host.clone();
        append_child(&host, &wrapper);
    }
    let mut s = st.borrow_mut();
    s.el = Some(wrapper.clone());
    s.kind = classify_block(&s.buf).to_string();
    s.rendered = s.buf.clone();
    s.anim_left = ANIM_BUDGET;
    let has_img = regex_has_img(&s.buf);
    let has_link = crate::tools_ui::pf_has_local_md_link(&s.buf);
    let prose = s.kind == "p"
        && wrapper.child_element_count() == 1
        && wrapper
            .first_element_child()
            .map(|e| e.tag_name() == "P")
            .unwrap_or(false);
    s.inline = if !has_img && !has_link && prose {
        wrapper.first_element_child().map(|p| Box::new(mk_inline(&p, None, false)))
    } else {
        None
    };
}

/// `sflush(st)` — flush the pending buffer, clear timers, reset stream state.
pub fn sflush(st: &StreamRc) {
    {
        let mut s = st.borrow_mut();
        if s.timer != 0 {
            dom::clear_timeout(s.timer);
            s.timer = 0;
        }
        s.dirty = false;
    }
    let pending = st.borrow().buf.clone();
    if !pending.trim().is_empty() {
        commit_block(st, &pending);
    }
    let mut s = st.borrow_mut();
    s.buf = String::new();
    s.rendered = String::new();
    s.el = None;
    s.inline = None;
    s.kind = String::new();
    s.pre = None;
    s.code_lines = -1;
}

// ------------------------------------------------------------------ misc render

/// `flash(b)` — swap the button label for `copied`, restore after 1.4s.
pub fn flash(b: &El) {
    let o = dom::get_text(b);
    dom::text(b, &crate::i18n::t("copied"));
    let b2 = b.clone();
    dom::set_timeout(1400, move || {
        dom::text(&b2, &o);
    });
}

/// `numCode(pre)` — split code text into `.cl` row spans (line-number gutter).
pub fn num_code(pre: &El) {
    if dom::data(pre, "num") == "1" {
        return;
    }
    dom::attr(pre, "data-num", "1");
    let txt = dom::get_text(pre);
    let html = txt
        .split('\n')
        .map(|l| format!(r#"<div class="cl"><span>{}</span></div>"#, util::esc(l)))
        .collect::<Vec<_>>()
        .join("");
    dom::html(pre, &html);
}

/// `paint(host, text, sig, inst)` — final render for a settled message.
pub async fn paint(host: &El, text: &str, _sig: Option<&Sig>, _inst: bool) {
    crate::md::render_blocks(host, text);
}

// ------------------------------------------------------------------ async inline writer

/// `inline(cur, text, sig, inst, sp0)` — async per-char inline writer (greeting / previews).
pub async fn inline(cur: &El, text: &str, sig: Option<&Sig>, inst: bool, sp0: Option<i32>) {
    let (an, wait_ms) = crate::settings::with(|s0| {
        let an = s0.stream && !inst;
        let wait_ms = if inst { 0 } else { sp0.unwrap_or(s0.speed as i32) };
        (an, wait_ms)
    });

    let mut word: Option<El> = None;
    let mut inl: Option<El> = None;
    let host = cur.clone();
    let mut cur = cur.clone();
    let mut link_label: Option<String> = None;
    let mut link_url: Option<String> = None;

    let units = text.encode_utf16().collect::<Vec<u16>>();
    let mut i = 0usize;

    while i < units.len() {
        if sig.map(|sg| sg.stop.get()).unwrap_or(false) {
            break;
        }
        let in_code = || matches!(&inl, Some(e) if e.tag_name() == "CODE");

        // ── link label ──────────────────────────────────────────────
        if link_label.is_some() {
            let ch = u16_char(units[i]);
            if in_code() {
                for c in format!("[{}{}", link_label.clone().unwrap_or_default(), ch).chars() {
                    let node = inline_mk(&cur, an, &c.to_string());
                    append_child(&cur, &node);
                }
                link_label = None;
                link_url = None;
                i += 1;
                continue;
            }
            if ch == ']' {
                link_url = Some(String::new());
                i += 1;
                continue;
            }
            if ch == '[' || ch == '\n' {
                for c in format!("[{}{}", link_label.clone().unwrap_or_default(), ch).chars() {
                    let node = inline_mk(&cur, an, &c.to_string());
                    append_child(&cur, &node);
                }
                link_label = None;
                link_url = None;
                i += 1;
                continue;
            }
            link_label = Some(format!("{}{}", link_label.unwrap_or_default(), ch));
            i += 1;
            continue;
        }
        if link_url.is_some() {
            let ch = u16_char(units[i]);
            if in_code() {
                for c in format!(
                    "[{}]{}{}",
                    link_label.clone().unwrap_or_default(),
                    link_url.clone().unwrap_or_default(),
                    ch
                )
                .chars()
                {
                    let node = inline_mk(&cur, an, &c.to_string());
                    append_child(&cur, &node);
                }
                link_label = None;
                link_url = None;
                i += 1;
                continue;
            }
            if link_url.as_ref().map(|u| u.is_empty()).unwrap_or(false) && ch == '(' {
                i += 1;
                continue;
            }
            if ch == ')' {
                let raw_tgt = link_url.clone().unwrap_or_default().trim().to_string();
                let (href, title) = crate::tools_ui::parse_md_link_target(&raw_tgt);
                let label = if link_label.clone().unwrap_or_default().is_empty() {
                    href.clone()
                } else {
                    link_label.clone().unwrap_or_default()
                };
                let loc = crate::tools_ui::pf_local_link(&href);
                if loc.is_some() || http_link(&href) {
                    if inl.is_some() {
                        inl = None;
                    }
                    let node = match loc {
                        Some(mut f) => {
                            f.title = title;
                            f.label = label.clone();
                            mk_pffile(&label, &href, &f)
                        }
                        None => mk_anchor(&label, &href),
                    };
                    append_child(&host, &node);
                    cur = host.clone();
                } else {
                    for c in format!("[{}]({})", label, raw_tgt).chars() {
                        let node = inline_mk(&cur, an, &c.to_string());
                        append_child(&cur, &node);
                    }
                }
                link_label = None;
                link_url = None;
                i += 1;
                continue;
            }
            if ch == '\n' {
                for c in format!(
                    "[{}]{}\n",
                    link_label.clone().unwrap_or_default(),
                    link_url.clone().unwrap_or_default()
                )
                .chars()
                {
                    let node = inline_mk(&cur, an, &c.to_string());
                    append_child(&cur, &node);
                }
                link_label = None;
                link_url = None;
                i += 1;
                continue;
            }
            link_url = Some(format!("{}{}", link_url.unwrap_or_default(), ch));
            i += 1;
            continue;
        }

        // surrogate pair
        let scc = units[i];
        if (0xD800..=0xDBFF).contains(&scc) && i + 1 < units.len() {
            let slc = units[i + 1];
            if (0xDC00..=0xDFFF).contains(&slc) {
                let cp = pair_str(scc, slc);
                i += 2;
                if !an {
                    word = None;
                    append_child(&cur, &inline_mk(&cur, an, &cp));
                } else {
                    let w = take_word(&cur, &mut word);
                    append_child(&w, &inline_mk(&w, an, &cp));
                }
                if !inst {
                    crate::util::sleep(wait_ms.max(0)).await;
                    follow();
                }
                continue;
            }
        }
        if scc == b'[' as u16 && !in_code() {
            link_label = Some(String::new());
            i += 1;
            continue;
        }
        let is_bold = i + 1 < units.len() && units[i] == b'*' as u16 && units[i + 1] == b'*' as u16;
        let is_code = scc == b'`' as u16;
        let tag = if is_bold {
            Some("strong")
        } else if is_code {
            Some("code")
        } else {
            None
        };
        if let Some(tag) = tag {
            let close = match &inl {
                Some(e) => e.tag_name().to_lowercase() == tag,
                None => false,
            };
            if close {
                cur = host.clone();
                inl = None;
            } else {
                let el = dom::create(tag);
                append_child(&host, &el);
                inl = Some(el.clone());
                cur = el;
            }
            if is_bold {
                i += 1;
            }
            word = None;
            i += 1;
            continue;
        }
        let ch = u16_char(scc);
        if ch == '\n' {
            if inl.is_some() {
                cur = host.clone();
                inl = None;
            }
            append_child(&cur, &dom::create("br"));
            word = None;
            i += 1;
            continue;
        }
        if !an || is_fullwidth_or_ws(ch) {
            word = None;
            append_child(&cur, &inline_mk(&cur, an, &ch.to_string()));
        } else {
            let w = take_word(&cur, &mut word);
            append_child(&w, &inline_mk(&w, an, &ch.to_string()));
        }
        if !ch.is_whitespace() && !inst {
            crate::util::sleep(wait_ms.max(0)).await;
            follow();
        }
        i += 1;
    }
    // 收尾：仍未闭合的链接当正文吐出。
    if let Some(ll) = link_label {
        let tail = match link_url {
            Some(u) => format!("[{}]({}", ll, u),
            None => format!("[{}", ll),
        };
        for c in tail.chars() {
            let node = inline_mk(&cur, an, &c.to_string());
            append_child(&cur, &node);
        }
    }
}

fn inline_mk(cur: &El, an: bool, ch: &str) -> El {
    if !an {
        return text_coalesce(cur, ch);
    }
    let e = dom::create("span");
    dom::add_cls(&e, "c");
    dom::text(&e, ch);
    e
}

// ------------------------------------------------------------------ greeting animation

thread_local! {
    static GREET_SIG: RefCell<Option<Rc<Sig>>> = const { RefCell::new(None) };
}
crate::gcell!(g_anim: bool = false);
crate::gcell!(g_k: u32 = 0);

/// `greetAnim()` — type the greeting into `#gt`, guarded by a race token.
pub async fn greet_anim() {
    let k = with_g_k(|c| {
        *c += 1;
        *c
    });
    set_g_anim(true);
    let Some(g) = dom::by_id("gt") else {
        if k == g_k() {
            set_g_anim(false);
        }
        return;
    };
    dom::text(&g, "");
    let s = Sig::new();
    GREET_SIG.with(|old| {
        if let Some(o) = old.borrow().as_ref() {
            o.stop.set(true);
        }
        *old.borrow_mut() = Some(s.clone());
    });
    inline(&g, &settings::greet(), Some(&s), false, Some(45)).await;
    if k == g_k() {
        set_g_anim(false);
    }
}

/// `refreshGreetIfIdle()` — refresh the greeting once typing has finished.
pub fn refresh_greet_if_idle() {
    if g_anim() {
        return;
    }
    if let Some(g) = dom::by_id("gt") {
        dom::text(&g, &settings::greet());
    }
}

/// Module init (legacy top-level statements owned by this module).
pub fn init() {}

// ------------------------------------------------------------------ helpers

pub fn follow() {
    // 跟随滚动：合并到下一帧（legacy `follow()` in chat_run/tnav range）。
    crate::chat_run::follow();
}

fn take_word(cur: &Element, word: &mut Option<El>) -> El {
    let reuse: Option<El> = match &*word {
        Some(w) if w.parent_node().is_some() => Some(w.clone()),
        _ => None,
    };
    match reuse {
        Some(w) => {
            *word = Some(w.clone());
            w
        }
        None => {
            let w = dom::create("span");
            dom::add_cls(&w, "w");
            append_child(cur, &w);
            *word = Some(w.clone());
            w
        }
    }
}

fn append_child(parent: &Element, child: &Element) {
    dom::append(parent, child);
}

fn text_coalesce(cur: &Element, ch: &str) -> Element {
    let last = cur.last_child();
    if let Some(last) = last {
        if last.node_type() == 3 {
            let t = last.unchecked_into::<Text>();
            let d = t.data();
            t.set_data(&format!("{d}{ch}"));
            return t.unchecked_into::<Element>();
        }
    }
    let t = dom::doc().create_text_node(ch);
    let _ = cur.unchecked_ref::<Node>().append_child(&t);
    t.unchecked_into::<Element>()
}

fn u16_char(u: u16) -> char {
    char::from_u32(u as u32).unwrap_or('\u{FFFD}')
}

fn pair_str(hi: u16, lo: u16) -> String {
    let cp = 0x10000 + (((hi - 0xD800) as u32) << 10) + (lo - 0xDC00) as u32;
    char::from_u32(cp).unwrap_or('\u{FFFD}').to_string()
}

fn regex_has_img(buf: &str) -> bool {
    // /!\[[^\]\n]*\]\(/
    let mut b = buf;
    while let Some(idx) = b.find("![") {
        let rest = &b[idx + 2..];
        if let Some(c) = rest.find(']') {
            let after = &rest[c + 1..];
            if after.starts_with('(') {
                return true;
            }
        }
        b = &rest[rest.find(']').unwrap_or(rest.len())..];
    }
    false
}
