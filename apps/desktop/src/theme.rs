//! Palette tokens, fonts (Spline Sans Mono) and small text helpers.

use std::sync::Arc;

use egui::text::{LayoutJob, TextFormat};
use egui::{
    Color32, Context, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle, Visuals,
};

pub const BG_BASE: Color32 = Color32::from_rgb(0x0E, 0x0E, 0x10);
pub const BG_SURFACE: Color32 = Color32::from_rgb(0x1A, 0x1A, 0x1F);
pub const BG_RAISED: Color32 = Color32::from_rgb(0x25, 0x25, 0x30);
pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(0xE8, 0xE4, 0xDF);
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(0x8A, 0x86, 0x90);
pub const ACCENT: Color32 = Color32::from_rgb(0xE8, 0x77, 0x22);
pub const ACCENT2: Color32 = Color32::from_rgb(0xC9, 0xA8, 0x4C);
pub const SUCCESS: Color32 = Color32::from_rgb(0x3D, 0xBF, 0x72);
pub const WARNING: Color32 = Color32::from_rgb(0xE5, 0xB2, 0x45);
pub const ERROR: Color32 = Color32::from_rgb(0xE0, 0x45, 0x45);
pub const INFO: Color32 = Color32::from_rgb(0x4A, 0x90, 0xD9);
pub const THINKING: Color32 = Color32::from_rgb(0x9B, 0x72, 0xCF);

pub const LETTER_SPACING: f32 = -0.25;
const SPLINE_REGULAR: &str = "spline-regular";
const SPLINE_MEDIUM: &str = "spline-medium";
const SPLINE_BOLD: &str = "spline-bold";

pub fn accent_soft() -> Color32 {
    Color32::from_rgba_unmultiplied(0xE8, 0x77, 0x22, 70)
}

pub fn bold_family() -> FontFamily {
    FontFamily::Name("spline-bold".into())
}

pub fn install(ctx: &Context) {
    let mut fonts = FontDefinitions::default();
    let fallback_prop = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let fallback_mono = fonts
        .families
        .get(&FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();

    fonts.font_data.insert(
        SPLINE_REGULAR.to_owned(),
        Arc::new(FontData::from_static(include_bytes!(
            "../../../assets/fonts/SplineSansMono-Regular.ttf"
        ))),
    );
    fonts.font_data.insert(
        SPLINE_MEDIUM.to_owned(),
        Arc::new(FontData::from_static(include_bytes!(
            "../../../assets/fonts/SplineSansMono-Medium.ttf"
        ))),
    );
    fonts.font_data.insert(
        SPLINE_BOLD.to_owned(),
        Arc::new(FontData::from_static(include_bytes!(
            "../../../assets/fonts/SplineSansMono-Bold.ttf"
        ))),
    );

    let mut proportional = vec![
        SPLINE_REGULAR.to_owned(),
        SPLINE_MEDIUM.to_owned(),
        SPLINE_BOLD.to_owned(),
    ];
    proportional.extend(fallback_prop.iter().cloned());
    fonts
        .families
        .insert(FontFamily::Proportional, proportional);

    let mut monospace = vec![
        SPLINE_REGULAR.to_owned(),
        SPLINE_MEDIUM.to_owned(),
        SPLINE_BOLD.to_owned(),
    ];
    monospace.extend(fallback_mono.iter().cloned());
    fonts.families.insert(FontFamily::Monospace, monospace);

    let mut bold = vec![SPLINE_BOLD.to_owned(), SPLINE_REGULAR.to_owned()];
    bold.extend(fallback_prop.iter().cloned());
    fonts.families.insert(bold_family(), bold);

    ctx.set_fonts(fonts);

    ctx.all_styles_mut(|style| {
        style.text_styles.insert(
            TextStyle::Body,
            FontId::new(13.0, FontFamily::Proportional),
        );
        style.text_styles.insert(
            TextStyle::Button,
            FontId::new(13.0, FontFamily::Proportional),
        );
        style.text_styles.insert(
            TextStyle::Small,
            FontId::new(12.0, FontFamily::Proportional),
        );
        style
            .text_styles
            .insert(TextStyle::Heading, FontId::new(14.0, bold_family()));
        style.text_styles.insert(
            TextStyle::Monospace,
            FontId::new(12.5, FontFamily::Monospace),
        );
    });

    let mut visuals = Visuals::dark();
    visuals.panel_fill = BG_BASE;
    visuals.window_fill = BG_SURFACE;
    visuals.extreme_bg_color = BG_BASE;
    visuals.faint_bg_color = BG_SURFACE;
    visuals.override_text_color = Some(TEXT_PRIMARY);
    visuals.hyperlink_color = INFO;
    visuals.window_stroke = Stroke::new(1.0, BG_RAISED);
    visuals.selection.bg_fill = accent_soft();
    visuals.selection.stroke = Stroke::new(1.0, ACCENT);

    visuals.widgets.noninteractive.bg_fill = BG_SURFACE;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BG_RAISED);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_SECONDARY);

    visuals.widgets.inactive.bg_fill = BG_RAISED;
    visuals.widgets.inactive.weak_bg_fill = BG_RAISED;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BG_RAISED);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    visuals.widgets.inactive.corner_radius = egui::CornerRadius::same(8);

    visuals.widgets.hovered.bg_fill = Color32::from_rgb(0x2E, 0x2E, 0x3A);
    visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(0x2E, 0x2E, 0x3A);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    visuals.widgets.hovered.corner_radius = egui::CornerRadius::same(8);

    visuals.widgets.active.bg_fill = accent_soft();
    visuals.widgets.active.weak_bg_fill = accent_soft();
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    visuals.widgets.active.corner_radius = egui::CornerRadius::same(8);

    ctx.set_visuals(visuals);
}

pub fn job(
    text: impl Into<String>,
    size: f32,
    color: Color32,
    family: FontFamily,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.append(
        &text.into(),
        0.0,
        TextFormat {
            font_id: FontId::new(size, family),
            color,
            extra_letter_spacing: LETTER_SPACING,
            ..Default::default()
        },
    );
    job
}

pub fn text(text: impl Into<String>, size: f32, color: Color32) -> LayoutJob {
    job(text, size, color, FontFamily::Proportional)
}

pub fn bold(text: impl Into<String>, size: f32, color: Color32) -> LayoutJob {
    job(text, size, color, bold_family())
}

pub fn mono(text: impl Into<String>, size: f32, color: Color32) -> LayoutJob {
    job(text, size, color, FontFamily::Monospace)
}

pub fn lerp_color(from: Color32, to: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t) as u8;
    Color32::from_rgb(
        mix(from.r(), to.r()),
        mix(from.g(), to.g()),
        mix(from.b(), to.b()),
    )
}

/// Smooth triangle wave in 0..=1 for a pulsing colour.
pub fn pulse(t: f32) -> f32 {
    let phase = t.rem_euclid(1.0);
    if phase < 0.5 {
        phase * 2.0
    } else {
        (1.0 - phase) * 2.0
    }
}
