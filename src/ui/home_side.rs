//! The column beside the board on Home: what needs attention, the last game and what keeps
//! the PC busy. A block is drawn only when it fits into the window.

use super::Tab;
use super::games::Entry;
use super::home::{Checkup, Go};
use super::theme::{self, icon};
use crate::model::{Level, Row};
use crate::procs;
use crate::radeon;
use crate::sensors::{Sensor, Unit, limiter};
use chrono::{Local, NaiveDateTime};
use egui::{Align2, Color32, FontId, RichText, Sense, Ui, pos2, vec2};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

const LINE: f32 = 22.0;
/// Height of a block without its lines: the card's margins, the heading and the gap above.
const FRAME: f32 = 62.0;

/// One thing from the Checkup.
pub struct Note {
    pub tab: Tab,
    pub tab_name: &'static str,
    pub row: Row,
}

/// What the column shows; made by the app, which knows the other tabs.
pub struct Side<'a> {
    pub notes: &'a [Note],
    pub checkup: Checkup,
    /// The game played last.
    pub game: Option<&'a Entry>,
}

/// The programs using the CPU most. Sampled only while Home is on the screen.
pub struct Busy {
    data: procs::Shared,
    /// Milliseconds since the start of PC Info when Home was drawn last, plus one.
    seen: Arc<AtomicU64>,
}

fn millis() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

impl Default for Busy {
    fn default() -> Self {
        let seen = Arc::new(AtomicU64::new(0));
        let s = seen.clone();
        let active = move || {
            let t = s.load(Ordering::Relaxed);
            t > 0 && millis().saturating_sub(t) < 3000
        };
        // Home repaints with every sensor reading anyway.
        Busy { data: procs::start(Duration::from_secs(3), active, || {}), seen }
    }
}

impl Busy {
    /// Program name and percent of the CPU, the busiest first; processes of one program count
    /// together.
    fn top(&self, n: usize) -> Vec<(String, f64)> {
        self.seen.store(millis(), Ordering::Relaxed);
        let s = self.data.lock().unwrap_or_else(|e| e.into_inner());
        top(&s.procs, n)
    }
}

fn top(procs: &[procs::Proc], n: usize) -> Vec<(String, f64)> {
    let mut sum: HashMap<&str, f64> = HashMap::new();
    for p in procs.iter().filter(|p| p.pid != 0) {
        *sum.entry(p.name.as_str()).or_default() += p.cpu;
    }
    let mut list: Vec<(String, f64)> = sum.into_iter().filter(|(_, c)| *c >= 0.5).map(|(n, c)| (n.strip_suffix(".exe").unwrap_or(n).to_string(), c)).collect();
    list.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    list.truncate(n);
    list
}

/// "today 14:12", "yesterday", "5 days ago".
fn ago(t: NaiveDateTime, now: NaiveDateTime) -> String {
    match (now.date() - t.date()).num_days() {
        ..=0 => format!("today {}", t.format("%H:%M")),
        1 => "yesterday".into(),
        d => format!("{d} days ago"),
    }
}

/// Download and upload of the busiest adapter: virtual adapters repeat the real one's traffic.
/// The Wi-Fi link speed has similar ids, but another unit.
fn traffic(snap: &[Sensor]) -> Option<(&Sensor, &Sensor)> {
    snap.iter()
        .filter(|s| s.unit == Unit::BytesPerSec)
        .filter_map(|rx| {
            let tx = format!("{}.tx", rx.id.strip_prefix("net.")?.strip_suffix(".rx")?);
            Some((rx, snap.iter().find(|s| s.id.strip_prefix("net.") == Some(&tx))?))
        })
        .max_by(|a, b| (a.0.value + a.1.value).total_cmp(&(b.0.value + b.1.value)))
}

/// A block's heading; returns whether it was clicked.
fn head(ui: &mut Ui, glyph: &str, text: &str, link: Option<&str>) -> bool {
    let pal = theme::p();
    ui.horizontal(|ui| {
        ui.label(RichText::new(format!("{glyph} {text}")).strong().color(pal.text));
        link.is_some_and(|l| ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.link(RichText::new(l).small()).clicked()).inner)
    })
    .inner
}

/// A line with text on the left and right; the right one keeps its width.
fn line(ui: &mut Ui, dot: Option<Color32>, left: &str, right: &str, colors: (Color32, Color32), click: bool) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), LINE), if click { Sense::click() } else { Sense::hover() });
    let p = ui.painter();
    if click && resp.hovered() {
        p.rect_filled(r, 4.0, theme::p().hover());
    }
    let mut x = r.left() + 8.0;
    if let Some(c) = dot {
        p.circle_filled(pos2(x + 3.0, r.center().y), 3.0, c);
        x += 14.0;
    }
    let cut = |text: &str, color, w: f32| {
        let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), FontId::proportional(13.0), color);
        job.wrap = egui::text::TextWrapping::truncate_at_width(w.max(10.0));
        p.layout_job(job)
    };
    let room = r.right() - 8.0 - x;
    let b = cut(right, colors.1, room * 0.62);
    let a = cut(left, colors.0, room - b.size().x - 10.0);
    p.galley(Align2::LEFT_CENTER.anchor_size(pos2(x, r.center().y), a.size()).min, a, colors.0);
    p.galley(Align2::RIGHT_CENTER.anchor_size(pos2(r.right() - 8.0, r.center().y), b.size()).min, b, colors.1);
    if click { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp }
}

fn block(ui: &mut Ui, left: &mut f32, lines: usize, add: impl FnOnce(&mut Ui)) {
    let need = FRAME + lines as f32 * LINE;
    if *left < need {
        return;
    }
    *left -= need;
    ui.add_space(8.0);
    theme::card(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        add(ui);
    });
}

/// Draws the blocks into `height`; the most useful ones come first.
pub fn show(ui: &mut Ui, mut height: f32, side: &Side, snap: &[Sensor], busy: &Busy) -> Option<Go> {
    let mut go = None;
    attention(ui, &mut height, side, &mut go);
    if let Some(g) = side.game {
        last_game(ui, &mut height, g, &mut go);
    }
    now(ui, &mut height, snap, busy, &mut go);
    go
}

fn attention(ui: &mut Ui, height: &mut f32, side: &Side, go: &mut Option<Go>) {
    let pal = theme::p();
    let n = side.notes.len().min(3);
    block(ui, height, n.max(1), |ui| {
        let more = side.notes.len() - n;
        let link = (more > 0).then(|| format!("{more} more"));
        if head(ui, icon::WARNING_CIRCLE, "Needs attention", link.as_deref()) {
            *go = Some(Go::Overview);
        }
        if side.notes.is_empty() {
            let (text, c) = if side.checkup.loading { ("Still checking…", pal.weak) } else { ("Nothing to fix found.", pal.good) };
            line(ui, Some(c), text, "", (pal.text, pal.weak), false);
        }
        for x in &side.notes[..n] {
            let c = if x.row.level == Level::Bad { pal.bad } else { pal.warn };
            let mut tip = format!("{}: {}\n{}", x.row.key, x.row.value, x.tab_name);
            if let Some(h) = &x.row.hint {
                tip += &format!("\n\n{h}");
            }
            // "Current state" says nothing without its tab.
            let key = if x.row.key == "Current state" { x.tab_name } else { &x.row.key };
            if line(ui, Some(c), key, &x.row.value, (pal.text, pal.weak), true).on_hover_text(tip).clicked() {
                *go = Some(Go::Tab(x.tab));
            }
        }
    });
}

fn last_game(ui: &mut Ui, height: &mut f32, g: &Entry, go: &mut Option<Go>) {
    let pal = theme::p();
    let active = radeon::status().active.filter(|a| a.exe == g.exe);
    let s = g.sessions.last();
    block(ui, height, 2 + s.is_some() as usize + active.is_some() as usize, |ui| {
        if head(ui, icon::GAME_CONTROLLER, "Last game", Some("Games")) {
            *go = Some(Go::Game(g.key().to_string()));
        }
        let when = g.last.map_or_else(String::new, |t| ago(t, Local::now().naive_local()));
        let c = (pal.text, pal.weak);
        let mut hit = line(ui, None, &g.title, &when, c, true).clicked();
        if let Some(s) = s {
            let fps = format!("{:.0} FPS, 1 % low {:.0}", s.avg_fps, s.low1_fps);
            let tip = format!("The last session PC Info recorded: {}, {} slow frames over 50 ms.", s.start, s.hitches);
            hit |= line(ui, None, "Frame rate", &fps, (pal.weak, pal.text), true).on_hover_text(tip).clicked();
        }
        let time = format!("{} of {}", super::games::span_text(g.two_weeks as i64), super::games::span_text(g.minutes));
        hit |= line(ui, None, "Last two weeks", &time, (pal.weak, pal.text), true).on_hover_text("Play time in the last two weeks, of all play time known.").clicked();
        if let Some(a) = active {
            hit |= line(ui, Some(pal.good), "Own settings", &radeon::describe(&a.profile), c, true).clicked();
        }
        if hit {
            *go = Some(Go::Game(g.key().to_string()));
        }
    });
}

fn now(ui: &mut Ui, height: &mut f32, snap: &[Sensor], busy: &Busy, go: &mut Option<Go>) {
    let pal = theme::p();
    let limit = limiter::verdict(snap);
    let net = traffic(snap);
    let ping = snap.iter().find(|s| s.id == "net.ping.internet").or_else(|| snap.iter().find(|s| s.id.starts_with("net.ping.")));
    let programs = busy.top(3);
    // Always room for three programs, so the block does not jump with their number.
    block(ui, height, 1 + net.is_some() as usize + 3, |ui| {
        if head(ui, icon::PULSE, "Right now", Some("Processes")) {
            *go = Some(Go::Tab(Tab::Processes));
        }
        let (text, c) = limit.map_or(("nothing, the PC has room".to_string(), pal.text), |v| (v.text, if v.warn { pal.warn } else { pal.text }));
        line(ui, None, "Limited by", &text, (pal.weak, c), false).on_hover_text("What holds performance back at this moment.");
        if let Some((rx, tx)) = net {
            let mut t = format!("↓ {}  ↑ {}", rx.unit.format(rx.value), tx.unit.format(tx.value));
            if let Some(p) = ping.filter(|p| p.value.is_finite()) {
                t += &format!("  ping {}", p.unit.format(p.value));
            }
            if line(ui, None, "Network", &t, (pal.weak, pal.text), true).clicked() {
                *go = Some(Go::Tab(Tab::NetAudio));
            }
        }
        for i in 0..3 {
            let (name, cpu) = programs.get(i).map_or((if i == 0 { "Looking at the programs…" } else { "" }, String::new()), |(n, c)| (n.as_str(), format!("{c:.0} % CPU")));
            line(ui, None, name, &cpu, (pal.weak, pal.text), false);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_count_together() {
        let p = |pid, name: &str, cpu| procs::Proc { pid, name: name.into(), cpu, ..Default::default() };
        let l = [p(0, "System Idle Process", 80.0), p(1, "chrome.exe", 2.0), p(2, "chrome.exe", 3.0), p(3, "game.exe", 4.0), p(4, "idle.exe", 0.1)];
        assert_eq!(top(&l, 3), [("chrome".to_string(), 5.0), ("game".to_string(), 4.0)]);
        assert_eq!(top(&l, 1).len(), 1);
    }

    #[test]
    fn busiest_adapter() {
        let s = |id: &str, v| Sensor::one(id, Unit::BytesPerSec, v);
        let snap = [s("net.VPN.rx", 10.0), s("net.VPN.tx", 1.0), s("net.Wi-Fi 7.rx", 11.0), s("net.Wi-Fi 7.tx", 2.0), s("net.odd.rx", 99.0), Sensor::one("net.wifi0.rx", Unit::Mbps, 1201.0), Sensor::one("net.wifi0.tx", Unit::Mbps, 576.0)];
        assert_eq!(traffic(&snap).unwrap().0.id, "net.Wi-Fi 7.rx");
        assert!(traffic(&[]).is_none());
    }

    #[test]
    fn days_ago() {
        let t = |s: &str| NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M").unwrap();
        let now = t("2026-12-13 00:30");
        assert_eq!(ago(t("2026-12-13 00:10"), now), "today 00:10");
        assert_eq!(ago(t("2026-12-12 23:50"), now), "yesterday");
        assert_eq!(ago(t("2026-12-08 12:00"), now), "5 days ago");
    }
}
