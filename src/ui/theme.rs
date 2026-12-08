//! The look: a near-black gaming theme with a red accent, rounded cards, roomier spacing,
//! and the Phosphor icon font (MIT, through egui-phosphor) for the menu and buttons.
//! Status colours stay apart from the accent: green good, amber warning, pink-red problem.

use egui::{Color32, CornerRadius, FontFamily, FontId, Margin, Stroke, TextStyle, Visuals};

pub const BG: Color32 = Color32::from_rgb(0x0d, 0x0e, 0x11);
pub const PANEL: Color32 = Color32::from_rgb(0x12, 0x13, 0x17);
pub const CARD: Color32 = Color32::from_rgb(0x19, 0x1b, 0x21);
pub const CARD_HI: Color32 = Color32::from_rgb(0x21, 0x24, 0x2b);
/// Grid stripes inside a card.
pub const STRIPE: Color32 = Color32::from_rgb(0x1e, 0x20, 0x27);
/// Subsection header bars.
pub const HEADER: Color32 = Color32::from_rgb(0x1f, 0x22, 0x29);
/// The line beside an open subsection.
pub const GUIDE: Color32 = Color32::from_rgb(0x4a, 0x2a, 0x30);
pub const LINE: Color32 = Color32::from_rgb(0x2a, 0x2d, 0x35);
pub const TEXT: Color32 = Color32::from_rgb(0xe8, 0xea, 0xee);
pub const WEAK: Color32 = Color32::from_rgb(0x8c, 0x91, 0x9b);
pub const ACCENT: Color32 = Color32::from_rgb(0xe8, 0x2a, 0x3a);
pub const ACCENT_DIM: Color32 = Color32::from_rgb(0x5a, 0x16, 0x1d);
pub const GOOD: Color32 = Color32::from_rgb(0x4c, 0xd1, 0x7f);
pub const WARN: Color32 = Color32::from_rgb(0xf5, 0xb2, 0x3d);
pub const BAD: Color32 = Color32::from_rgb(0xff, 0x5c, 0x8a);

pub use egui_phosphor::regular as icon;

pub fn apply(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
    ctx.set_fonts(fonts);

    let mut v = Visuals::dark();
    v.panel_fill = PANEL;
    v.window_fill = CARD;
    v.extreme_bg_color = BG;
    v.faint_bg_color = CARD;
    v.window_stroke = Stroke::new(1.0, LINE);
    v.window_corner_radius = CornerRadius::same(10);
    v.menu_corner_radius = CornerRadius::same(8);
    v.hyperlink_color = Color32::from_rgb(0xff, 0x6b, 0x77);
    v.warn_fg_color = WARN;
    v.error_fg_color = BAD;
    v.selection.bg_fill = ACCENT_DIM;
    v.selection.stroke = Stroke::new(1.0, ACCENT);
    v.override_text_color = None;
    let r = CornerRadius::same(6);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = CARD;
    w.noninteractive.weak_bg_fill = CARD;
    w.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
    w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    w.noninteractive.corner_radius = r;
    w.inactive.bg_fill = CARD_HI;
    w.inactive.weak_bg_fill = CARD_HI;
    w.inactive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x34, 0x38, 0x41));
    w.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    w.inactive.corner_radius = r;
    w.hovered.bg_fill = Color32::from_rgb(0x2c, 0x30, 0x39);
    w.hovered.weak_bg_fill = Color32::from_rgb(0x2c, 0x30, 0x39);
    w.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x8a, 0x2a, 0x33));
    w.hovered.fg_stroke = Stroke::new(1.5, Color32::WHITE);
    w.hovered.corner_radius = r;
    w.active.bg_fill = ACCENT;
    w.active.weak_bg_fill = ACCENT;
    w.active.bg_stroke = Stroke::new(1.0, ACCENT);
    w.active.fg_stroke = Stroke::new(1.5, Color32::WHITE);
    w.active.corner_radius = r;
    w.open.bg_fill = CARD_HI;
    w.open.weak_bg_fill = CARD_HI;
    w.open.corner_radius = r;

    ctx.all_styles_mut(|s| {
        s.visuals = v.clone();
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(10.0, 4.0);
        s.spacing.window_margin = Margin::same(12);
        s.spacing.menu_margin = Margin::same(8);
        s.spacing.interact_size.y = 24.0;
        s.text_styles.insert(TextStyle::Heading, FontId::new(22.0, FontFamily::Proportional));
        s.text_styles.insert(TextStyle::Body, FontId::new(14.0, FontFamily::Proportional));
        s.text_styles.insert(TextStyle::Button, FontId::new(14.0, FontFamily::Proportional));
        s.text_styles.insert(TextStyle::Small, FontId::new(11.5, FontFamily::Proportional));
    });
}

/// A rounded card around `add`, full width.
pub fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, LINE))
        .corner_radius(10.0)
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}
