//! The *Frailty* palette (SPEC §5) and the global egui style.
//!
//! Text never sits on the sage or concrete fields directly (railing white
//! there is only 3.5:1): every caption, value and label is printed on a
//! charcoal "label tape" plate, or in charcoal on a lit accent. The pairs
//! the widgets use are listed in [`TEXT_PAIRS`] and tested for 4.5:1.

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

/// Dimmed railing for secondary text and inactive tracks (6:1 on WELL).
pub const RAILING_DIM: Color32 = Color32::from_rgb(0x9A, 0x9E, 0x9C);
/// Magenta lifted for text and lit fills (magenta itself is 4.1:1 on WELL).
pub const MAGENTA_LIT: Color32 = Color32::from_rgb(0xE2, 0x7A, 0xA6);
/// Sage pressed into shadow: Full Wall steps and quiet fields.
pub const SAGE_DEEP: Color32 = Color32::from_rgb(0x4A, 0x52, 0x44);
/// Sun-bleached grey-sage: the Full Wall level bar, lighter than the sage
/// panel and clear of the well, but without the event accents' chroma.
pub const SAGE_PALE: Color32 = Color32::from_rgb(0x86, 0x8D, 0x7E);
/// A faint lighter wash of the canvas (sun-bleached top of a panel).
pub const BLEACH: Color32 = Color32::from_rgba_premultiplied(0x1C, 0x1C, 0x1A, 0x1C);

/// The colour to print text in on WELL for an accent (magenta is lifted).
pub fn text_on_well(accent: Color32) -> Color32 {
    if accent == MAGENTA {
        MAGENTA_LIT
    } else {
        accent
    }
}

/// The colour to fill a lit cell with, so WELL text on it stays legible.
pub fn lit_fill(accent: Color32) -> Color32 {
    text_on_well(accent)
}

/// The 1 px structural line.
pub fn rail() -> Stroke {
    Stroke::new(1.0_f32, RAILING)
}

pub fn mono(size: f32) -> FontId {
    FontId::monospace(size)
}

/// Text sizes at 100 % (the window scale multiplies them).
pub const TEXT_CAPTION: f32 = 10.0;
pub const TEXT_BODY: f32 = 11.0;
pub const TEXT_HEADER: f32 = 12.0;
pub const TEXT_TITLE: f32 = 18.0;

/// WCAG relative luminance of an sRGB colour.
pub fn luminance(c: Color32) -> f32 {
    let lin = |v: u8| {
        let v = f32::from(v) / 255.0;
        if v <= 0.040_45 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
}

/// WCAG contrast ratio of two opaque colours (1..21).
pub fn contrast(a: Color32, b: Color32) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// Every (text, background) pair the editor prints.
pub const TEXT_PAIRS: &[(Color32, Color32)] = &[
    (RAILING, WELL),
    (RAILING_DIM, WELL),
    (AMBER, WELL),
    (CYAN, WELL),
    (ACID, WELL),
    (MAGENTA_LIT, WELL),
    // Charcoal on lit cells, lit step blocks and lit buttons.
    (WELL, AMBER),
    (WELL, CYAN),
    (WELL, ACID),
    (WELL, MAGENTA_LIT),
    (WELL, RAILING),
    (WELL, RAILING_DIM),
];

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
    v.text_cursor.stroke = Stroke::new(2.0_f32, AMBER);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_text_pair_reaches_4_5_to_1() {
        for (fg, bg) in TEXT_PAIRS {
            let c = contrast(*fg, *bg);
            assert!(c >= 4.5, "{fg:?} on {bg:?}: {c:.2}");
        }
        // The reason text needs plates: railing on the fields is too weak.
        assert!(contrast(RAILING, SAGE) < 4.5 && contrast(RAILING, CANVAS) < 4.5);
        assert!(contrast(MAGENTA, WELL) < 4.5 && contrast(text_on_well(MAGENTA), WELL) >= 4.5);
        for a in ACCENTS {
            assert!(contrast(text_on_well(a), WELL) >= 4.5);
            assert!(contrast(WELL, lit_fill(a)) >= 4.5);
        }
    }

    #[test]
    fn captions_are_at_least_10_px_at_100_percent() {
        for size in [TEXT_CAPTION, TEXT_BODY, TEXT_HEADER, TEXT_TITLE] {
            assert!(size >= 10.0);
        }
    }
}
