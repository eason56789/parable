//! Fonts (CJK!) + visual theme for the native desktop shell.
//!
//! egui's bundled fonts have no CJK glyphs, so every Chinese string would render as tofu.
//! `install_fonts` locates a system CJK font (Windows: Microsoft YaHei `msyh.ttc`; Linux:
//! Noto Sans CJK / WenQuanYi; macOS: PingFang) and registers it as the lowest-priority
//! fallback for both the proportional and monospace families (Latin glyphs keep egui's
//! crisp default font, missing glyphs fall through to the CJK face).

use std::path::PathBuf;
use std::sync::Mutex;

static FONT_INFO: Mutex<String> = Mutex::new(String::new());
static LAST_SIG: Mutex<String> = Mutex::new(String::new());

fn candidates() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = Vec::new();
    if let Ok(p) = std::env::var("PARABLE_CJK_FONT") {
        if !p.trim().is_empty() {
            v.push(PathBuf::from(p));
        }
    }
    // Also allow a font dropped next to the executable (portable installs).
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            v.push(dir.join("NotoSansCJK-Regular.ttc"));
            v.push(dir.join("msyh.ttc"));
        }
    }
    #[cfg(target_os = "windows")]
    {
        let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
        let fonts = PathBuf::from(&windir).join("Fonts");
        for f in [
            "msyh.ttc",      // Microsoft YaHei (Win 8+)
            "msyh.ttf",      // Microsoft YaHei (older)
            "msyhl.ttc",     // Microsoft YaHei UI
            "Deng.ttf",      // DengXian
            "simhei.ttf",    // SimHei
            "simsun.ttc",    // SimSun
            "msjh.ttc",      // Microsoft JhengHei (traditional)
            "segoeui.ttf",   // Latin-only last resort
        ] {
            v.push(fonts.join(f));
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        for base in [
            "/usr/share/fonts",
            "/usr/local/share/fonts",
            "/usr/share/fonts/truetype",
            "/run/current-system/sw/share/fonts",
        ] {
            v.push(PathBuf::from(base).join("opentype/noto/NotoSansCJK-Regular.ttc"));
            v.push(PathBuf::from(base).join("noto-cjk/NotoSansCJK-Regular.ttc"));
            v.push(PathBuf::from(base).join("truetype/noto/NotoSansCJK-Regular.ttc"));
            v.push(PathBuf::from(base).join("truetype/wqy/wqy-microhei.ttc"));
            v.push(PathBuf::from(base).join("truetype/wqy/wqy-zenhei.ttc"));
            v.push(PathBuf::from(base).join("truetype/droid/DroidSansFallbackFull.ttf"));
        }
        v.push(PathBuf::from("/System/Library/Fonts/PingFang.ttc"));
        v.push(PathBuf::from("/System/Library/Fonts/STHeiti Medium.ttc"));
        v.push(PathBuf::from("/Library/Fonts/Arial Unicode.ttf"));
    }
    v
}

/// Best-effort CJK font discovery: first try a short candidate list, then walk the font
/// directories for any file whose name hints CJK support.
fn find_font() -> Option<(PathBuf, Vec<u8>)> {
    for p in candidates() {
        if p.is_file() {
            if let Ok(bytes) = std::fs::read(&p) {
                if bytes.len() > 1024 {
                    return Some((p, bytes));
                }
            }
        }
    }
    // Walk common roots (depth-limited) looking for CJK-ish file names.
    let mut roots: Vec<PathBuf> = vec![];
    #[cfg(target_os = "windows")]
    {
        roots.push(PathBuf::from(std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into())).join("Fonts"));
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            roots.push(PathBuf::from(local).join("Microsoft/Windows/Fonts"));
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        roots.push(PathBuf::from("/usr/share/fonts"));
        roots.push(PathBuf::from("/usr/local/share/fonts"));
        roots.push(PathBuf::from("/Library/Fonts"));
        roots.push(PathBuf::from("/System/Library/Fonts"));
    }
    let hints = [
        "notosanscjk", "notoserifcjk", "notosanssc", "notosansm", "sourcehansans", "sourcehanserif",
        "wqy", "droidsansfallback", "msyh", "simhei", "simsun", "deng", "pingfang", "hiragino",
        "heiti", "songti", "sarasa", "unifont", "yahei", "stheit",
    ];
    let mut stack: Vec<(PathBuf, u32)> = roots.into_iter().map(|r| (r, 0)).collect();
    while let Some((dir, depth)) = stack.pop() {
        if depth > 4 {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
        entries.sort();
        for p in entries {
            if p.is_dir() {
                stack.push((p, depth + 1));
                continue;
            }
            let name = p
                .file_name()
                .map(|s| s.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            let ext_ok = name.ends_with(".ttf") || name.ends_with(".ttc") || name.ends_with(".otf");
            if !ext_ok {
                continue;
            }
            if hints.iter().any(|h| name.contains(h)) {
                if let Ok(bytes) = std::fs::read(&p) {
                    if bytes.len() > 1024 {
                        return Some((p, bytes));
                    }
                }
            }
        }
    }
    None
}

/// Install a CJK fallback font into the egui context. Idempotent (safe to call from update).
pub fn install_fonts(ctx: &egui::Context) {
    let need = {
        let g = FONT_INFO.lock().unwrap_or_else(|p| p.into_inner());
        g.is_empty()
    };
    if !need {
        return;
    }
    match find_font() {
        Some((path, bytes)) => {
            // .ttc collections: face 0 is Regular for msyh.ttc / NotoSansCJK-Regular.ttc.
            let mut fd = egui::FontData::from_owned(bytes);
            fd.index = 0;
            let name = "cjk_fallback".to_string();
            let insert = egui::FontInsert {
                name,
                data: fd,
                families: vec![
                    egui::epaint::text::InsertFontFamily {
                        family: egui::FontFamily::Proportional,
                        priority: egui::epaint::text::FontPriority::Lowest,
                    },
                    egui::epaint::text::InsertFontFamily {
                        family: egui::FontFamily::Monospace,
                        priority: egui::epaint::text::FontPriority::Lowest,
                    },
                ],
            };
            ctx.add_font(insert);
            // Secondary fallbacks: the CJK face has no gear / trigram / geometric glyphs
            // (⚙ ☰ ◐ …) and no Hangul, so register Windows' symbol + Korean faces at
            // lowest priority (they are only consulted for glyphs the earlier faces lack).
            #[cfg(target_os = "windows")]
            {
                let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
                for (extra_name, extra_file) in [("symbols_fallback", "seguisym.ttf"), ("hangul_fallback", "malgun.ttf")] {
                    let extra = PathBuf::from(&windir).join("Fonts").join(extra_file);
                    if let Ok(extra_bytes) = std::fs::read(&extra) {
                        if extra_bytes.len() > 1024 {
                            let fd = egui::FontData::from_owned(extra_bytes);
                            ctx.add_font(egui::FontInsert {
                                name: extra_name.to_string(),
                                data: fd,
                                families: vec![
                                    egui::epaint::text::InsertFontFamily {
                                        family: egui::FontFamily::Proportional,
                                        priority: egui::epaint::text::FontPriority::Lowest,
                                    },
                                    egui::epaint::text::InsertFontFamily {
                                        family: egui::FontFamily::Monospace,
                                        priority: egui::epaint::text::FontPriority::Lowest,
                                    },
                                ],
                            });
                        }
                    }
                }
            }
            let mut g = FONT_INFO.lock().unwrap_or_else(|p| p.into_inner());
            *g = path.to_string_lossy().to_string();
            tracing::info!("parable-desktop: CJK font loaded from {}", path.display());
        }
        None => {
            let mut g = FONT_INFO.lock().unwrap_or_else(|p| p.into_inner());
            *g = "(none)".into();
            tracing::warn!(
                "parable-desktop: no CJK font found — Chinese text may render as tofu. Set PARABLE_CJK_FONT=/path/to/font.ttf"
            );
        }
    }
}

/// Path of the loaded CJK font (or "(none)").
pub fn font_info() -> String {
    FONT_INFO.lock().map(|g| g.clone()).unwrap_or_default()
}

fn rgb(hex: &str, fallback: (u8, u8, u8)) -> egui::Color32 {
    crate::util::parse_hex(hex).unwrap_or_else(|| egui::Color32::from_rgb(fallback.0, fallback.1, fallback.2))
}

fn blend(a: egui::Color32, b: egui::Color32, t: f32) -> egui::Color32 {
    let t = t.clamp(0.0, 1.0);
    let f = |x: u8, y: u8| -> u8 { (x as f32 * (1.0 - t) + y as f32 * t).round() as u8 };
    egui::Color32::from_rgb(f(a.r(), b.r()), f(a.g(), b.g()), f(a.b(), b.b()))
}

fn make_visuals(dark: bool, accent: egui::Color32) -> egui::Visuals {
    let mut v = if dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    let accent_text = if dark {
        blend(accent, egui::Color32::WHITE, 0.25)
    } else {
        blend(accent, egui::Color32::BLACK, 0.15)
    };
    v.selection.bg_fill = egui::Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 90);
    v.selection.stroke = egui::Stroke::new(1.0, accent_text);
    v.hyperlink_color = accent_text;
    v.widgets.hovered.bg_stroke = egui::Stroke::new(1.0, accent);
    v.widgets.active.bg_stroke = egui::Stroke::new(1.0, accent);
    v.widgets.open.bg_stroke = egui::Stroke::new(1.0, accent);
    if dark {
        v.panel_fill = egui::Color32::from_rgb(24, 24, 27);
        v.window_fill = egui::Color32::from_rgb(30, 30, 34);
        v.extreme_bg_color = egui::Color32::from_rgb(17, 17, 20);
        v.faint_bg_color = egui::Color32::from_rgb(34, 34, 39);
        v.code.bg_color = egui::Color32::from_rgb(18, 18, 22);
        v.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, egui::Color32::from_rgb(48, 48, 56));
    } else {
        v.panel_fill = egui::Color32::from_rgb(250, 249, 246);
        v.window_fill = egui::Color32::from_rgb(255, 255, 255);
        v.extreme_bg_color = egui::Color32::from_rgb(242, 241, 237);
        v.faint_bg_color = egui::Color32::from_rgb(244, 243, 239);
        v.code.bg_color = egui::Color32::from_rgb(243, 242, 238);
        v.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, egui::Color32::from_rgb(224, 222, 216));
    }
    v
}

/// Apply theme preference + font sizes from the config mirror. Cheap no-op when unchanged.
pub fn apply(ctx: &egui::Context, theme: &str, accent: &str, size: f32, code: f32, ui_size: f32, density: &str) {
    let sig = format!("{}|{}|{:.1}|{:.1}|{:.1}|{}", theme, accent, size, code, ui_size, density);
    {
        let g = LAST_SIG.lock().unwrap_or_else(|p| p.into_inner());
        if *g == sig {
            return;
        }
    }
    if let Ok(mut g) = LAST_SIG.lock() {
        *g = sig;
    }
    let pref = match theme {
        "light" => egui::ThemePreference::Light,
        "dark" => egui::ThemePreference::Dark,
        _ => egui::ThemePreference::System,
    };
    ctx.set_theme(pref);
    let accent_c = rgb(if accent.trim().is_empty() { "#d97757" } else { accent }, (217, 119, 87));
    ctx.set_visuals_of(egui::Theme::Dark, make_visuals(true, accent_c));
    ctx.set_visuals_of(egui::Theme::Light, make_visuals(false, accent_c));

    let size = size.clamp(11.0, 28.0);
    let code = code.clamp(10.0, 24.0);
    let ui_size = ui_size.clamp(11.0, 22.0);
    let tight = density == "compact";
    let airy = density == "comfortable" || density == "spacious";
    ctx.all_styles_mut(|s| {
        use egui::{FontFamily, FontId, TextStyle};
        s.text_styles.insert(TextStyle::Body, FontId::new(size, FontFamily::Proportional));
        s.text_styles.insert(TextStyle::Button, FontId::new(ui_size, FontFamily::Proportional));
        s.text_styles.insert(TextStyle::Small, FontId::new(size * 0.84, FontFamily::Proportional));
        s.text_styles.insert(TextStyle::Monospace, FontId::new(code, FontFamily::Monospace));
        s.text_styles.insert(TextStyle::Heading, FontId::new(size * 1.3, FontFamily::Proportional));
        s.spacing.item_spacing = egui::vec2(8.0, if tight { 4.0 } else if airy { 8.0 } else { 6.0 });
        s.spacing.button_padding = egui::vec2(if tight { 7.0 } else { 10.0 }, if tight { 3.0 } else { 5.0 });
        s.spacing.interact_size.y = ui_size * 1.55;
        s.spacing.scroll.bar_width = 8.0;
        s.wrap_mode = Some(egui::TextWrapMode::Wrap);
    });
}

/// Whether the currently active visuals are dark (after `ctx.set_theme` was applied).
pub fn is_dark(ctx: &egui::Context) -> bool {
    ctx.global_style().visuals.dark_mode
}

/// Semantic colors derived from the current theme, for the custom-painted bits
/// (chat bubbles, code blocks, diff lines …).
pub struct Palette {
    pub dark: bool,
    pub accent: egui::Color32,
    pub bubble_user: egui::Color32,
    pub bubble_asst: egui::Color32,
    pub card: egui::Color32,
    pub card_border: egui::Color32,
    pub muted: egui::Color32,
    pub code_bg: egui::Color32,
    pub ok: egui::Color32,
    pub err: egui::Color32,
    pub warn: egui::Color32,
    pub diff_add_bg: egui::Color32,
    pub diff_del_bg: egui::Color32,
}

pub fn palette(ctx: &egui::Context, accent_hex: &str) -> Palette {
    let dark = is_dark(ctx);
    let accent = rgb(if accent_hex.trim().is_empty() { "#d97757" } else { accent_hex }, (217, 119, 87));
    if dark {
        Palette {
            dark,
            accent,
            bubble_user: egui::Color32::from_rgb(44, 42, 40),
            bubble_asst: egui::Color32::from_rgb(28, 28, 32),
            card: egui::Color32::from_rgb(33, 33, 38),
            card_border: egui::Color32::from_rgb(52, 52, 60),
            muted: egui::Color32::from_rgb(150, 150, 158),
            code_bg: egui::Color32::from_rgb(18, 18, 22),
            ok: egui::Color32::from_rgb(110, 200, 130),
            err: egui::Color32::from_rgb(240, 110, 110),
            warn: egui::Color32::from_rgb(240, 190, 90),
            diff_add_bg: egui::Color32::from_rgb(24, 54, 34),
            diff_del_bg: egui::Color32::from_rgb(66, 28, 30),
        }
    } else {
        Palette {
            dark,
            accent,
            bubble_user: egui::Color32::from_rgb(240, 236, 228),
            bubble_asst: egui::Color32::from_rgb(255, 255, 255),
            card: egui::Color32::from_rgb(247, 246, 242),
            card_border: egui::Color32::from_rgb(222, 220, 214),
            muted: egui::Color32::from_rgb(118, 116, 112),
            code_bg: egui::Color32::from_rgb(243, 242, 238),
            ok: egui::Color32::from_rgb(36, 140, 70),
            err: egui::Color32::from_rgb(200, 50, 50),
            warn: egui::Color32::from_rgb(180, 120, 20),
            diff_add_bg: egui::Color32::from_rgb(224, 244, 228),
            diff_del_bg: egui::Color32::from_rgb(250, 228, 228),
        }
    }
}