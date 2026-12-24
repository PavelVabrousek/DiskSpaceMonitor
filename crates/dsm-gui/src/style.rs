//! Colors and fonts.

use dsm_core::stats::Category;
use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle, Theme, Vec2,
};

/// The colors of one theme.
#[derive(Clone, Copy)]
pub struct Palette {
    pub surface: Color32,
    pub raised: Color32,
    pub hover: Color32,
    pub selected: Color32,
    pub line: Color32,
    pub text: Color32,
    pub quiet: Color32,
    pub accent: Color32,
    pub warning: Color32,
    /// Text and outlines of actions that cannot be undone.
    pub danger: Color32,
    /// Behind white text.
    pub danger_fill: Color32,
    pub button: Color32,
    dark: bool,
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

const LIGHT: Palette = Palette {
    surface: rgb(0xFFFFFF),
    raised: rgb(0xF4F4F3),
    hover: rgb(0xECECEB),
    selected: rgb(0xCCE3FD),
    line: rgb(0xDCDCDA),
    text: rgb(0x191919),
    quiet: rgb(0x5F5F5F),
    accent: rgb(0x2370CD),
    warning: rgb(0x9A4B00),
    danger: rgb(0xB3261E),
    danger_fill: rgb(0xB3261E),
    button: rgb(0x2370CD),
    dark: false,
};
const DARK: Palette = Palette {
    surface: rgb(0x191919),
    raised: rgb(0x242424),
    hover: rgb(0x303030),
    selected: rgb(0x0E3D7E),
    line: rgb(0x3A3A3A),
    text: rgb(0xEFEFEF),
    quiet: rgb(0xA6A6A6),
    accent: rgb(0x519CED),
    warning: rgb(0xF0A04B),
    danger: rgb(0xFF8A80),
    danger_fill: rgb(0xB3261E),
    button: rgb(0x2370CD),
    dark: true,
};

pub fn palette(ui: &egui::Ui) -> Palette {
    if ui.visuals().dark_mode { DARK } else { LIGHT }
}

impl Palette {
    /// Fixed color per category. The hues were checked for color-blind readers next to each
    /// other; labels, the hover text and highlighting carry the meaning as well.
    pub fn category(&self, c: Category) -> Color32 {
        let (light, dark) = match c {
            Category::Images => (0x257DE0, 0x338CED),
            Category::Video => (0xF47230, 0xE76624),
            Category::Documents => (0x00B894, 0x00A888),
            Category::Archives => (0xF2A600, 0xD28E05),
            Category::Audio => (0xEE7FAC, 0xE24D8B),
            Category::Code => (0x008A17, 0x0AAC23),
            Category::Applications => (0x6A4CE2, 0x9887EF),
            Category::System => (0x7C8088, 0x7A7F88),
            Category::Other => (0xBDBBB5, 0x55534F),
        };
        rgb(if self.dark { dark } else { light })
    }

    /// The same color, faded so that highlighted blocks stand out.
    pub fn faded(&self, c: Color32) -> Color32 {
        c.lerp_to_gamma(self.surface, 0.82)
    }

    /// Black or white, whichever is easier to read on `on`.
    pub fn ink(on: Color32) -> Color32 {
        let lin = |v: u8| (f32::from(v) / 255.0).powf(2.2);
        let l = 0.2126 * lin(on.r()) + 0.7152 * lin(on.g()) + 0.0722 * lin(on.b());
        if l > 0.2 { rgb(0x111111) } else { Color32::WHITE }
    }
}

pub fn install(ctx: &egui::Context) {
    // Segoe UI is the usual Windows font. Without it, the built-in font is used.
    if let Some(root) = std::env::var_os("SystemRoot")
        && let Ok(bytes) = std::fs::read(std::path::Path::new(&root).join(r"Fonts\segoeui.ttf"))
    {
        let mut fonts = FontDefinitions::default();
        fonts.font_data.insert("segoe".into(), FontData::from_owned(bytes).into());
        fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "segoe".into());
        ctx.set_fonts(fonts);
    }
    for (theme, p) in [(Theme::Light, LIGHT), (Theme::Dark, DARK)] {
        ctx.style_mut_of(theme, |s| {
            for (style, size) in [
                (TextStyle::Body, 13.5),
                (TextStyle::Button, 13.5),
                (TextStyle::Small, 12.0),
                (TextStyle::Heading, 20.0),
            ] {
                s.text_styles.insert(style, FontId::proportional(size));
            }
            s.spacing.item_spacing = Vec2::new(8.0, 6.0);
            s.spacing.button_padding = Vec2::new(10.0, 4.0);
            s.spacing.interact_size.y = 26.0;
            s.spacing.window_margin = egui::Margin::same(16);
            let v = &mut s.visuals;
            v.panel_fill = p.surface;
            v.window_fill = p.surface;
            v.extreme_bg_color = p.surface;
            v.faint_bg_color = p.raised;
            v.window_stroke = Stroke::new(1.0, p.line);
            v.selection.bg_fill = p.selected;
            v.selection.stroke = Stroke::new(1.0, p.text);
            v.hyperlink_color = p.accent;
            v.warn_fg_color = p.warning;
            v.weak_text_color = Some(p.quiet);
            let w = &mut v.widgets;
            for (state, fill) in [
                (&mut w.noninteractive, p.surface),
                (&mut w.inactive, p.raised),
                (&mut w.hovered, p.hover),
                (&mut w.active, p.selected),
                (&mut w.open, p.hover),
            ] {
                state.bg_fill = fill;
                state.weak_bg_fill = fill;
                state.bg_stroke = Stroke::new(1.0, p.line);
                state.fg_stroke = Stroke::new(1.0, p.text);
                state.corner_radius = CornerRadius::same(5);
                state.expansion = 0.0;
            }
        });
    }
}
