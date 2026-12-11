//! The *Frailty* palette (SPEC §5) and the global egui style.

use nih_plug_egui::egui::{
    self, Color32, CornerRadius, FontFamily, FontId, Stroke, TextStyle, Visuals,
};

/// Primary canvas: faded siding / concrete gray-blue.
pub const CANVAS: Color32 = Color32::from_rgb(0x7C, 0x84, 0x8E);
/// Secondary panels: sun-washed sage / moss.
pub const SAGE: Color32 = Color32::from_rgb(0x76, 0x80, 0x68);
/// Deep shadows and control wells: porch-shadow charcoal.
pub const WELL: Color32 = Color32::from_rgb(0x1E, 0x1F, 0x22);
/// Borders and labels: painted porch-railing off-white.
pub const RAILING: Color32 = Color32::from_rgb(0xEA, 0xEC, 0xEB);
/// Chromatic static accents.
pub const MAGENTA: Color32 = Color32::from_rgb(0xD8, 0x4B, 0x8A);
pub const CYAN: Color32 = Color32::from_rgb(0x48, 0xB8, 0xC8);
pub const ACID: Color32 = Color32::from_rgb(0x78, 0xC8, 0x50);
pub const AMBER: Color32 = Color32::from_rgb(0xD8, 0x98, 0x48);
pub const ACCENTS: [Color32; 4] = [MAGENTA, CYAN, ACID, AMBER];

/// Dimmed railing for secondary text and inactive tracks.
pub const RAILING_DIM: Color32 = Color32::from_rgb(0x9A, 0x9E, 0x9C);

/// The 1 px structural line.
pub fn rail() -> Stroke {
    Stroke::new(1.0_f32, RAILING)
}

pub fn mono(size: f32) -> FontId {
    FontId::monospace(size)
}

/// Text sizes used across the editor.
pub const TEXT_CAPTION: f32 = 9.0;
pub const TEXT_BODY: f32 = 10.0;
pub const TEXT_HEADER: f32 = 11.0;
pub const TEXT_TITLE: f32 = 16.0;

/// Installs fonts and visuals. Call from the editor's `build` callback: the
/// egui `Context` is recreated every time the editor opens.
pub fn install(ctx: &egui::Context) {
    let mut style = (*ctx.style()).clone();
    style.text_styles = [
        (
            TextStyle::Small,
            FontId::new(TEXT_CAPTION, FontFamily::Monospace),
        ),
        (
            TextStyle::Body,
            FontId::new(TEXT_BODY, FontFamily::Monospace),
        ),
        (
            TextStyle::Button,
            FontId::new(TEXT_BODY, FontFamily::Monospace),
        ),
        (
            TextStyle::Monospace,
            FontId::new(TEXT_BODY, FontFamily::Monospace),
        ),
        (
            TextStyle::Heading,
            FontId::new(TEXT_HEADER, FontFamily::Monospace),
        ),
    ]
    .into();
    style.spacing.item_spacing = egui::vec2(2.0, 2.0);
    style.spacing.button_padding = egui::vec2(4.0, 1.0);
    style.interaction.tooltip_delay = 0.4;

    let mut v = Visuals::dark();
    v.override_text_color = Some(RAILING);
    v.panel_fill = CANVAS;
    v.window_fill = WELL;
    v.window_stroke = rail();
    v.window_corner_radius = CornerRadius::ZERO;
    v.menu_corner_radius = CornerRadius::ZERO;
    v.extreme_bg_color = WELL;
    v.selection.bg_fill = CYAN;
    v.selection.stroke = Stroke::new(1.0_f32, WELL);
    for w in [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.corner_radius = CornerRadius::ZERO;
        w.bg_fill = WELL;
        w.weak_bg_fill = WELL;
        w.bg_stroke = rail();
        w.fg_stroke = Stroke::new(1.0_f32, RAILING);
        w.expansion = 0.0;
    }
    style.visuals = v;
    ctx.set_style(style);
}
