//! Board View on Home: the motherboard drawn from [`BoardLayout`], a lamp on every connector
//! (green used, grey free, a ring where the hardware cannot tell), live temperatures on the
//! parts, the devices that hang off it, and a table of all connectors. "Edit layout" (right
//! click) moves the connectors and saves the layout file.

use super::dashboard::Part;
use super::theme::{self, icon};
use crate::board::layout::{self, Source};
use crate::board::topology::{Topology, usb_key};
use crate::board::watch::Board;
use crate::board::{BoardLayout, DeviceId, Element, Group, Status};
use crate::collect::usb::{self, Place};
use crate::sensors::Sensor;
use egui::{Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui, pos2, vec2};

/// Room the list of connected devices needs beside the board.
const SIDE_MIN: f32 = 300.0;

struct Edit {
    layout: BoardLayout,
    error: Option<String>,
}

#[derive(Default)]
pub struct BoardView {
    /// The connector clicked last stays outlined.
    selected: Option<String>,
    /// The device under the mouse in the list or the table (found while drawing the last frame).
    pointed: Option<DeviceId>,
    edit: Option<Edit>,
    /// The table was open in the last frame.
    table_open: bool,
}

/// What a connector shows right now: its lamp and a reading.
struct Live {
    status: Status,
    device: Option<DeviceId>,
    text: String,
    hot: bool,
}

fn val(snap: &[Sensor], id: &str) -> Option<f64> {
    snap.iter().find(|s| s.id == id).map(|s| s.value).filter(|v| v.is_finite())
}

/// The fan channel an element is bound to ("fan:2").
fn fan_channel(e: &Element) -> Option<u8> {
    e.bind.as_ref()?.strip_prefix("fan:")?.parse().ok()
}

/// Memory temperatures come in slot order, one per module; only a full match is trusted.
fn dimm_temp(l: &BoardLayout, e: &Element, snap: &[Sensor]) -> Option<f64> {
    let mut temps: Vec<&Sensor> = snap.iter().filter(|s| s.id.starts_with("mem.dimm") && s.id.ends_with(".temp")).collect();
    temps.sort_by(|a, b| a.id.cmp(&b.id));
    let used: Vec<&str> = l.dimm_slots.iter().filter(|d| d.status == Status::Used).map(|d| d.name.as_str()).collect();
    let i = used.iter().position(|n| *n == e.name)?;
    (temps.len() == used.len()).then(|| temps[i].value)
}

fn live(l: &BoardLayout, e: &Element, snap: &[Sensor]) -> Live {
    let mut out = Live { status: e.status, device: e.device.clone(), text: String::new(), hot: false };
    let mut temp = |t: Option<f64>, limit: f64| {
        if let Some(t) = t {
            out.text = format!("{t:.0} °C");
            out.hot = t >= limit;
        }
    };
    match &e.device {
        Some(DeviceId::Cpu) => {
            temp(val(snap, "cpu.temp"), val(snap, "cpu.temp.limit").map_or(90.0, |l| l - 5.0));
            // Without administrator rights there is no temperature.
            if out.text.is_empty()
                && let Some(load) = val(snap, "cpu.load")
            {
                out.text = format!("{load:.0} %");
            }
        }
        Some(DeviceId::Gpu(g)) => temp(val(snap, &format!("gpu.{g}.temp")), 85.0),
        Some(DeviceId::Drive(n)) => temp(val(snap, &format!("disk.{n}.temp")), 65.0),
        Some(DeviceId::Dimm(_)) => temp(dimm_temp(l, e, snap), 70.0),
        _ => {
            if let Some(n) = fan_channel(e)
                && let Some(rpm) = val(snap, &format!("board.fan{n}"))
            {
                out.status = Status::Used;
                out.device = Some(DeviceId::Fan(n));
                out.text = format!("{rpm:.0} RPM");
            }
        }
    }
    out
}

/// Whether hovering a card on the right points at this connector.
fn belongs(part: Part, group: Group, v: &Live) -> bool {
    match part {
        Part::Cpu => group == Group::Cpu,
        Part::Gpu => matches!(v.device, Some(DeviceId::Gpu(_))),
        Part::Memory => group == Group::Dimm && v.status == Status::Used,
        Part::Storage => matches!(v.device, Some(DeviceId::Drive(_))),
    }
}

fn status_text(s: Status) -> &'static str {
    match s {
        Status::Used => "In use",
        Status::Empty => "Empty",
        Status::Unknown => "Not reported by the hardware",
    }
}

fn lamp(p: &egui::Painter, at: Pos2, r: f32, s: Status) {
    let pal = theme::p();
    match s {
        Status::Used => {
            p.circle_filled(at, r + 2.0, pal.good.gamma_multiply(0.25));
            p.circle_filled(at, r, pal.good);
        }
        Status::Empty => {
            p.circle_filled(at, r, pal.weak.gamma_multiply(0.6));
        }
        Status::Unknown => {
            p.circle_stroke(at, r - 0.5, Stroke::new(1.2, pal.weak.gamma_multiply(0.6)));
        }
    }
}

/// One line of text cut to `w`; returns its width.
fn line(p: &egui::Painter, at: Pos2, anchor: Align2, text: &str, size: f32, color: Color32, w: f32) -> f32 {
    if w < 8.0 || text.is_empty() {
        return 0.0;
    }
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), FontId::proportional(size), color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(w);
    let g = p.layout_job(job);
    let r = anchor.anchor_size(at, g.size());
    p.galley(r.min, g, color);
    r.width()
}

/// Text running up a standing memory socket.
fn upright(p: &egui::Painter, rect: Rect, text: &str, size: f32, color: Color32) {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), FontId::proportional(size), color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(rect.height() - 30.0);
    let g = p.layout_job(job);
    let at = pos2(rect.center().x - g.size().y / 2.0, rect.bottom() - 8.0);
    p.add(egui::epaint::TextShape::new(at, g, color).with_angle(-std::f32::consts::FRAC_PI_2));
}

/// "AMD Radeon RX 9070 XT" → "Radeon RX 9070 XT": the board has little room.
fn brief(name: &str) -> &str {
    ["AMD ", "NVIDIA ", "Intel(R) "].iter().find_map(|v| name.strip_prefix(v)).unwrap_or(name)
}

fn place_of(board: Rect, e: &Element) -> Rect {
    Rect::from_min_size(board.min + vec2(e.x * board.width(), e.y * board.height()), vec2(e.w * board.width(), e.h * board.height()))
}

fn paint(p: &egui::Painter, rect: Rect, group: Group, e: &Element, v: &Live, lit: bool) {
    let pal = theme::p();
    let used = v.status == Status::Used;
    let k = (rect.height().min(rect.width()) / 26.0).clamp(0.75, 1.15);
    let radius = if matches!(group, Group::Cpu | Group::Chipset) { 8.0 } else { 4.0 };
    let edge = if lit {
        Stroke::new(2.0, pal.accent)
    } else if e.warning.is_some() {
        Stroke::new(1.5, pal.warn)
    } else {
        Stroke::new(1.0, if used { pal.good.gamma_multiply(0.45) } else { pal.line })
    };
    if lit {
        p.rect_filled(rect.expand(4.0), radius + 4.0, pal.accent.gamma_multiply(0.22));
    }
    p.rect(rect, radius, if used { pal.card_hi } else { pal.bg }, edge, StrokeKind::Inside);
    let (fg, weak) = (if used { pal.text } else { pal.weak }, pal.weak);
    let reading = if v.hot { pal.warn } else { pal.text };
    match group {
        Group::Cpu | Group::Chipset => {
            if group == Group::Cpu {
                p.rect_stroke(rect.shrink(rect.width() * 0.07), 5.0, Stroke::new(1.0, pal.line), StrokeKind::Inside);
            }
            lamp(p, rect.right_top() + vec2(-11.0, 11.0), 3.5, v.status);
            let (c, w) = (rect.center(), rect.width() * 0.82);
            let big = if v.text.is_empty() { 0.0 } else { rect.height() * 0.1 };
            line(p, c - vec2(0.0, big + 17.0), Align2::CENTER_CENTER, &e.name, 11.0, weak, w);
            line(p, c - vec2(0.0, big), Align2::CENTER_CENTER, brief(&e.what), 13.0, fg, w);
            line(p, c + vec2(0.0, big + 6.0), Align2::CENTER_CENTER, &v.text, 22.0, reading, w);
        }
        Group::Dimm => {
            lamp(p, pos2(rect.center().x, rect.top() + 9.0), 3.0, v.status);
            let size = e.what.split(' ').take(2).collect::<Vec<_>>().join(" ");
            let text = [e.name.as_str(), &size, &v.text].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("   ");
            upright(p, rect, &text, (rect.width() * 0.5).clamp(8.0, 12.5), fg);
        }
        Group::Pcie | Group::M2 => {
            lamp(p, rect.left_center() + vec2(10.0, 0.0), 3.0, v.status);
            let left = rect.left() + 20.0;
            let t = line(p, rect.right_center() - vec2(8.0, 0.0), Align2::RIGHT_CENTER, &v.text, 13.0 * k, reading, 80.0);
            let room = rect.right() - 14.0 - t - left;
            if used && rect.height() >= 29.0 {
                line(p, pos2(left, rect.center().y - 7.5), Align2::LEFT_CENTER, &e.name, 10.5, weak, room);
                line(p, pos2(left, rect.center().y + 6.5), Align2::LEFT_CENTER, brief(&e.what), 12.0, fg, room);
            } else {
                let n = line(p, pos2(left, rect.center().y), Align2::LEFT_CENTER, &e.name, 11.0 * k, if used { weak } else { fg }, room);
                line(p, pos2(left + n + 8.0, rect.center().y), Align2::LEFT_CENTER, brief(&e.what), 11.0 * k, fg, room - n - 8.0);
            }
        }
        _ => {
            lamp(p, rect.left_center() + vec2(7.0, 0.0), 2.4, v.status);
            let (left, room) = (rect.left() + 13.0, rect.width() - 16.0);
            let second = if v.text.is_empty() { brief(&e.what) } else { &v.text };
            let color = if v.text.is_empty() { fg } else { reading };
            // The whole name matters more than its size: "CHA_F…" could be any of five.
            let full = p.layout_no_wrap(e.name.clone(), FontId::proportional(9.5), fg).size().x;
            let size = (9.5 * (room / full).min(1.0)).max(6.5);
            if !second.is_empty() && used && rect.height() >= 26.0 {
                line(p, pos2(left, rect.center().y - 5.5), Align2::LEFT_CENTER, &e.name, size.min(9.0), weak, room);
                line(p, pos2(left, rect.center().y + 5.5), Align2::LEFT_CENTER, second, 9.5, color, room);
            } else {
                let n = line(p, pos2(left, rect.center().y), Align2::LEFT_CENTER, &e.name, size, fg, room);
                if used && room - n > 30.0 {
                    line(p, pos2(left + n + 5.0, rect.center().y), Align2::LEFT_CENTER, second, 9.0, color, room - n - 5.0);
                }
            }
        }
    }
}

/// The bracket between a slot and the one it takes lanes from, right of both.
fn shared_lanes(p: &egui::Painter, board: Rect, l: &BoardLayout) {
    let pal = theme::p();
    for (_, e) in l.elements() {
        let Some(other) = e.shares_lanes_with.as_ref().and_then(|n| l.find(n)) else { continue };
        let both = e.status == Status::Used && other.status == Status::Used;
        let (a, b) = (place_of(board, e), place_of(board, other));
        let x = a.right().max(b.right()) + 9.0;
        let path = [a.right_center(), pos2(x, a.center().y), pos2(x, b.center().y), b.right_center()];
        let color = if both { pal.warn } else { pal.weak.gamma_multiply(0.7) };
        if both {
            p.add(egui::Shape::line(path.to_vec(), Stroke::new(2.0, color)));
        } else {
            p.extend(egui::Shape::dashed_line(&path, Stroke::new(1.2, color), 4.0, 3.0));
        }
        let text = if both { format!("{} x8: shared lanes", icon::WARNING) } else { "shared lanes".to_string() };
        line(p, pos2(x + 5.0, (a.center().y + b.center().y) / 2.0), Align2::LEFT_CENTER, &text, 10.0, color, 110.0);
    }
}

fn tooltip(ui: &mut Ui, e: &Element, v: &Live) {
    let pal = theme::p();
    ui.set_max_width(380.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new(&e.name).strong());
        ui.label(RichText::new(status_text(v.status)).small().color(if v.status == Status::Used { pal.good } else { pal.weak }));
    });
    if !e.what.is_empty() {
        ui.label(&e.what);
    }
    let from = e.source().map(|u| format!("Connected to the {}", u.label())).unwrap_or_default();
    for t in [&e.link, &v.text, &from] {
        if !t.is_empty() {
            ui.label(RichText::new(t).color(pal.accent2));
        }
    }
    if !e.spec.is_empty() {
        ui.label(RichText::new(&e.spec).small().color(pal.weak));
    }
    if let Some(n) = &e.shares_lanes_with {
        ui.label(RichText::new(format!("Takes lanes from {n} when used")).small().color(pal.weak));
    }
    if let Some(w) = &e.warning {
        ui.label(RichText::new(w).small().color(pal.warn));
    }
}

/// A clickable line of the list or the table: `cells` are (share of the width, text, color).
fn row(ui: &mut Ui, indent: f32, lamp_of: Option<Status>, cells: &[(f32, &str, Color32)], lit: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::click());
    let p = ui.painter();
    if resp.hovered() || lit {
        p.rect_filled(rect, 4.0, theme::p().hover());
    }
    let mut x = rect.left() + 6.0 + indent;
    if let Some(s) = lamp_of {
        lamp(p, pos2(x + 4.0, rect.center().y), 3.0, s);
        x += 14.0;
    }
    let w = rect.right() - 6.0 - x;
    for (share, text, color) in cells {
        line(p, pos2(x, rect.center().y), Align2::LEFT_CENTER, text, 12.5, *color, w * share - 8.0);
        x += w * share;
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// "USB 3.x (5 Gbit/s)" → "5 Gbit/s".
fn speed_of(d: &usb::Device) -> &str {
    d.speed.split_once('(').map_or(d.speed.as_str(), |(_, r)| r.trim_end_matches(')'))
}

impl BoardView {
    /// Draws the board, the devices beside it and the table. `beside` fills what is left under
    /// the devices, with the height it may take. Returns the device that was clicked.
    pub fn show(&mut self, ui: &mut Ui, board: &Board, t: &Topology, snap: &[Sensor], part: Option<Part>, beside: &mut dyn FnMut(&mut Ui, f32)) -> Option<DeviceId> {
        let mut go = None;
        let mut pointed = None;
        self.edit_bar(ui, board, t);
        let editing = self.edit.is_some();
        let wide = ui.available_width() >= 560.0 + SIDE_MIN;
        // The board takes the height that is there, minus the closed table.
        let room = vec2(if wide { ui.available_width() - SIDE_MIN - 12.0 } else { ui.available_width() }, (ui.available_height() - 44.0).max(460.0));
        let aspect = self.edit.as_ref().map_or(t.layout.aspect, |e| e.layout.aspect);
        let h = room.y.min(room.x / aspect);
        let size = vec2(h * aspect, h).floor();
        ui.horizontal_top(|ui| {
            let r = self.board(ui, size, t, snap, part, &mut pointed);
            go = go.take().or(r);
            if wide {
                ui.add_space(4.0);
                ui.vertical(|ui| {
                    let top = ui.cursor().top();
                    let r = self.devices(ui, t, snap, &mut pointed);
                    go = go.take().or(r);
                    beside(ui, top + size.y - ui.cursor().top());
                });
            }
        });
        if !wide {
            let r = self.devices(ui, t, snap, &mut pointed);
            go = go.take().or(r);
            beside(ui, f32::INFINITY);
        }
        ui.add_space(8.0);
        let l = self.edit.as_ref().map_or(&t.layout, |e| &e.layout);
        let mut clicked = None;
        let mut table_open = false;
        let was_open = self.table_open;
        theme::collapsing(ui, format!("All connectors ({})", l.elements().count()), "board-table", false, |ui| {
            let top = ui.cursor().min;
            clicked = table(ui, l, snap, &self.pointed, &mut pointed);
            table_open = true;
            // It opens below the board, out of view.
            if !was_open {
                ui.scroll_to_rect(Rect::from_min_size(top - vec2(0.0, 40.0), vec2(10.0, 400.0)), Some(egui::Align::Max));
            }
        });
        self.table_open = table_open;
        if let Some((name, device)) = clicked {
            self.selected = Some(name);
            go = go.or(device);
        }
        if pointed != self.pointed {
            self.pointed = pointed;
            ui.ctx().request_repaint();
        }
        go.filter(|_| !editing)
    }

    /// Save / cancel while editing.
    fn edit_bar(&mut self, ui: &mut Ui, board: &Board, t: &Topology) {
        let Some(edit) = &mut self.edit else { return };
        let mut done = false;
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(format!("{} Editing the layout", icon::PENCIL_SIMPLE)).strong().color(theme::p().accent2));
            if ui.button(format!("{} Save", icon::FLOPPY_DISK)).clicked() {
                match layout::save(&edit.layout) {
                    Ok(_) => done = true,
                    Err(e) => edit.error = Some(format!("Not saved: {e}")),
                }
            }
            if ui.button("Cancel").clicked() {
                done = true;
            }
            if t.source == Source::User && ui.button("Original layout").on_hover_text("Deletes your changed copy and goes back to the layout that came with PC Info.").clicked() {
                match layout::reset(&t.layout) {
                    Ok(()) => done = true,
                    Err(e) => edit.error = Some(format!("Could not delete it: {e}")),
                }
            }
            ui.label(RichText::new("Drag a connector to move it, hold Shift to resize it. Right-click a fan header, SATA or rear port to say what is plugged in.").small().weak());
            if let Some(e) = &edit.error {
                ui.label(RichText::new(e).color(theme::p().bad));
            }
        });
        ui.add_space(4.0);
        if done {
            self.edit = None;
            board.refresh();
        }
    }

    fn board(&mut self, ui: &mut Ui, size: egui::Vec2, t: &Topology, snap: &[Sensor], part: Option<Part>, pointed: &mut Option<DeviceId>) -> Option<DeviceId> {
        let pal = theme::p();
        let (rect, back) = ui.allocate_exact_size(size, Sense::click());
        let p = ui.painter_at(rect.expand(2.0));
        p.rect(rect, 10.0, pal.card, Stroke::new(1.0, if self.edit.is_some() { pal.accent } else { pal.line }), StrokeKind::Inside);
        // Mounting holes, so the outline reads as a board.
        for (x, y) in [(0.028, 0.02), (0.972, 0.02), (0.028, 0.98), (0.972, 0.98), (0.972, 0.6), (0.6, 0.98)] {
            p.circle(rect.min + rect.size() * vec2(x, y), 4.0, pal.bg, Stroke::new(1.0, pal.line));
        }
        let title = if t.product.is_empty() { "Motherboard".to_string() } else { t.product.clone() };
        line(&p, rect.left_bottom() + vec2(26.0, -10.0), Align2::LEFT_CENTER, &title, 11.0, pal.weak, rect.width() * 0.55);

        let editing = self.edit.is_some();
        let mut open_edit = false;
        let mut go = None;
        let mut hovered = None;
        let mut l = self.edit.as_ref().map_or_else(|| t.layout.clone(), |e| e.layout.clone());
        shared_lanes(&p, rect, &l);
        let seen = l.clone();
        for (group, e) in l.elements_mut() {
            let v = live(&seen, e, snap);
            let r = place_of(rect, e);
            let resp = ui.interact(r, back.id.with(&e.name), if editing { Sense::click_and_drag() } else { Sense::click() });
            let lit = resp.hovered()
                || self.selected.as_ref() == Some(&e.name)
                || part.is_some_and(|c| belongs(c, group, &v))
                || (v.device.is_some() && v.device == self.pointed);
            paint(&p, r, group, e, &v, lit);
            if resp.hovered() {
                hovered = Some(e.clone());
                pointed.clone_from(&v.device);
            }
            if editing {
                if resp.dragged() {
                    let d = resp.drag_delta() / rect.size();
                    if ui.input(|i| i.modifiers.shift) {
                        e.w = (e.w + d.x).clamp(0.02, 1.0 - e.x);
                        e.h = (e.h + d.y).clamp(0.015, 1.0 - e.y);
                    } else {
                        e.x = (e.x + d.x).clamp(0.0, 1.0 - e.w);
                        e.y = (e.y + d.y).clamp(0.0, 1.0 - e.h);
                    }
                }
                let resp = resp.on_hover_cursor(egui::CursorIcon::Move);
                if matches!(group, Group::Fan | Group::Sata | Group::Rear) {
                    resp.context_menu(|ui| bind_menu(ui, group, e, t, snap));
                }
                continue;
            }
            let resp = if v.device.is_some() { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp };
            let resp = resp.on_hover_ui(|ui| tooltip(ui, e, &v));
            if resp.clicked() {
                self.selected = Some(e.name.clone());
                go = v.device;
            }
            resp.context_menu(|ui| open_edit |= edit_item(ui));
        }
        // Where the lanes of the connector under the mouse come from.
        if let Some(e) = hovered.filter(|_| !editing)
            && let Some(up) = e.source()
        {
            let from = place_of(rect, if up == crate::board::Upstream::Cpu { &seen.cpu_socket } else { &seen.chipset });
            let to = place_of(rect, &e);
            if from != to {
                let a = from.clamp(to.center());
                let b = to.clamp(a);
                p.line_segment([a, b], Stroke::new(1.5, pal.accent2));
                p.circle_filled(a, 3.0, pal.accent2);
                p.circle_filled(b, 3.0, pal.accent2);
            }
        }
        if let Some(edit) = &mut self.edit {
            edit.layout = l;
        } else {
            back.context_menu(|ui| open_edit |= edit_item(ui));
            if open_edit {
                self.selected = None;
                self.edit = Some(Edit { layout: t.layout.clone(), error: None });
            } else if back.clicked() {
                self.selected = None;
            }
        }
        go
    }

    /// Monitors, the USB tree and whatever has no connector.
    fn devices(&self, ui: &mut Ui, t: &Topology, snap: &[Sensor], pointed: &mut Option<DeviceId>) -> Option<DeviceId> {
        let pal = theme::p();
        let mut go = None;
        let mut item = |ui: &mut Ui, id: DeviceId, indent: f32, cells: &[(f32, &str, Color32)], tip: String| {
            let r = row(ui, indent, None, cells, self.pointed.as_ref() == Some(&id)).on_hover_text(tip);
            if r.clicked() {
                go = Some(id.clone());
            }
            if r.hovered() {
                *pointed = Some(id);
            }
        };
        let head = |ui: &mut Ui, glyph: &str, text: &str| {
            ui.label(RichText::new(format!("{glyph} {text}")).strong().color(pal.text));
        };
        theme::card(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            if !t.monitors.is_empty() {
                head(ui, icon::MONITOR, "Displays");
                for m in &t.monitors {
                    let out = format!("{}, {}", m.output, m.mode);
                    let tip = format!("{} on {} ({})", m.name, if m.gpu.is_empty() { "the graphics card" } else { &m.gpu }, m.output);
                    item(ui, DeviceId::Monitor(m.name.clone()), 8.0, &[(0.4, &m.name, pal.text), (0.6, &out, pal.weak)], tip);
                }
                ui.add_space(8.0);
            }
            head(ui, icon::USB, "USB devices");
            if t.usb.is_empty() {
                ui.label(RichText::new("Nothing connected.").weak());
            }
            for b in &t.usb {
                let name = b.controller.name.split(" eXtensible").next().unwrap_or_default();
                let via = b.via.map(|u| format!("controller in the {}", u.label())).unwrap_or_default();
                ui.horizontal(|ui| {
                    ui.add_space(6.0);
                    ui.label(RichText::new(format!("{name} ({})", b.bdf)).small().color(pal.accent2)).on_hover_text(&b.controller.name);
                    ui.label(RichText::new(via).small().weak());
                });
                usb_rows(ui, &b.controller.name, &b.controller.devices, 18.0, &mut item);
            }
            // Fan channels nobody has named a header for count as devices without a place.
            let bound: Vec<u8> = t.layout.fan_headers.iter().filter_map(fan_channel).collect();
            let fans: Vec<(u8, f64)> = (1..=9u8).filter(|n| !bound.contains(n)).filter_map(|n| Some((n, val(snap, &format!("board.fan{n}"))?))).filter(|f| f.1 > 0.0).collect();
            if !t.unassigned.is_empty() || !fans.is_empty() {
                ui.add_space(8.0);
                head(ui, icon::QUESTION, "Unassigned devices");
                for u in &t.unassigned {
                    item(ui, u.id.clone(), 8.0, &[(0.5, &u.name, pal.text), (0.5, &u.detail, pal.weak)], format!("{}\n{}", u.name, u.detail));
                }
                for (n, rpm) in fans {
                    let tip = "The monitoring chip numbers its fan inputs, but nothing says which header each one is. Right-click the board, \"Edit layout\", then right-click a fan header to choose its channel.";
                    item(ui, DeviceId::Fan(n), 8.0, &[(0.5, &format!("Fan channel {n}"), pal.text), (0.5, &format!("{rpm:.0} RPM"), pal.weak)], tip.into());
                }
            }
        });
        go
    }
}

fn usb_rows(ui: &mut Ui, controller: &str, devices: &[usb::Device], indent: f32, item: &mut impl FnMut(&mut Ui, DeviceId, f32, &[(f32, &str, Color32)], String)) {
    let pal = theme::p();
    for d in devices {
        let id = DeviceId::Usb { controller: controller.to_string(), port: d.port.clone(), ids: d.ids() };
        let place = match d.place {
            Place::Front | Place::Rear | Place::Internal => format!("{}, {}", d.place.label(), speed_of(d)),
            _ => speed_of(d).to_string(),
        };
        let name = if d.is_hub { format!("{} (hub)", d.name) } else { d.name.clone() };
        let mut tip = format!("{name}\nPort {}, {}", d.port, d.speed);
        if !d.place.label().is_empty() {
            tip += &format!("\n{}", d.place.label());
        }
        if let Some(t) = &d.trouble {
            tip += &format!("\n{t}");
        }
        let color = if d.trouble.is_some() { pal.warn } else { pal.text };
        item(ui, id, indent, &[(0.6, &name, color), (0.4, &place, pal.weak)], tip);
        usb_rows(ui, controller, &d.children, indent + 14.0, item);
    }
}

fn edit_item(ui: &mut Ui) -> bool {
    let hit = ui.button(format!("{} Edit layout", icon::PENCIL_SIMPLE)).clicked();
    if hit {
        ui.close();
    }
    hit
}

/// What is plugged into a connector the firmware says nothing about.
fn bind_menu(ui: &mut Ui, group: Group, e: &mut Element, t: &Topology, snap: &[Sensor]) {
    let mut choices: Vec<(String, String)> = Vec::new();
    match group {
        Group::Fan => {
            for n in 1..=9u8 {
                if let Some(rpm) = val(snap, &format!("board.fan{n}")) {
                    choices.push((format!("fan:{n}"), format!("Fan channel {n} ({rpm:.0} RPM)")));
                }
            }
        }
        Group::Sata => choices.extend(t.unassigned.iter().filter_map(|u| Some((u.key.clone()?, format!("{}, {}", u.name, u.detail))))),
        _ => {
            for b in &t.usb {
                choices.extend(b.controller.devices.iter().filter(|d| d.place != Place::Internal).map(|d| (usb_key(&b.bdf, &d.port), format!("{} (port {})", d.name, d.port))));
            }
        }
    }
    ui.label(RichText::new(format!("{}: what is plugged in here", e.name)).strong());
    if choices.is_empty() {
        ui.label(RichText::new(if group == Group::Fan { "No fan readings: they need the PawnIO driver and administrator rights." } else { "Nothing to choose from." }).weak());
    }
    for (key, label) in choices {
        if ui.selectable_label(e.bind.as_ref() == Some(&key), label).clicked() {
            e.bind = Some(key);
            ui.close();
        }
    }
    if e.bind.is_some() && ui.button("Not set").clicked() {
        e.bind = None;
        ui.close();
    }
}

fn table(ui: &mut Ui, l: &BoardLayout, snap: &[Sensor], was: &Option<DeviceId>, pointed: &mut Option<DeviceId>) -> Option<(String, Option<DeviceId>)> {
    let pal = theme::p();
    let mut out = None;
    const W: [f32; 5] = [0.16, 0.36, 0.22, 0.12, 0.14];
    let heads = ["Connector", "Connected", "Speed / mode", "Lanes from", "Now"];
    let cells: Vec<(f32, &str, Color32)> = W.iter().zip(heads).map(|(w, h)| (*w, h, pal.weak)).collect();
    ui.spacing_mut().item_spacing.y = 0.0;
    // The heading lines up with the rows, which start with a lamp.
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::hover());
    let mut x = rect.left() + 20.0;
    let w = rect.right() - 6.0 - x;
    for (share, text, color) in cells {
        line(ui.painter(), pos2(x, rect.center().y), Align2::LEFT_CENTER, text, 12.0, color, w * share);
        x += w * share;
    }
    for (_, e) in l.elements() {
        let v = live(l, e, snap);
        let what = match (v.status, e.what.is_empty(), &v.device) {
            (Status::Used, true, Some(DeviceId::Fan(n))) => format!("Fan (channel {n})"),
            (_, false, _) => e.what.clone(),
            (s, true, _) => status_text(s).to_string(),
        };
        let mode = if e.link.is_empty() { &e.spec } else { &e.link };
        let fg = if v.status == Status::Used { pal.text } else { pal.weak };
        let cells = [
            (W[0], e.name.as_str(), fg),
            (W[1], &what, if e.warning.is_some() { pal.warn } else { fg }),
            (W[2], mode, if e.link.is_empty() { pal.weak } else { fg }),
            (W[3], e.source().map_or("", |u| u.label()), pal.weak),
            (W[4], &v.text, if v.hot { pal.warn } else { pal.text }),
        ];
        let r = row(ui, 0.0, Some(v.status), &cells, v.device.is_some() && v.device == *was).on_hover_ui(|ui| tooltip(ui, e, &v));
        if r.hovered() {
            pointed.clone_from(&v.device);
        }
        if r.clicked() {
            out = Some((e.name.clone(), v.device));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sensors::Unit;
    use egui::{Event, Modifiers, PointerButton};

    /// A window with only the board in it, driven by made-up mouse events.
    struct Desk {
        ctx: egui::Context,
        view: BoardView,
        topo: Topology,
        time: f64,
    }

    impl Desk {
        fn new() -> Desk {
            let mut l = BoardLayout { product: "Test".into(), aspect: 1.0, cpu_socket: Element::new("AM5", [0.4, 0.1, 0.2, 0.2]), chipset: Element::new("Chipset", [0.7, 0.7, 0.1, 0.1]), ..Default::default() };
            let ssd = Element { status: Status::Used, device: Some(DeviceId::Drive(0)), what: "SSD".into(), ..Element::new("M.2_1", [0.1, 0.5, 0.3, 0.1]) };
            l.m2_slots.push(ssd);
            l.m2_slots.push(Element { status: Status::Empty, ..Element::new("M.2_2", [0.1, 0.7, 0.3, 0.1]) });
            l.fan_headers.push(Element::new("CPU_FAN", [0.1, 0.1, 0.1, 0.05]));
            Desk { ctx: egui::Context::default(), view: BoardView::default(), topo: Topology { layout: l, product: "Test".into(), ..Default::default() }, time: 0.0 }
        }

        fn frame(&mut self, events: Vec<Event>) -> Option<DeviceId> {
            self.time += 0.05;
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 600.0))), time: Some(self.time), events, ..Default::default() };
            let (view, topo) = (&mut self.view, &self.topo);
            let snap = [Sensor::one("board.fan2", Unit::Rpm, 900.0)];
            let mut out = None;
            let mut full = self.ctx.run_ui(input, |ui| out = view.board(ui, vec2(500.0, 500.0), topo, &snap, None, &mut None));
            full.textures_delta.clear();
            out
        }

        fn click(&mut self, at: Pos2, button: PointerButton) -> Option<DeviceId> {
            self.frame(vec![Event::PointerMoved(at)]);
            let b = |pressed| Event::PointerButton { pos: at, button, pressed, modifiers: Modifiers::NONE };
            self.frame(vec![b(true)]);
            let hit = self.frame(vec![b(false)]);
            self.frame(vec![]);
            hit
        }

        fn drag(&mut self, from: Pos2, to: Pos2) {
            self.frame(vec![Event::PointerMoved(from)]);
            let b = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
            self.frame(vec![b(from, true)]);
            for i in 1..=5 {
                self.frame(vec![Event::PointerMoved(from + (to - from) * (i as f32 / 5.0))]);
            }
            self.frame(vec![b(to, false)]);
        }
    }

    #[test]
    fn clicking_connectors() {
        let mut d = Desk::new();
        d.frame(vec![]);
        assert_eq!(d.click(pos2(130.0, 280.0), PointerButton::Primary), Some(DeviceId::Drive(0)));
        assert_eq!(d.view.selected.as_deref(), Some("M.2_1"));
        // An empty slot leads nowhere, but is outlined.
        assert_eq!(d.click(pos2(130.0, 380.0), PointerButton::Primary), None);
        assert_eq!(d.view.selected.as_deref(), Some("M.2_2"));
        assert_eq!(d.click(pos2(450.0, 250.0), PointerButton::Primary), None);
        assert_eq!(d.view.selected, None);
    }

    #[test]
    fn cards_point_at_the_right_parts() {
        let v = |status, device| Live { status, device, text: String::new(), hot: false };
        assert!(belongs(Part::Cpu, Group::Cpu, &v(Status::Used, Some(DeviceId::Cpu))));
        assert!(belongs(Part::Gpu, Group::Pcie, &v(Status::Used, Some(DeviceId::Gpu("X".into())))));
        assert!(belongs(Part::Storage, Group::M2, &v(Status::Used, Some(DeviceId::Drive(1)))));
        assert!(belongs(Part::Storage, Group::Sata, &v(Status::Used, Some(DeviceId::Drive(2)))));
        assert!(belongs(Part::Memory, Group::Dimm, &v(Status::Used, None)));
        // Free sockets stay dark, and a Wi-Fi card in an M.2 slot is not storage.
        assert!(!belongs(Part::Memory, Group::Dimm, &v(Status::Empty, None)));
        assert!(!belongs(Part::Storage, Group::M2, &v(Status::Empty, None)));
        assert!(!belongs(Part::Storage, Group::M2, &v(Status::Used, Some(DeviceId::Pci { name: "W".into(), bdf: "0C:00.0".into() }))));
    }

    #[test]
    fn editing_by_mouse() {
        let mut d = Desk::new();
        d.frame(vec![]);
        for spot in [pos2(450.0, 250.0), pos2(130.0, 280.0)] {
            d.view.edit = None;
            d.click(spot, PointerButton::Secondary);
            // The menu's only item sits just below and right of the mouse.
            d.click(spot + vec2(25.0, 22.0), PointerButton::Primary);
            assert!(d.view.edit.is_some(), "no Edit layout from {spot:?}");
        }
        let at = |d: &Desk, i: usize| {
            let e = &d.view.edit.as_ref().unwrap().layout.m2_slots[i];
            (e.x, e.y)
        };
        let (x, y) = at(&d, 0);
        d.drag(pos2(130.0, 280.0), pos2(180.0, 255.0));
        let (x2, y2) = at(&d, 0);
        assert!((x2 - x - 0.1).abs() < 0.02 && (y2 - y + 0.05).abs() < 0.02, "moved to {x2} {y2}");
        // It cannot leave the board.
        d.drag(pos2(180.0, 255.0), pos2(950.0, 590.0));
        let (x3, y3) = at(&d, 0);
        assert!(x3 <= 0.7001 && y3 <= 0.9001, "{x3} {y3}");
        // Nothing but the dragged one moved, and the shown topology is untouched.
        assert_eq!(at(&d, 1), (0.1, 0.7));
        assert_eq!(d.topo.layout.m2_slots[0].x, 0.1);
    }

    #[test]
    fn readings() {
        let mut l = BoardLayout::default();
        for (n, s) in [("A1", Status::Empty), ("A2", Status::Used), ("B2", Status::Used)] {
            l.dimm_slots.push(Element { status: s, device: (s == Status::Used).then(|| DeviceId::Dimm(n.into())), ..Element::new(n, [0.0; 4]) });
        }
        let t = |id: &str, v| Sensor::one(id, Unit::Celsius, v);
        let snap = [t("mem.dimm53.temp", 44.0), t("mem.dimm51.temp", 41.0), t("disk.1.temp", 70.0), Sensor::one("board.fan2", Unit::Rpm, 900.0)];
        assert_eq!(live(&l, &l.dimm_slots[1], &snap).text, "41 °C");
        assert_eq!(live(&l, &l.dimm_slots[2], &snap).text, "44 °C");
        // One reading for two modules: whose it is cannot be told.
        assert_eq!(live(&l, &l.dimm_slots[1], &snap[..1]).text, "");
        let ssd = Element { device: Some(DeviceId::Drive(1)), ..Element::new("M.2_1", [0.0; 4]) };
        assert!(live(&l, &ssd, &snap).hot);
        let fan = Element { bind: Some("fan:2".into()), ..Element::new("CPU_FAN", [0.0; 4]) };
        let v = live(&l, &fan, &snap);
        assert_eq!((v.status, v.text.as_str()), (Status::Used, "900 RPM"));
        assert_eq!(live(&l, &fan, &[]).status, Status::Unknown);
    }
}
