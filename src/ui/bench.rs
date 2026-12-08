//! Benchmarks tab: choose what to measure and run it, then see a result next to another
//! one of the same kind (by default the one before it: for example before a GPU preset
//! was applied), and the history of all results.

use crate::bench::{self, BenchResult, Kind, Progress};
use crate::stress::storage::{self as sstor, Drive};
use egui::{Color32, RichText, Ui};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Saved {
    kinds: Vec<Kind>,
    /// Root of the drive for the Drive benchmark ("C:\").
    drive: String,
}

impl Default for Saved {
    fn default() -> Self {
        Saved { kinds: vec![Kind::Cpu, Kind::Memory, Kind::Gpu], drive: format!("{}\\", std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into())) }
    }
}

fn saved_path() -> Option<std::path::PathBuf> {
    Some(std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("pcinfo").join("bench.json"))
}

pub struct BenchUi {
    s: Saved,
    progress: Option<Arc<Progress>>,
    /// The history (oldest first), read again now and then.
    history: Option<(Instant, Vec<BenchResult>)>,
    /// Per kind: the history index of the result shown (default: the latest) and of the
    /// one it is compared with (default: the one before the shown one).
    shown: HashMap<Kind, usize>,
    compare: HashMap<Kind, usize>,
    drives: (Instant, Vec<Drive>),
    clear_armed: bool,
    /// What a graphics test is drawing, as a texture, and which picture it is.
    preview: Option<(u64, egui::TextureHandle)>,
}

impl BenchUi {
    pub fn new() -> Self {
        let s = saved_path().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        BenchUi { s, progress: None, history: None, shown: HashMap::new(), compare: HashMap::new(), drives: (Instant::now(), Vec::new()), clear_armed: false, preview: None }
    }

    fn save(&self) {
        if let Some(p) = saved_path() {
            let _ = std::fs::create_dir_all(p.parent().unwrap());
            let _ = std::fs::write(p, serde_json::to_string_pretty(&self.s).unwrap_or_default());
        }
    }

    fn running(&self) -> bool {
        self.progress.as_ref().is_some_and(|p| !p.done.load(Ordering::Relaxed))
    }

    pub fn show(&mut self, ui: &mut Ui, stress_running: bool) {
        let running = self.running();
        if running {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
        }
        if self.history.as_ref().is_none_or(|h| h.0.elapsed().as_secs() >= if running { 1 } else { 3 }) {
            self.history = Some((Instant::now(), bench::history()));
        }
        if self.drives.1.is_empty() || self.drives.0.elapsed().as_secs() >= 3 {
            self.drives = (Instant::now(), sstor::drives());
        }
        super::smooth::vertical(ui, "bench-page", false, |ui| {
            ui.add_space(4.0);
            super::theme::title(ui, "Benchmarks");
            ui.label(
                RichText::new("Short speed measurements, kept with the GPU tuning preset applied at the time: run one, change a setting (a preset, a BIOS option), run it again and compare. Close other programs first: they take speed away.")
                    .weak(),
            );
            ui.add_space(8.0);
            super::theme::titled_card(ui, "What to measure", |ui| {
                self.choices(ui, running);
                ui.add_space(10.0);
                self.controls(ui, running, stress_running);
                if running {
                    self.live_picture(ui);
                }
            });
            ui.add_space(10.0);
            self.results(ui);
            ui.add_space(10.0);
            super::theme::card(ui, |ui| {
                ui.visuals_mut().faint_bg_color = super::theme::p().stripe;
                game_sessions(ui);
            });
            ui.add_space(10.0);
            super::theme::card(ui, |ui| {
                ui.visuals_mut().faint_bg_color = super::theme::p().stripe;
                self.history_list(ui);
            });
        });
    }

    fn choices(&mut self, ui: &mut Ui, running: bool) {
        ui.add_enabled_ui(!running, |ui| {
            let about_w = (ui.available_width() - 130.0).max(200.0);
            egui::Grid::new("bench-kinds").num_columns(2).spacing([18.0, 8.0]).show(ui, |ui| {
                for k in Kind::ALL {
                    let mut on = self.s.kinds.contains(&k);
                    if ui.checkbox(&mut on, RichText::new(k.label()).strong()).changed() {
                        if on {
                            self.s.kinds.push(k);
                            self.s.kinds.sort_by_key(|x| Kind::ALL.iter().position(|y| y == x));
                        } else {
                            self.s.kinds.retain(|x| *x != k);
                        }
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.set_max_width(about_w);
                        ui.label(RichText::new(k.about()).weak());
                        if k == Kind::Disk {
                            let name = |d: &Drive| {
                                let label = if d.label.is_empty() { String::new() } else { format!(" {}", d.label) };
                                format!("{}{label} ({} free)", d.root.trim_end_matches('\\'), crate::stress::cpu::bytes(d.free as usize))
                            };
                            let current = self.drives.1.iter().find(|d| d.root.eq_ignore_ascii_case(&self.s.drive)).map_or_else(|| self.s.drive.clone(), name);
                            egui::ComboBox::from_id_salt("bench-drive").selected_text(current).show_ui(ui, |ui| {
                                for d in &self.drives.1 {
                                    ui.selectable_value(&mut self.s.drive, d.root.clone(), name(d));
                                }
                            });
                        }
                    });
                    ui.end_row();
                }
            });
            if self.s.kinds.iter().any(|k| matches!(k, Kind::Gpu | Kind::Score)) {
                ui.add_space(4.0);
                super::stress::test_gpu_picker(ui, "bench-gpu");
            }
        });
    }

    fn controls(&mut self, ui: &mut Ui, running: bool, stress_running: bool) {
        ui.horizontal(|ui| {
            if running {
                if ui.add(super::theme::stop_button("Stop")).clicked()
                    && let Some(p) = &self.progress
                {
                    p.request_stop();
                }
            } else {
                let ready = !self.s.kinds.is_empty() && !stress_running;
                let why = if stress_running { "A stress test is running" } else { "Choose what to measure" };
                if ui.add_enabled(ready, super::theme::start_button("Run")).on_disabled_hover_text(why).clicked() {
                    self.save();
                    self.shown.clear();
                    self.compare.clear();
                    self.progress = Some(bench::start(self.s.kinds.clone(), self.s.drive.clone()));
                }
            }
            if let Some(p) = &self.progress {
                let (text, frac) = p.state();
                if running {
                    ui.add(egui::ProgressBar::new(frac).desired_width(220.0).show_percentage());
                }
                ui.label(RichText::new(text).weak());
            }
        });
        if let Some(p) = &self.progress {
            for e in p.errors.lock().unwrap().iter() {
                ui.label(RichText::new(e).color(Color32::from_rgb(240, 90, 90)));
            }
        }
    }

    /// The picture a graphics test of the 3D score is drawing.
    fn live_picture(&mut self, ui: &mut Ui) {
        let Some(p) = &self.progress else { return };
        let pic = p.preview.lock().unwrap().clone();
        let Some(pic) = pic else {
            self.preview = None;
            return;
        };
        if self.preview.as_ref().is_none_or(|t| t.0 != pic.n) {
            let img = egui::ColorImage::from_rgba_unmultiplied([pic.w, pic.h], &pic.rgba);
            match &mut self.preview {
                Some((n, t)) => {
                    t.set(img, egui::TextureOptions::LINEAR);
                    *n = pic.n;
                }
                None => self.preview = Some((pic.n, ui.ctx().load_texture("bench-preview", img, egui::TextureOptions::LINEAR))),
            }
        }
        if let Some((_, t)) = &self.preview {
            ui.add_space(6.0);
            ui.add(egui::Image::new(&*t).fit_to_exact_size(egui::vec2(640.0, 360.0)).corner_radius(4.0));
        }
    }

    fn results(&mut self, ui: &mut Ui) {
        let hist = self.history.as_ref().map(|h| h.1.clone()).unwrap_or_default();
        for k in Kind::ALL {
            let mine: Vec<usize> = (0..hist.len()).filter(|&i| hist[i].kind == k).collect();
            let Some(&latest) = mine.last() else { continue };
            let cur = self.shown.get(&k).copied().filter(|i| mine.contains(i)).unwrap_or(latest);
            let before = mine.iter().rev().copied().find(|&i| i < cur);
            let base = self.compare.get(&k).copied().filter(|i| mine.contains(i) && *i != cur).or(before);
            let r = &hist[cur];
            super::theme::card(ui, |ui| {
                ui.visuals_mut().faint_bg_color = super::theme::p().stripe;
                ui.set_min_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(k.label()).size(17.0).strong());
                    ui.label(RichText::new(format!("{} · {}", r.device, r.detail)).weak());
                });
                ui.label(RichText::new(format!("{}{}", r.label(), if cur == latest { "" } else { " (an earlier result)" })).weak());
                ui.horizontal(|ui| {
                    ui.label("Compare with");
                    let text = base.map_or_else(|| "nothing (no earlier result)".to_string(), |b| hist[b].label());
                    egui::ComboBox::from_id_salt(("bench-compare", k)).selected_text(text).width(320.0).show_ui(ui, |ui| {
                        for &i in mine.iter().rev().filter(|&&i| i != cur) {
                            if ui.selectable_label(Some(i) == base, hist[i].label()).clicked() {
                                self.compare.insert(k, i);
                            }
                        }
                    });
                });
                let b = base.map(|b| &hist[b]);
                if let Some(b) = b
                    && b.version != r.version
                {
                    ui.label(RichText::new(format!("Measured with PC Info {} and {}: the figures may not compare.", b.version, r.version)).color(Color32::from_rgb(240, 180, 60)));
                }
                if let Some(b) = b
                    && b.device != r.device
                {
                    ui.label(RichText::new(format!("Different device: {}", b.device)).weak());
                }
                if k == Kind::Score {
                    score_head(ui, r, b);
                }
                ui.add_space(4.0);
                egui::Grid::new(("bench-result", k)).num_columns(4).striped(true).spacing([24.0, 4.0]).show(ui, |ui| {
                    for h in ["", "This result", "Compared with", "Change"] {
                        ui.label(RichText::new(h).weak());
                    }
                    ui.end_row();
                    for (n, m) in r.metrics.iter().enumerate() {
                        let main = n == 0 || (k == Kind::Cpu && n < 2) || (k == Kind::Score && n < 2);
                        ui.label(if main { RichText::new(&m.name).strong() } else { RichText::new(&m.name) });
                        ui.label(if main { RichText::new(m.text()).strong() } else { RichText::new(m.text()) });
                        match b.and_then(|b| b.metrics.iter().find(|x| x.name == m.name)) {
                            Some(o) => {
                                ui.label(o.text());
                                ui.label(change(m.value, o.value, m.higher));
                            }
                            None => {
                                ui.label("—");
                                ui.label("");
                            }
                        }
                        ui.end_row();
                    }
                });
            });
            ui.add_space(6.0);
        }
    }

    fn history_list(&mut self, ui: &mut Ui) {
        let hist = self.history.as_ref().map(|h| h.1.clone()).unwrap_or_default();
        super::theme::collapsing(ui, &format!("History ({} results)", hist.len()), "bench-history", false, |ui| {
            if hist.is_empty() {
                ui.label(RichText::new("No results yet.").weak());
                return;
            }
            let clear = if self.clear_armed { "Click again to delete every result" } else { "Clear history" };
            if ui.button(clear).clicked() {
                if self.clear_armed {
                    bench::clear_history();
                    self.history = None;
                    self.shown.clear();
                    self.compare.clear();
                }
                self.clear_armed = !self.clear_armed;
            }
            let mut remove = None;
            egui::Grid::new("bench-history").num_columns(6).striped(true).spacing([16.0, 4.0]).show(ui, |ui| {
                for h in ["When", "What", "Device", "Result", "GPU preset", ""] {
                    ui.label(RichText::new(h).weak());
                }
                ui.end_row();
                for (i, r) in hist.iter().enumerate().rev() {
                    ui.label(&r.when);
                    ui.label(r.kind.label());
                    ui.label(&r.device);
                    ui.label(r.main().map_or_else(String::new, |m| format!("{}: {}", m.name, m.text())));
                    ui.label(r.gpu_preset.as_deref().unwrap_or("—"));
                    ui.horizontal(|ui| {
                        if ui.small_button("Show").on_hover_text("Show this result above").clicked() {
                            self.shown.insert(r.kind, i);
                            self.compare.remove(&r.kind);
                        }
                        if ui.small_button("Compare").on_hover_text("Compare the result above with this one").clicked() {
                            self.compare.insert(r.kind, i);
                        }
                        if ui.small_button("Delete").clicked() {
                            remove = Some(i);
                        }
                    });
                    ui.end_row();
                }
            });
            if let Some(i) = remove {
                bench::remove_from_history(i);
                self.history = None;
                self.shown.clear();
                self.compare.clear();
            }
        });
    }
}

/// The 3D score in big figures, and how the points are made.
fn score_head(ui: &mut Ui, r: &BenchResult, b: Option<&BenchResult>) {
    use bench::score as sc;
    ui.add_space(6.0);
    // Results before 0.1.12 have one "3D score" and two parts.
    let old = r.metrics.first().is_some_and(|m| m.name == "3D score");
    let heads: &[(usize, f32)] = if old { &[(0, 38.0), (1, 24.0), (2, 24.0)] } else { &[(0, 38.0), (1, 38.0)] };
    ui.horizontal(|ui| {
        for &(i, size) in heads {
            let Some(m) = r.metrics.get(i) else { continue };
            ui.vertical(|ui| {
                ui.label(RichText::new(&m.name).weak());
                let color = match i {
                    0 => Color32::from_rgb(90, 170, 255),
                    1 if !old => Color32::from_rgb(180, 140, 255),
                    _ => ui.visuals().strong_text_color(),
                };
                ui.label(RichText::new(bench::group(m.value)).size(size).strong().color(color));
                if let Some(o) = b.and_then(|b| b.metrics.iter().find(|x| x.name == m.name)) {
                    ui.label(change(m.value, o.value, true));
                }
            });
            ui.add_space(36.0);
        }
    });
    if old {
        ui.label(RichText::new("Measured before PC Info 0.1.12, with the old single 3D score.").weak());
        return;
    }
    super::theme::collapsing(ui, "How the points are counted", "score-how", false, |ui| {
        ui.label(format!(
            "Gaming score: how fast games run. Graphics = {:.0} × the weighted harmonic mean of the two graphics tests' frame rates \
             (both at 2560×1440 off screen), the game-like test 1 counting {:.0} % and ray marching {:.0} %. \
             CPU = {:.0} × the steps per second of the gaming CPU test: a world of a million birds (about 55 MB) on at most {} threads, \
             like a game's world, so a big L3 cache and a short memory delay count as they do in CPU-limited games. \
             Gaming score = their weighted harmonic mean, graphics {:.0} %, CPU {:.0} %: in games the graphics card decides most of the frame rate.\n\
             Work score: how much the PC gets through in rendering, compiling, simulations. GPU compute = {:.0} × the ray marching frame rate \
             (long compute loops per pixel). CPU = {:.0} × the steps per second of 131 072 birds on every thread, so more cores count fully. \
             Work score = their harmonic mean, half each.\n\
             Harmonic means: a weak part pulls the score down as much as it would slow the real thing. Points grow with speed. \
             The reference PC (Ryzen 7 9850X3D, Radeon RX 9070 XT at −50 mV and +10 % power limit) scores about 10 000 in each part. \
             Scores compare between PCs measured with the same PC Info version and the same graphics API (shown under the title; Direct3D 12 by default).",
            sc::GAME_GFX_K,
            sc::GAME_RASTER_WEIGHT * 100.0,
            (1.0 - sc::GAME_RASTER_WEIGHT) * 100.0,
            sc::GAME_CPU_K,
            bench::sim::GAME_THREADS,
            sc::GRAPHICS_WEIGHT * 100.0,
            (1.0 - sc::GRAPHICS_WEIGHT) * 100.0,
            sc::WORK_GPU_K,
            sc::CPU_K,
        ));
    });
}

/// "+3.2 %", green when better, red when worse (changes under 3 % in grey: noise).
fn change(now: f64, before: f64, higher: bool) -> RichText {
    if before == 0.0 {
        return RichText::new("");
    }
    let pct = (now - before) / before * 100.0;
    let better = if higher { pct > 0.0 } else { pct < 0.0 };
    let text = RichText::new(format!("{pct:+.1} %"));
    if pct.abs() < 3.0 {
        text.weak()
    } else if better {
        text.color(Color32::from_rgb(80, 200, 120)).strong()
    } else {
        text.color(Color32::from_rgb(240, 90, 90)).strong()
    }
}

/// The FPS history of games played with the overlay or session recording on.
fn game_sessions(ui: &mut Ui) {
    let list = crate::fps_log::sessions();
    super::theme::collapsing(ui, format!("Game sessions ({})", list.len()), "game-sessions", true, |ui| {
        ui.label(
            RichText::new(
                "Every game played for a minute or more while the overlay was on, or with \"Record game sessions\" ticked in the side panel. \
                 Pauses (loading, alt-tab) are left out. Compare the same game before and after a change.",
            )
            .weak(),
        );
        if list.is_empty() {
            return;
        }
        ui.add_space(4.0);
        // Per game: the best average so far, to show each session against it.
        let mut best: std::collections::HashMap<&str, f64> = Default::default();
        for s in &list {
            let b = best.entry(s.game.as_str()).or_insert(0.0);
            *b = b.max(s.avg_fps);
        }
        // Same game, different GPU tuning: the average of each, against the first.
        let mut by: Vec<(&str, &str, f64, f64, usize)> = Vec::new();
        for s in &list {
            let t = s.tuning.as_deref().unwrap_or("unknown");
            match by.iter_mut().find(|b| b.0 == s.game && b.1 == t) {
                Some(b) => {
                    b.2 += s.avg_fps * s.secs;
                    b.3 += s.secs;
                    b.4 += 1;
                }
                None => by.push((s.game.as_str(), t, s.avg_fps * s.secs, s.secs, 1)),
            }
        }
        let games: Vec<&str> = by.iter().map(|b| b.0).fold(Vec::new(), |mut v, g| {
            if !v.contains(&g) && by.iter().filter(|b| b.0 == g).count() > 1 {
                v.push(g);
            }
            v
        });
        if !games.is_empty() {
            ui.label(RichText::new("By GPU tuning (average FPS weighted by play time)").strong());
            egui::Grid::new("game-sessions-tuning").striped(true).num_columns(4).spacing([14.0, 4.0]).show(ui, |ui| {
                for g in games {
                    let rows: Vec<_> = by.iter().filter(|b| b.0 == g).collect();
                    let base = rows[0].2 / rows[0].3.max(1.0);
                    for b in rows {
                        let avg = b.2 / b.3.max(1.0);
                        ui.label(g.trim_end_matches(".exe"));
                        ui.label(b.1);
                        ui.label(RichText::new(format!("{avg:.0} FPS")).strong());
                        let d = (avg / base - 1.0) * 100.0;
                        ui.label(if d.abs() < 0.05 { format!("{} session{}", b.4, if b.4 == 1 { "" } else { "s" }) } else { format!("{d:+.1} % · {} session{}", b.4, if b.4 == 1 { "" } else { "s" }) });
                        ui.end_row();
                    }
                }
            });
            ui.add_space(6.0);
        }
        egui::Grid::new("game-sessions-grid").striped(true).num_columns(10).spacing([14.0, 4.0]).show(ui, |ui| {
            for h in ["Started", "Game", "Played", "Avg FPS", "1 % low", "0.1 % low", "Hitches > 50 ms", "Max CPU / GPU °C", "Limited by", "GPU tuning"] {
                ui.label(RichText::new(h).strong());
            }
            ui.end_row();
            for s in list.iter().rev() {
                ui.label(&s.start);
                ui.label(s.game.trim_end_matches(".exe"));
                let m = (s.secs / 60.0).round() as u64;
                ui.label(if m >= 60 { format!("{} h {:02} min", m / 60, m % 60) } else { format!("{m} min") });
                let b = best.get(s.game.as_str()).copied().unwrap_or(s.avg_fps);
                let r = ui.label(RichText::new(format!("{:.0}", s.avg_fps)).strong());
                if b > s.avg_fps * 1.005 {
                    r.on_hover_text(format!("{:.0} % below this game's best ({:.0})", (1.0 - s.avg_fps / b) * 100.0, b));
                }
                ui.label(format!("{:.0}", s.low1_fps));
                ui.label(format!("{:.0}", s.low01_fps));
                ui.label(s.hitches.to_string());
                let t = |v: Option<f64>| v.map_or("–".to_string(), |v| format!("{v:.0}"));
                ui.label(format!("{} / {}", t(s.max_cpu_temp), t(s.max_gpu_temp)));
                ui.label(s.limited_by.as_ref().map_or("–".to_string(), |(k, p)| format!("{k} ({p:.0} %)")));
                ui.label(RichText::new(s.tuning.as_deref().unwrap_or("–")).weak());
                ui.end_row();
            }
        });
        if ui.small_button("Clear the list").clicked() {
            crate::fps_log::clear();
        }
    });
}

