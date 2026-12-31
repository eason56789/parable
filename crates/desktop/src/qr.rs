//! QR code helpers (pairing QR / any arbitrary link) painted directly with egui rects.

pub struct QrMatrix {
    pub w: usize,
    pub dark: Vec<bool>,
}

/// Encode `text` into a QR module matrix (None when the text is too long / empty).
pub fn build(text: &str) -> Option<QrMatrix> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    let code = qrcode::QrCode::new(t.as_bytes()).ok()?;
    let w = code.width();
    let colors = code.to_colors();
    let dark: Vec<bool> = colors
        .into_iter()
        .map(|c| matches!(c, qrcode::types::Color::Dark))
        .collect();
    if dark.len() != w * w {
        return None;
    }
    Some(QrMatrix { w, dark })
}

/// Paint the QR code as a square of `px` logical points (white background, black modules,
/// 2-module quiet zone). Returns the allocated rect (`None` if the text cannot be encoded).
pub fn paint(ui: &mut egui::Ui, text: &str, px: f32) -> Option<egui::Rect> {
    let m = build(text)?;
    let quiet = 2usize;
    let total = (m.w + quiet * 2) as f32;
    let cell = (px / total).max(1.0);
    let side = cell * total;
    let (rect, _resp) = ui.allocate_exact_size(egui::vec2(side, side), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, egui::Color32::WHITE);
    let mut shapes: Vec<egui::Shape> = Vec::new();
    for y in 0..m.w {
        for x in 0..m.w {
            if m.dark[y * m.w + x] {
                let x0 = rect.left() + (x + quiet) as f32 * cell;
                let y0 = rect.top() + (y + quiet) as f32 * cell;
                shapes.push(egui::Shape::rect_filled(
                    egui::Rect::from_min_size(egui::pos2(x0, y0), egui::vec2(cell + 0.2, cell + 0.2)),
                    0.0,
                    egui::Color32::BLACK,
                ));
            }
        }
    }
    painter.extend(shapes);
    Some(rect)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_matrix_for_link() {
        let m = build("parable://connect?host=192.168.1.5&port=8765&token=abcdef0123456789").expect("qr");
        assert!(m.w >= 21);
        assert_eq!(m.dark.len(), m.w * m.w);
        assert!(m.dark.iter().any(|d| *d));
        assert!(build("   ").is_none());
    }
}