//! Tuning tab: presets edited within the driver's ranges, a confirmation listing every change
//! before anything is applied, "Reset to stock" always at the top, and the crash protection
//! state (a preset stays "not confirmed" until the user says it is stable).

use super::live;
use crate::sensors::Shared;
use crate::tuning::store::{self, Preset, State};
use crate::tuning::{self, Caps, Change, FanCaps, GpuTuner, Knob, Settings, guard};
use egui::{Color32, RichText, Ui};
use std::sync::{Arc, Mutex};

/// Filled by worker threads; the UI reads a copy each frame.
#[derive(Default)]
struct Bg {
    caps: Option<Result<Caps, String>>,
    conflicts: Vec<String>,
    busy: Option<String>,
    /// Outcome of the last apply/reset: (ok, text).
    result: Option<(bool, String)>,
    /// Messages from the crash guard (it reset the GPU).
    guard: Vec<String>,
    /// Bumped when a job or the guard changed something, so the UI re-reads its files.
    generation: u64,
}

struct Pending {
    preset: Preset,
    settings: Settings,
    changes: Vec<Change>,
    notes: Vec<String>,
    warnings: Vec<String>,
}

pub struct TuningUi {
    tuners: Option<Result<Vec<Arc<dyn GpuTuner>>, String>>,
    /// The GPU shown, as an index into `tuners` (discrete GPUs come first).
    chosen: usize,
    /// Its name as the driver gives it, which presets carry.
    gpu: String,
    /// More than one GPU can be tuned.
    several: bool,
    bg: Arc<Mutex<Bg>>,
    presets: Vec<Preset>,
    selected: Option<u64>,
    dirty: bool,
    state: Option<State>,
    startup_entry: Option<String>,
    /// A reset the guard did while the GUI was closed (at logon), from the tuning log.
    earlier_reset: Option<String>,
    confirm: Option<Pending>,
    delete: Option<u64>,
    seen_generation: u64,
    started: bool,
}

const WARN_BG: Color32 = Color32::from_rgb(70, 55, 20);
const BAD_BG: Color32 = Color32::from_rgb(80, 30, 28);
const GOOD_BG: Color32 = Color32::from_rgb(28, 60, 36);

fn banner(ui: &mut Ui, fill: Color32, add: impl FnOnce(&mut Ui)) {
    egui::Frame::new().fill(fill).inner_margin(8.0).corner_radius(4.0).show(ui, |ui| {
        ui.set_width(ui.available_width());
        add(ui)
    });
    ui.add_space(4.0);
}

impl TuningUi {
    /// Starts the crash guard right away, whether or not the tab is ever opened.
    pub fn new(ctx: &egui::Context) -> Self {
        let bg = Arc::new(Mutex::new(Bg::default()));
        {
            let (bg, ctx) = (bg.clone(), ctx.clone());
            std::thread::spawn(move || {
                loop {
                    if let Some(msg) = guard::check() {
                        let mut b = bg.lock().unwrap();
                        b.guard.push(msg);
                        b.generation += 1;
                        ctx.request_repaint();
                    }
                    std::thread::sleep(guard::INTERVAL);
                }
            });
        }
        TuningUi {
            tuners: None,
            chosen: 0,
            gpu: String::new(),
            several: false,
            bg,
            presets: Vec::new(),
            selected: None,
            dirty: false,
            state: None,
            startup_entry: None,
            earlier_reset: None,
            confirm: None,
            delete: None,
            seen_generation: 0,
            started: false,
        }
    }

    fn reload(&mut self) {
        self.presets = store::presets();
        self.state = store::state();
        self.startup_entry = store::startup_entry();
        if self.selected.is_none_or(|id| !self.presets.iter().any(|p| p.id == id)) {
            self.selected = self.first_preset();
        }
        // A reset by the guard since Windows started that the GUI has not shown yet.
        let boot = crate::win::boot_time().with_timezone(&chrono::Local);
        self.earlier_reset = crate::tuning_log::read()
            .into_iter()
            .rev()
            .take_while(|e| e.when().is_some_and(|w| w >= boot))
            .find(|e| e.state.starts_with("Stock (reset by PC Info"))
            .map(|e| {
                let t = e.when().map(|w| w.format("%H:%M").to_string()).unwrap_or_default();
                format!("At {t}: {}", e.state.trim_start_matches("Stock (reset by PC Info: ").trim_end_matches(')'))
            });
    }

    /// The first preset made for the GPU shown. With only one GPU, any preset (one made
    /// under another name of the same card: a driver update can rename it).
    fn first_preset(&self) -> Option<u64> {
        self.presets.iter().find(|p| p.gpu == self.gpu).or_else(|| if self.several { None } else { self.presets.first() }).map(|p| p.id)
    }

    fn refresh(&self, ctx: &egui::Context, tuner: &Arc<dyn GpuTuner>) {
        let (bg, ctx, tuner, state) = (self.bg.clone(), ctx.clone(), tuner.clone(), self.state.clone());
        std::thread::spawn(move || {
            let caps = tuner.caps();
            let conflicts = guard::conflicts(caps.as_ref().ok(), state.as_ref());
            let mut b = bg.lock().unwrap();
            b.caps = Some(caps);
            b.conflicts = conflicts;
            ctx.request_repaint();
        });
    }

    /// Runs a driver change on a worker thread, then reads the driver again.
    fn job(&self, ctx: &egui::Context, tuner: &Arc<dyn GpuTuner>, label: &str, f: impl FnOnce(&dyn GpuTuner) -> Result<String, String> + Send + 'static) {
        let (bg, ctx, tuner) = (self.bg.clone(), ctx.clone(), tuner.clone());
        {
            let mut b = bg.lock().unwrap();
            b.busy = Some(label.to_string());
            b.result = None;
        }
        std::thread::spawn(move || {
            let r = f(tuner.as_ref());
            let caps = tuner.caps();
            let conflicts = guard::conflicts(caps.as_ref().ok(), store::state().as_ref());
            let mut b = bg.lock().unwrap();
            b.result = Some(match r {
                Ok(t) => (true, t),
                Err(e) => (false, e),
            });
            b.caps = Some(caps);
            b.conflicts = conflicts;
            b.busy = None;
            b.generation += 1;
            ctx.request_repaint();
        });
    }

    fn reset_job(&self, ctx: &egui::Context, tuner: &Arc<dyn GpuTuner>) {
        self.job(ctx, tuner, "Resetting to stock…", |t| {
            store::reset(t, "by the user").map(|()| "The GPU is back to factory settings (clocks, voltage, power limit, VRAM and fan).".to_string())
        });
    }

    pub fn show(&mut self, ui: &mut Ui, sensors: &Shared) {
        let ctx = ui.ctx().clone();
        let tuners = match self.tuners.get_or_insert_with(tuning::tuners) {
            Ok(t) => t.clone(),
            Err(e) => {
                ui.heading("GPU tuning");
                ui.label(format!("Not available: {e}."));
                ui.label(RichText::new("PC Info tunes AMD GPUs through the AMD driver (ADLX) and NVIDIA GPUs through NVML (power limit and clock offsets, where the driver allows them).").weak());
                return;
            }
        };
        self.chosen = self.chosen.min(tuners.len() - 1);
        let tuner = tuners[self.chosen].clone();
        self.gpu = tuner.name().to_string();
        self.several = tuners.len() > 1;
        if !self.started {
            self.started = true;
            self.reload();
            self.refresh(&ctx, &tuner);
        }
        let (caps, conflicts, busy, result, guard_msgs, generation) = {
            let b = self.bg.lock().unwrap();
            (b.caps.clone(), b.conflicts.clone(), b.busy.clone(), b.result.clone(), b.guard.clone(), b.generation)
        };
        if generation != self.seen_generation {
            self.seen_generation = generation;
            self.reload();
        }

        // Header with Reset to stock: outside the scroll area, so it is always on screen.
        let mut switch_to = None;
        ui.horizontal(|ui| {
            if self.several {
                ui.heading("GPU tuning ·");
                let label = |t: &Arc<dyn GpuTuner>| if t.integrated() { format!("{} (integrated)", t.name()) } else { t.name().to_string() };
                ui.add_enabled_ui(busy.is_none(), |ui| {
                    egui::ComboBox::from_id_salt("tuning-gpu").selected_text(RichText::new(label(&tuner)).size(16.0)).show_ui(ui, |ui| {
                        for (i, t) in tuners.iter().enumerate() {
                            if ui.selectable_label(i == self.chosen, label(t)).clicked() && i != self.chosen {
                                switch_to = Some(i);
                            }
                        }
                    });
                });
            } else {
                ui.heading(format!("GPU tuning · {}", tuner.name()));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let b = egui::Button::new(RichText::new("Reset to stock").strong().color(Color32::WHITE)).fill(Color32::from_rgb(160, 48, 40));
                if ui
                    .add_enabled(busy.is_none(), b)
                    .on_hover_text("Factory settings for clocks, voltage, power limit, VRAM and fan, at once and without asking.")
                    .clicked()
                {
                    self.reset_job(&ctx, &tuner);
                }
                if let Some(b) = &busy {
                    ui.label(b);
                    ui.spinner();
                }
            });
        });
        if let Some(i) = switch_to {
            // Another GPU: forget what the driver said about this one and read the new one.
            self.chosen = i;
            self.gpu = tuners[i].name().to_string();
            {
                let mut b = self.bg.lock().unwrap();
                b.caps = None;
                b.conflicts.clear();
                b.result = None;
            }
            self.selected = self.first_preset();
            self.refresh(&ctx, &tuners[i]);
            return;
        }
        match &caps {
            None => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Reading the driver…");
                });
            }
            Some(Err(e)) => {
                ui.colored_label(ui.visuals().error_fg_color, format!("Could not read the driver's tuning: {e}"));
            }
            Some(Ok(c)) => {
                ui.label(RichText::new(format!("Now: {}", now_text(c, self.state.as_ref()))).size(15.0));
            }
        }
        ui.add_space(6.0);

        self.banners(ui, &ctx, &tuner, &guard_msgs, result, &conflicts);

        let Some(Ok(caps)) = caps else { return };
        super::smooth::vertical(ui, "tuning", false, |ui| {
            ui.set_max_width(ui.available_width().min(980.0));
            self.presets_bar(ui, &caps);
            ui.add_space(6.0);
            match self.presets.iter().position(|p| Some(p.id) == self.selected) {
                Some(i) => self.editor(ui, i, &caps, &conflicts, busy.is_some()),
                None => {
                    ui.label("No presets yet. Start from the values the driver has now, or from stock.");
                }
            }
            ui.add_space(10.0);
            super::theme::card(ui, |ui| {
                ui.visuals_mut().faint_bg_color = super::theme::p().stripe;
                live::gpu_metrics(ui, sensors, tuner.adapter());
            });
            ui.add_space(6.0);
            super::theme::collapsing(ui, "How PC Info keeps tuning safe", "tuning-help", false, |ui| {
                for line in [
                    "Values never leave the ranges the driver reports: they are clamped before the confirmation, and checked again right before writing; if one is outside, nothing is written.",
                    "Applying starts from factory settings, so anything a preset leaves out is stock.",
                    "A newly applied preset is \"not confirmed\". If Windows restarts, the PC crashes or the GPU driver resets before you confirm it, PC Info puts the GPU back to stock. To check after a restart, PC Info adds itself to Windows startup (current user) until you confirm or reset.",
                    "Only presets marked stable can be applied at Windows startup.",
                    "AMD Software, NVIDIA tools and MSI Afterburner change the same settings; whichever changes them last wins.",
                    "NVIDIA GPUs forget their tuning at every restart (the driver starts at stock); mark a preset stable and \"apply at startup\" to keep it.",
                    "The CPU is read-only: Curve Optimizer and PBO belong in the BIOS.",
                ] {
                    ui.label(format!("• {line}"));
                }
            });
        });

        self.confirm_dialog(&ctx, &tuner);
        self.delete_dialog(&ctx);
        if self.dirty && !ctx.input(|i| i.pointer.any_down()) {
            self.dirty = false;
            if let Err(e) = store::save_presets(&self.presets) {
                self.bg.lock().unwrap().result = Some((false, format!("Could not save presets: {e}")));
            }
            let _ = store::sync_startup();
            self.startup_entry = store::startup_entry();
        }
    }

    fn banners(&mut self, ui: &mut Ui, ctx: &egui::Context, tuner: &Arc<dyn GpuTuner>, guard_msgs: &[String], result: Option<(bool, String)>, conflicts: &[String]) {
        if !guard_msgs.is_empty() || self.earlier_reset.is_some() {
            banner(ui, BAD_BG, |ui| {
                ui.label(RichText::new("Crash protection reset the GPU to stock").strong());
                for m in guard_msgs.iter().chain(self.earlier_reset.as_ref()) {
                    ui.label(m);
                }
                if ui.small_button("Dismiss").clicked() {
                    self.bg.lock().unwrap().guard.clear();
                    self.earlier_reset = None;
                }
            });
        }
        if let Some((ok, text)) = result {
            banner(ui, if ok { GOOD_BG } else { BAD_BG }, |ui| {
                ui.horizontal(|ui| {
                    ui.label(text);
                    if ui.small_button("✖").clicked() {
                        self.bg.lock().unwrap().result = None;
                    }
                });
            });
        }
        if let Some(st) = self.state.clone().filter(|s| !s.confirmed) {
            banner(ui, WARN_BG, |ui| {
                let at = st.applied().map(|t| t.format("%H:%M").to_string()).unwrap_or_default();
                ui.label(RichText::new(format!("Preset \"{}\" was applied at {at} and is not confirmed yet", st.preset)).strong());
                ui.label("Use the PC as usual: play something demanding or run a stress test. If Windows restarts, the PC crashes or the GPU driver resets before you confirm, PC Info sets the GPU back to stock.");
                ui.horizontal(|ui| {
                    if ui.button("It's stable, keep it").clicked() {
                        let r = store::confirm();
                        self.bg.lock().unwrap().result = Some(match r {
                            Ok(()) => (true, format!("\"{}\" is confirmed and marked stable. It can now be applied at Windows startup.", st.preset)),
                            Err(e) => (false, format!("Could not confirm: {e}")),
                        });
                        self.reload();
                    }
                    if ui.button("Reset to stock").clicked() {
                        self.reset_job(ctx, tuner);
                    }
                });
            });
        }
        if !conflicts.is_empty() {
            banner(ui, WARN_BG, |ui| {
                for c in conflicts {
                    ui.label(c);
                }
            });
        }
    }

    fn presets_bar(&mut self, ui: &mut Ui, caps: &Caps) {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Presets").strong());
            for p in self.presets.iter().filter(|p| p.gpu == caps.gpu) {
                let mut label = p.name.clone();
                if p.stable.is_some() {
                    label += " ✔";
                }
                if p.startup && p.stable.is_some() {
                    label += " (at startup)";
                }
                let active = self.state.as_ref().is_some_and(|s| s.preset_id == p.id && s.settings == p.settings && s.settings.matches(caps));
                let text = if active { RichText::new(label).strong() } else { RichText::new(label) };
                let r = ui.selectable_label(self.selected == Some(p.id), text);
                if r.clicked() {
                    self.selected = Some(p.id);
                }
                if active {
                    r.on_hover_text("Active in the driver now");
                }
            }
            ui.separator();
            let n = self.presets.len() + 1;
            if ui.button("New from current values").on_hover_text("Starts from what the driver has now, including tuning set in AMD Software.").clicked() {
                let p = Preset::new(format!("Preset {n}"), caps.gpu.clone(), caps.current_settings());
                self.selected = Some(p.id);
                self.presets.push(p);
                self.dirty = true;
            }
            if ui.button("New from stock").clicked() {
                let p = Preset::new(format!("Preset {n}"), caps.gpu.clone(), Settings::default());
                self.selected = Some(p.id);
                self.presets.push(p);
                self.dirty = true;
            }
        });
    }

    fn editor(&mut self, ui: &mut Ui, idx: usize, caps: &Caps, conflicts: &[String], busy: bool) {
        let mut edited = false;
        let mut open_confirm = false;
        let mut duplicate = false;
        {
            let p = &mut self.presets[idx];
            ui.horizontal(|ui| {
                ui.label("Name");
                if ui.add(egui::TextEdit::singleline(&mut p.name).desired_width(240.0)).changed() {
                    self.dirty = true;
                }
                if p.gpu != caps.gpu {
                    ui.colored_label(ui.visuals().warn_fg_color, format!("made for {}", p.gpu));
                }
            });
            ui.add_space(4.0);
            match &p.stable {
                Some(d) => ui.label(RichText::new(format!("✔ Marked stable on {d}")).color(Color32::from_rgb(110, 200, 120))),
                None => ui.label(RichText::new("Not marked stable yet: apply it, test it, then confirm it in the banner that appears.").weak()),
            };
            ui.add_space(6.0);

            egui::Grid::new(("tune-grid", p.id)).num_columns(5).spacing([14.0, 8.0]).min_col_width(60.0).show(ui, |ui| {
                for param in &caps.params {
                    let k = param.knob;
                    let stock = param.stock();
                    let mut v = p.settings.values.get(&k).copied().or(stock).unwrap_or(param.current);
                    let before = v;
                    let hint = k.hint_for(caps.nvidia);
                    ui.label(k.label()).on_hover_text(&hint);
                    ui.spacing_mut().slider_width = 300.0;
                    ui.add(egui::Slider::new(&mut v, param.min..=param.max).step_by(param.step as f64).show_value(false))
                        .on_hover_text(&hint);
                    let offset = param.offset;
                    ui.add(
                        egui::DragValue::new(&mut v)
                            .range(param.min..=param.max)
                            .speed(param.step.max(1) as f64)
                            .suffix(format!(" {}", k.unit()))
                            .custom_formatter(move |n, _| if offset && n > 0.0 { format!("+{n:.0}") } else { format!("{n:.0}") }),
                    );
                    let stock_txt = stock.map(|s| param.fmt(s)).unwrap_or_else(|| "?".into());
                    ui.label(
                        RichText::new(format!("driver range {} … {} · stock {stock_txt} · now {}", param.fmt(param.min), param.fmt(param.max), param.fmt(param.current)))
                            .weak(),
                    );
                    if ui.add_enabled(stock.is_some_and(|s| s != v), egui::Button::new("stock").small()).clicked() {
                        v = stock.unwrap_or(v);
                    }
                    let v = param.clamp(v);
                    if v != before {
                        if Some(v) == stock {
                            p.settings.values.remove(&k);
                        } else {
                            p.settings.values.insert(k, v);
                        }
                        edited = true;
                    }
                    ui.end_row();
                }
                if let Some((cur, opts)) = &caps.timing {
                    ui.label("VRAM timing").on_hover_text("Tighter memory timings: slightly faster, can be unstable.");
                    let sel = p.settings.vram_timing.unwrap_or(0);
                    let mut pick = sel;
                    egui::ComboBox::from_id_salt(("vram-timing", p.id)).selected_text(tuning::timing_name(sel)).show_ui(ui, |ui| {
                        for &o in opts {
                            ui.selectable_value(&mut pick, o, tuning::timing_name(o));
                        }
                    });
                    ui.label("");
                    ui.label(RichText::new(format!("stock Default · now {}", tuning::timing_name(*cur))).weak());
                    ui.label("");
                    if pick != sel {
                        p.settings.vram_timing = (pick != 0).then_some(pick);
                        edited = true;
                    }
                    ui.end_row();
                }
            });
            // NVIDIA has no voltage control: an undervolt is a clock offset plus a clock cap.
            if let (Some(off), Some(cap)) = (caps.param(Knob::CoreOffset), caps.param(Knob::MaxClock)) {
                ui.horizontal(|ui| {
                    let tip = "Sets core clock offset +150 MHz and caps the clock 200 MHz under the GPU's top clock:                                about the same clocks as stock, reached at a lower voltage (less heat, power and noise).                                Run a 3D stress test afterwards; if it crashes, lower the offset in 15 MHz steps.";
                    if ui.button("Undervolt starting point").on_hover_text(tip).clicked() {
                        p.settings.values.insert(Knob::CoreOffset, off.clamp(150));
                        p.settings.values.insert(Knob::MaxClock, cap.clamp(cap.max - 200));
                        edited = true;
                    }
                    ui.label(RichText::new("Offset + clock cap = undervolt (the way it is done in MSI Afterburner, without its curve editor).").weak());
                });
            }
            if let Some(n) = &caps.note {
                ui.label(RichText::new(n).weak());
            }
            if caps.old_gfx_interface {
                ui.label(RichText::new("Core clock and voltage use an older driver interface on this GPU that PC Info does not write; change them in AMD Software.").weak());
            }

            if let Some(fan) = &caps.fan {
                ui.add_space(10.0);
                ui.label(RichText::new("Fan").strong());
                edited |= fan_editor(ui, p, fan);
            }

            ui.add_space(12.0);
            ui.horizontal(|ui| {
                let apply = egui::Button::new(RichText::new(format!("Apply \"{}\"…", p.name)).strong());
                if ui.add_enabled(!busy, apply).on_hover_text("Shows every change first; nothing is written until you confirm.").clicked() {
                    open_confirm = true;
                }
                if ui.button("Duplicate").clicked() {
                    duplicate = true;
                }
                if ui.button("Delete…").clicked() {
                    self.delete = Some(p.id);
                }
                ui.separator();
                let stable = p.stable.is_some();
                let mut startup = p.startup && stable;
                let r = ui
                    .add_enabled(stable, egui::Checkbox::new(&mut startup, "Apply at Windows startup"))
                    .on_hover_text("PC Info starts at logon (current user, no window), checks for crashes and applies this preset.")
                    .on_disabled_hover_text("Only presets marked stable can be applied at startup. Apply this one, test it and confirm it first.");
                if r.changed() {
                    p.startup = startup;
                    self.dirty = true;
                }
            });
            if let Some(e) = &self.startup_entry {
                ui.label(RichText::new(format!("Windows startup entry: {e}")).weak().small());
            }
        }
        if edited {
            let p = &mut self.presets[idx];
            // New values have not been tested.
            p.stable = None;
            p.startup = false;
            self.dirty = true;
        }
        // Only one preset applies at startup.
        if self.presets[idx].startup {
            let id = self.presets[idx].id;
            for q in self.presets.iter_mut().filter(|q| q.id != id) {
                q.startup = false;
            }
        }
        if duplicate {
            let src = &self.presets[idx];
            let p = Preset::new(format!("{} copy", src.name), src.gpu.clone(), src.settings.clone());
            self.selected = Some(p.id);
            self.presets.push(p);
            self.dirty = true;
        }
        if open_confirm {
            let p = self.presets[idx].clone();
            let (settings, notes) = p.settings.clamp(caps);
            let mut warnings = tuning::warnings(&settings);
            warnings.extend(conflicts.iter().cloned());
            self.confirm = Some(Pending { changes: tuning::changes(caps, &settings), preset: p, settings, notes, warnings });
        }
    }

    fn confirm_dialog(&mut self, ctx: &egui::Context, tuner: &Arc<dyn GpuTuner>) {
        let Some(pd) = &self.confirm else { return };
        let mut decision = None;
        let r = egui::Modal::new(egui::Id::unique("tuning-confirm")).show(ctx, |ui| {
            ui.set_max_width(640.0);
            ui.heading(format!("Apply preset \"{}\"?", pd.preset.name));
            ui.add_space(6.0);
            if pd.changes.is_empty() {
                ui.label("The driver already has these values; applying writes them again.");
            } else {
                egui::Grid::new("tuning-changes").num_columns(4).striped(true).spacing([14.0, 4.0]).show(ui, |ui| {
                    for c in &pd.changes {
                        ui.label(RichText::new(&c.what).strong());
                        ui.label(&c.from);
                        ui.label("→");
                        ui.label(RichText::new(&c.to).strong());
                        ui.end_row();
                    }
                });
            }
            ui.add_space(4.0);
            ui.label(RichText::new("PC Info resets the GPU to factory settings first, then sets these values: anything the preset leaves out is stock.").weak());
            let warn = ui.visuals().warn_fg_color;
            for n in pd.notes.iter().chain(&pd.warnings) {
                ui.colored_label(warn, n);
            }
            ui.add_space(6.0);
            ui.label("Until you confirm the preset is stable, a restart, crash or GPU driver reset puts the GPU back to stock. To check after a restart, PC Info adds itself to Windows startup (current user) until then.");
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(RichText::new("Apply").strong()).clicked() {
                    decision = Some(true);
                }
                if ui.button("Cancel").clicked() {
                    decision = Some(false);
                }
            });
        });
        if r.should_close() && decision.is_none() {
            decision = Some(false);
        }
        if let Some(yes) = decision {
            let pd = self.confirm.take().unwrap();
            if yes {
                let name = pd.preset.name.clone();
                self.job(ctx, tuner, &format!("Applying \"{name}\"…"), move |t| {
                    let notes = store::apply(t, &pd.preset, &pd.settings, false)?;
                    let mut text = format!("\"{name}\" is applied. Test it, then confirm it is stable.");
                    for n in notes {
                        text += "\n";
                        text += &n;
                    }
                    Ok(text)
                });
            }
        }
    }

    fn delete_dialog(&mut self, ctx: &egui::Context) {
        let Some(id) = self.delete else { return };
        let Some(name) = self.presets.iter().find(|p| p.id == id).map(|p| p.name.clone()) else {
            self.delete = None;
            return;
        };
        let mut decision = None;
        let r = egui::Modal::new(egui::Id::unique("tuning-delete")).show(ctx, |ui| {
            ui.heading(format!("Delete preset \"{name}\"?"));
            ui.label("The GPU keeps whatever it has now; only the preset is removed.");
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Delete").clicked() {
                    decision = Some(true);
                }
                if ui.button("Cancel").clicked() {
                    decision = Some(false);
                }
            });
        });
        if r.should_close() && decision.is_none() {
            decision = Some(false);
        }
        if let Some(yes) = decision {
            if yes {
                self.presets.retain(|p| p.id != id);
                self.selected = self.presets.first().map(|p| p.id);
                self.dirty = true;
            }
            self.delete = None;
        }
    }
}

/// "Stock", "preset "Daily" (not confirmed yet): -80 mV" or "Custom: … (not applied by PC Info)".
fn now_text(c: &Caps, st: Option<&State>) -> String {
    if let Some(s) = st.filter(|s| s.settings.matches(c)) {
        let status = if s.confirmed { "confirmed stable" } else { "not confirmed yet" };
        return format!("preset \"{}\" ({status}): {}", s.preset, s.settings.describe(Some(c)));
    }
    match &c.state {
        Some((text, true)) => text.clone(),
        Some((text, false)) => format!("{text} (not applied by PC Info)"),
        None => "unknown".into(),
    }
}

/// Custom fan curve and zero RPM. Returns true when something changed.
fn fan_editor(ui: &mut Ui, p: &mut Preset, fan: &FanCaps) -> bool {
    let mut edited = false;
    let mut custom = p.settings.fan_curve.is_some();
    if ui.checkbox(&mut custom, "Custom fan curve").changed() {
        p.settings.fan_curve = custom.then(|| fan.curve.clone());
        edited = true;
    }
    if let Some(curve) = &mut p.settings.fan_curve {
        ui.horizontal_top(|ui| {
            egui::Grid::new(("fan-grid", p.id)).num_columns(3).spacing([12.0, 4.0]).show(ui, |ui| {
                for h in ["Point", "Temperature", "Fan speed"] {
                    ui.label(RichText::new(h).weak().small());
                }
                ui.end_row();
                for (i, (t, s)) in curve.iter_mut().enumerate() {
                    ui.label(format!("{}", i + 1));
                    edited |= ui.add(egui::DragValue::new(t).range(fan.temp.0..=fan.temp.1).suffix(" °C")).changed();
                    edited |= ui.add(egui::DragValue::new(s).range(fan.speed.0..=fan.speed.1).suffix(" %")).changed();
                    ui.end_row();
                }
            });
            ui.add_space(16.0);
            curve_plot(ui, curve, fan);
        });
        ui.label(
            RichText::new(format!(
                "Fan speed by GPU temperature. Driver range {}–{} °C, {}–{} %. When applied the points are kept rising: a hotter point never gets a slower fan.",
                fan.temp.0, fan.temp.1, fan.speed.0, fan.speed.1
            ))
            .weak(),
        );
        if fan.software {
            ui.label(
                RichText::new(
                    "PC Info runs this curve itself (the driver takes only a fixed speed): it works while PC Info runs, also hidden in the tray.                      When PC Info exits, the fans go back to the driver's automatic control. For a fixed speed, give every point the same %.",
                )
                .weak(),
            );
        }
    } else if fan.software {
        ui.label(RichText::new("Fans on the driver's automatic control.").weak());
    } else {
        ui.label(RichText::new(format!("Driver curve now: {}", tuning::curve_text(&fan.curve))).weak());
    }
    if let Some(cur) = fan.zero_rpm {
        ui.horizontal(|ui| {
            ui.label("Zero RPM").on_hover_text("Fans stop completely at low temperature.");
            let names = |v: Option<bool>| match v {
                None => "Stock",
                Some(true) => "On",
                Some(false) => "Off",
            };
            let mut pick = p.settings.zero_rpm;
            egui::ComboBox::from_id_salt(("zero-rpm", p.id)).selected_text(names(pick)).show_ui(ui, |ui| {
                for v in [None, Some(true), Some(false)] {
                    ui.selectable_value(&mut pick, v, names(v));
                }
            });
            ui.label(RichText::new(format!("now {}", if cur { "on" } else { "off" })).weak());
            if pick != p.settings.zero_rpm {
                p.settings.zero_rpm = pick;
                edited = true;
            }
        });
    }
    edited
}

fn curve_plot(ui: &mut Ui, curve: &[(i32, i32)], fan: &FanCaps) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(300.0, 150.0), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    let vis = ui.visuals();
    painter.rect_filled(rect, 3.0, vis.extreme_bg_color);
    let (t0, t1) = (fan.temp.0 as f32, fan.temp.1 as f32);
    let pos = |t: f32, s: f32| egui::pos2(rect.left() + (t - t0) / (t1 - t0).max(1.0) * rect.width(), rect.bottom() - s / 100.0 * rect.height());
    let grid = egui::Stroke::new(1.0, vis.widgets.noninteractive.bg_stroke.color);
    for s in [25.0, 50.0, 75.0] {
        painter.line_segment([pos(t0, s), pos(t1, s)], grid);
    }
    let mut pts: Vec<(i32, i32)> = curve.to_vec();
    pts.sort_by_key(|p| p.0);
    let line: Vec<egui::Pos2> = std::iter::once(pos(t0, pts.first().map_or(0, |p| p.1) as f32))
        .chain(pts.iter().map(|&(t, s)| pos(t as f32, s as f32)))
        .chain(std::iter::once(pos(t1, pts.last().map_or(100, |p| p.1) as f32)))
        .collect();
    let color = Color32::from_rgb(90, 170, 240);
    painter.add(egui::Shape::line(line, egui::Stroke::new(2.0, color)));
    for &(t, s) in &pts {
        painter.circle_filled(pos(t as f32, s as f32), 3.5, color);
    }
    let font = egui::FontId::proportional(10.0);
    let weak = vis.weak_text_color();
    painter.text(rect.left_bottom() + egui::vec2(3.0, -2.0), egui::Align2::LEFT_BOTTOM, format!("{} °C", fan.temp.0), font.clone(), weak);
    painter.text(rect.right_bottom() + egui::vec2(-3.0, -2.0), egui::Align2::RIGHT_BOTTOM, format!("{} °C", fan.temp.1), font.clone(), weak);
    painter.text(rect.left_top() + egui::vec2(3.0, 2.0), egui::Align2::LEFT_TOP, "100 %", font, weak);
}
