//! Visual theme: colors, fonts and the icon glyph font.

use eframe::egui::epaint::text::{FontInsert, FontPriority, InsertFontFamily};
use eframe::egui::{self, Color32, FontData, FontFamily, FontId};

#[derive(Clone, Copy)]
pub struct Palette {
    pub card: Color32,
    pub text: Color32,
    pub subtext: Color32,
    pub faint: Color32,
    pub accent: Color32,
    pub selected: Color32,
    pub hover: Color32,
    pub chip: Color32,
    pub divider: Color32,
    pub dark: bool,
}

impl Palette {
    pub fn dark() -> Self {
        Palette {
            card: Color32::from_rgb(28, 29, 34),
            text: Color32::from_rgb(236, 237, 240),
            subtext: Color32::from_rgb(178, 185, 202),
            faint: Color32::from_rgb(146, 153, 170),
            accent: Color32::from_rgb(131, 163, 255),
            selected: Color32::from_rgba_unmultiplied(108, 140, 255, 46),
            hover: Color32::from_rgba_unmultiplied(255, 255, 255, 10),
            chip: Color32::from_rgba_unmultiplied(255, 255, 255, 16),
            divider: Color32::from_rgba_unmultiplied(255, 255, 255, 14),
            dark: true,
        }
    }

    pub fn light() -> Self {
        Palette {
            card: Color32::from_rgb(252, 252, 253),
            text: Color32::from_rgb(28, 30, 36),
            subtext: Color32::from_rgb(85, 92, 108),
            faint: Color32::from_rgb(110, 117, 131),
            accent: Color32::from_rgb(64, 102, 240),
            selected: Color32::from_rgba_unmultiplied(64, 102, 240, 30),
            hover: Color32::from_rgba_unmultiplied(0, 0, 0, 8),
            chip: Color32::from_rgba_unmultiplied(0, 0, 0, 12),
            divider: Color32::from_rgba_unmultiplied(0, 0, 0, 14),
            dark: false,
        }
    }
}

/// Platform icon glyph codepoints: Segoe Fluent Icons on Windows, Apple Symbols + CJK on macOS.
#[cfg(windows)]
pub mod glyph {
    pub const INFO: char = '\u{E946}';
    pub const COPY: char = '\u{E8C8}';
    pub const SEARCH: char = '\u{E721}';
    pub const APP: char = '\u{E71D}';
    pub const FILE: char = '\u{E8A5}';
    pub const FOLDER: char = '\u{E8B7}';
    pub const CALC: char = '\u{E8EF}';
    pub const GLOBE: char = '\u{E774}';
    pub const TRANSLATE: char = '\u{E8C1}';
    pub const SETTINGS: char = '\u{E713}';
    pub const PLUGIN: char = '\u{EA86}';
    pub const POWER: char = '\u{E7E8}';
    pub const REFRESH: char = '\u{E72C}';
    pub const BACK: char = '\u{E72B}';
    pub const WARNING: char = '\u{E7BA}';
    pub const RETURN: char = '\u{E751}';
}

/// Platform icon glyph codepoints: Apple Symbols + CJK fallback on macOS/non-Windows.
#[cfg(not(windows))]
pub mod glyph {
    pub const INFO: char = '\u{2139}';
    pub const COPY: char = '\u{2398}';
    pub const SEARCH: char = '\u{2315}';
    pub const APP: char = '\u{229E}';
    pub const FILE: char = '\u{2399}';
    pub const FOLDER: char = '\u{25A3}';
    pub const CALC: char = '\u{00B1}';
    pub const GLOBE: char = '\u{25CE}';
    pub const TRANSLATE: char = '\u{6587}';
    pub const SETTINGS: char = '\u{2699}';
    pub const PLUGIN: char = '\u{2318}';
    pub const POWER: char = '\u{2715}';
    pub const REFRESH: char = '\u{21BB}';
    pub const BACK: char = '\u{2190}';
    pub const WARNING: char = '\u{26A0}';
    pub const RETURN: char = '\u{23CE}';
}

pub fn icon_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("icons".into()))
}

/// Semibold UI text (Segoe UI Semibold + YaHei Bold on Windows; SF Pro + PingFang SC Semibold on macOS).
pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

#[cfg(windows)]
pub fn install_fonts(ctx: &egui::Context) {
    let fonts = r"C:\Windows\Fonts";
    let load = |names: &[&str]| {
        names
            .iter()
            .find_map(|n| std::fs::read(format!(r"{fonts}\{n}")).ok())
    };

    let both = || {
        vec![
            InsertFontFamily {
                family: FontFamily::Proportional,
                priority: FontPriority::Highest,
            },
            InsertFontFamily {
                family: FontFamily::Monospace,
                priority: FontPriority::Lowest,
            },
        ]
    };
    // Latin first (Segoe UI Variable / Segoe UI), CJK after it so Chinese falls back to YaHei.
    if let Some(cjk) = load(&["msyh.ttc", "simhei.ttf"]) {
        ctx.add_font(FontInsert::new("cjk", FontData::from_owned(cjk), both()));
    }
    if let Some(latin) = load(&["segoeui.ttf"]) {
        ctx.add_font(FontInsert::new(
            "latin",
            FontData::from_owned(latin),
            both(),
        ));
    }
    // "bold" family: Latin semibold first, then bold CJK, then the regular fonts as fallback.
    let bold = || {
        vec![InsertFontFamily {
            family: FontFamily::Name("bold".into()),
            priority: FontPriority::Lowest,
        }]
    };
    if let Some(latin_b) = load(&["seguisb.ttf", "segoeuib.ttf"]) {
        ctx.add_font(FontInsert::new(
            "latin_bold",
            FontData::from_owned(latin_b),
            bold(),
        ));
    }
    if let Some(cjk_b) = load(&["msyhbd.ttc", "msyh.ttc"]) {
        ctx.add_font(FontInsert::new(
            "cjk_bold",
            FontData::from_owned(cjk_b),
            bold(),
        ));
    }
    if let Some(icons) = load(&["SegoeIcons.ttf", "segmdl2.ttf"]) {
        ctx.add_font(FontInsert::new(
            "icons",
            FontData::from_owned(icons),
            vec![InsertFontFamily {
                family: FontFamily::Name("icons".into()),
                priority: FontPriority::Highest,
            }],
        ));
    }
}

#[cfg(target_os = "macos")]
fn find_pingfang() -> Option<std::path::PathBuf> {
    use std::path::{Path, PathBuf};

    let direct = Path::new("/System/Library/Fonts/PingFang.ttc");
    if direct.is_file() {
        return Some(direct.to_path_buf());
    }
    let assets_root = Path::new("/System/Library/AssetsV2");
    let mut font_dirs: Vec<PathBuf> = std::fs::read_dir(assets_root)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("com_apple_MobileAsset_Font"))
                && p.is_dir()
        })
        .collect();
    font_dirs.sort();
    font_dirs.reverse();
    for dir in font_dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("asset"))
            {
                let candidate = path.join("AssetData").join("PingFang.ttc");
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn ttc_num_fonts(bytes: &[u8]) -> Option<u32> {
    if bytes.len() >= 12 && &bytes[0..4] == b"ttcf" {
        Some(u32::from_be_bytes([
            bytes[8], bytes[9], bytes[10], bytes[11],
        ]))
    } else {
        None
    }
}

#[cfg(target_os = "macos")]
fn load_macos_cjk() -> Option<(FontData, FontData)> {
    use eframe::egui::epaint::text::Blob;
    use std::sync::Arc;

    if let Some(path) = find_pingfang()
        && let Ok(bytes) = std::fs::read(path)
    {
        let indices = match ttc_num_fonts(&bytes) {
            Some(24) => Some((3, 11)),
            Some(18) => Some((2, 8)),
            _ => None,
        };
        if let Some((reg_idx, bold_idx)) = indices {
            let blob: Blob = Arc::new(bytes);
            return Some((
                FontData::from_blob(Arc::clone(&blob), reg_idx),
                FontData::from_blob(blob, bold_idx),
            ));
        }
    }
    if let Ok(bytes) = std::fs::read("/System/Library/Fonts/Hiragino Sans GB.ttc") {
        let bold_idx = if ttc_num_fonts(&bytes).is_some_and(|n| n > 2) {
            2
        } else {
            0
        };
        let blob: Blob = Arc::new(bytes);
        return Some((
            FontData::from_blob(Arc::clone(&blob), 0),
            FontData::from_blob(blob, bold_idx),
        ));
    }
    if let Ok(light) = std::fs::read("/System/Library/Fonts/STHeiti Light.ttc") {
        let regular = FontData::from_owned(light);
        let bold = std::fs::read("/System/Library/Fonts/STHeiti Medium.ttc")
            .ok()
            .map(FontData::from_owned)
            .unwrap_or_else(|| regular.clone());
        return Some((regular, bold));
    }
    None
}

#[cfg(target_os = "macos")]
fn load_macos_latin() -> Option<(FontData, FontData)> {
    use eframe::egui::epaint::text::Blob;
    use std::sync::Arc;

    // Prefer static non-variable faces (HelveticaNeue Regular=0, Medium=10, Bold=1) so epaint
    // never rebuilds a variable-font harfrust instance on every bold text layout.
    if let Ok(bytes) = std::fs::read("/System/Library/Fonts/HelveticaNeue.ttc") {
        let count = ttc_num_fonts(&bytes).unwrap_or(0);
        let bold_idx = if count > 10 {
            10
        } else if count > 1 {
            1
        } else {
            0
        };
        let blob: Blob = Arc::new(bytes);
        return Some((
            FontData::from_blob(Arc::clone(&blob), 0),
            FontData::from_blob(blob, bold_idx),
        ));
    }
    if let Ok(bytes) = std::fs::read("/System/Library/Fonts/SFNS.ttf") {
        let blob: Blob = Arc::new(bytes);
        return Some((
            FontData::from_blob(Arc::clone(&blob), 0),
            FontData::from_blob(blob, 0),
        ));
    }
    None
}

#[cfg(target_os = "macos")]
pub fn install_fonts(ctx: &egui::Context) {
    let cjk = load_macos_cjk();
    let latin = load_macos_latin();

    // Insert CJK before Latin at Highest so Latin renders ASCII and Chinese falls back to CJK.
    // Also register CJK regular in "icons" at Lowest so glyph::TRANSLATE ('文') renders.
    if let Some((cjk_reg, _)) = &cjk {
        ctx.add_font(FontInsert::new(
            "cjk",
            cjk_reg.clone(),
            vec![
                InsertFontFamily {
                    family: FontFamily::Proportional,
                    priority: FontPriority::Highest,
                },
                InsertFontFamily {
                    family: FontFamily::Monospace,
                    priority: FontPriority::Lowest,
                },
                InsertFontFamily {
                    family: FontFamily::Name("icons".into()),
                    priority: FontPriority::Lowest,
                },
            ],
        ));
    }
    if let Some((latin_reg, _)) = &latin {
        ctx.add_font(FontInsert::new(
            "latin",
            latin_reg.clone(),
            vec![
                InsertFontFamily {
                    family: FontFamily::Proportional,
                    priority: FontPriority::Highest,
                },
                InsertFontFamily {
                    family: FontFamily::Monospace,
                    priority: FontPriority::Lowest,
                },
            ],
        ));
    }

    let bold_family = || {
        vec![InsertFontFamily {
            family: FontFamily::Name("bold".into()),
            priority: FontPriority::Lowest,
        }]
    };
    if let Some((_, latin_bold)) = latin {
        ctx.add_font(FontInsert::new("latin_bold", latin_bold, bold_family()));
    }
    if let Some((_, cjk_bold)) = cjk {
        ctx.add_font(FontInsert::new("cjk_bold", cjk_bold, bold_family()));
    }

    if let Ok(symbols) = std::fs::read("/System/Library/Fonts/Apple Symbols.ttf") {
        ctx.add_font(FontInsert::new(
            "icons",
            FontData::from_owned(symbols),
            vec![InsertFontFamily {
                family: FontFamily::Name("icons".into()),
                priority: FontPriority::Highest,
            }],
        ));
    }
    // Zapf Dingbats provides U+2715 (glyph::POWER), which is absent from Apple Symbols and PingFang.
    if let Ok(dingbats) = std::fs::read("/System/Library/Fonts/ZapfDingbats.ttf") {
        ctx.add_font(FontInsert::new(
            "icons_dingbats",
            FontData::from_owned(dingbats),
            vec![InsertFontFamily {
                family: FontFamily::Name("icons".into()),
                priority: FontPriority::Lowest,
            }],
        ));
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn install_fonts(_ctx: &egui::Context) {}

pub fn apply(ctx: &egui::Context, p: &Palette) {
    let mut visuals = if p.dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    visuals.panel_fill = Color32::TRANSPARENT;
    visuals.window_fill = p.card;
    visuals.extreme_bg_color = Color32::TRANSPARENT;
    visuals.override_text_color = Some(p.text);
    visuals.selection.bg_fill = p.accent.gamma_multiply(0.45);
    visuals.selection.stroke.color = p.text;
    visuals.text_cursor.stroke = egui::Stroke::new(2.0, p.accent);
    visuals.widgets.inactive.bg_stroke = egui::Stroke::NONE;
    visuals.widgets.hovered.bg_stroke = egui::Stroke::NONE;
    visuals.widgets.active.bg_stroke = egui::Stroke::NONE;
    ctx.set_visuals(visuals);
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 0.0);
        s.spacing.scroll.bar_width = 4.0;
        s.spacing.scroll.floating = true;
    });
}
