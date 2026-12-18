//! Palette tokens, fonts (Spline Sans Mono) and small text helpers.

use std::sync::Arc;

use egui::text::{LayoutJob, TextFormat};
use egui::{
    Color32, Context, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle, Visuals,
};

use std::sync::atomic::{AtomicU8, Ordering};

pub const LETTER_SPACING: f32 = -0.25;
const SPLINE_REGULAR: &str = "spline-regular";
const SPLINE_MEDIUM: &str = "spline-medium";
const SPLINE_BOLD: &str = "spline-bold";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Dark,
    Light,
}

static MODE: AtomicU8 = AtomicU8::new(0);

pub fn mode() -> Mode {
    if MODE.load(Ordering::Relaxed) == 1 {
        Mode::Light
    } else {
        Mode::Dark
    }
}

pub fn set_mode(mode: Mode) {
    MODE.store(
        match mode {
            Mode::Dark => 0,
            Mode::Light => 1,
        },
        Ordering::Relaxed,
    );
}

fn pick(dark: [u8; 3], light: [u8; 3]) -> Color32 {
    let [r, g, b] = match mode() {
        Mode::Dark => dark,
        Mode::Light => light,
    };
    Color32::from_rgb(r, g, b)
}

pub fn bg_base() -> Color32 {
    pick([0x0E, 0x0E, 0x10], [0xF7, 0xF4, 0xEE])
}

pub fn bg_surface() -> Color32 {
    pick([0x1A, 0x1A, 0x1F], [0xFF, 0xFF, 0xFF])
}

pub fn bg_raised() -> Color32 {
    pick([0x25, 0x25, 0x30], [0xE9, 0xE2, 0xD7])
}

pub fn hover_bg() -> Color32 {
    pick([0x2E, 0x2E, 0x3A], [0xDD, 0xD5, 0xC9])
}

pub fn text_primary() -> Color32 {
    pick([0xE8, 0xE4, 0xDF], [0x1C, 0x1C, 0x22])
}

pub fn text_secondary() -> Color32 {
    pick([0x8A, 0x86, 0x90], [0x62, 0x5D, 0x66])
}

pub fn accent() -> Color32 {
    pick([0xE8, 0x77, 0x22], [0xC8, 0x5F, 0x12])
}

pub fn accent2() -> Color32 {
    pick([0xC9, 0xA8, 0x4C], [0x9A, 0x7A, 0x1F])
}

pub fn success() -> Color32 {
    pick([0x3D, 0xBF, 0x72], [0x1F, 0x8F, 0x50])
}

pub fn warning() -> Color32 {
    pick([0xE5, 0xB2, 0x45], [0xA6, 0x70, 0x0A])
}

pub fn error() -> Color32 {
    pick([0xE0, 0x45, 0x45], [0xC5, 0x30, 0x30])
}

pub fn info() -> Color32 {
    pick([0x4A, 0x90, 0xD9], [0x2B, 0x6C, 0xB0])
}

pub fn thinking() -> Color32 {
    pick([0x9B, 0x72, 0xCF], [0x6B, 0x46, 0xC1])
}

pub fn accent_soft() -> Color32 {
    let color = accent();
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 70)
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
        style
            .text_styles
            .insert(TextStyle::Body, FontId::new(13.0, FontFamily::Proportional));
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

    apply_visuals(ctx);
}

/// Applies the active theme's egui visuals (called at startup and when the theme changes).
pub fn apply_visuals(ctx: &Context) {
    let mut visuals = match mode() {
        Mode::Dark => Visuals::dark(),
        Mode::Light => Visuals::light(),
    };
    visuals.panel_fill = bg_base();
    visuals.window_fill = bg_surface();
    visuals.extreme_bg_color = bg_base();
    visuals.faint_bg_color = bg_surface();
    visuals.override_text_color = Some(text_primary());
    visuals.hyperlink_color = info();
    visuals.window_stroke = Stroke::new(1.0, bg_raised());
    visuals.selection.bg_fill = accent_soft();
    visuals.selection.stroke = Stroke::new(1.0, accent());

    visuals.widgets.noninteractive.bg_fill = bg_surface();
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, bg_raised());
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, text_secondary());

    visuals.widgets.inactive.bg_fill = bg_raised();
    visuals.widgets.inactive.weak_bg_fill = bg_raised();
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, bg_raised());
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, text_primary());
    visuals.widgets.inactive.corner_radius = egui::CornerRadius::same(8);

    visuals.widgets.hovered.bg_fill = hover_bg();
    visuals.widgets.hovered.weak_bg_fill = hover_bg();
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, accent());
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, text_primary());
    visuals.widgets.hovered.corner_radius = egui::CornerRadius::same(8);

    visuals.widgets.active.bg_fill = accent_soft();
    visuals.widgets.active.weak_bg_fill = accent_soft();
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, accent());
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, text_primary());
    visuals.widgets.active.corner_radius = egui::CornerRadius::same(8);

    ctx.set_visuals(visuals);
}

pub fn job(text: impl Into<String>, size: f32, color: Color32, family: FontFamily) -> LayoutJob {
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
