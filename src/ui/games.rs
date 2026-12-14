//! Games tab: play time and frame rates per game, AMD Software's settings for the whole GPU
//! and a set of its own for each game.

use super::theme::{self, icon};
use crate::adlx::{Kind, Setting};
use crate::fps_log::Session;
use crate::radeon::{self, Game, Status, engine, history, meta};
use chrono::{Local, NaiveDate, NaiveDateTime};
use egui::{Align2, Color32, FontId, RichText, Sense, Ui, pos2, vec2};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const DAYS: i64 = 30;

/// Everything known about one game, from AMD Software, PC Info's sessions and `games.json`.
#[derive(Clone, Debug, Default)]
pub struct Entry {
    /// Program file in lower case; empty when nobody knows it.
    pub exe: String,
    pub title: String,
    pub minutes: i64,
    pub last: Option<NaiveDateTime>,
    /// Minutes per day, today last.
    days: Vec<f32>,
    pub two_weeks: f32,
    pub sessions: Vec<Session>,
    amd_profile: bool,
    saved: Game,
}

impl Entry {
    pub fn key(&self) -> &str {
        if self.exe.is_empty() { &self.title } else { &self.exe }
    }
}

#[derive(Default)]
pub struct GamesUi {
    history: Arc<Mutex<Option<Vec<history::Played>>>>,
    loading: bool,
    asked: bool,
    /// The open game; None = the settings of the whole GPU.
    open: Option<String>,
    show_hidden: bool,
    /// Numbers being dragged, not yet sent to the driver.
    draft: HashMap<String, i32>,
    /// Values on their way to the driver: shown until it reports them, or for this long.
    sent: HashMap<String, (i32, Instant)>,
    error: Option<String>,
    /// What the list was made from, so it is not rebuilt every frame.
    list: Vec<Entry>,
    made_from: (usize, usize, usize),
    made_at: Option<Instant>,
}

/// "FortniteClient-Win64-Shipping.exe" → "Fortnite".
fn nice_name(exe: &str) -> String {
    let stem = exe.rsplit(['\\', '/']).next().unwrap_or(exe);
    let stem = stem.strip_suffix(".exe").or(stem.strip_suffix(".EXE")).unwrap_or(stem);
    let stem = ["-Win64-Shipping", "-win64-shipping", "-WinGDK-Shipping", "-wingdk-shipping"].iter().find_map(|s| stem.strip_suffix(s)).unwrap_or(stem);
    let stem = if stem.len() > 8 { stem.strip_suffix("Client").or(stem.strip_suffix("client")).unwrap_or(stem) } else { stem };
    let mut c = stem.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

pub fn span_text(min: i64) -> String {
    match min {
        0 => "under a minute".into(),
        m if m < 60 => format!("{m} min"),
        m => format!("{} h {} min", m / 60, m % 60),
    }
}

fn build(played: &[history::Played], sessions: &[Session], saved: &[Game], now: NaiveDateTime) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    let mut spans: Vec<Vec<(NaiveDateTime, NaiveDateTime)>> = Vec::new();
    let mut floor: Vec<i64> = Vec::new();
    for p in played {
        let file = p.path.rsplit('\\').next().unwrap_or_default();
        let exe = file.to_lowercase();
        // The same program from two folders (moved, reinstalled) is one game.
        let i = out.iter().position(|e| !exe.is_empty() && e.exe == exe).unwrap_or_else(|| {
            out.push(Entry { exe: exe.clone(), title: if p.title.is_empty() { nice_name(file) } else { p.title.clone() }, ..Default::default() });
            spans.push(Vec::new());
            floor.push(0);
            out.len() - 1
        });
        spans[i].extend(&p.spans);
        floor[i] += p.total_min;
        out[i].amd_profile |= p.amd_profile;
    }
    for s in sessions {
        let exe = s.game.to_lowercase();
        let i = out.iter().position(|e| e.exe == exe).unwrap_or_else(|| {
            out.push(Entry { exe: exe.clone(), title: nice_name(&s.game), ..Default::default() });
            spans.push(Vec::new());
            floor.push(0);
            out.len() - 1
        });
        if let Ok(a) = NaiveDateTime::parse_from_str(&s.start, "%Y-%m-%d %H:%M") {
            // Play AMD Software has seen too counts once.
            let seen = spans[i].iter().any(|(x, y)| a >= *x - chrono::Duration::minutes(1) && a <= *y);
            if !seen {
                spans[i].push((a, a + chrono::Duration::seconds(s.secs as i64)));
            }
        }
        out[i].sessions.push(s.clone());
    }
    for g in saved {
        let i = out.iter().position(|e| e.key() == g.exe).unwrap_or_else(|| {
            out.push(Entry { exe: g.exe.clone(), title: nice_name(&g.exe), ..Default::default() });
            spans.push(Vec::new());
            floor.push(0);
            out.len() - 1
        });
        if !g.title.is_empty() {
            out[i].title = g.title.clone();
        }
        out[i].saved = g.clone();
    }
    let today = now.date();
    for ((e, spans), floor) in out.iter_mut().zip(spans).zip(floor) {
        e.minutes = history::minutes(&spans).max(floor);
        e.last = spans.iter().map(|s| s.1).max();
        e.days = vec![0.0; DAYS as usize];
        for (a, b) in spans {
            // A session past midnight counts on the day it began.
            let ago = (today - a.date()).num_days();
            if (0..DAYS).contains(&ago) {
                e.days[(DAYS - 1 - ago) as usize] += (b - a).num_seconds() as f32 / 60.0;
            }
        }
        e.two_weeks = e.days[DAYS as usize - 14..].iter().sum();
        if e.saved.exe.is_empty() {
            e.saved.exe = e.exe.clone();
        }
    }
    out.sort_by(|a, b| b.last.cmp(&a.last).then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase())));
    out
}

/// Programs AMD Software counts as games but nobody plays.
fn not_a_game(e: &Entry) -> bool {
    const OTHER: [&str; 9] = ["lm studio", "comfy", "javaw", "wmplayer", "media player", "setup", "launcher", "3dmark", "blender"];
    let (exe, title) = (e.exe.as_str(), e.title.to_lowercase());
    OTHER.iter().any(|o| exe.starts_with(o) || title.starts_with(o) || (exe.contains(o) && matches!(*o, "setup" | "launcher")))
}

impl GamesUi {
    /// Reads the history and the driver again.
    pub fn refresh(&mut self, ctx: &egui::Context) {
        radeon::refresh();
        self.load(ctx);
    }

    /// The game played last, for Home. The history is read once, without asking the driver.
    pub fn last_played(&mut self, ctx: &egui::Context) -> Option<&Entry> {
        if !self.loading && self.history.lock().unwrap_or_else(|e| e.into_inner()).is_none() {
            self.load(ctx);
        }
        self.update_list();
        self.list.iter().find(|e| e.last.is_some() && !e.saved.hidden && !not_a_game(e))
    }

    /// Opens a game's page.
    pub fn open(&mut self, key: String) {
        self.open = Some(key);
        self.draft.clear();
    }

    /// Reads the play history again; the list on screen stays until it is in.
    pub fn load(&mut self, ctx: &egui::Context) {
        if self.loading {
            return;
        }
        self.loading = true;
        let (slot, ctx) = (self.history.clone(), ctx.clone());
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let _ = std::thread::Builder::new().name("game-history".into()).spawn(move || {
            let h = history::read();
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(h);
            ctx.request_repaint();
        });
    }

    fn update_list(&mut self) {
        let h = self.history.lock().unwrap_or_else(|e| e.into_inner());
        let Some(played) = h.as_ref() else { return };
        self.loading = false;
        let (sessions, saved) = (crate::fps_log::sessions(), radeon::games());
        let from = (played.len() + 1, sessions.len(), saved.len());
        // A changed game saves itself into the list, so only the counts matter here.
        if from != self.made_from || self.made_at.is_none_or(|t| t.elapsed().as_secs() >= 5) {
            self.list = build(played, &sessions, &saved, Local::now().naive_local());
            self.made_from = from;
            self.made_at = Some(Instant::now());
        }
    }

    fn save(&mut self, g: Game) {
        self.error = radeon::save_game(g).err().map(|e| format!("Not saved: {e}"));
        self.made_at = None;
    }

    pub fn show(&mut self, ui: &mut Ui, search: &str) {
        if !self.asked {
            self.asked = true;
            self.refresh(ui.ctx());
        }
        self.update_list();
        let st = radeon::status();
        if st.confirm.is_some() {
            ui.ctx().request_repaint_after_secs(0.5);
        }
        let h = ui.available_height();
        let w = (ui.available_width() * 0.3).clamp(210.0, 300.0);
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(vec2(w, h), egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.set_width(w);
                super::smooth::vertical(ui, "games-list", false, |ui| self.side(ui, search, &st));
            });
            ui.add_space(6.0);
            ui.allocate_ui_with_layout(vec2(ui.available_width(), h), egui::Layout::top_down(egui::Align::Min), |ui| {
                // Below the page: coming and going above it, they would move everything.
                if st.confirm.is_some() || st.active.is_some() || !st.problems.is_empty() || self.error.is_some() {
                    egui::Panel::bottom("games-messages").resizable(false).frame(egui::Frame::new().inner_margin(egui::Margin { top: 8, right: 14, ..Default::default() })).show(ui, |ui| self.messages(ui, &st));
                }
                let id = format!("games-page-{}", self.open.as_deref().unwrap_or_default());
                super::smooth::vertical(ui, &id, false, |ui| {
                    match self.open.clone().and_then(|k| self.list.iter().find(|e| e.key() == k).cloned()) {
                        Some(e) => self.game(ui, &e, &st),
                        None => self.global(ui, &st),
                    }
                });
            });
        });
    }

    fn side(&mut self, ui: &mut Ui, search: &str, st: &Status) {
        let pal = theme::p();
        ui.spacing_mut().item_spacing.y = 3.0;
        if line(ui, self.open.is_none(), "All games", "settings of the whole GPU", None).clicked() {
            self.open = None;
            self.draft.clear();
        }
        ui.add_space(6.0);
        let mut hidden = 0;
        let mut open = None;
        for e in &self.list {
            if e.saved.hidden {
                hidden += 1;
                if !self.show_hidden {
                    continue;
                }
            }
            if !search.is_empty() && !e.title.to_lowercase().contains(search) && !e.exe.contains(search) {
                continue;
            }
            let active = st.active.as_ref().is_some_and(|a| a.exe == e.exe && !e.exe.is_empty());
            let sub = match e.last {
                Some(_) => span_text(e.minutes),
                None => "never played".into(),
            };
            let mark = if active {
                Some(("in use", pal.good))
            } else if e.saved.enabled && !e.saved.set.is_empty() {
                Some(("own settings", pal.accent2))
            } else {
                None
            };
            if line(ui, self.open.as_deref() == Some(e.key()), &e.title, &sub, mark).clicked() {
                open = Some(e.key().to_string());
            }
        }
        if let Some(k) = open {
            self.open = Some(k);
            self.draft.clear();
        }
        if self.loading {
            ui.spinner();
        }
        ui.add_space(6.0);
        if ui.button(format!("{} Add a game", icon::PLUS)).on_hover_text("Choose the game's program file, to give it its own settings.").clicked()
            && let Some(path) = theme::pick_file(windows::core::w!("The game's program file"), windows::core::w!("Programs"), windows::core::w!("*.exe"))
        {
            let file = path.rsplit('\\').next().unwrap_or_default().to_string();
            let exe = file.to_lowercase();
            if !radeon::games().iter().any(|g| g.exe == exe) {
                self.save(Game { exe: exe.clone(), title: nice_name(&file), ..Default::default() });
            }
            self.open = Some(exe);
        }
        if hidden > 0 {
            ui.checkbox(&mut self.show_hidden, format!("Show hidden ({hidden})"));
        }
    }

    fn messages(&mut self, ui: &mut Ui, st: &Status) {
        let pal = theme::p();
        if let Some(c) = &st.confirm {
            let left = c.until.saturating_duration_since(Instant::now()).as_secs() + 1;
            theme::card(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(format!("Is the picture fine? Going back in {left} s.")).strong());
                    if ui.button("Keep it").clicked() {
                        radeon::keep();
                    }
                });
            });
            ui.add_space(6.0);
        }
        if let Some(a) = &st.active {
            ui.label(RichText::new(format!("{} {} is running with its own settings: {}. They go back when it ends.", icon::GAME_CONTROLLER, a.title, radeon::describe(&a.profile))).color(pal.good));
        }
        for p in &st.problems {
            ui.label(RichText::new(format!("{} {p}", icon::WARNING)).color(pal.warn));
        }
        if let Some(e) = &self.error {
            ui.label(RichText::new(e).color(pal.bad));
        }
    }

    fn global(&mut self, ui: &mut Ui, st: &Status) {
        theme::title(ui, if st.gpu.is_empty() { "AMD settings" } else { &st.gpu });
        ui.label(RichText::new("The driver's settings for every game, the same ones AMD Software shows under Gaming, Display and Video. A change takes effect at once; some games need a restart to notice it.").weak());
        ui.add_space(6.0);
        let Some(list) = settings(ui, st) else { return };
        // While a game runs with its own settings, this page shows what comes back after it.
        let mut now = engine::values(list);
        if let Some(a) = &st.active {
            now.extend(a.before.iter().map(|(k, v)| (k.clone(), *v)));
        }
        self.groups(ui, list, false, |s| now.get(&engine::key(s)).copied().unwrap_or(s.value), |ui, this, s, v| {
            let key = engine::key(s);
            let mut v = v;
            if let Some((x, t)) = this.sent.get(&key) {
                if *x != v && t.elapsed() < SENT {
                    v = *x;
                    ui.ctx().request_repaint_after(SENT);
                } else {
                    this.sent.remove(&key);
                }
            }
            if let Some(v) = this.control(ui, s, v, true) {
                // The partner first: the driver refuses a minimum above the maximum.
                let partner = partner(&s.id, v, |id| {
                    let k = format!("{}/{id}", s.dev);
                    this.sent.get(&k).map(|x| x.0).or(now.get(&k).copied())
                });
                for (id, v) in partner.into_iter().chain([(s.id.as_str(), v)]) {
                    this.sent.insert(format!("{}/{id}", s.dev), (v, Instant::now()));
                    radeon::set(&s.dev, id, v);
                }
            }
        });
        let missing: Vec<&str> = meta::ALL.iter().filter(|m| !list.iter().any(|s| s.id == m.id)).map(|m| m.label).collect();
        if !missing.is_empty() {
            ui.label(RichText::new(format!("Not offered by this graphics card, monitor or driver: {}.", missing.join(", "))).small().weak());
        }
    }

    /// The settings by group; `row` draws the control of one.
    fn groups(&mut self, ui: &mut Ui, list: &[Setting], per_game: bool, value: impl Fn(&Setting) -> i32, mut row: impl FnMut(&mut Ui, &mut Self, &Setting, i32)) {
        for g in meta::Group::ALL {
            let mut items: Vec<(&Setting, &meta::Meta)> = list.iter().filter_map(|s| Some((s, meta::meta(&s.id)?))).filter(|(_, m)| m.group == g && (m.per_game || !per_game)).collect();
            items.sort_by_key(|(s, m)| (s.dev.clone(), meta::ALL.iter().position(|x| x.id == m.id)));
            if items.is_empty() {
                continue;
            }
            let several = items.iter().any(|(s, _)| s.dev != items[0].0.dev);
            theme::titled_card(ui, g.title(), |ui| {
                let mut dev = "";
                for (s, m) in items {
                    if several && s.dev != dev {
                        dev = &s.dev;
                        ui.label(RichText::new(&s.dev_name).strong());
                    }
                    let parent = meta::parent(&s.id);
                    // The details of a feature that is off stay out of the way.
                    let is = |id: &str, v: i32| list.iter().any(|x| x.dev == s.dev && x.id == id && value(x) == v);
                    let unused = match s.id.as_str() {
                        "aa.level" | "aa.method" => is("aa.mode", 0),
                        "tess.level" => is("tess.mode", 0) || is("tess.mode", 1),
                        _ => parent.is_some_and(|p| is(p, 0)),
                    };
                    if unused {
                        continue;
                    }
                    ui.horizontal(|ui| {
                        ui.set_min_height(24.0);
                        if parent.is_some() {
                            ui.add_space(22.0);
                        }
                        let left = ui.cursor().left();
                        ui.label(m.label).on_hover_text(m.help);
                        ui.label(RichText::new("(?)").small().weak()).on_hover_text(m.help);
                        let used = ui.cursor().left() - left + if parent.is_some() { 22.0 } else { 0.0 };
                        ui.add_space((290.0 - used).max(4.0));
                        row(ui, self, s, value(s));
                    });
                    if s.id == "fps_limit" && value(s) != 0 {
                        ui.horizontal(|ui| {
                            ui.add_space(22.0);
                            ui.label(RichText::new("Ignored by games in a borderless window. There, use the game's own limit, or Radeon Chill with the same minimum and maximum.").small().weak());
                        });
                    }
                }
            });
            ui.add_space(8.0);
        }
    }

    /// The control of a setting; returns a new value once the user has settled on it.
    fn control(&mut self, ui: &mut Ui, s: &Setting, v: i32, enabled: bool) -> Option<i32> {
        let m = meta::meta(&s.id)?;
        let key = engine::key(s);
        ui.add_enabled_ui(enabled, |ui| match &s.kind {
            Kind::Toggle => {
                let mut on = v != 0;
                let text = if on { "On" } else { "Off" };
                ui.checkbox(&mut on, text).changed().then_some(on as i32)
            }
            Kind::Choice(options) => {
                let name = |v: i32| value_name(s, v);
                let mut pick = None;
                egui::ComboBox::from_id_salt(&key).width(230.0).selected_text(name(v)).show_ui(ui, |ui| {
                    for &o in options {
                        if ui.selectable_label(o == v, name(o)).clicked() && o != v {
                            pick = Some(o);
                        }
                    }
                });
                pick
            }
            Kind::Number { min, max, step } => {
                let mut x = self.draft.get(&key).copied().unwrap_or(v);
                ui.spacing_mut().slider_width = 190.0;
                let suffix = if m.unit.is_empty() { String::new() } else { format!(" {}", m.unit) };
                // Steps count from the minimum (50, 67, 84), so the slider counts steps.
                let r = if *step > 1 {
                    let (lo, st) = (*min, *step);
                    let mut n = (x - lo) / st;
                    let r = ui.add(egui::Slider::new(&mut n, 0..=(max - lo) / st).custom_formatter(move |n, _| (lo + n as i32 * st).to_string()).custom_parser(move |t| Some(((t.trim().parse::<f64>().ok()? - lo as f64) / st as f64).round())).suffix(suffix).update_while_editing(false));
                    x = lo + n * st;
                    r
                } else {
                    // A typed number counts when it is complete, not after every key.
                    ui.add(egui::Slider::new(&mut x, *min..=*max).suffix(suffix).update_while_editing(false))
                };
                // The driver gets the value when the mouse is let go, not every step of it.
                if r.dragged() || r.has_focus() && r.changed() {
                    self.draft.insert(key.clone(), x);
                    return None;
                }
                let settled = r.drag_stopped() || r.lost_focus() || r.changed();
                let x = self.draft.remove(&key).filter(|_| !r.changed()).unwrap_or(x);
                (settled && x != v).then_some(x)
            }
        })
        .inner
    }

    fn game(&mut self, ui: &mut Ui, e: &Entry, st: &Status) {
        let pal = theme::p();
        ui.horizontal(|ui| {
            ui.label(RichText::new(&e.title).size(21.0).strong());
            if !e.exe.is_empty() {
                ui.label(RichText::new(&e.exe).weak());
            }
            let text = if e.saved.hidden { "Show in the list" } else { "Hide" };
            if ui.small_button(text).on_hover_text("For programs that are not games.").clicked() {
                self.save(Game { exe: e.key().to_string(), hidden: !e.saved.hidden, ..e.saved.clone() });
            }
        });
        ui.add_space(4.0);
        let n = e.sessions.len() as f64;
        let frames: f64 = e.sessions.iter().map(|s| s.avg_fps * s.secs).sum();
        let secs: f64 = e.sessions.iter().map(|s| s.secs).sum();
        let dash = || "–".to_string();
        let tiles = [
            ("Played", if e.last.is_some() { span_text(e.minutes) } else { dash() }),
            ("Last two weeks", if e.two_weeks > 0.0 { span_text(e.two_weeks as i64) } else { dash() }),
            ("Last played", e.last.map_or_else(dash, |t| t.format("%Y-%m-%d %H:%M").to_string())),
            ("Average FPS", if secs > 0.0 { format!("{:.0}", frames / secs) } else { dash() }),
            ("1 % low", if n > 0.0 { format!("{:.0}", e.sessions.iter().map(|s| s.low1_fps).sum::<f64>() / n) } else { dash() }),
        ];
        let w = (ui.available_width() - 4.0 * 8.0) / 5.0;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            for (name, value) in tiles {
                let (r, _) = ui.allocate_exact_size(vec2(w, 54.0), Sense::hover());
                let p = ui.painter().with_clip_rect(r);
                p.rect_filled(r, 8.0, pal.card);
                p.text(r.min + vec2(10.0, 9.0), Align2::LEFT_TOP, name, FontId::proportional(11.5), pal.weak);
                p.text(r.min + vec2(10.0, 26.0), Align2::LEFT_TOP, value, FontId::proportional(if w < 150.0 { 13.0 } else { 16.5 }), pal.text);
            }
        });
        ui.add_space(8.0);
        if e.days.iter().any(|d| *d > 0.0) {
            theme::titled_card(ui, "Play time, last 30 days", |ui| day_bars(ui, &e.days, Local::now().date_naive()));
            ui.add_space(8.0);
        }
        theme::titled_card(ui, "Frame rate by session", |ui| sessions(ui, &e.sessions));
        ui.add_space(8.0);
        self.own_settings(ui, e, st);
    }

    fn own_settings(&mut self, ui: &mut Ui, e: &Entry, st: &Status) {
        let pal = theme::p();
        theme::title(ui, "Settings for this game");
        if e.exe.is_empty() {
            ui.label(RichText::new("AMD Software does not say which program file this game has. Use \"Add a game\" and choose it to give the game its own settings.").weak());
            return;
        }
        let mut g = e.saved.clone();
        if g.title.is_empty() {
            g.title = e.title.clone();
        }
        let mut dirty = ui.checkbox(&mut g.enabled, "Use these settings while the game runs").on_hover_text("PC Info has to run meanwhile, in the tray is enough. It switches them on when the game starts and puts the old ones back when it ends, also after a crash.").changed();
        ui.label(RichText::new("Choose what should differ from \"All games\"; the rest stays as it is there. Enhanced Sync, VSync and anti-aliasing may need a restart of the game.").small().weak());
        if e.amd_profile {
            ui.label(RichText::new(format!("{} AMD Software has its own profile for this game, which may win over these settings. If nothing changes in the game, reset that profile in AMD Software (Gaming → the game → Reset).", icon::WARNING)).small().color(pal.warn));
        }
        ui.add_space(6.0);
        let Some(list) = settings(ui, st) else { return };
        let mut base = engine::values(list);
        if let Some(a) = &st.active {
            base.extend(a.before.iter().map(|(k, v)| (k.clone(), *v)));
        }
        let set = std::mem::take(&mut g.set);
        let mut new = set.clone();
        let of = |s: &Setting| {
            let k = engine::key(s);
            set.get(&k).or(base.get(&k)).copied().unwrap_or(s.value)
        };
        self.groups(ui, list, true, of, |ui, this, s, v| {
            let k = engine::key(s);
            let own = set.contains_key(&k);
            let shared = base.get(&k).copied().unwrap_or(s.value);
            if let Some(options) = choices(s) {
                let same = format!("As for all games ({})", value_name(s, shared));
                let shown = if own { value_name(s, v) } else { same.clone() };
                egui::ComboBox::from_id_salt(&k).width(280.0).selected_text(RichText::new(shown).color(if own { pal.accent2 } else { pal.weak })).show_ui(ui, |ui| {
                    if ui.selectable_label(!own, same).clicked() {
                        new.remove(&k);
                    }
                    for o in options {
                        if ui.selectable_label(own && o == v, value_name(s, o)).clicked() {
                            new.insert(k.clone(), o);
                        }
                    }
                });
                return;
            }
            let mut tick = own;
            if ui.checkbox(&mut tick, "").on_hover_text("Its own value for this game").changed() {
                if tick {
                    new.insert(k.clone(), v);
                } else {
                    new.remove(&k);
                }
            }
            if let Some(v) = this.control(ui, s, v, own) {
                if let Some((id, p)) = partner(&s.id, v, |id| {
                    let k = format!("{}/{id}", s.dev);
                    set.get(&k).or(base.get(&k)).copied()
                }) {
                    new.insert(format!("{}/{id}", s.dev), p);
                }
                new.insert(k, v);
            }
        });
        if new != set {
            drop_details(&set, &mut new);
            // Choosing the first setting is meant to be used.
            g.enabled |= set.is_empty() && !new.is_empty();
            dirty = true;
        }
        g.set = new;
        if dirty {
            g.exe = e.exe.clone();
            if let Some(x) = self.list.iter_mut().find(|x| x.exe == g.exe) {
                x.saved = g.clone();
            }
            self.save(g);
        }
    }
}

/// How long a changed setting may take to come back from the driver.
const SENT: Duration = Duration::from_secs(3);

/// Chill's minimum and maximum push each other along: the other one's new value when `v` for
/// `id` would pass it.
fn partner(id: &str, v: i32, now: impl Fn(&str) -> Option<i32>) -> Option<(&'static str, i32)> {
    match id {
        "chill.min" => now("chill.max").filter(|max| v > *max).map(|_| ("chill.max", v)),
        "chill.max" => now("chill.min").filter(|min| v < *min).map(|_| ("chill.min", v)),
        _ => None,
    }
}

/// A feature that was just given back to "All games" or switched off takes its details (Chill's
/// minimum and maximum) with it: they are no longer shown, and would come back into force
/// unseen once the feature is on for all games.
fn drop_details(old: &engine::Values, new: &mut engine::Values) {
    let given_up: Vec<String> = old.iter().filter(|(k, v)| new.get(*k) != Some(*v) && new.get(*k).is_none_or(|v| *v == 0)).map(|(k, _)| format!("{k}.")).collect();
    new.retain(|k, _| !given_up.iter().any(|p| k.starts_with(p.as_str())));
}

/// The values to choose from; None for numbers.
fn choices(s: &Setting) -> Option<Vec<i32>> {
    match &s.kind {
        Kind::Toggle => Some(vec![1, 0]),
        Kind::Choice(o) => Some(o.clone()),
        Kind::Number { .. } => None,
    }
}

fn value_name(s: &Setting, v: i32) -> String {
    match &s.kind {
        Kind::Toggle => if v != 0 { "On".into() } else { "Off".into() },
        _ => meta::option_name(&s.id, v).map_or_else(|| if engine::offered(s, v) { v.to_string() } else { "not set".into() }, String::from),
    }
}

/// The driver's settings, or why there are none.
fn settings<'a>(ui: &mut Ui, st: &'a Status) -> Option<&'a [Setting]> {
    match (&st.settings, &st.unavailable) {
        (Some(l), _) if !l.is_empty() => return Some(l),
        (Some(_), _) => {
            ui.label("The AMD driver offers no settings here.");
        }
        (None, Some(e)) => {
            ui.label(RichText::new(format!("These settings need an AMD graphics card and its driver ({e}).")).weak());
        }
        (None, None) => {
            ui.spinner();
        }
    }
    None
}

/// One line of the game list.
fn line(ui: &mut Ui, open: bool, title: &str, sub: &str, mark: Option<(&str, Color32)>) -> egui::Response {
    let pal = theme::p();
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click());
    let p = ui.painter().with_clip_rect(r);
    if open || resp.hovered() {
        p.rect_filled(r, 6.0, if open { pal.card_hi } else { pal.hover() });
    }
    if open {
        p.rect_filled(egui::Rect::from_min_size(r.min + vec2(0.0, 8.0), vec2(3.0, 24.0)), 1.5, pal.accent);
    }
    let mut job = egui::text::LayoutJob::simple_singleline(title.to_string(), FontId::proportional(14.0), pal.text);
    job.wrap = egui::text::TextWrapping::truncate_at_width(r.width() - 20.0);
    let g = p.layout_job(job);
    p.galley(r.min + vec2(12.0, 4.0), g, pal.text);
    p.text(r.min + vec2(12.0, 22.0), Align2::LEFT_TOP, sub, FontId::proportional(11.0), pal.weak);
    if let Some((t, c)) = mark {
        p.text(pos2(r.right() - 8.0, r.top() + 22.0), Align2::RIGHT_TOP, t, FontId::proportional(11.0), c);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The last session against the ones before it.
#[derive(Debug, PartialEq)]
pub struct Change {
    /// Percent.
    pub fps: f64,
    pub low1: f64,
    /// Degrees, when both sides know the temperature.
    pub gpu_temp: Option<f64>,
    /// How many sessions it is compared with.
    pub with: usize,
}

/// Sessions under five minutes say little and are left out; None without two longer ones.
pub fn change(list: &[Session]) -> Option<Change> {
    let long: Vec<&Session> = list.iter().filter(|s| s.secs >= 300.0 && s.avg_fps > 0.0 && s.low1_fps > 0.0).collect();
    let (last, before) = long.split_last()?;
    let before = &before[before.len().saturating_sub(10)..];
    // Weighted by time.
    let mean = |f: &dyn Fn(&Session) -> Option<f64>| {
        let (sum, secs) = before.iter().filter_map(|s| Some((f(s)? * s.secs, s.secs))).fold((0.0, 0.0), |a, b| (a.0 + b.0, a.1 + b.1));
        (secs > 0.0).then(|| sum / secs)
    };
    let percent = |now: f64, old: f64| (now / old - 1.0) * 100.0;
    Some(Change {
        fps: percent(last.avg_fps, mean(&|s| Some(s.avg_fps))?),
        low1: percent(last.low1_fps, mean(&|s| Some(s.low1_fps))?),
        gpu_temp: last.max_gpu_temp.zip(mean(&|s| s.max_gpu_temp)).map(|(a, b)| a - b),
        with: before.len(),
    })
}

/// Hours per day as bars.
fn day_bars(ui: &mut Ui, days: &[f32], today: NaiveDate) {
    let pal = theme::p();
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 92.0), Sense::hover());
    let p = ui.painter();
    let base = r.bottom() - 16.0;
    let top = days.iter().copied().fold(0.0f32, f32::max).max(1.0);
    let step = r.width() / days.len() as f32;
    let date = |i: usize| today - chrono::Duration::days((days.len() - 1 - i) as i64);
    for (i, d) in days.iter().enumerate() {
        let x = r.left() + i as f32 * step;
        let col = egui::Rect::from_min_max(pos2(x + 1.5, r.top()), pos2(x + step - 1.5, base));
        let over = resp.hover_pos().is_some_and(|m| m.x >= x && m.x < x + step);
        if *d > 0.0 {
            let h = (d / top * (base - r.top() - 14.0)).max(2.0);
            p.rect_filled(egui::Rect::from_min_max(pos2(col.left(), base - h), col.max), 2.0, if over { pal.accent2 } else { pal.accent });
        } else {
            p.rect_filled(egui::Rect::from_min_max(pos2(col.left(), base - 1.0), col.max), 0.0, pal.line);
        }
        if i % 7 == 1 {
            p.text(pos2(col.left(), base + 3.0), Align2::LEFT_TOP, date(i).format("%d.%m").to_string(), FontId::proportional(10.5), pal.weak);
        }
        if over {
            let t = format!("{}: {}", date(i).format("%a %d.%m"), if *d > 0.0 { span_text(*d as i64) } else { "not played".into() });
            p.text(r.right_top(), Align2::RIGHT_TOP, t, FontId::proportional(11.5), pal.text);
        }
    }
}

/// Average FPS and 1 % low of each session, and the newest ones in a table.
fn sessions(ui: &mut Ui, list: &[Session]) {
    let pal = theme::p();
    if list.is_empty() {
        ui.label(RichText::new("No frame rates yet. PC Info records them while the overlay is on, or with \"Record game sessions\" ticked in Settings → Game sessions (as administrator). AMD Software keeps only the times.").weak());
        return;
    }
    let shown = &list[list.len().saturating_sub(40)..];
    if shown.len() > 1 {
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 110.0), Sense::hover());
        let p = ui.painter();
        let max = super::chart::nice_ceiling(shown.iter().map(|s| s.avg_fps).fold(1.0, f64::max));
        let plot = egui::Rect::from_min_max(r.min + vec2(34.0, 6.0), r.max - vec2(6.0, 6.0));
        for k in 0..=2 {
            let y = plot.bottom() - plot.height() * k as f32 / 2.0;
            p.line_segment([pos2(plot.left(), y), pos2(plot.right(), y)], egui::Stroke::new(1.0, pal.line));
            p.text(pos2(plot.left() - 6.0, y), Align2::RIGHT_CENTER, format!("{:.0}", max * k as f64 / 2.0), FontId::proportional(10.5), pal.weak);
        }
        let at = |i: usize, v: f64| pos2(plot.left() + plot.width() * i as f32 / (shown.len() - 1) as f32, plot.bottom() - plot.height() * (v / max).min(1.0) as f32);
        for (get, color) in [((|s: &Session| s.low1_fps) as fn(&Session) -> f64, pal.weak), (|s: &Session| s.avg_fps, pal.accent)] {
            let pts: Vec<_> = shown.iter().enumerate().map(|(i, s)| at(i, get(s))).collect();
            for q in &pts {
                p.circle_filled(*q, 2.5, color);
            }
            p.add(egui::Shape::line(pts, egui::Stroke::new(1.8, color)));
        }
        ui.horizontal(|ui| {
            ui.label(RichText::new("average FPS").small().color(pal.accent));
            ui.label(RichText::new("1 % low").small().color(pal.weak));
        });
    }
    // The same game with and without some AMD settings.
    let mut kinds: Vec<(&str, f64, f64, f64, u32)> = Vec::new();
    for s in list {
        let k = s.radeon.as_deref().unwrap_or("no own settings");
        let i = kinds.iter().position(|x| x.0 == k).unwrap_or_else(|| {
            kinds.push((k, 0.0, 0.0, 0.0, 0));
            kinds.len() - 1
        });
        let x = &mut kinds[i];
        (x.1, x.2, x.3, x.4) = (x.1 + s.secs, x.2 + s.avg_fps * s.secs, x.3 + s.low1_fps * s.secs, x.4 + 1);
    }
    if kinds.len() > 1 {
        ui.add_space(4.0);
        ui.label(RichText::new("Compared by AMD settings").strong());
        egui::Grid::new("games-compare").striped(true).num_columns(4).spacing([16.0, 4.0]).show(ui, |ui| {
            for h in ["Settings", "Sessions", "Average", "1 % low"] {
                ui.label(RichText::new(h).weak());
            }
            ui.end_row();
            for (k, secs, avg, low, n) in &kinds {
                ui.label(*k);
                ui.label(n.to_string());
                ui.label(format!("{:.0}", avg / secs));
                ui.label(format!("{:.0}", low / secs));
                ui.end_row();
            }
        });
        ui.label(RichText::new("Frames made by Fluid Motion Frames are not counted: these are the frames the game draws.").small().weak());
    }
    ui.add_space(4.0);
    egui::Grid::new("games-sessions").striped(true).num_columns(8).spacing([16.0, 4.0]).show(ui, |ui| {
        for h in ["Started", "Time", "Average", "1 % low", "0.1 % low", "Hitches", "CPU / GPU max", "Limited by"] {
            ui.label(RichText::new(h).weak());
        }
        ui.end_row();
        for s in list.iter().rev().take(10) {
            let t = |v: Option<f64>| v.map_or("–".to_string(), |v| format!("{v:.0} °C"));
            ui.label(&s.start);
            ui.label(span_text((s.secs / 60.0) as i64));
            ui.label(format!("{:.0}", s.avg_fps));
            ui.label(format!("{:.0}", s.low1_fps));
            ui.label(format!("{:.0}", s.low01_fps));
            ui.label(s.hitches.to_string());
            ui.label(format!("{} / {}", t(s.max_cpu_temp), t(s.max_gpu_temp)));
            ui.label(s.limited_by.as_ref().map_or("–".into(), |(w, p)| format!("{w} ({p:.0} %)")));
            ui.end_row();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M").unwrap()
    }

    fn session(game: &str, start: &str, secs: f64) -> Session {
        serde_json::from_value(serde_json::json!({"game": game, "start": start, "secs": secs, "avg_fps": 100.0, "low1_fps": 60.0, "low01_fps": 40.0, "hitches": 0, "max_cpu_temp": null, "max_gpu_temp": null})).unwrap()
    }

    #[test]
    fn a_feature_takes_its_details_along() {
        let v = |l: &[(&str, i32)]| l.iter().map(|(k, v)| (k.to_string(), *v)).collect::<engine::Values>();
        let old = v(&[("/chill", 1), ("/chill.min", 75), ("/chill.max", 75), ("/vsync", 1)]);
        let mut new = v(&[("/chill.min", 75), ("/chill.max", 75), ("/vsync", 1)]);
        drop_details(&old, &mut new);
        assert_eq!(new, v(&[("/vsync", 1)]));
        let mut new = v(&[("/chill", 0), ("/chill.min", 75), ("/chill.max", 75), ("/vsync", 1)]);
        drop_details(&old, &mut new);
        assert_eq!(new, v(&[("/chill", 0), ("/vsync", 1)]));
        // Another change leaves them alone, also when the feature is on for all games only.
        let old = v(&[("/chill.min", 75)]);
        let mut new = v(&[("/chill.min", 75), ("/vsync", 0)]);
        drop_details(&old, &mut new);
        assert_eq!(new, v(&[("/chill.min", 75), ("/vsync", 0)]));
    }

    #[test]
    fn last_session_against_the_others() {
        let s = |secs, fps, low, temp| Session { avg_fps: fps, low1_fps: low, max_gpu_temp: temp, ..session("a.exe", "2026-12-13 10:00", secs) };
        assert_eq!(change(&[s(600.0, 100.0, 50.0, None), s(60.0, 10.0, 5.0, None)]), None);
        let c = change(&[s(600.0, 90.0, 40.0, Some(60.0)), s(60.0, 999.0, 999.0, None), s(600.0, 110.0, 60.0, None), s(900.0, 110.0, 40.0, Some(63.0))]).unwrap();
        assert!((c.fps - 10.0).abs() < 0.01 && (c.low1 + 20.0).abs() < 0.01, "{c:?}");
        assert_eq!((c.gpu_temp, c.with), (Some(3.0), 2));
    }

    /// The page must stay where it is while its settings are used, whatever the driver answers
    /// meanwhile.
    #[test]
    fn settings_do_not_scroll_the_page() {
        use egui::{Event, Modifiers, MouseWheelUnit, PointerButton};
        let list: Vec<Setting> = meta::ALL
            .iter()
            .map(|m| {
                let kind = if !m.options.is_empty() { Kind::Choice(m.options.iter().map(|o| o.0).collect()) } else if !m.unit.is_empty() { Kind::Number { min: 0, max: 100, step: 1 } } else { Kind::Toggle };
                Setting { dev: String::new(), dev_name: String::new(), id: m.id.into(), kind, value: 1 }
            })
            .collect();
        let st = Status { gpu: "Card".into(), settings: Some(list.clone()), ..Default::default() };
        let key = list.iter().find(|s| s.id == "fps_limit.fps").map(engine::key).unwrap();
        let entry = Entry { exe: "a.exe".into(), title: "A".into(), saved: Game { exe: "a.exe".into(), enabled: true, set: [(key.clone(), 50)].into(), ..Default::default() }, ..Default::default() };
        let active = engine::Active { exe: "a.exe".into(), title: "A".into(), before: Default::default(), after: Default::default(), profile: [(key, 50)].into() };
        radeon_lock(|| for own in [false, true] {
            radeon::pretend(st.clone());
            let ctx = egui::Context::default();
            let mut tab = GamesUi { asked: true, list: vec![entry.clone()], open: own.then(|| "a.exe".to_string()), ..Default::default() };
            let mut time = 0.0;
            let mut frame = |events: Vec<Event>| {
                time += 0.02;
                let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 700.0))), time: Some(time), events, ..Default::default() };
                let mut full = ctx.run_ui(input, |ui| tab.show(ui, ""));
                full.textures_delta.clear();
                fn find(s: &egui::Shape) -> Option<egui::Rect> {
                    match s {
                        egui::Shape::Text(t) if t.galley.text() == "FPS limit" => Some(t.visual_bounding_rect()),
                        egui::Shape::Vec(v) => v.iter().find_map(find),
                        _ => None,
                    }
                }
                full.shapes.iter().find_map(|s| find(&s.shape))
            };
            frame(vec![Event::PointerMoved(pos2(800.0, 300.0))]);
            frame(vec![]);
            for _ in 0..if own { 10 } else { 4 } {
                frame(vec![Event::MouseWheel { unit: MouseWheelUnit::Line, delta: vec2(0.0, -1.0), modifiers: Modifiers::NONE, phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Unknown }]);
            }
            for _ in 0..60 {
                frame(vec![]);
            }
            let start = frame(vec![]).unwrap_or_else(|| panic!("not on the page, own {own}"));
            let mut wrong = Vec::new();
            let mut check = |frame: &mut dyn FnMut(Vec<Event>) -> Option<egui::Rect>, events: Vec<Event>, what: &str| {
                for e in [events, vec![], vec![]] {
                    let now = frame(e).map(|r| r.top());
                    if now.is_none_or(|y| (y - start.top()).abs() > 2.0) {
                        wrong.push(format!("{what}: {now:?} instead of {}", start.top()));
                    }
                }
            };
            let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
            let spot = pos2(start.left() + if own { 400.0 } else { 370.0 }, start.center().y);
            check(&mut frame, vec![Event::PointerMoved(spot)], "over the slider");
            check(&mut frame, vec![button(spot, true)], "pressed");
            for i in 1..5 {
                check(&mut frame, vec![Event::PointerMoved(spot + vec2(i as f32 * 8.0, 0.0))], "dragged");
            }
            check(&mut frame, vec![button(spot + vec2(32.0, 0.0), false)], "let go");
            // The choice above the slider: open, pick.
            let choice = pos2(spot.x, start.center().y - 60.0);
            check(&mut frame, vec![Event::PointerMoved(choice)], "over the choice");
            check(&mut frame, vec![button(choice, true)], "choice pressed");
            check(&mut frame, vec![button(choice, false)], "choice open");
            let item = choice + vec2(0.0, 30.0);
            check(&mut frame, vec![Event::PointerMoved(item)], "over an item");
            check(&mut frame, vec![button(item, true), button(item, false)], "item picked");
            // A game runs, its settings are taken back and set again.
            for a in [Some(active.clone()), None, Some(active.clone())] {
                let what = format!("game active: {}", a.is_some());
                radeon::pretend(Status { active: a, ..st.clone() });
                check(&mut frame, vec![], &what);
            }
            radeon::pretend(st.clone());
            frame(vec![]);
            // The driver leaves everything out for a moment.
            radeon::pretend(Status { settings: Some(Vec::new()), ..st.clone() });
            for _ in 0..5 {
                frame(vec![]);
            }
            radeon::pretend(st.clone());
            frame(vec![]);
            check(&mut frame, vec![], "after an empty answer");
            assert!(wrong.is_empty(), "own {own}:\n{}", wrong.join("\n"));
        });
    }

    #[test]
    fn typing_a_number() {
        use egui::{Event, Key, Modifiers, PointerButton};
        let s = |id: &str, kind, value| Setting { dev: String::new(), dev_name: String::new(), id: id.into(), kind, value };
        let n = || Kind::Number { min: 30, max: 300, step: 1 };
        radeon_lock(|| {
            radeon::pretend(Status { gpu: "Card".into(), settings: Some(vec![s("chill", Kind::Toggle, 1), s("chill.min", n(), 65), s("chill.max", n(), 90)]), ..Default::default() });
            let ctx = egui::Context::default();
            let mut tab = GamesUi { asked: true, ..Default::default() };
            let mut time = 0.0;
            let mut frame = |tab: &mut GamesUi, events: Vec<Event>| {
                time += 0.02;
                let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 700.0))), time: Some(time), events, ..Default::default() };
                let mut full = ctx.run_ui(input, |ui| tab.show(ui, ""));
                full.textures_delta.clear();
                fn find(s: &egui::Shape) -> Option<egui::Pos2> {
                    match s {
                        egui::Shape::Text(t) if t.galley.text().starts_with("65") => Some(t.visual_bounding_rect().center()),
                        egui::Shape::Vec(v) => v.iter().find_map(find),
                        _ => None,
                    }
                }
                full.shapes.iter().find_map(|s| find(&s.shape))
            };
            let mut at = None;
            for _ in 0..3 {
                at = frame(&mut tab, vec![]);
            }
            let at = at.expect("the number is on the page");
            let button = |pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
            let press = |key| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
            for e in [vec![Event::PointerMoved(at)], vec![button(true)], vec![button(false)], vec![], vec![press(Key::Backspace)], vec![], vec![Event::Text("1".into())], vec![], vec![Event::Text("20".into())], vec![]] {
                frame(&mut tab, e);
                assert!(tab.sent.is_empty(), "sent before the number was complete");
            }
            frame(&mut tab, vec![press(Key::Enter)]);
            frame(&mut tab, vec![]);
            // The maximum of 90 moved along.
            let sent = |k: &str| tab.sent.get(k).map(|x| x.0);
            assert_eq!((sent("/chill.min"), sent("/chill.max")), (Some(120), Some(120)));
        });
    }

    #[test]
    fn chill_pushes_its_partner() {
        let now = |id: &str| Some(if id == "chill.min" { 60 } else { 90 });
        assert_eq!(partner("chill.min", 100, now), Some(("chill.max", 100)));
        assert_eq!(partner("chill.max", 50, now), Some(("chill.min", 50)));
        assert_eq!(partner("chill.min", 90, now), None);
        assert_eq!(partner("fps_limit.fps", 500, now), None);
    }

    /// The pretended driver is one for all tests.
    fn radeon_lock(f: impl FnOnce()) {
        static ONE: Mutex<()> = Mutex::new(());
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        f();
    }

    #[test]
    fn other_programs() {
        let e = |exe: &str, title: &str| Entry { exe: exe.into(), title: title.into(), ..Default::default() };
        assert!(not_a_game(&e("lm studio.exe", "LM Studio")) && not_a_game(&e("comfy-desktop-setup.exe", "X")) && not_a_game(&e("", "3DMark Demo")));
        assert!(!not_a_game(&e("forzahorizon6.exe", "Forza Horizon 6")) && !not_a_game(&e("gowr.exe", "God of War Ragnarök")));
    }

    #[test]
    fn names() {
        assert_eq!(nice_name("FortniteClient-Win64-Shipping.exe"), "Fortnite");
        assert_eq!(nice_name("dota2.exe"), "Dota2");
        assert_eq!(nice_name("client.exe"), "Client");
        assert_eq!(nice_name(""), "");
    }

    #[test]
    fn play_time_is_not_counted_twice() {
        let played = vec![
            history::Played { title: "Dota 2".into(), path: "C:\\S\\dota2.exe".into(), spans: vec![(at("2026-12-12 20:00"), at("2026-12-12 21:00"))], total_min: 50, amd_profile: true },
            history::Played { title: "Old".into(), total_min: 0, ..Default::default() },
        ];
        // The first session is inside AMD's hour, the second one only PC Info saw.
        let s = [session("Dota2.exe", "2026-12-12 20:05", 3000.0), session("dota2.exe", "2026-12-13 10:00", 600.0), session("new.exe", "2026-11-01 10:00", 120.0)];
        let saved = [Game { exe: "added.exe".into(), title: "Added".into(), ..Default::default() }];
        let l = build(&played, &s, &saved, at("2026-12-13 12:00"));
        assert_eq!(l.iter().map(|e| e.title.as_str()).collect::<Vec<_>>(), ["Dota 2", "New", "Added", "Old"]);
        let d = &l[0];
        assert_eq!((d.minutes, d.sessions.len(), d.amd_profile, d.two_weeks), (70, 2, true, 70.0));
        assert_eq!((d.days[28], d.days[29]), (60.0, 10.0));
        assert_eq!((l[1].minutes, l[1].two_weeks), (2, 0.0));
        assert_eq!(l[2].saved.title, "Added");
    }
}
