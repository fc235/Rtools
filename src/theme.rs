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

/// Segoe Fluent Icons (Win11) or Segoe MDL2 Assets (Win10) codepoints.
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
}

pub fn icon_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("icons".into()))
}

/// Semibold UI text (Segoe UI Semibold + YaHei Bold).
pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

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
