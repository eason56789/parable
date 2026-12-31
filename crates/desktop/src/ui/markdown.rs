//! Lightweight Markdown renderer for chat messages (block + inline).
//!
//! Supported blocks: paragraphs, ATX headings, fenced code blocks (with language tag, copy
//! button and horizontal scroll), bullet / numbered / task lists, block quotes, horizontal
//! rules and simple pipe tables. Inline: `code`, **bold**, *italic*, ~~strike~~, [text](url).

use crate::i18n::{t, t_or};
use crate::theme::Palette;
use egui::text::{LayoutJob, TextFormat};
use egui::{Align, Color32, CornerRadius, FontId, Layout, Margin, Stroke};
use egui::{RichText, Ui};

#[derive(Clone, Copy, Default, PartialEq)]
struct InlineStyle {
    bold: bool,
    italic: bool,
    code: bool,
    strike: bool,
    link: bool,
}

fn flush(job: &mut LayoutJob, buf: &mut String, st: InlineStyle, base: &FontId, color: Color32, p: &Palette) {
    if buf.is_empty() {
        return;
    }
    let mut fmt = TextFormat {
        font_id: if st.code {
            FontId::new(base.size * 0.94, egui::FontFamily::Monospace)
        } else {
            base.clone()
        },
        color,
        ..Default::default()
    };
    if st.bold {
        fmt.font_id = if st.code {
            fmt.font_id.clone()
        } else {
            FontId::new(base.size, base.family.clone())
        };
        fmt.color = if p.dark { Color32::from_rgb(245, 245, 245) } else { Color32::from_rgb(20, 20, 20) };
    }
    if st.italic {
        fmt.italics = true;
    }
    if st.code {
        fmt.background = p.code_bg;
        fmt.color = if p.dark { Color32::from_rgb(236, 190, 150) } else { Color32::from_rgb(150, 70, 30) };
        // Padding around inline code via spaces keeps it readable with the background fill.
        let padded = format!(" {} ", buf.trim_end_matches('\n'));
        let trailing_nl = buf.len() - buf.trim_end_matches('\n').len();
        job.append(&padded, 0.0, fmt);
        if trailing_nl > 0 {
            job.append("\n", 0.0, TextFormat::simple(base.clone(), color));
        }
        buf.clear();
        return;
    }
    if st.strike {
        fmt.strikethrough = Stroke::new(1.0, color);
    }
    if st.link {
        fmt.color = p.accent;
        fmt.underline = Stroke::new(1.0, p.accent);
    }
    job.append(buf, 0.0, fmt);
    buf.clear();
}

/// Parse inline markdown into a `LayoutJob` (wrapping at `wrap_width`).
pub fn inline_job(text: &str, base: &FontId, color: Color32, p: &Palette, wrap_width: f32) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = wrap_width;
    let chars: Vec<char> = text.chars().collect();
    let mut st = InlineStyle::default();
    let mut buf = String::new();
    let mut i = 0usize;
    let n = chars.len();
    let mut in_link_text = false;
    let mut link_buf = String::new();
    let mut in_link_url = false;
    let mut link_url = String::new();
    while i < n {
        let c = chars[i];
        // link handling: [text](url)
        if in_link_url {
            if c == ')' {
                let label = if link_buf.is_empty() { link_url.clone() } else { link_buf.split_whitespace().collect::<Vec<_>>().join(" ") };
                let mut fmt = TextFormat::simple(base.clone(), p.accent);
                fmt.underline = Stroke::new(1.0, p.accent);
                job.append(&label, 0.0, fmt);
                link_buf.clear();
                link_url.clear();
                in_link_url = false;
                in_link_text = false;
                i += 1;
                continue;
            }
            link_url.push(c);
            i += 1;
            continue;
        }
        if in_link_text {
            if c == ']' && i + 1 < n && chars[i + 1] == '(' {
                in_link_text = false;
                in_link_url = true;
                i += 2;
                continue;
            }
            link_buf.push(c);
            i += 1;
            continue;
        }
        match c {
            '\\' if i + 1 < n => {
                buf.push(chars[i + 1]);
                i += 2;
                continue;
            }
            '`' => {
                flush(&mut job, &mut buf, st, base, color, p);
                st.code = !st.code;
                i += 1;
                continue;
            }
            '*' | '_' if !st.code => {
                let double = i + 1 < n && chars[i + 1] == c;
                if double {
                    flush(&mut job, &mut buf, st, base, color, p);
                    if st.bold && c == '_' {
                        st.bold = false;
                    } else if st.bold && c == '*' {
                        st.bold = false;
                    } else {
                        st.bold = true;
                    }
                    i += 2;
                    continue;
                } else if st.bold {
                    // single * inside bold text: literal (unless it's italic opener)
                    if st.italic {
                        flush(&mut job, &mut buf, st, base, color, p);
                        st.italic = false;
                    } else {
                        flush(&mut job, &mut buf, st, base, color, p);
                        st.italic = true;
                    }
                    i += 1;
                    continue;
                } else {
                    flush(&mut job, &mut buf, st, base, color, p);
                    st.italic = !st.italic;
                    i += 1;
                    continue;
                }
            }
            '~' if !st.code && i + 1 < n && chars[i + 1] == '~' => {
                flush(&mut job, &mut buf, st, base, color, p);
                st.strike = !st.strike;
                i += 2;
                continue;
            }
            '[' if !st.code => {
                // Only treat as a link when a matching ]( exists.
                let rest: String = chars[i..].iter().collect();
                if rest.contains("](") {
                    flush(&mut job, &mut buf, st, base, color, p);
                    in_link_text = true;
                    i += 1;
                    continue;
                }
                buf.push(c);
                i += 1;
                continue;
            }
            _ => {
                buf.push(c);
                i += 1;
            }
        }
    }
    flush(&mut job, &mut buf, st, base, color, p);
    job
}

fn body_font(ui: &Ui) -> FontId {
    ui.style()
        .text_styles
        .get(&egui::TextStyle::Body)
        .cloned()
        .unwrap_or_else(|| FontId::proportional(15.0))
}

fn inline_label(ui: &mut Ui, text: &str, base: &FontId, color: Color32, p: &Palette) -> egui::Response {
    let w = ui.available_width().max(40.0);
    let job = inline_job(text, base, color, p, w);
    ui.add(egui::Label::new(job).selectable(true))
}

fn code_block(ui: &mut Ui, lang: &str, body: &str, p: &Palette) {
    let body = body.trim_end_matches('\n');
    let mono_size = ui
        .style()
        .text_styles
        .get(&egui::TextStyle::Monospace)
        .map(|f| f.size)
        .unwrap_or(13.0);
    let text_color = if p.dark { Color32::from_rgb(226, 226, 230) } else { Color32::from_rgb(36, 36, 40) };
    let salt = ui.make_persistent_id(("md_code", body.len(), body.chars().take(24).collect::<String>()));
    egui::Frame::new()
        .fill(p.code_bg)
        .stroke(Stroke::new(1.0, p.card_border))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let mut copy = false;
            ui.horizontal(|ui| {
                let label = if lang.is_empty() { t_or("code", "代码", "Code") } else { lang.to_string() };
                ui.add(egui::Label::new(RichText::new(label).size(11.0).color(p.muted)));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.small_button(t("copy")).on_hover_text(t("copy")).clicked() {
                        copy = true;
                    }
                });
            });
            if copy {
                ui.ctx().copy_text(body.to_string());
            }
            egui::ScrollArea::horizontal()
                .id_salt(salt)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    let mut job = LayoutJob::default();
                    job.wrap.max_width = f32::INFINITY;
                    job.append(
                        body,
                        0.0,
                        TextFormat {
                            font_id: FontId::new(mono_size, egui::FontFamily::Monospace),
                            color: text_color,
                            ..Default::default()
                        },
                    );
                    ui.add(egui::Label::new(job).selectable(true));
                });
        });
}

fn is_hr(s: &str) -> bool {
    let t = s.trim();
    if t.len() < 3 {
        return false;
    }
    let first = t.chars().next().unwrap_or(' ');
    if !matches!(first, '-' | '*' | '_') {
        return false;
    }
    t.chars().all(|c| c == first || c == ' ')
}

fn is_table_sep(s: &str) -> bool {
    let t = s.trim();
    t.starts_with('|') && t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
}

fn split_row(s: &str) -> Vec<String> {
    let t = s.trim().trim_matches('|');
    t.split('|').map(|c| c.trim().to_string()).collect()
}

fn list_marker(line: &str) -> Option<(usize, String, String)> {
    // returns (indent_level, marker, rest)
    let indent = line.len() - line.trim_start().len();
    let level = (indent / 2).min(4);
    let t = line.trim_start();
    for m in ["- ", "* ", "+ "] {
        if let Some(rest) = t.strip_prefix(m) {
            let rest = strip_task(rest);
            return Some((level, "•".to_string(), rest.0));
        }
    }
    // numbered list: digits followed by ". "
    let digits: String = t.chars().take_while(|c| c.is_ascii_digit()).collect();
    if !digits.is_empty() {
        let after = &t[digits.len()..];
        if let Some(rest) = after.strip_prefix(". ") {
            return Some((level, format!("{}.", digits), strip_task(rest).0));
        }
    }
    None
}

fn strip_task(rest: &str) -> (String, bool) {
    if let Some(r) = rest.strip_prefix("[ ] ") {
        return (format!("☐ {}", r), true);
    }
    if let Some(r) = rest.strip_prefix("[x] ").or_else(|| rest.strip_prefix("[X] ")) {
        return (format!("☑ {}", r), true);
    }
    (rest.to_string(), false)
}

/// Render markdown text into `ui`.
pub fn render(ui: &mut Ui, text: &str, p: &Palette) {
    let base = body_font(ui);
    let color = ui.visuals().text_color();
    let lines: Vec<&str> = text.split('\n').collect();
    let mut i = 0usize;
    let n = lines.len();
    let mut code: Option<(String, String)> = None;
    while i < n {
        let line = lines[i];
        let trimmed = line.trim_start();
        // ---- inside fenced code
        if let Some((_, buf)) = code.as_mut() {
            if trimmed.starts_with("```") {
                let (lang, body) = code.take().unwrap();
                code_block(ui, &lang, &body, p);
                ui.add_space(3.0);
            } else {
                buf.push_str(line);
                buf.push('\n');
            }
            i += 1;
            continue;
        }
        if trimmed.starts_with("```") {
            let lang = trimmed.trim_start_matches('`').trim().to_string();
            code = Some((lang, String::new()));
            i += 1;
            continue;
        }
        if trimmed.is_empty() {
            i += 1;
            continue;
        }
        // ---- heading
        if trimmed.starts_with('#') {
            let level = trimmed.chars().take_while(|c| *c == '#').count();
            if level <= 6 && (trimmed.len() == level || trimmed.as_bytes()[level] == b' ') {
                let ht = trimmed[level..].trim().trim_end_matches('#').trim();
                let factor = match level {
                    1 => 1.42,
                    2 => 1.28,
                    3 => 1.16,
                    4 => 1.08,
                    _ => 1.0,
                };
                let mut job = inline_job(ht, &base, color, p, ui.available_width().max(40.0));
                for sec in job.sections.iter_mut() {
                    sec.format.font_id.size = base.size * factor;
                    sec.format.color = ui.visuals().strong_text_color();
                }
                ui.add_space(if level <= 2 { 5.0 } else { 2.0 });
                ui.add(egui::Label::new(job).selectable(true));
                ui.add_space(2.0);
                i += 1;
                continue;
            }
        }
        // ---- horizontal rule
        if is_hr(trimmed) {
            ui.add_space(2.0);
            ui.separator();
            ui.add_space(2.0);
            i += 1;
            continue;
        }
        // ---- table
        if trimmed.starts_with('|') && trimmed.contains('|') {
            let mut rows: Vec<&str> = Vec::new();
            while i < n && lines[i].trim_start().starts_with('|') {
                if !is_table_sep(lines[i]) {
                    rows.push(lines[i]);
                }
                i += 1;
            }
            if !rows.is_empty() {
                let grid_id = ui.make_persistent_id(("md_table", rows[0], rows.len()));
                egui::Grid::new(grid_id).striped(true).show(ui, |ui| {
                    for (ri, row) in rows.iter().enumerate() {
                        for cell in split_row(row) {
                            let job = inline_job(
                                &cell,
                                &base,
                                color,
                                p,
                                180.0,
                            );
                            let mut job = job;
                            if ri == 0 {
                                for sec in job.sections.iter_mut() {
                                    sec.format.color = ui.visuals().strong_text_color();
                                }
                            }
                            ui.add(egui::Label::new(job).selectable(true));
                        }
                        ui.end_row();
                    }
                });
                ui.add_space(3.0);
            }
            continue;
        }
        // ---- block quote
        if trimmed.starts_with('>') {
            let mut quote = String::new();
            while i < n && lines[i].trim_start().starts_with('>') {
                let q = lines[i].trim_start().trim_start_matches('>').trim_start();
                if !quote.is_empty() {
                    quote.push('\n');
                }
                quote.push_str(q);
                i += 1;
            }
            let qcolor = ui.visuals().weak_text_color();
            ui.horizontal(|ui| {
                let (bar, _) = ui.allocate_exact_size(egui::vec2(3.0, 18.0), egui::Sense::hover());
                ui.painter().rect_filled(bar, 1.5, p.accent);
                let w = (ui.available_width() - 6.0).max(40.0);
                let job = inline_job(&quote, &base, qcolor, p, w);
                ui.add(egui::Label::new(job).selectable(true));
            });
            ui.add_space(3.0);
            continue;
        }
        // ---- list item
        if let Some((level, marker, rest)) = list_marker(line) {
            // gather continuation lines (indented, not new list items)
            let mut item_text = rest;
            i += 1;
            while i < n {
                let l = lines[i];
                let lt = l.trim_start();
                if lt.is_empty() || list_marker(l).is_some() || lt.starts_with("```") || lt.starts_with('#') || lt.starts_with('>') || lt.starts_with('|') {
                    break;
                }
                // continuation only when indented
                if l.len() != lt.len() {
                    item_text.push(' ');
                    item_text.push_str(lt);
                    i += 1;
                } else {
                    break;
                }
            }
            ui.horizontal(|ui| {
                if level > 0 {
                    ui.add_space(level as f32 * 14.0);
                }
                ui.add(egui::Label::new(RichText::new(&marker).color(p.muted)));
                let w = (ui.available_width() - 4.0).max(40.0);
                let job = inline_job(&item_text, &base, color, p, w);
                ui.add(egui::Label::new(job).selectable(true));
            });
            continue;
        }
        // ---- paragraph: gather consecutive plain lines
        let mut para = String::from(line);
        i += 1;
        while i < n {
            let l = lines[i];
            let lt = l.trim_start();
            if lt.is_empty()
                || lt.starts_with("```")
                || lt.starts_with('#')
                || lt.starts_with('>')
                || lt.starts_with('|')
                || is_hr(lt)
                || list_marker(l).is_some()
            {
                break;
            }
            para.push('\n');
            para.push_str(l);
            i += 1;
        }
        inline_label(ui, &para, &base, color, p);
        ui.add_space(3.0);
    }
    if let Some((lang, body)) = code {
        code_block(ui, &lang, &body, p);
    }
}

/// True if the text contains a fenced code block (used to decide spacing / perf).
pub fn has_code(text: &str) -> bool {
    text.contains("```")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pal() -> Palette {
        Palette {
            dark: true,
            accent: Color32::from_rgb(217, 119, 87),
            bubble_user: Color32::BLACK,
            bubble_asst: Color32::BLACK,
            card: Color32::BLACK,
            card_border: Color32::BLACK,
            muted: Color32::GRAY,
            code_bg: Color32::BLACK,
            ok: Color32::GREEN,
            err: Color32::RED,
            warn: Color32::YELLOW,
            diff_add_bg: Color32::BLACK,
            diff_del_bg: Color32::BLACK,
        }
    }

    #[test]
    fn inline_markdown_strips_markers() {
        let p = pal();
        let base = FontId::proportional(15.0);
        let job = inline_job("a **bold** and `code` and [link](https://x.y) end", &base, Color32::WHITE, &p, 500.0);
        assert!(job.text.contains("bold"));
        assert!(!job.text.contains("**"));
        assert!(job.text.contains("code"));
        assert!(!job.text.contains('`'));
        assert!(job.text.contains("link"));
        assert!(!job.text.contains("https://x.y"));
    }

    #[test]
    fn inline_italic_and_strike() {
        let p = pal();
        let base = FontId::proportional(15.0);
        let job = inline_job("hello *world* ~~gone~~", &base, Color32::WHITE, &p, 500.0);
        assert!(job.text.contains("world"));
        assert!(!job.text.contains('*'));
        assert!(job.text.contains("gone"));
        assert!(!job.text.contains('~'));
    }
}