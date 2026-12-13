//! The column beside the board on Home: what needs attention, the last game and what keeps
//! the PC busy. A block is drawn only when it fits into the window.

use super::Tab;
use super::games::Entry;
use super::home::{Checkup, Go};
use super::theme::{self, icon};
use crate::collect::stability::History;
use crate::model::{Level, Row};
use crate::procs;
use crate::radeon;
use crate::sensors::{Sensor, Unit, limiter, records};
use chrono::{Local, NaiveDate, NaiveDateTime};
use egui::{Align2, Color32, FontId, RichText, Sense, Ui, pos2, vec2};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

const LINE: f32 = 22.0;
/// A line with the space under it.
const STEP: f32 = LINE + 2.0;
/// Height of a block without its lines: the card's margins, the heading and the gap above.
const FRAME: f32 = 58.0;
/// Days in the stability strip.
const DAYS: i64 = 30;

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

/// A card with a heading and `lines` lines, if it ends above `bottom`.
fn block(ui: &mut Ui, bottom: f32, lines: usize, add: impl FnOnce(&mut Ui)) {
    if bottom - ui.cursor().top() < FRAME + lines as f32 * STEP {
        return;
    }
    ui.add_space(8.0);
    theme::card(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        add(ui);
    });
}

/// Draws the blocks into `height`; the most useful ones come first.
pub fn show(ui: &mut Ui, height: f32, side: &Side, snap: &[Sensor], busy: &Busy) -> Option<Go> {
    let mut go = None;
    let bottom = ui.cursor().top() + height;
    attention(ui, bottom, side, &mut go);
    if let Some(g) = side.game {
        last_game(ui, bottom, g, &mut go);
    }
    now(ui, bottom, snap, busy, &mut go);
    day(ui, bottom, &mut go);
    go
}

/// The first `n` notes: red ones first, then one per tab before a tab gets a second one.
fn pick(notes: &[Note], n: usize) -> Vec<&Note> {
    let rank = |i: usize| (notes[i].row.level != Level::Bad, notes[..i].iter().filter(|x| x.tab == notes[i].tab).count(), i);
    let mut order: Vec<usize> = (0..notes.len()).collect();
    order.sort_by_key(|i| rank(*i));
    order.into_iter().take(n).map(|i| &notes[i]).collect()
}

fn attention(ui: &mut Ui, bottom: f32, side: &Side, go: &mut Option<Go>) {
    let pal = theme::p();
    let n = side.notes.len().min(3);
    block(ui, bottom, n.max(1), |ui| {
        let more = side.notes.len() - n;
        let link = (more > 0).then(|| format!("{more} more"));
        if head(ui, icon::WARNING_CIRCLE, "Needs attention", link.as_deref()) {
            *go = Some(Go::Overview);
        }
        if side.notes.is_empty() {
            let (text, c) = if side.checkup.loading { ("Still checking…", pal.weak) } else { ("Nothing to fix found.", pal.good) };
            line(ui, Some(c), text, "", (pal.text, pal.weak), false);
        }
        for x in pick(side.notes, n) {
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

fn last_game(ui: &mut Ui, bottom: f32, g: &Entry, go: &mut Option<Go>) {
    let pal = theme::p();
    let active = radeon::status().active.filter(|a| a.exe == g.exe);
    let s = g.sessions.last();
    block(ui, bottom, 2 + 2 * s.is_some() as usize + active.is_some() as usize, |ui| {
        if head(ui, icon::GAME_CONTROLLER, "Last game", Some("Games")) {
            *go = Some(Go::Game(g.key().to_string()));
        }
        let when = g.last.map_or_else(String::new, |t| ago(t, Local::now().naive_local()));
        let c = (pal.text, pal.weak);
        let mut hit = line(ui, None, &g.title, &when, c, true).clicked();
        if let Some(s) = s {
            let day = s.start.get(..10).and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok());
            let mut fps = format!("{:.0} FPS, 1 % low {:.0}", s.avg_fps, s.low1_fps);
            // Not every session is recorded: say when these numbers are older.
            if let Some(d) = day.filter(|d| g.last.is_some_and(|l| l.date() != *d)) {
                fps += &format!(" on {}", d.format("%d.%m"));
            }
            let tip = format!("The last session PC Info recorded: {}, {} slow frames over 50 ms.", s.start, s.hitches);
            hit |= line(ui, None, "Frame rate", &fps, (pal.weak, pal.text), true).on_hover_text(tip).clicked();
            let (text, c, tip) = compare(&g.sessions);
            hit |= line(ui, None, "Against before", &text, (pal.weak, c), true).on_hover_text(tip).clicked();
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

/// The last session against the ones before: text, color, explanation.
fn compare(list: &[crate::fps_log::Session]) -> (String, Color32, String) {
    let pal = theme::p();
    let Some(c) = super::games::change(list) else {
        return ("nothing to compare with yet".into(), pal.weak, "Needs two recorded sessions of five minutes or more.".into());
    };
    let mut t = format!("FPS {:+.0} %, 1 % low {:+.0} %", c.fps, c.low1);
    if let Some(d) = c.gpu_temp {
        t += &format!(", GPU {d:+.0} °C");
    }
    let color = if c.fps <= -10.0 || c.low1 <= -25.0 { pal.warn } else { pal.text };
    let n = c.with;
    let tip = format!("The last recorded session of five minutes or more against the {n} before it. Other graphics settings or another place in the game change it too.");
    (t, color, tip)
}

fn now(ui: &mut Ui, bottom: f32, snap: &[Sensor], busy: &Busy, go: &mut Option<Go>) {
    let pal = theme::p();
    let limit = limiter::verdict(snap);
    let net = traffic(snap);
    let ping = snap.iter().find(|s| s.id == "net.ping.internet").or_else(|| snap.iter().find(|s| s.id.starts_with("net.ping.")));
    let programs = busy.top(2);
    // Always room for two programs, so the block does not jump with their number.
    block(ui, bottom, 1 + net.is_some() as usize + 2, |ui| {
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
        for i in 0..2 {
            let (name, cpu) = programs.get(i).map_or((if i == 0 { "Looking at the programs…" } else { "" }, String::new()), |(n, c)| (n.as_str(), format!("{c:.0} % CPU")));
            line(ui, None, name, &cpu, (pal.weak, pal.text), false);
        }
    });
}

/// Today's records and the stability strip side by side, down to the end of the board. Only the
/// strip when there is no room for both.
fn day(ui: &mut Ui, bottom: f32, go: &mut Option<Go>) {
    const GAP: f32 = 10.0;
    let room = bottom - ui.cursor().top();
    // Of the frame, 10 are the gap above and 24 the card's margins.
    let full = FRAME + 3.0 * STEP;
    let w = ui.available_width();
    let inner = |h: f32| h - 10.0 - 24.0;
    if room >= full && w >= 420.0 {
        let h = inner(if room.is_finite() { room } else { full });
        ui.add_space(8.0);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            let size = vec2(((w - GAP) / 2.0).floor(), h + 24.0);
            let down = egui::Layout::top_down(egui::Align::Min);
            ui.allocate_ui_with_layout(size, down, |ui| filled(ui, h, |ui| records(ui, go)));
            ui.allocate_ui_with_layout(size, down, |ui| filled(ui, h, |ui| stability(ui, go)));
        });
    } else if room >= FRAME + STEP {
        ui.add_space(8.0);
        filled(ui, inner(if room.is_finite() { room } else { full }), |ui| stability(ui, go));
    }
}

/// A card whose content is `h` high.
fn filled(ui: &mut Ui, h: f32, add: impl FnOnce(&mut Ui)) {
    theme::card(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.set_min_height(h);
        ui.set_max_height(h);
        add(ui);
    });
}

fn records(ui: &mut Ui, go: &mut Option<Go>) {
    let pal = theme::p();
    if head(ui, icon::TROPHY, "Today's records", Some("Sensors")) {
        *go = Some(Go::Tab(Tab::Sensors));
    }
    let day = records::today();
    for (name, temp, power) in [("CPU", "cpu.temp", "cpu.power"), ("GPU", "gpu.temp", "gpu.power")] {
        let (t, w) = (day.get(temp), day.get(power));
        let text: Vec<String> = [t.map(|p| format!("{:.0} °C", p.value)), w.map(|p| format!("{:.0} W", p.value))].into_iter().flatten().collect();
        let mut tip = String::from("The highest values of today while PC Info was running.");
        for (what, p) in [("Temperature", t), ("Power", w)] {
            if let Some(p) = p {
                tip += &format!("\n{what}: at {}", p.at);
            }
        }
        let text = if text.is_empty() { "no sensor".into() } else { text.join("  ") };
        line(ui, None, name, &text, (pal.weak, pal.text), false).on_hover_text(tip);
    }
    let today = Local::now().format("%Y-%m-%d").to_string();
    let best = crate::fps_log::best_of(&today);
    let (text, tip) = match &best {
        Some(s) => (format!("{:.0} FPS", s.avg_fps), format!("The best average of a game session recorded today: {} at {}.", s.game, s.start)),
        None => ("no game recorded".into(), "Sessions are recorded while the overlay runs or with recording on in Settings → Game sessions.".into()),
    };
    line(ui, None, "Best FPS", &text, (pal.weak, if best.is_some() { pal.text } else { pal.weak }), false).on_hover_text(tip);
}

/// "11 days without a crash".
fn quiet(h: &History, today: NaiveDate) -> String {
    let days = |n: i64| format!("{n} day{}", if n == 1 { "" } else { "s" });
    match (h.crashes.first(), h.since) {
        (Some(c), _) => match (today - c.0.date()).num_days() {
            ..=0 => "a crash today".into(),
            n => format!("{} without a crash", days(n)),
        },
        (None, Some(s)) => format!("no crash in {}", days((today - s.date()).num_days().max(1))),
        (None, None) => "no crash known".into(),
    }
}

/// One bar per day of the last month: green without a crash, red or yellow with one.
fn stability(ui: &mut Ui, go: &mut Option<Go>) {
    let pal = theme::p();
    let today = Local::now().date_naive();
    let h = crate::collect::stability::history();
    if head(ui, icon::SHIELD_CHECK, "Stability", Some("Crashes")) {
        *go = Some(Go::Tab(Tab::Crash));
    }
    let Some(h) = h else {
        line(ui, None, "Reading the Windows logs…", "", (pal.weak, pal.weak), false);
        return;
    };
    let fresh = h.crashes.first().is_some_and(|c| (today - c.0.date()).num_days() < 7);
    let tall = ui.available_height() >= STEP * 2.0;
    if tall {
        line(ui, Some(if fresh { pal.warn } else { pal.good }), &quiet(&h, today), "", (pal.text, pal.weak), false);
    }
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ui.available_height().max(14.0)), Sense::click());
    let p = ui.painter();
    let base = if tall { r.bottom() - 15.0 } else { r.bottom() };
    let step = r.width() / DAYS as f32;
    let mut tip = None;
    for i in 0..DAYS {
        let date = today - chrono::Duration::days(DAYS - 1 - i);
        let x = r.left() + i as f32 * step;
        let that_day = || h.crashes.iter().filter(|c| c.0.date() == date);
        let known = h.since.is_some_and(|s| date >= s.date());
        let color = match (that_day().next(), that_day().any(|c| c.2)) {
            (_, true) => pal.bad,
            (Some(_), _) => pal.warn,
            _ if known => pal.good.gamma_multiply(0.45),
            _ => pal.line,
        };
        p.rect_filled(egui::Rect::from_min_max(pos2(x + 1.0, r.top() + 2.0), pos2(x + step - 1.0, base)), 2.0, color);
        if resp.hover_pos().is_some_and(|m| m.x >= x && m.x < x + step) {
            let mut t = date.format("%a %d.%m").to_string();
            for c in that_day() {
                t += &format!("\n{} {}", c.0.format("%H:%M"), c.1);
            }
            if that_day().next().is_none() {
                t += if known { ": no crash" } else { ": the Windows logs do not go back that far" };
            }
            tip = Some(t);
        }
    }
    if tall {
        let first = (today - chrono::Duration::days(DAYS - 1)).format("%d.%m").to_string();
        for (pos, align, text) in [(r.left_bottom(), Align2::LEFT_BOTTOM, first.as_str()), (r.right_bottom(), Align2::RIGHT_BOTTOM, "today")] {
            p.text(pos, align, text, FontId::proportional(10.5), pal.weak);
        }
    } else {
        tip = tip.map(|t| format!("{}\n{t}", quiet(&h, today)));
    }
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let clicked = resp.clicked();
    if let Some(t) = tip {
        resp.on_hover_text(t);
    }
    if clicked {
        *go = Some(Go::Tab(Tab::Crash));
    }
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
    fn days_without_a_crash() {
        let t = |s: &str| NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M").unwrap();
        let today = t("2026-12-13 00:00").date();
        let h = |c: &[&str]| History { crashes: c.iter().map(|s| (t(s), "x".into(), true)).collect(), since: Some(t("2026-12-01 10:00")) };
        assert_eq!(quiet(&h(&["2026-12-02 23:32", "2026-11-29 00:40"]), today), "11 days without a crash");
        assert_eq!(quiet(&h(&["2026-12-12 23:32"]), today), "1 day without a crash");
        assert_eq!(quiet(&h(&["2026-12-13 01:00"]), today), "a crash today");
        assert_eq!(quiet(&h(&[]), today), "no crash in 12 days");
    }

    #[test]
    fn notes_from_different_tabs() {
        let note = |tab, key: &str, level| Note { tab, tab_name: "", row: Row { key: key.into(), value: String::new(), hint: None, level } };
        let l = [note(Tab::Gpu, "a", Level::Warn), note(Tab::Gpu, "b", Level::Warn), note(Tab::Crash, "c", Level::Warn), note(Tab::Crash, "d", Level::Bad)];
        let keys: Vec<&str> = pick(&l, 3).iter().map(|x| x.row.key.as_str()).collect();
        assert_eq!(keys, ["d", "a", "c"]);
        assert!(pick(&[], 0).is_empty());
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
