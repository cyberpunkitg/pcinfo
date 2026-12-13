//! The look: dark themes with rounded cards, roomier spacing and the Phosphor icon font
//! (MIT, through egui-phosphor). Two palettes ("Red", "Snow") are chosen in Settings, and
//! any picture from the user's disk can sit behind the window. Status colours stay apart
//! from the accent: green good, amber/orange warning, pink problem.

use egui::{Color32, CornerRadius, FontFamily, FontId, Margin, RichText, Stroke, TextStyle, Visuals};
use std::sync::RwLock;

#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub bg: Color32,
    /// The side menu.
    pub side: Color32,
    pub card: Color32,
    pub card_hi: Color32,
    /// Grid stripes inside a card.
    pub stripe: Color32,
    /// Subsection header bars.
    pub header: Color32,
    /// The line beside an open subsection.
    pub guide: Color32,
    pub line: Color32,
    pub text: Color32,
    pub weak: Color32,
    pub accent: Color32,
    pub accent_dim: Color32,
    /// Charts, links, hover outlines.
    pub accent2: Color32,
    /// Sparklines.
    pub chart: Color32,
    /// Text on an accent-filled button.
    pub on_accent: Color32,
    pub stop: Color32,
    pub good: Color32,
    pub warn: Color32,
    pub bad: Color32,
    widget_stroke: Color32,
    hover: Color32,
}

impl Palette {
    /// Behind a line under the mouse.
    pub fn hover(&self) -> Color32 {
        self.hover
    }
}

pub const THEMES: [(&str, &str); 2] = [("red", "Red"), ("snow", "Snow")];

const RED: Palette = Palette {
    bg: Color32::from_rgb(0x0d, 0x0e, 0x11),
    side: Color32::from_rgb(0x0d, 0x0e, 0x11),
    card: Color32::from_rgb(0x19, 0x1b, 0x21),
    card_hi: Color32::from_rgb(0x21, 0x24, 0x2b),
    stripe: Color32::from_rgb(0x1e, 0x20, 0x27),
    header: Color32::from_rgb(0x1f, 0x22, 0x29),
    guide: Color32::from_rgb(0x4a, 0x2a, 0x30),
    line: Color32::from_rgb(0x2a, 0x2d, 0x35),
    text: Color32::from_rgb(0xe8, 0xea, 0xee),
    weak: Color32::from_rgb(0x8c, 0x91, 0x9b),
    accent: Color32::from_rgb(0xe8, 0x2a, 0x3a),
    accent_dim: Color32::from_rgb(0x5a, 0x16, 0x1d),
    accent2: Color32::from_rgb(0xff, 0x6b, 0x77),
    chart: Color32::from_rgb(0xe8, 0x2a, 0x3a),
    on_accent: Color32::WHITE,
    stop: Color32::from_rgb(0x55, 0x1a, 0x22),
    good: Color32::from_rgb(0x4c, 0xd1, 0x7f),
    warn: Color32::from_rgb(0xf5, 0xb2, 0x3d),
    bad: Color32::from_rgb(0xff, 0x5c, 0x8a),
    widget_stroke: Color32::from_rgb(0x34, 0x38, 0x41),
    hover: Color32::from_rgb(0x2c, 0x30, 0x39),
};

/// Night-blue snow, gold accent, purple second accent.
const SNOW: Palette = Palette {
    bg: Color32::from_rgb(0x0e, 0x13, 0x22),
    side: Color32::from_rgb(0x0e, 0x13, 0x22),
    card: Color32::from_rgb(0x1a, 0x21, 0x37),
    card_hi: Color32::from_rgb(0x23, 0x2c, 0x47),
    stripe: Color32::from_rgb(0x20, 0x28, 0x40),
    header: Color32::from_rgb(0x21, 0x29, 0x43),
    guide: Color32::from_rgb(0x5a, 0x4a, 0x2a),
    line: Color32::from_rgb(0x2e, 0x38, 0x56),
    text: Color32::from_rgb(0xee, 0xf1, 0xfa),
    weak: Color32::from_rgb(0x9b, 0xa4, 0xc6),
    accent: Color32::from_rgb(0xf2, 0xc1, 0x4e),
    accent_dim: Color32::from_rgb(0x4d, 0x3d, 0x16),
    accent2: Color32::from_rgb(0xa8, 0x7b, 0xff),
    chart: Color32::from_rgb(0xa8, 0x7b, 0xff),
    on_accent: Color32::from_rgb(0x0e, 0x13, 0x22),
    stop: Color32::from_rgb(0x3a, 0x26, 0x5c),
    good: Color32::from_rgb(0x5f, 0xc9, 0x7a),
    warn: Color32::from_rgb(0xff, 0x9a, 0x3c),
    bad: Color32::from_rgb(0xff, 0x5c, 0xa8),
    widget_stroke: Color32::from_rgb(0x36, 0x41, 0x63),
    hover: Color32::from_rgb(0x2b, 0x35, 0x55),
};

static CURRENT: RwLock<(Palette, &str)> = RwLock::new((RED, "red"));

/// The palette in use.
pub fn p() -> Palette {
    CURRENT.read().unwrap_or_else(|e| e.into_inner()).0
}

pub fn name() -> &'static str {
    CURRENT.read().unwrap_or_else(|e| e.into_inner()).1
}

/// See-through version of a colour (premultiplied alpha).
fn alpha(c: Color32, a: u8) -> Color32 {
    let k = a as f32 / 255.0;
    Color32::from_rgba_premultiplied((c.r() as f32 * k) as u8, (c.g() as f32 * k) as u8, (c.b() as f32 * k) as u8, a)
}

pub use egui_phosphor::regular as icon;

/// The icon in the menu's title, per theme.
pub fn brand_icon() -> (&'static str, Color32) {
    if name() == "snow" { (icon::SNOWFLAKE, p().accent2) } else { (icon::CPU, p().accent) }
}

/// Picks the palette; with a background picture, cards and the menu become see-through.
pub fn apply(ctx: &egui::Context, theme: &str, picture: bool) {
    let (mut pal, key) = match theme {
        "snow" => (SNOW, "snow"),
        _ => (RED, "red"),
    };
    if picture {
        pal.card = alpha(pal.card, 220);
        pal.card_hi = alpha(pal.card_hi, 232);
        pal.stripe = alpha(pal.stripe, 225);
        pal.header = alpha(pal.header, 228);
        pal.side = alpha(pal.side, 215);
    }
    *CURRENT.write().unwrap_or_else(|e| e.into_inner()) = (pal, key);

    let mut fonts = egui::FontDefinitions::default();
    egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
    ctx.set_fonts(fonts);

    let mut v = Visuals::dark();
    v.panel_fill = if picture { Color32::TRANSPARENT } else { pal.bg.lerp_to_gamma(pal.card, 0.15) };
    v.window_fill = pal.card.to_opaque();
    v.extreme_bg_color = pal.bg;
    v.faint_bg_color = pal.card;
    v.window_stroke = Stroke::new(1.0, pal.line);
    v.window_corner_radius = CornerRadius::same(10);
    v.menu_corner_radius = CornerRadius::same(8);
    v.hyperlink_color = pal.accent2;
    v.warn_fg_color = pal.warn;
    v.error_fg_color = pal.bad;
    v.selection.bg_fill = pal.accent_dim;
    v.selection.stroke = Stroke::new(1.0, pal.accent);
    v.override_text_color = None;
    let r = CornerRadius::same(6);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = pal.card;
    w.noninteractive.weak_bg_fill = pal.card;
    w.noninteractive.bg_stroke = Stroke::new(1.0, pal.line);
    w.noninteractive.fg_stroke = Stroke::new(1.0, pal.text);
    w.noninteractive.corner_radius = r;
    w.inactive.bg_fill = pal.card_hi;
    w.inactive.weak_bg_fill = pal.card_hi;
    w.inactive.bg_stroke = Stroke::new(1.0, pal.widget_stroke);
    w.inactive.fg_stroke = Stroke::new(1.0, pal.text);
    w.inactive.corner_radius = r;
    w.hovered.bg_fill = pal.hover;
    w.hovered.weak_bg_fill = pal.hover;
    w.hovered.bg_stroke = Stroke::new(1.0, pal.accent2.gamma_multiply(0.7));
    w.hovered.fg_stroke = Stroke::new(1.5, Color32::WHITE);
    w.hovered.corner_radius = r;
    w.active.bg_fill = pal.accent;
    w.active.weak_bg_fill = pal.accent;
    w.active.bg_stroke = Stroke::new(1.0, pal.accent);
    // Also the "strong" text colour, so it stays white whatever the accent.
    w.active.fg_stroke = Stroke::new(1.5, Color32::WHITE);
    w.active.corner_radius = r;
    w.open.bg_fill = pal.card_hi;
    w.open.weak_bg_fill = pal.card_hi;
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

/// The background picture: decoded on a thread, then drawn behind every panel.
pub struct Background {
    path: String,
    /// Veil over the picture, 0 (none) to 1 (opaque).
    pub dim: f32,
    tex: Option<egui::TextureHandle>,
    pending: Option<std::sync::mpsc::Receiver<Result<egui::ColorImage, String>>>,
    pub error: Option<String>,
}

impl Background {
    pub fn new() -> Self {
        Self { path: String::new(), dim: 0.6, tex: None, pending: None, error: None }
    }

    /// Loads `path` (empty = no picture) when it changed.
    pub fn set(&mut self, ctx: &egui::Context, path: &str, dim: f32) {
        self.dim = dim;
        if path == self.path {
            return;
        }
        self.path = path.to_string();
        self.tex = None;
        self.error = None;
        self.pending = None;
        if path.is_empty() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let (p, c) = (path.to_string(), ctx.clone());
        let _ = std::thread::Builder::new().name("background".into()).spawn(move || {
            let r = std::fs::read(&p)
                .map_err(|e| e.to_string())
                .and_then(|b| image::load_from_memory(&b).map_err(|e| e.to_string()))
                .map(|img| {
                    // Big photos are scaled down: the window is never larger than a screen.
                    let img = if img.width() > 2560 || img.height() > 2560 { img.resize(2560, 2560, image::imageops::FilterType::Triangle) } else { img };
                    let rgba = img.to_rgba8();
                    egui::ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], rgba.as_raw())
                });
            let _ = tx.send(r);
            c.request_repaint();
        });
        self.pending = Some(rx);
    }

    pub fn active(&self) -> bool {
        !self.path.is_empty() && self.error.is_none()
    }

    /// Paints the picture, cropped to fill the window, under a veil of the theme's background.
    pub fn paint(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.pending
            && let Ok(r) = rx.try_recv()
        {
            match r {
                Ok(img) => self.tex = Some(ctx.load_texture("background", img, egui::TextureOptions::LINEAR)),
                Err(e) => self.error = Some(e),
            }
            self.pending = None;
        }
        let Some(tex) = &self.tex else { return };
        let rect = ctx.content_rect();
        let [iw, ih] = tex.resolution().map(|v| v as f32);
        let (ra, ia) = (rect.width() / rect.height(), iw / ih);
        let uv = if ia > ra {
            let k = ra / ia;
            egui::Rect::from_min_max(egui::pos2((1.0 - k) / 2.0, 0.0), egui::pos2((1.0 + k) / 2.0, 1.0))
        } else {
            // Taller than the window: keep a bit more of the top (faces, skies).
            let k = ia / ra;
            let top = 0.3 * (1.0 - k);
            egui::Rect::from_min_max(egui::pos2(0.0, top), egui::pos2(1.0, top + k))
        };
        let painter = ctx.layer_painter(egui::LayerId::background());
        painter.image(tex.id(), rect, uv, Color32::WHITE);
        let bg = p().bg;
        painter.rect_filled(rect, 0.0, Color32::from_rgba_unmultiplied(bg.r(), bg.g(), bg.b(), (self.dim.clamp(0.0, 1.0) * 255.0) as u8));
    }
}

/// Asks for a picture with the Windows file dialog. None when cancelled.
pub fn pick_picture() -> Option<String> {
    use windows::core::w;
    pick_file(w!("Background picture"), w!("Pictures (JPEG, PNG)"), w!("*.jpg;*.jpeg;*.png"))
}

/// The Windows file dialog for one kind of file. None when cancelled.
pub fn pick_file(title: windows::core::PCWSTR, kind: windows::core::PCWSTR, pattern: windows::core::PCWSTR) -> Option<String> {
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx};
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH};
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let filters = [COMDLG_FILTERSPEC { pszName: kind, pszSpec: pattern }];
        let _ = d.SetFileTypes(&filters);
        let _ = d.SetTitle(title);
        d.Show(None).ok()?;
        let item = d.GetResult().ok()?;
        let s = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = s.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(s.0 as *const _));
        path
    }
}

/// A rounded card around `add`, full width.
pub fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let pal = p();
    egui::Frame::new()
        .fill(pal.card)
        .stroke(Stroke::new(1.0, pal.line))
        .corner_radius(10.0)
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// Opens a [`collapsing`] subsection that is about to be drawn in the same `ui`.
pub fn open_section(ui: &mut egui::Ui, id: impl std::hash::Hash + std::fmt::Debug) {
    let key = ui.make_persistent_id(id);
    ui.data_mut(|d| d.insert_persisted(key, true));
}

/// A collapsible subsection: a full-width header bar with a caret and, when open, its body
/// indented beside a 2 px guide line.
pub fn collapsing<R>(ui: &mut egui::Ui, title: impl AsRef<str>, id: impl std::hash::Hash + std::fmt::Debug, default_open: bool, add: impl FnOnce(&mut egui::Ui) -> R) {
    let pal = p();
    let key = ui.make_persistent_id(id);
    let mut open = ui.data_mut(|d| *d.get_persisted_mut_or(key, default_open));
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 28.0), egui::Sense::click());
    if resp.clicked() {
        open = !open;
        ui.data_mut(|d| d.insert_persisted(key, open));
    }
    let painter = ui.painter();
    painter.rect_filled(rect, 6.0, if resp.hovered() { pal.card_hi } else { pal.header });
    let caret = if open { icon::CARET_DOWN } else { icon::CARET_RIGHT };
    let cc = if open || resp.hovered() { pal.accent } else { pal.weak };
    painter.text(rect.left_center() + egui::vec2(14.0, 0.0), egui::Align2::CENTER_CENTER, caret, FontId::proportional(14.0), cc);
    painter.text(rect.left_center() + egui::vec2(28.0, 0.0), egui::Align2::LEFT_CENTER, title.as_ref(), FontId::proportional(14.5), pal.text);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if open {
        let r = egui::Frame::new().inner_margin(Margin { left: 18, right: 0, top: 4, bottom: 2 }).show(ui, |ui| {
            add(ui);
        });
        let x = r.response.rect.left() + 13.0;
        ui.painter().line_segment([egui::pos2(x, r.response.rect.top() + 2.0), egui::pos2(x, r.response.rect.bottom() - 2.0)], Stroke::new(2.0, pal.guide));
    }
}

/// A page or card title with the accent bar on its left.
pub fn title(ui: &mut egui::Ui, text: impl AsRef<str>) {
    let pal = p();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 28.0), egui::Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(egui::Rect::from_min_size(rect.min + egui::vec2(0.0, 4.0), egui::vec2(4.0, 20.0)), 2.0, pal.accent);
    painter.text(rect.left_center() + egui::vec2(14.0, 0.0), egui::Align2::LEFT_CENTER, text.as_ref(), FontId::proportional(20.0), pal.text);
}

/// A card with a title, grid stripes tuned to show on it.
pub fn titled_card<R>(ui: &mut egui::Ui, heading: impl AsRef<str>, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    card(ui, |ui| {
        let pal = p();
        ui.visuals_mut().faint_bg_color = pal.stripe;
        let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 24.0), egui::Sense::hover());
        let painter = ui.painter();
        painter.rect_filled(egui::Rect::from_min_size(rect.min + egui::vec2(-12.0, 3.0), egui::vec2(4.0, 18.0)), 2.0, pal.accent);
        painter.text(rect.left_center(), egui::Align2::LEFT_CENTER, heading.as_ref(), FontId::proportional(17.0), pal.text);
        ui.add_space(4.0);
        add(ui)
    })
}

/// The big start button (accent) and its stop counterpart.
pub fn start_button(text: &str) -> egui::Button<'static> {
    let pal = p();
    egui::Button::new(RichText::new(format!("{}  {text}", icon::PLAY)).size(15.5).strong().color(pal.on_accent))
        .fill(pal.accent)
        .corner_radius(8.0)
        .min_size(egui::vec2(120.0, 32.0))
}

pub fn stop_button(text: &str) -> egui::Button<'static> {
    let pal = p();
    egui::Button::new(RichText::new(format!("{}  {text}", icon::STOP)).size(15.5).strong().color(Color32::WHITE))
        .fill(pal.stop)
        .stroke(Stroke::new(1.0, pal.accent))
        .corner_radius(8.0)
        .min_size(egui::vec2(120.0, 32.0))
}
