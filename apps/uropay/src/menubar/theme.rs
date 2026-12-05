//! Look of UroPay's windows — the voice panel and the settings window share it: palette,
//! card, fonts, widget style, drawn badges and buttons.
//!
//! Everything is drawn with egui primitives: no images, no extra crates. Fonts come from the
//! system when they exist (`/System/Library/Fonts/Supplemental/Arial*.ttf`); otherwise egui's
//! built-in font is used for both weights, so a missing file never breaks the panel.

use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Pos2, Rect,
    RichText, Sense, Shadow, Stroke,
};

/// Transparent room around the card for its shadow, on each side, in points.
pub const SHADOW_ROOM: u8 = 12;

/// Name of the bold font family.
const SEMIBOLD: &str = "uropay-semibold";

/// Colors of one appearance (light or dark).
#[derive(Clone, Copy)]
pub struct Palette {
    /// Window background behind the cards (settings window).
    pub window: Color32,
    pub card: Color32,
    pub text: Color32,
    pub secondary: Color32,
    pub tertiary: Color32,
    pub chip: Color32,
    pub blue: Color32,
    pub green: Color32,
    pub red: Color32,
    pub orange: Color32,
    pub button: Color32,
    pub border: Color32,
}

/// System-like colors for the current appearance.
#[must_use]
pub fn palette(dark: bool) -> Palette {
    if dark {
        Palette {
            window: Color32::from_rgb(24, 24, 27),
            card: Color32::from_rgb(38, 38, 42),
            text: Color32::from_rgb(245, 245, 247),
            secondary: Color32::from_rgb(174, 174, 178),
            tertiary: Color32::from_rgb(120, 120, 126),
            chip: Color32::from_rgb(54, 54, 60),
            blue: Color32::from_rgb(10, 132, 255),
            green: Color32::from_rgb(48, 209, 88),
            red: Color32::from_rgb(255, 69, 58),
            orange: Color32::from_rgb(255, 159, 10),
            button: Color32::from_rgb(64, 64, 70),
            border: Color32::from_white_alpha(18),
        }
    } else {
        Palette {
            window: Color32::from_rgb(242, 242, 246),
            card: Color32::from_rgb(252, 252, 253),
            text: Color32::from_rgb(29, 29, 31),
            secondary: Color32::from_rgb(110, 110, 115),
            tertiary: Color32::from_rgb(160, 160, 166),
            chip: Color32::from_rgb(240, 240, 243),
            blue: Color32::from_rgb(0, 122, 255),
            green: Color32::from_rgb(40, 180, 75),
            red: Color32::from_rgb(235, 60, 50),
            orange: Color32::from_rgb(240, 140, 0),
            button: Color32::from_rgb(232, 232, 236),
            border: Color32::from_black_alpha(14),
        }
    }
}

/// Installs the system fonts if present; always defines the bold family.
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let read = |path: &str| std::fs::read(path).ok();
    let regular = read("/System/Library/Fonts/Supplemental/Arial.ttf");
    let bold = read("/System/Library/Fonts/Supplemental/Arial Bold.ttf");

    if let Some(bytes) = regular {
        fonts.font_data.insert(
            "uropay-regular".to_owned(),
            Arc::new(FontData::from_owned(bytes)),
        );
        if let Some(list) = fonts.families.get_mut(&FontFamily::Proportional) {
            list.insert(0, "uropay-regular".to_owned());
        }
    }
    let mut bold_family = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    if let Some(bytes) = bold {
        fonts.font_data.insert(
            "uropay-bold".to_owned(),
            Arc::new(FontData::from_owned(bytes)),
        );
        bold_family.insert(0, "uropay-bold".to_owned());
    }
    fonts
        .families
        .insert(FontFamily::Name(SEMIBOLD.into()), bold_family);
    ctx.set_fonts(fonts);
}

/// Regular text of `size` points.
#[must_use]
pub fn regular(size: f32) -> FontId {
    FontId::proportional(size)
}

/// Bold text of `size` points (falls back to regular when no bold font was found).
#[must_use]
pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SEMIBOLD.into()))
}

/// The rounded card with a soft shadow; the window around it is transparent.
pub fn card(p: &Palette, radius: u8, margin: Margin) -> egui::Frame {
    let room = i8::try_from(SHADOW_ROOM).unwrap_or(12);
    egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0_f32, p.border))
        .corner_radius(CornerRadius::same(radius))
        .inner_margin(margin)
        .outer_margin(Margin::same(room))
        .shadow(Shadow {
            offset: [0, 4],
            blur: 14,
            spread: 0,
            color: Color32::from_black_alpha(48),
        })
}

/// A flat card for a section of the settings window.
pub fn section_card(p: &Palette) -> egui::Frame {
    egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0_f32, p.border))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(14, 12))
}

/// Installs the settings window's widget style for both appearances, so it follows the
/// system switch between light and dark by itself.
pub fn install_style(ctx: &egui::Context) {
    for (theme, dark) in [(egui::Theme::Dark, true), (egui::Theme::Light, false)] {
        let style = window_style(&ctx.style_of(theme), dark);
        ctx.set_style_of(theme, style);
    }
}

/// The widget style of the settings window, from the same palette as the voice panel:
/// rounded controls, system-like fills, blue selection, comfortable spacing.
fn window_style(base: &egui::Style, dark: bool) -> egui::Style {
    let p = palette(dark);
    let mut style = base.clone();
    let mut visuals = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    visuals.panel_fill = p.window;
    visuals.window_fill = p.card;
    visuals.extreme_bg_color = p.chip;
    visuals.faint_bg_color = p.chip;
    visuals.hyperlink_color = p.blue;
    visuals.selection.bg_fill = p.blue.gamma_multiply(0.35);
    visuals.selection.stroke = Stroke::new(1.0_f32, p.blue);
    visuals.override_text_color = Some(p.text);
    visuals.weak_text_color = Some(p.secondary);
    let radius = CornerRadius::same(8);
    for (widget, fill) in [
        (&mut visuals.widgets.inactive, p.button),
        (&mut visuals.widgets.hovered, p.button.gamma_multiply(1.12)),
        (&mut visuals.widgets.active, p.button.gamma_multiply(0.9)),
        (&mut visuals.widgets.open, p.button),
    ] {
        widget.bg_fill = fill;
        widget.weak_bg_fill = fill;
        widget.corner_radius = radius;
        widget.bg_stroke = Stroke::NONE;
        widget.fg_stroke = Stroke::new(1.0_f32, p.text);
    }
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, p.border);
    visuals.widgets.noninteractive.corner_radius = radius;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, p.text);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, p.border);
    style.visuals = visuals;

    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(12.0, 5.0);
    style.spacing.interact_size.y = 28.0;
    style.spacing.scroll.bar_width = 6.0;
    style.text_styles = [
        (egui::TextStyle::Heading, semibold(15.0)),
        (egui::TextStyle::Body, regular(13.5)),
        (egui::TextStyle::Button, regular(13.5)),
        (egui::TextStyle::Small, regular(11.5)),
        (egui::TextStyle::Monospace, FontId::monospace(12.5)),
    ]
    .into();
    style
}

/// A blue primary button (white text), for the one main action of a section.
pub fn primary<'a>(p: &Palette, text: &'a str) -> egui::Button<'a> {
    egui::Button::new(
        RichText::new(text)
            .font(semibold(13.5))
            .color(Color32::WHITE),
    )
    .fill(p.blue)
    .corner_radius(CornerRadius::same(8))
}

/// A small drawn status dot and its text: no glyph needed from the font.
pub fn status_dot(ui: &mut egui::Ui, color: Color32, text: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (rect, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), Sense::hover());
        ui.painter().circle_filled(rect.center(), 4.0, color);
        ui.label(RichText::new(text).color(color));
    });
}

/// A centered, wrapping label.
pub fn centered(ui: &mut egui::Ui, text: impl Into<String>, font: FontId, color: Color32) {
    ui.vertical_centered(|ui| {
        ui.label(RichText::new(text.into()).font(font).color(color));
    });
}

/// A small rounded chip with `text`, centered.
pub fn chip(ui: &mut egui::Ui, p: &Palette, text: &str, font: FontId) {
    ui.vertical_centered(|ui| {
        egui::Frame::new()
            .fill(p.chip)
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::symmetric(10, 4))
            .show(ui, |ui| {
                ui.label(RichText::new(text).font(font).color(p.secondary));
            });
    });
}

fn button(ui: &mut egui::Ui, text: &str, fill: Color32, color: Color32, width: f32) -> bool {
    ui.add_sized(
        [width, 30.0],
        egui::Button::new(RichText::new(text).font(semibold(13.0)).color(color))
            .fill(fill)
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(9)),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
    .clicked()
}

/// Two equal buttons at the bottom: a plain one on the left, the primary on the right.
pub fn button_pair(ui: &mut egui::Ui, p: &Palette, left: &str, right: &str) -> (bool, bool) {
    let mut clicked = (false, false);
    ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 8.0) / 2.0;
            clicked.0 = button(ui, left, p.button, p.text, width);
            clicked.1 = button(ui, right, p.blue, Color32::WHITE, width);
        });
    });
    clicked
}

/// One full-width plain button at the bottom.
pub fn bottom_button(ui: &mut egui::Ui, p: &Palette, text: &str) -> bool {
    let mut clicked = false;
    ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
        let width = ui.available_width();
        clicked = button(ui, text, p.button, p.text, width);
    });
    clicked
}

/// One full-width primary button at the bottom.
pub fn bottom_primary(ui: &mut egui::Ui, p: &Palette, text: &str) -> bool {
    let mut clicked = false;
    ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
        let width = ui.available_width();
        clicked = button(ui, text, p.blue, Color32::WHITE, width);
    });
    clicked
}

/// A small round «×» button.
pub fn close_button(ui: &mut egui::Ui, p: &Palette) -> bool {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), Sense::click());
    let painter = ui.painter();
    if response.hovered() {
        painter.circle_filled(rect.center(), 11.0, p.chip);
    }
    let c = rect.center();
    let d = 4.0;
    let stroke = Stroke::new(1.6_f32, p.secondary);
    painter.line_segment([c + egui::vec2(-d, -d), c + egui::vec2(d, d)], stroke);
    painter.line_segment([c + egui::vec2(-d, d), c + egui::vec2(d, -d)], stroke);
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

/// Five bars bouncing like a voice level, inside `rect`; `t` is seconds since start.
pub fn voice_bars(painter: &egui::Painter, rect: Rect, t: f32, color: Color32) {
    let bars = 5;
    let gap = 2.5;
    #[allow(clippy::cast_precision_loss)] // five bars
    let width = (rect.width() - gap * (bars as f32 - 1.0)) / bars as f32;
    for index in 0..bars {
        #[allow(clippy::cast_precision_loss)]
        let i = index as f32;
        let level = 0.35 + 0.65 * (0.5 + 0.5 * (t * 7.0 + i * 1.3).sin()).powf(1.5);
        let height = rect.height() * level;
        let x = rect.left() + i * (width + gap);
        let bar = Rect::from_min_size(
            egui::pos2(x, rect.center().y - height / 2.0),
            egui::vec2(width, height),
        );
        painter.rect_filled(bar, CornerRadius::same(2), color);
    }
}

/// A spinner of eight dots.
pub fn activity(painter: &egui::Painter, center: Pos2, r: f32, t: f32, color: Color32) {
    let dots = 8;
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    let head = ((t * 10.0) as i64).rem_euclid(dots) as f32;
    for index in 0..dots {
        #[allow(clippy::cast_precision_loss)]
        let i = index as f32;
        let angle = i / dots as f32 * std::f32::consts::TAU;
        let age = (head - i).rem_euclid(dots as f32) / dots as f32;
        let alpha = 1.0 - age * 0.8;
        let pos = center + egui::vec2(angle.cos(), angle.sin()) * r * 0.8;
        painter.circle_filled(pos, r * 0.16, color.gamma_multiply(alpha));
    }
}

/// A filled circle with «!».
pub fn alert_badge(painter: &egui::Painter, center: Pos2, r: f32, color: Color32) {
    painter.circle_filled(center, r, color);
    let stroke = Stroke::new(r * 0.16, Color32::WHITE);
    painter.line_segment(
        [
            center + egui::vec2(0.0, -r * 0.45),
            center + egui::vec2(0.0, r * 0.12),
        ],
        stroke,
    );
    painter.circle_filled(center + egui::vec2(0.0, r * 0.42), r * 0.1, Color32::WHITE);
}

/// A filled circle with a check mark.
pub fn check_badge(painter: &egui::Painter, center: Pos2, r: f32, color: Color32) {
    painter.circle_filled(center, r, color);
    let stroke = Stroke::new(r * 0.16, Color32::WHITE);
    let a = center + egui::vec2(-r * 0.42, 0.0);
    let b = center + egui::vec2(-r * 0.1, r * 0.32);
    let c = center + egui::vec2(r * 0.45, -r * 0.3);
    painter.line_segment([a, b], stroke);
    painter.line_segment([b, c], stroke);
}

/// A stylized fingerprint: concentric arcs.
pub fn touch_id_badge(painter: &egui::Painter, center: Pos2, r: f32, color: Color32) {
    for ring in 1..=4 {
        #[allow(clippy::cast_precision_loss)]
        let radius = r * ring as f32 / 4.0;
        let points: Vec<Pos2> = (0..=24)
            .map(|step| {
                #[allow(clippy::cast_precision_loss)]
                let angle = std::f32::consts::PI * (1.1 + 0.8 * step as f32 / 24.0) - 0.3;
                center + egui::vec2(angle.cos(), angle.sin()) * radius
            })
            .collect();
        painter.add(egui::Shape::line(points, Stroke::new(r * 0.09, color)));
        let lower: Vec<Pos2> = (0..=16)
            .map(|step| {
                #[allow(clippy::cast_precision_loss)]
                let angle = std::f32::consts::PI * (0.15 + 0.5 * step as f32 / 16.0);
                center + egui::vec2(angle.cos(), angle.sin()) * radius
            })
            .collect();
        painter.add(egui::Shape::line(lower, Stroke::new(r * 0.09, color)));
    }
}
