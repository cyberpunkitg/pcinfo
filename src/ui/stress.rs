//! Stress tests tab: the test list on the left, the selected test's settings, Start/Stop
//! with a duration, and while a test runs: its state per CPU thread, the key sensors with
//! charts, the errors found and a log.

use super::chart::{self, Series};
use crate::collect::cpu::Topology;
use crate::sensors::{Sensor, Shared};
use crate::stress::cpu::{self as scpu, CpuSettings, DataSet, Isa, Load, Mode, Threads};
use crate::stress::linpack::{self as slin, LinpackSettings, Version};
use crate::stress::memory::{self as smem, MemSettings, Pattern, Preset, Source};
use crate::stress::gpu3d::{self as s3d, Complexity, Gpu3dSettings, GpuLoad};
use crate::stress::combo::{self, CombinedSettings, CpuChoice, PowerCpu, PowerSettings, Priority};
use crate::stress::storage::{self as sstor, StorageSettings};
use crate::stress::vram::{self as svram, VramSettings};
use crate::stress::report::{self, RunRecord};
use crate::stress::{Limits, Outcome, Run};
use egui::{Color32, RichText, Sense, Ui, vec2};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
enum Test {
    Cpu,
    CpuRam,
    Linpack,
    Memory,
    Adaptive3d,
    Vram,
    Storage,
    Power,
    Monitor,
    Combined,
}

struct TestInfo {
    test: Test,
    name: &'static str,
    about: &'static str,
    ready: bool,
}

const TESTS: [TestInfo; 10] = [
    TestInfo {
        test: Test::Cpu,
        name: "CPU",
        about: "Loads every CPU thread with calculations whose answers are checked against the other threads. Finds unstable Curve Optimizer / PBO / overclock settings and shows how hot the CPU gets.",
        ready: true,
    },
    TestInfo {
        test: Test::CpuRam,
        name: "CPU + RAM",
        about: "The CPU test with data that does not fit in the caches, so the memory controller and the RAM are loaded and checked too.",
        ready: true,
    },
    TestInfo {
        test: Test::Linpack,
        name: "Linpack",
        about: "Solves a large system of linear equations again and again: about the most heat a CPU can make. Each answer's accuracy is checked, and its bits must be the same every run.",
        ready: true,
    },
    TestInfo {
        test: Test::Memory,
        name: "Memory",
        about: "Fills most of the free RAM with test patterns and reads them back, reporting the address and the flipped bits of every error. Other programs may get slow while it runs.",
        ready: true,
    },
    TestInfo {
        test: Test::Adaptive3d,
        name: "3D Adaptive",
        about: "Renders a heavy 3D scene on the GPU with a steady, changing, switching or coil-whine load. Every frame's exact pixels are checked against earlier renders of the same frame: finds unstable GPU clocks and undervolts, and shows how hot the card gets.",
        ready: true,
    },
    TestInfo {
        test: Test::Vram,
        name: "VRAM",
        about: "Fills most of the video memory with test patterns on the GPU and checks them, again and again. Finds unstable VRAM overclocks (memory clock, fast timings) and reports where the bits flipped.",
        ready: true,
    },
    TestInfo {
        test: Test::Storage,
        name: "Storage",
        about: "Writes a test file on each chosen drive, reads it back past Windows' cache and compares every byte, pass after pass. Finds failing drives, cables and controllers, and shows the speeds.",
        ready: true,
    },
    TestInfo {
        test: Test::Power,
        name: "Power",
        about: "The CPU and the GPU at full load at the same time: the most power the PC can draw. Tests the power supply and the cooling of the whole case; both parts check their results.",
        ready: true,
    },
    TestInfo {
        test: Test::Monitor,
        name: "Monitoring only",
        about: "No load from this program: the sensors, charts and limits run while you play or work.",
        ready: true,
    },
    TestInfo {
        test: Test::Combined,
        name: "Combined",
        about: "Several tests at once, each with the settings of its own page: for example CPU, Memory and 3D together to find instability that only shows when everything is loaded.",
        ready: true,
    },
];

fn info(t: Test) -> &'static TestInfo {
    TESTS.iter().find(|i| i.test == t).unwrap_or(&TESTS[0])
}

const DURATIONS: [(u32, &str); 9] = [(0, "Unlimited"), (5, "5 minutes"), (10, "10 minutes"), (15, "15 minutes"), (30, "30 minutes"), (60, "1 hour"), (120, "2 hours"), (180, "3 hours"), (480, "8 hours")];

/// Settings kept between runs (`%LOCALAPPDATA%\pcinfo\stress.json`). Fields added later
/// take their defaults when an older file is read.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Saved {
    test: Test,
    minutes: u32,
    cpu: CpuSettings,
    cpu_ram: CpuSettings,
    memory: MemSettings,
    linpack: LinpackSettings,
    vram: VramSettings,
    gpu3d: Gpu3dSettings,
    storage: StorageSettings,
    power: PowerSettings,
    combined: CombinedSettings,
    limits: Limits,
    plans: Vec<Plan>,
    /// The plan selected on the plans page.
    plan: usize,
    /// Mark the applied GPU preset stable after a long enough clean 3D run.
    auto_confirm: bool,
    save_reports: bool,
}

impl Default for Saved {
    fn default() -> Self {
        Saved {
            test: Test::Cpu,
            minutes: 30,
            cpu: CpuSettings::cpu(),
            cpu_ram: CpuSettings::cpu_ram(),
            memory: MemSettings::default(),
            linpack: LinpackSettings::default(),
            vram: VramSettings::default(),
            gpu3d: Gpu3dSettings::default(),
            storage: StorageSettings::default(),
            power: PowerSettings::default(),
            combined: CombinedSettings::default(),
            limits: Limits::default(),
            plans: builtin_plans(),
            plan: 0,
            auto_confirm: false,
            save_reports: true,
        }
    }
}

fn saved_path() -> Option<std::path::PathBuf> {
    Some(std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("pcinfo").join("stress.json"))
}

/// A test plan: tests one after another, each with the settings of its own page.
#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Plan {
    name: String,
    /// (test, minutes), in order.
    steps: Vec<(Test, u32)>,
    /// End the plan at the first step that does not pass.
    stop_on_fail: bool,
}

impl Default for Plan {
    fn default() -> Self {
        Plan { name: "New plan".into(), steps: vec![(Test::Cpu, 10)], stop_on_fail: true }
    }
}

impl Plan {
    fn minutes(&self) -> u32 {
        self.steps.iter().map(|s| s.1).sum()
    }
}

fn builtin_plans() -> Vec<Plan> {
    vec![
        Plan { name: "Quick check".into(), steps: vec![(Test::Cpu, 5), (Test::Memory, 5), (Test::Adaptive3d, 5)], stop_on_fail: true },
        Plan {
            name: "Full check".into(),
            steps: vec![(Test::CpuRam, 20), (Test::Linpack, 10), (Test::Memory, 20), (Test::Adaptive3d, 15), (Test::Vram, 10), (Test::Power, 10)],
            stop_on_fail: true,
        },
        Plan { name: "GPU tuning check".into(), steps: vec![(Test::Adaptive3d, 15), (Test::Vram, 10)], stop_on_fail: true },
    ]
}

/// The run includes the 3D test, the one that can mark a GPU tuning preset stable.
fn confirms_gpu(test: Test, s: &Saved) -> bool {
    match test {
        Test::Adaptive3d | Test::Power => true,
        Test::Combined => s.combined.gpu3d,
        _ => false,
    }
}

fn meta(test: Test, s: &Saved, plan: Option<String>) -> report::Meta {
    report::Meta { test: info(test).name.to_string(), plan, gpu_test: confirms_gpu(test, s), auto_confirm: s.auto_confirm, save: s.save_reports }
}

/// The parts of a run of `test` with the settings of its page (none: nothing to run).
fn parts_for(test: Test, s: &Saved, topo: &Topology) -> Vec<crate::stress::Part> {
    let name = info(test).name;
    match test {
        Test::Cpu => vec![scpu::part(name, &s.cpu, topo)],
        Test::CpuRam => vec![scpu::part(name, &s.cpu_ram, topo)],
        Test::Memory => vec![smem::part(&s.memory, topo)],
        Test::Linpack => vec![slin::part(&s.linpack, topo)],
        Test::Vram => vec![svram::part(&s.vram)],
        Test::Adaptive3d => vec![s3d::part(&s.gpu3d)],
        Test::Storage if s.storage.drives.is_empty() => Vec::new(),
        Test::Storage => vec![sstor::part(&s.storage)],
        Test::Power => combo::power_parts(&s.power, topo),
        Test::Monitor => vec![combo::monitor_part()],
        Test::Combined => {
            let pages = combo::Pages { cpu: &s.cpu, cpu_ram: &s.cpu_ram, linpack: &s.linpack, memory: &s.memory, gpu3d: &s.gpu3d, vram: &s.vram, storage: &s.storage };
            combo::combined_parts(&s.combined, &pages, topo)
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Test,
    Plans,
    History,
}

/// A test plan being run. It runs on a thread of its own, so it goes on while the window
/// is hidden in the tray.
struct PlanRun {
    plan: Plan,
    /// The step running now (or the last one): its index, test and run.
    current: Mutex<Option<(usize, Test, Arc<Run>)>>,
    /// One record per step done so far, in order.
    results: Mutex<Vec<RunRecord>>,
    stop: AtomicBool,
    done: AtomicBool,
}

impl PlanRun {
    fn request_stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some((_, _, r)) = &*self.current.lock().unwrap() {
            r.request_stop();
        }
    }
}

fn run_plan(pr: Arc<PlanRun>, s: Saved, sensors: Shared, topo: Topology) {
    for (i, &(test, minutes)) in pr.plan.steps.iter().enumerate() {
        if pr.stop.load(Ordering::SeqCst) {
            break;
        }
        let parts = parts_for(test, &s, &topo);
        if parts.is_empty() {
            let why = "Nothing to run: choose what it tests on its page".to_string();
            pr.results.lock().unwrap().push(RunRecord { test: info(test).name.into(), plan: Some(pr.plan.name.clone()), outcome: "Skipped".into(), why, ..Default::default() });
            continue;
        }
        let priority = test == Test::Combined && s.combined.priority != Priority::Normal;
        if priority {
            combo::set_priority(s.combined.priority);
        }
        let duration = std::time::Duration::from_secs(minutes.max(1) as u64 * 60);
        let run = crate::stress::launch_parts(info(test).name, Some(duration), s.limits.clone(), sensors.clone(), parts);
        *pr.current.lock().unwrap() = Some((i, test, run.clone()));
        // Stop pressed between the check above and now.
        if pr.stop.load(Ordering::SeqCst) {
            run.request_stop();
        }
        let rec = report::record(&run, &sensors, &meta(test, &s, Some(pr.plan.name.clone())));
        if priority {
            combo::set_priority(Priority::Normal);
        }
        let passed = rec.outcome == "Passed";
        pr.results.lock().unwrap().push(rec);
        if !passed && pr.plan.stop_on_fail {
            break;
        }
    }
    pr.done.store(true, Ordering::SeqCst);
}

type RecordSlot = Arc<Mutex<Option<RunRecord>>>;

pub struct StressUi {
    s: Saved,
    page: Page,
    /// The test of the current or last run, and the run (in a plan: its current step's).
    run: Option<(Test, Arc<Run>)>,
    /// The current or last test plan.
    plan_run: Option<Arc<PlanRun>>,
    /// The last single run's history record, filled in when its report is written.
    record: Option<RecordSlot>,
    /// The history, read again now and then while its page is open.
    history: Option<(std::time::Instant, Vec<RunRecord>)>,
    /// The GPU tuning preset applied now, read again now and then.
    preset: Option<(std::time::Instant, Option<crate::tuning::store::State>)>,
    /// "Clear history" was clicked once.
    clear_armed: bool,
    /// The 3D test's preview picture as a texture, and which picture it is.
    preview: Option<(u64, egui::TextureHandle)>,
    /// Drives for the Storage page, refreshed now and then.
    drives: (std::time::Instant, Vec<sstor::Drive>),
    /// The process priority was changed for the current run (Combined).
    priority_set: bool,
}

impl StressUi {
    pub fn new() -> Self {
        let s = saved_path().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        StressUi {
            s,
            page: Page::Test,
            run: None,
            plan_run: None,
            record: None,
            history: None,
            preset: None,
            clear_armed: false,
            preview: None,
            drives: (std::time::Instant::now(), Vec::new()),
            priority_set: false,
        }
    }

    fn save(&self) {
        if let Some(p) = saved_path() {
            let _ = std::fs::create_dir_all(p.parent().unwrap());
            let _ = std::fs::write(p, serde_json::to_string_pretty(&self.s).unwrap_or_default());
        }
    }

    /// A test or a test plan is running now.
    pub fn running(&self) -> bool {
        self.plan_run.as_ref().is_some_and(|p| !p.done.load(Ordering::SeqCst)) || self.run.as_ref().is_some_and(|(_, r)| !r.stopped())
    }

    fn preset(&mut self) -> Option<crate::tuning::store::State> {
        if self.preset.as_ref().is_none_or(|p| p.0.elapsed().as_secs() >= 2) {
            self.preset = Some((std::time::Instant::now(), crate::tuning::store::state()));
        }
        self.preset.as_ref().and_then(|p| p.1.clone())
    }

    /// Draws the tab. Returns true when the user asked for the GPU Tuning tab.
    pub fn show(&mut self, ui: &mut Ui, sensors: &Shared, topo: &Topology) -> bool {
        // In a plan, show the run of its current step.
        if let Some(pr) = &self.plan_run
            && let Some((_, t, r)) = pr.current.lock().unwrap().clone()
            && !self.run.as_ref().is_some_and(|(_, cur)| Arc::ptr_eq(cur, &r))
        {
            self.run = Some((t, r));
            self.preview = None;
        }
        let (snap, now) = {
            let st = sensors.lock().unwrap();
            (st.snapshot.clone(), st.last_sample)
        };
        if self.running() {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
        } else if self.priority_set {
            combo::set_priority(Priority::Normal);
            self.priority_set = false;
        }
        // The report is written just after the run ends.
        if self.record.as_ref().is_some_and(|r| r.lock().unwrap().is_none()) {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(300));
        }
        self.top(ui, sensors, topo);
        top_bar(ui, &snap, self.run.as_ref().map(|r| &*r.1), topo);
        ui.separator();
        egui::Panel::left("stress-list").resizable(false).exact_size(170.0).show(ui, |ui| {
            ui.add_space(4.0);
            for t in &TESTS {
                let text = if t.ready { RichText::new(t.name).size(15.0) } else { RichText::new(format!("{} (soon)", t.name)).size(15.0).weak() };
                if ui.selectable_label(self.page == Page::Test && self.s.test == t.test, text).clicked() {
                    self.s.test = t.test;
                    self.page = Page::Test;
                }
            }
            ui.add_space(4.0);
            ui.separator();
            ui.add_space(2.0);
            if ui.selectable_label(self.page == Page::Plans, RichText::new("Test plans").size(15.0)).clicked() {
                self.page = Page::Plans;
            }
            if ui.selectable_label(self.page == Page::History, RichText::new("History").size(15.0)).clicked() {
                self.page = Page::History;
                self.history = None;
                self.clear_armed = false;
            }
        });
        let mut open_tuning = false;
        super::smooth::vertical(ui, "stress-page", false, |ui| {
            ui.add_space(4.0);
            open_tuning = match self.page {
                Page::Test => self.test_page(ui, &snap, now, topo),
                Page::Plans => self.plans_page(ui, &snap, now, topo),
                Page::History => self.history_page(ui, sensors, topo),
            };
        });
        open_tuning
    }

    fn test_page(&mut self, ui: &mut Ui, snap: &[Sensor], now: f64, topo: &Topology) -> bool {
        let t = info(self.s.test);
        super::theme::title(ui, t.name);
        ui.label(RichText::new(t.about).weak());
        ui.add_space(6.0);
        let busy = self.running();
        let preset = self.preset();
        let gpu = confirms_gpu(self.s.test, &self.s);
        let mut open = false;
        ui.add_enabled_ui(!busy, |ui| {
            if uses_gpu(self.s.test, &self.s) {
                test_gpu_picker(ui, "stress-gpu");
            }
            match self.s.test {
                Test::Cpu => cpu_settings(ui, &mut self.s.cpu, false, topo),
                Test::CpuRam => cpu_settings(ui, &mut self.s.cpu_ram, true, topo),
                Test::Memory => memory_settings(ui, &mut self.s.memory, topo),
                Test::Linpack => linpack_settings(ui, &mut self.s.linpack, topo),
                Test::Vram => vram_settings(ui, &mut self.s.vram),
                Test::Adaptive3d => gpu3d_settings(ui, &mut self.s.gpu3d),
                Test::Storage => {
                    if self.drives.1.is_empty() || self.drives.0.elapsed().as_secs() >= 3 {
                        self.drives = (std::time::Instant::now(), sstor::drives());
                    }
                    storage_settings(ui, &mut self.s.storage, &self.drives.1)
                }
                Test::Power => power_settings(ui, &mut self.s.power),
                Test::Combined => combined_settings(ui, &mut self.s.combined),
                Test::Monitor => {
                    ui.label(RichText::new("Nothing to set: start it, then use the PC as usual. The charts record the whole session, and a sensor that reaches its limit below ends the run and is named: a way to catch a game overheating the GPU.").weak());
                }
            }
            ui.add_space(6.0);
            limits_ui(ui, &mut self.s.limits, snap);
            open = after_ui(ui, &mut self.s, preset.as_ref(), gpu);
        });
        if let Some((test, run)) = self.run.clone() {
            ui.add_space(10.0);
            ui.separator();
            if self.plan_run.is_none() {
                report_status(ui, self.record.as_ref(), &run);
            }
            live(ui, test, &run, snap, now, topo, &mut self.preview);
        }
        open
    }

    fn plans_page(&mut self, ui: &mut Ui, snap: &[Sensor], now: f64, topo: &Topology) -> bool {
        super::theme::title(ui, "Test plans");
        ui.label(
            RichText::new("Tests one after another, each with the settings of its own page and the limits below. Every step goes into the history, with a report if that is on; the plan goes on while the window is hidden in the tray.")
                .weak(),
        );
        ui.add_space(6.0);
        let busy = self.running();
        let preset = self.preset();
        let gpu = self.s.plans.get(self.s.plan).is_some_and(|p| p.steps.iter().any(|&(t, _)| confirms_gpu(t, &self.s)));
        let gpu_steps = self.s.plans.get(self.s.plan).is_some_and(|p| p.steps.iter().any(|&(t, _)| uses_gpu(t, &self.s)));
        let mut open = false;
        ui.add_enabled_ui(!busy, |ui| {
            if gpu_steps {
                test_gpu_picker(ui, "plan-gpu");
            }
            ui.horizontal_wrapped(|ui| {
                for (i, p) in self.s.plans.iter().enumerate() {
                    if ui.selectable_label(self.s.plan == i, RichText::new(&p.name).size(14.0)).clicked() {
                        self.s.plan = i;
                    }
                }
            });
            ui.horizontal(|ui| {
                if ui.button("New plan").clicked() {
                    self.s.plans.push(Plan::default());
                    self.s.plan = self.s.plans.len() - 1;
                }
                if let Some(p) = self.s.plans.get(self.s.plan).cloned()
                    && ui.button("Copy").clicked()
                {
                    self.s.plans.push(Plan { name: format!("{} (copy)", p.name), ..p });
                    self.s.plan = self.s.plans.len() - 1;
                }
                if ui.add_enabled(self.s.plan < self.s.plans.len(), egui::Button::new("Delete")).clicked() {
                    self.s.plans.remove(self.s.plan);
                    self.s.plan = self.s.plan.min(self.s.plans.len().saturating_sub(1));
                }
                let builtin = builtin_plans();
                let missing = builtin.iter().any(|b| !self.s.plans.iter().any(|p| p.name == b.name));
                if ui.add_enabled(missing, egui::Button::new("Add the built-in plans back")).clicked() {
                    for b in builtin {
                        if !self.s.plans.iter().any(|p| p.name == b.name) {
                            self.s.plans.push(b);
                        }
                    }
                }
            });
            ui.add_space(6.0);
            if let Some(p) = self.s.plans.get_mut(self.s.plan) {
                plan_editor(ui, p);
            }
            ui.add_space(6.0);
            limits_ui(ui, &mut self.s.limits, snap);
            open = after_ui(ui, &mut self.s, preset.as_ref(), gpu);
        });
        if let Some(pr) = self.plan_run.clone() {
            ui.add_space(10.0);
            ui.separator();
            plan_progress(ui, &pr);
            if let Some((test, run)) = self.run.clone() {
                ui.add_space(8.0);
                live(ui, test, &run, snap, now, topo, &mut self.preview);
            }
        }
        open
    }

    fn history_page(&mut self, ui: &mut Ui, sensors: &Shared, topo: &Topology) -> bool {
        let mut open = false;
        super::theme::title(ui, "History");
        ui.label(RichText::new("Every run, newest first (the last 300 are kept). Run again uses the settings its test's page has now.").weak());
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            if ui.button("Open the reports folder").clicked() {
                let d = report::reports_dir();
                let _ = std::fs::create_dir_all(&d);
                open_path(&d.display().to_string());
            }
            let clear = if self.clear_armed { "Click again to clear the history" } else { "Clear history" };
            if ui.button(clear).on_hover_text("Forgets the list; the report files stay in their folder").clicked() {
                if self.clear_armed {
                    report::clear_history();
                    self.history = None;
                }
                self.clear_armed = !self.clear_armed;
            }
            ui.separator();
            ui.label(RichText::new("Another GPU tuning preset: apply it on the GPU Tuning tab, then run the test again here.").weak());
            if ui.button("Open GPU Tuning").clicked() {
                open = true;
            }
        });
        ui.add_space(6.0);
        if self.history.as_ref().is_none_or(|h| h.0.elapsed().as_secs() >= 2) {
            self.history = Some((std::time::Instant::now(), report::history()));
        }
        let busy = self.running();
        let mut rerun = None;
        let hist = &self.history.as_ref().unwrap().1;
        if hist.is_empty() {
            ui.label(RichText::new("No runs yet.").weak());
            return open;
        }
        // Cooling check: the same test now vs its first runs.
        let trend = crate::stress::cooling::trend(hist);
        if !trend.is_empty() {
            ui.label(RichText::new("Cooling check").strong()).on_hover_text(
                "Degrees above the case air per watt, in the second half of each run of 4 minutes or more. Clearly higher than in the first runs of the same test: dust in the cooler, dried thermal paste, a slower pump or a changed fan curve.",
            );
            for (what, change, detail) in &trend {
                let (c, verdict) = if *change >= 15.0 {
                    (outcome_color(Outcome::Limit), format!("{change:+.0} %: cooling got worse"))
                } else if *change <= -10.0 {
                    (outcome_color(Outcome::Passed), format!("{change:+.0} %: cooling got better"))
                } else {
                    (ui.visuals().text_color(), format!("{change:+.0} %: as before"))
                };
                ui.horizontal_wrapped(|ui| {
                    ui.label(what);
                    ui.colored_label(c, verdict).on_hover_text(detail);
                });
            }
            ui.add_space(6.0);
        }
        egui::Grid::new("stress-history").num_columns(9).striped(true).spacing([14.0, 4.0]).show(ui, |ui| {
            for h in ["When", "Test", "Plan", "Lasted", "Result", "Errors", "Hottest", "GPU preset", ""] {
                ui.label(RichText::new(h).weak());
            }
            ui.end_row();
            for (i, r) in hist.iter().enumerate().rev() {
                ui.label(&r.when);
                ui.label(&r.test);
                ui.label(r.plan.as_deref().unwrap_or("—"));
                ui.label(hms(r.secs));
                let o = outcome_of(&r.outcome);
                let res = ui.label(RichText::new(result_text(&r.outcome)).strong().color(outcome_color(o)));
                if !r.why.is_empty() {
                    res.on_hover_text(&r.why);
                }
                let err = RichText::new(r.errors.to_string());
                ui.label(if r.errors > 0 { err.color(outcome_color(Outcome::Failed)).strong() } else { err });
                let peak = |name: &str| r.peaks.iter().find(|p| p.0 == name).map(|p| p.1.clone());
                let hot = [peak("CPU temperature").map(|v| format!("CPU {v}")), peak("GPU hotspot").or_else(|| peak("GPU temperature")).map(|v| format!("GPU {v}"))];
                let hot = hot.into_iter().flatten().collect::<Vec<_>>().join(" · ");
                let all = r.peaks.iter().map(|(n, v)| format!("{n}: {v}")).collect::<Vec<_>>().join("\n");
                let l = ui.label(if hot.is_empty() { "—".to_string() } else { hot });
                if !all.is_empty() {
                    l.on_hover_text(format!("Highest values:\n{all}"));
                }
                ui.label(r.gpu_preset.as_deref().unwrap_or("—"));
                ui.horizontal(|ui| {
                    if let Some(p) = &r.report
                        && ui.small_button("Report").on_hover_text(p).clicked()
                    {
                        open_path(p);
                    }
                    let gone = r.plan.as_ref().is_some_and(|p| !self.s.plans.iter().any(|x| &x.name == p));
                    let what = match &r.plan {
                        Some(p) if gone => format!("The plan \"{p}\" no longer exists"),
                        Some(p) => format!("Runs the plan \"{p}\" again"),
                        None if r.minutes > 0 => format!("Runs {} again for {} minutes, with the settings its page has now", r.test, r.minutes),
                        None => format!("Runs {} again with no time limit, with the settings its page has now", r.test),
                    };
                    if ui.add_enabled(!busy && !gone, egui::Button::new("Run again").small()).on_hover_text(&what).on_disabled_hover_text(&what).clicked() {
                        rerun = Some(i);
                    }
                });
                ui.end_row();
            }
        });
        if let Some(r) = rerun.and_then(|i| hist.get(i).cloned()) {
            self.rerun(&r, sensors, topo);
        }
        open
    }

    fn rerun(&mut self, r: &RunRecord, sensors: &Shared, topo: &Topology) {
        if let Some(name) = &r.plan {
            if let Some(i) = self.s.plans.iter().position(|p| &p.name == name) {
                self.s.plan = i;
                self.page = Page::Plans;
                self.start_plan(sensors, topo);
            }
            return;
        }
        if let Some(t) = TESTS.iter().find(|t| t.name == r.test) {
            self.s.test = t.test;
            self.s.minutes = r.minutes;
            self.page = Page::Test;
            if self.can_start() {
                self.start(sensors, topo);
            }
        }
    }

    fn top(&mut self, ui: &mut Ui, sensors: &Shared, topo: &Topology) {
        ui.horizontal(|ui| {
            let busy = self.running();
            if self.page == Page::Test {
                ui.label("Duration");
                ui.add_enabled_ui(!busy, |ui| {
                    let label = DURATIONS.iter().find(|d| d.0 == self.s.minutes).map_or_else(|| format!("{} minutes", self.s.minutes), |d| d.1.to_string());
                    egui::ComboBox::from_id_salt("stress-duration").selected_text(label).show_ui(ui, |ui| {
                        for (m, name) in DURATIONS {
                            ui.selectable_value(&mut self.s.minutes, m, name);
                        }
                    });
                });
            }
            if busy {
                if ui.add(super::theme::stop_button("Stop")).clicked() {
                    match &self.plan_run {
                        Some(pr) if !pr.done.load(Ordering::SeqCst) => pr.request_stop(),
                        _ => {
                            if let Some((_, r)) = &self.run {
                                r.request_stop();
                            }
                        }
                    }
                }
            } else {
                match self.page {
                    Page::Test => {
                        let bench = crate::bench::running();
                        let ready = info(self.s.test).ready && self.can_start() && !bench;
                        let why = if bench { "A benchmark is running" } else { self.why_not() };
                        if ui.add_enabled(ready, super::theme::start_button("Start")).on_disabled_hover_text(why).clicked() {
                            self.start(sensors, topo);
                        }
                    }
                    Page::Plans => {
                        let plan = self.s.plans.get(self.s.plan);
                        let bench = crate::bench::running();
                        let ready = plan.is_some_and(|p| !p.steps.is_empty()) && !bench;
                        let why = if bench { "A benchmark is running" } else { "Choose a plan with at least one step" };
                        if ui.add_enabled(ready, super::theme::start_button("Start plan")).on_disabled_hover_text(why).clicked() {
                            self.start_plan(sensors, topo);
                        }
                    }
                    Page::History => {}
                }
            }
            if let Some(pr) = &self.plan_run {
                ui.separator();
                let n = pr.plan.steps.len();
                let text = if pr.done.load(Ordering::SeqCst) {
                    let (text, o) = plan_result(pr);
                    RichText::new(format!("Plan \"{}\": {text}", pr.plan.name)).strong().color(outcome_color(o))
                } else {
                    let step = pr.current.lock().unwrap().as_ref().map_or(0, |c| c.0);
                    RichText::new(format!("Plan \"{}\": step {} of {n}", pr.plan.name, step + 1)).strong().color(outcome_color(Outcome::Running))
                };
                ui.label(text);
            }
            if let Some((test, run)) = &self.run {
                ui.separator();
                status_line(ui, *test, run);
            }
        });
    }

    fn can_start(&self) -> bool {
        match self.s.test {
            Test::Storage => !self.s.storage.drives.is_empty(),
            Test::Combined => !self.s.combined.is_empty(),
            _ => true,
        }
    }

    fn why_not(&self) -> &'static str {
        match self.s.test {
            Test::Storage => "Choose at least one drive",
            Test::Combined => "Choose at least one test",
            _ => "This test is not built yet",
        }
    }

    fn start(&mut self, sensors: &Shared, topo: &Topology) {
        self.save();
        let duration = (self.s.minutes > 0).then(|| std::time::Duration::from_secs(self.s.minutes as u64 * 60));
        let parts = parts_for(self.s.test, &self.s, topo);
        if parts.is_empty() {
            return;
        }
        if self.s.test == Test::Combined && self.s.combined.priority != Priority::Normal {
            combo::set_priority(self.s.combined.priority);
            self.priority_set = true;
        }
        self.preview = None;
        self.plan_run = None;
        let run = crate::stress::launch_parts(info(self.s.test).name, duration, self.s.limits.clone(), sensors.clone(), parts);
        self.record = Some(report::watch(run.clone(), sensors.clone(), meta(self.s.test, &self.s, None)));
        self.run = Some((self.s.test, run));
    }

    fn start_plan(&mut self, sensors: &Shared, topo: &Topology) {
        let Some(plan) = self.s.plans.get(self.s.plan).cloned() else { return };
        if plan.steps.is_empty() {
            return;
        }
        self.save();
        self.preview = None;
        self.run = None;
        self.record = None;
        let pr = Arc::new(PlanRun { plan, current: Mutex::new(None), results: Mutex::new(Vec::new()), stop: AtomicBool::new(false), done: AtomicBool::new(false) });
        let (p, s, sensors, topo) = (pr.clone(), self.s.clone(), sensors.clone(), topo.clone());
        if std::thread::Builder::new().name("stress-plan".into()).spawn(move || run_plan(p, s, sensors, topo)).is_ok() {
            self.plan_run = Some(pr);
        }
    }
}

/// Opens a file or folder the way Explorer would (a report opens in the browser).
fn open_path(p: &str) {
    let _ = std::process::Command::new("explorer.exe").arg(p).spawn();
}

fn show_in_folder(p: &str) {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("explorer.exe").raw_arg(format!("/select,\"{p}\"")).spawn();
}

fn outcome_of(s: &str) -> Outcome {
    match s {
        "Passed" => Outcome::Passed,
        "Failed" => Outcome::Failed,
        "Limit" => Outcome::Limit,
        "Running" => Outcome::Running,
        _ => Outcome::Stopped,
    }
}

fn result_text(s: &str) -> &str {
    match s {
        "Failed" => "Errors found",
        "Limit" => "Stopped at a limit",
        s => s,
    }
}

/// How a finished plan went.
fn plan_result(pr: &PlanRun) -> (String, Outcome) {
    let results = pr.results.lock().unwrap();
    let n = pr.plan.steps.len();
    match results.iter().position(|r| r.outcome != "Passed" && r.outcome != "Skipped") {
        None if results.len() == n => ("every step passed".into(), Outcome::Passed),
        None => (format!("stopped after {} of {n} steps", results.len()), Outcome::Stopped),
        Some(i) => {
            let o = outcome_of(&results[i].outcome);
            (format!("step {} ({}): {}", i + 1, results[i].test, result_text(&results[i].outcome).to_lowercase()), o)
        }
    }
}

fn plan_progress(ui: &mut Ui, pr: &PlanRun) {
    let done = pr.done.load(Ordering::SeqCst);
    let results = pr.results.lock().unwrap().clone();
    let current = pr.current.lock().unwrap().as_ref().map(|c| c.0);
    ui.horizontal(|ui| {
        super::theme::title(ui, format!("Plan \"{}\"", pr.plan.name));
        if done {
            let (text, o) = plan_result(pr);
            ui.label(RichText::new(text).strong().color(outcome_color(o)));
        }
    });
    egui::Grid::new("plan-steps").num_columns(6).striped(true).spacing([16.0, 4.0]).show(ui, |ui| {
        for h in ["Step", "Test", "Planned", "Result", "Errors", ""] {
            ui.label(RichText::new(h).weak());
        }
        ui.end_row();
        for (i, &(test, minutes)) in pr.plan.steps.iter().enumerate() {
            ui.label(format!("{}", i + 1));
            ui.label(info(test).name);
            ui.label(hms(minutes as f64 * 60.0));
            match results.get(i) {
                Some(r) => {
                    let res = ui.label(RichText::new(result_text(&r.outcome)).strong().color(outcome_color(outcome_of(&r.outcome))));
                    if !r.why.is_empty() {
                        res.on_hover_text(&r.why);
                    }
                    ui.label(r.errors.to_string());
                    match &r.report {
                        Some(p) => {
                            if ui.small_button("Report").on_hover_text(p).clicked() {
                                open_path(p);
                            }
                        }
                        None => {
                            ui.label("");
                        }
                    }
                }
                None => {
                    let text = if current == Some(i) && !done {
                        RichText::new("Running").color(outcome_color(Outcome::Running))
                    } else if done {
                        RichText::new("Not run").weak()
                    } else {
                        RichText::new("Waiting").weak()
                    };
                    ui.label(text);
                    ui.label("");
                    ui.label("");
                }
            }
            ui.end_row();
        }
    });
}

fn plan_editor(ui: &mut Ui, p: &mut Plan) {
    egui::Grid::new("plan-editor").num_columns(2).spacing([18.0, 8.0]).show(ui, |ui| {
        ui.label("Name");
        ui.add(egui::TextEdit::singleline(&mut p.name).desired_width(260.0));
        ui.end_row();
        ui.label("Steps");
        ui.vertical(|ui| {
            let n = p.steps.len();
            // (step, -1 up / +1 down / 0 remove)
            let mut action = None;
            for (i, (test, minutes)) in p.steps.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(format!("{}.", i + 1));
                    egui::ComboBox::from_id_salt(("plan-step", i)).width(150.0).selected_text(info(*test).name).show_ui(ui, |ui| {
                        for t in &TESTS {
                            ui.selectable_value(test, t.test, t.name);
                        }
                    });
                    ui.add(egui::DragValue::new(minutes).range(1..=1440).suffix(" min"));
                    if ui.add_enabled(i > 0, egui::Button::new("Up").small()).clicked() {
                        action = Some((i, -1));
                    }
                    if ui.add_enabled(i + 1 < n, egui::Button::new("Down").small()).clicked() {
                        action = Some((i, 1));
                    }
                    if ui.small_button("✖").on_hover_text("Remove").clicked() {
                        action = Some((i, 0));
                    }
                });
            }
            match action {
                Some((i, 0)) => {
                    p.steps.remove(i);
                }
                Some((i, d)) => p.steps.swap(i, (i as i64 + d) as usize),
                None => {}
            }
            if ui.button("+ Add step").clicked() {
                p.steps.push(p.steps.last().copied().unwrap_or((Test::Cpu, 10)));
            }
        });
        ui.end_row();
        ui.label("");
        ui.checkbox(&mut p.stop_on_fail, "Stop the plan at the first step that does not pass");
        ui.end_row();
        ui.label("Total");
        ui.label(hms(p.minutes() as f64 * 60.0));
        ui.end_row();
    });
}

/// Report and stable-preset options, shared by the test pages and the plans.
fn after_ui(ui: &mut Ui, s: &mut Saved, preset: Option<&crate::tuning::store::State>, gpu: bool) -> bool {
    let mut open = false;
    super::theme::collapsing(ui, "After the run", "After the run", true, |ui| {
        ui.checkbox(&mut s.save_reports, "Save an HTML report with charts")
            .on_hover_text(format!("In {}. The run goes into the history either way.", report::reports_dir().display()));
        if gpu {
            ui.checkbox(&mut s.auto_confirm, format!("Mark the applied GPU tuning preset stable after a clean run of {} minutes or more", report::CONFIRM_SECS as u32 / 60)).on_hover_text(
                "Only runs with the 3D test count (3D Adaptive, Power, Combined with 3D). The preset must be applied and not yet confirmed when the run starts, and still applied when it ends. A run with errors, stopped early or ended at a limit changes nothing.",
            );
            let text = match preset {
                Some(p) if p.confirmed => format!("Applied GPU preset: \"{}\", already stable", p.preset),
                Some(p) => format!("Applied GPU preset: \"{}\", not confirmed yet", p.preset),
                None => "No GPU tuning preset is applied by PC Info".into(),
            };
            ui.horizontal(|ui| {
                ui.label(RichText::new(text).weak());
                if ui.small_button("GPU Tuning…").clicked() {
                    open = true;
                }
            });
        }
    });
    open
}

/// After a single run: where its report is.
fn report_status(ui: &mut Ui, slot: Option<&RecordSlot>, run: &Run) {
    let Some(slot) = slot else { return };
    if !run.done.load(Ordering::Relaxed) {
        return;
    }
    match &*slot.lock().unwrap() {
        None => {
            ui.label(RichText::new("Writing the report…").weak());
        }
        Some(rec) => {
            ui.horizontal_wrapped(|ui| match &rec.report {
                Some(p) => {
                    ui.label(RichText::new("Report saved").weak());
                    if ui.button("Open report").on_hover_text(p).clicked() {
                        open_path(p);
                    }
                    if ui.button("Show in folder").clicked() {
                        show_in_folder(p);
                    }
                }
                None => {
                    ui.label(RichText::new("Added to the history (saving reports is off)").weak());
                }
            });
            for n in &rec.notes {
                ui.label(RichText::new(n).strong());
            }
        }
    }
    ui.add_space(4.0);
}

fn hms(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

fn outcome_color(o: Outcome) -> Color32 {
    match o {
        Outcome::Running => Color32::from_rgb(90, 160, 240),
        Outcome::Passed => Color32::from_rgb(80, 200, 120),
        Outcome::Stopped => Color32::GRAY,
        Outcome::Failed => Color32::from_rgb(240, 90, 90),
        Outcome::Limit => Color32::from_rgb(240, 180, 60),
    }
}

fn status_line(ui: &mut Ui, test: Test, run: &Run) {
    let (o, why, ended) = run.outcome();
    let errors = run.error_count();
    let elapsed = if o == Outcome::Running { run.secs() } else { ended };
    let time = match run.duration {
        Some(d) if o == Outcome::Running => format!("{} of {}", hms(elapsed), hms(d.as_secs_f64())),
        _ => hms(elapsed),
    };
    let state = match o {
        Outcome::Running => "Running".to_string(),
        Outcome::Passed => "Passed".into(),
        Outcome::Stopped => "Stopped".into(),
        Outcome::Failed => "Errors found".into(),
        Outcome::Limit => "Stopped at a limit".into(),
    };
    ui.label(RichText::new(format!("{}: {state}", info(test).name)).strong().color(outcome_color(o)));
    ui.label(time);
    let err = RichText::new(format!("{errors} error{}", if errors == 1 { "" } else { "s" }));
    ui.label(if errors > 0 { err.color(outcome_color(Outcome::Failed)).strong() } else { err });
    if o != Outcome::Running && !why.is_empty() {
        ui.label(RichText::new(why).weak());
    }
}

fn cpu_settings(ui: &mut Ui, s: &mut CpuSettings, with_data: bool, topo: &Topology) {
    egui::Grid::new(if with_data { "cpu-ram-settings" } else { "cpu-settings" }).num_columns(2).spacing([18.0, 8.0]).show(ui, |ui| {
        if with_data {
            ui.label("Data set");
            ui.horizontal(|ui| {
                let threads = topo.cores.iter().map(|c| c.len()).sum::<usize>();
                for (d, name, help) in [
                    (DataSet::Medium, "Medium", "Each thread works in its share of the L3 cache: loads the caches and their links hardest."),
                    (DataSet::Large, "Large", "Each thread works in main memory: loads the memory controller and the RAM too (uses up to 40 % of free RAM)."),
                ] {
                    let size = scpu::bytes(scpu::data_bytes(d, topo, threads));
                    ui.radio_value(&mut s.data, d, format!("{name} ({size} per thread)")).on_hover_text(help);
                }
            });
            ui.end_row();
        }
        ui.label("Mode");
        ui.horizontal(|ui| {
            ui.radio_value(&mut s.mode, Mode::Normal, "Normal").on_hover_text("A mix of floating-point, integer and memory work: the best at finding errors.");
            ui.radio_value(&mut s.mode, Mode::Extreme, "Extreme").on_hover_text("Only the work that heats the CPU most. Use it to check cooling and power limits.");
        });
        ui.end_row();
        ui.label("Load");
        ui.horizontal(|ui| {
            ui.radio_value(&mut s.load, Load::Steady, "Steady").on_hover_text("The same work all the time.");
            ui.radio_value(&mut s.load, Load::Variable, "Variable")
                .on_hover_text(format!("Different work and data size every cycle ({:.0} s), so power and clocks keep changing: catches errors that only show on load changes.", scpu::CYCLE_SECS));
        });
        ui.end_row();
        ui.label("Instruction set");
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt(("isa", with_data)).selected_text(s.isa.label()).show_ui(ui, |ui| {
                for i in Isa::ALL {
                    let text = if i.supported() { i.label().to_string() } else { format!("{} (not on this CPU)", i.label()) };
                    ui.add_enabled_ui(i.supported(), |ui| {
                        ui.selectable_value(&mut s.isa, i, text);
                    });
                }
            });
            if s.isa == Isa::Auto {
                ui.label(RichText::new(format!("= {}", Isa::Auto.resolve().label())).weak());
            }
        })
        .response
        .on_hover_text("Wider instructions do more work per clock and make more heat (AVX-512 most). An unstable CPU often fails first with the widest ones; a few fail only with the narrow ones (higher clocks).");
        ui.end_row();
        ui.label("Threads");
        ui.vertical(|ui| {
            let total = topo.cores.iter().map(|c| c.len()).sum::<usize>();
            ui.horizontal(|ui| {
                ui.radio_value(&mut s.threads, Threads::Auto, format!("Auto ({total}, one per logical processor)"));
            });
            ui.horizontal(|ui| {
                ui.radio_value(&mut s.threads, Threads::Fixed, "Fixed");
                ui.add_enabled(s.threads == Threads::Fixed, egui::DragValue::new(&mut s.fixed).range(1..=total.max(1)).suffix(" threads"));
            });
            ui.horizontal(|ui| {
                ui.radio_value(&mut s.threads, Threads::CoreCycling, "Core cycling").on_hover_text(
                    "Loads one physical core at a time, in turn. A single loaded core runs at its highest boost clock, which is where Curve Optimizer settings usually fail; the error then names the core.",
                );
                ui.add_enabled_ui(s.threads == Threads::CoreCycling, |ui| {
                    ui.add(egui::DragValue::new(&mut s.cycle_secs).range(5..=600).suffix(" s per core"));
                    ui.checkbox(&mut s.both_smt, "both SMT threads");
                });
            });
        });
        ui.end_row();
        ui.label("Start from cycle");
        ui.horizontal(|ui| {
            ui.add(egui::DragValue::new(&mut s.start_cycle).range(0..=100_000));
            ui.label(RichText::new("repeats the exact work of a cycle where an error was found (Variable load)").weak());
        });
        ui.end_row();
    });
}

fn limits_ui(ui: &mut Ui, l: &mut Limits, snap: &[Sensor]) {
    super::theme::collapsing(ui, "Limits and stop conditions", "Limits and stop conditions", true, |ui| {
        ui.checkbox(&mut l.stop_on_error, "Stop at the first error");
        egui::Grid::new("stress-limits").num_columns(4).spacing([12.0, 6.0]).show(ui, |ui| {
            for k in &crate::stress::LIMITS {
                let now = (k.sensor)(snap);
                let v = (k.value)(l);
                let digits = if k.step < 0.1 { 3 } else { 0 };
                ui.label(k.name);
                ui.add(egui::DragValue::new(v).range(0.0..=k.max).suffix(format!(" {}", k.unit)).speed(k.step).fixed_decimals(if k.step < 0.1 { 3 } else { 1 }));
                ui.label(RichText::new(now.map_or_else(|| "—".to_string(), |n| format!("now {n:.digits$} {}", k.unit))).weak());
                ui.label(RichText::new(if now.is_none() { k.missing } else if *v <= 0.0 { "off (0)" } else { "the test stops when it is reached" }).weak());
                ui.end_row();
            }
        });
    });
}

fn find<'a>(snap: &'a [Sensor], id: &str) -> Option<&'a Sensor> {
    snap.iter().find(|s| s.id == id)
}

fn live(ui: &mut Ui, test: Test, run: &Run, snap: &[Sensor], now: f64, topo: &Topology, preview: &mut Option<(u64, egui::TextureHandle)>) {
    let (o, why, _) = run.outcome();
    ui.horizontal(|ui| {
        ui.heading(RichText::new(format!("{} run", info(test).name)).color(outcome_color(o)));
        if o != Outcome::Running {
            ui.label(RichText::new(why).strong().color(outcome_color(o)));
        }
    });
    if o == Outcome::Running {
        for line in run.status() {
            ui.label(RichText::new(line).weak());
        }
    }
    ui.add_space(6.0);
    let focus = match test {
        Test::Vram | Test::Adaptive3d => Focus::Gpu,
        Test::Power | Test::Combined | Test::Monitor => Focus::Both,
        _ => Focus::Cpu,
    };
    if focus != Focus::Gpu {
        charts(ui, snap, now, run.secs());
    }
    if focus != Focus::Cpu {
        gpu_charts(ui, snap, now, run.secs());
    }
    ui.add_space(8.0);
    let parts = run.parts.lock().unwrap().clone();
    for (name, r) in parts {
        match name.as_str() {
            "CPU" | "CPU + RAM" | "Linpack" => thread_grid(ui, run, r, snap, topo),
            "3D" => {
                preview_image(ui, run, preview);
                worker_grid(ui, run, r, "GPU");
            }
            "Monitoring" => {}
            _ => worker_grid(ui, run, r, &name),
        }
        ui.add_space(6.0);
    }
    ui.add_space(8.0);
    let errors = run.errors();
    ui.label(RichText::new(format!("Errors ({})", run.error_count())).strong());
    if errors.is_empty() {
        ui.label(RichText::new("None so far.").weak());
    } else {
        egui::Grid::new("stress-errors").num_columns(3).striped(true).spacing([16.0, 3.0]).show(ui, |ui| {
            for h in ["Time", "Where", "What"] {
                ui.label(RichText::new(h).weak());
            }
            ui.end_row();
            for e in errors.iter().rev().take(200) {
                ui.label(hms(e.secs));
                ui.label(RichText::new(&e.source).color(outcome_color(Outcome::Failed)));
                ui.label(&e.detail);
                ui.end_row();
            }
        });
    }
    ui.add_space(8.0);
    super::theme::collapsing(ui, "Log", "Log", false, |ui| {
        for (t, line) in run.log() {
            ui.label(format!("{}  {line}", hms(t)));
        }
    });
}

/// The sensor of the GPU the tests run on whose id ends with `suffix` (ids are
/// `gpu.<name>.<key>`).
fn gpu_sensor<'a>(snap: &'a [Sensor], suffix: &str) -> Option<&'a Sensor> {
    crate::stress::gpu::test_sensors(snap, suffix).next()
}

/// The test runs on the GPU, so which GPU matters.
fn uses_gpu(test: Test, s: &Saved) -> bool {
    match test {
        Test::Adaptive3d | Test::Vram | Test::Power => true,
        Test::Combined => s.combined.gpu3d || s.combined.vram,
        _ => false,
    }
}

/// "GPU [choice]": the GPU the GPU tests and the 3D score run on. Shown only with two or more
/// GPUs. The choice is kept by [`crate::stress::gpu::choose`], for both tabs.
pub fn test_gpu_picker(ui: &mut Ui, id: &str) {
    use crate::stress::gpu::{self as sg, TestGpu};
    let list = sg::gpus();
    let Some(current) = sg::test_gpu() else { return };
    if list.len() < 2 {
        return;
    }
    let label = |g: &TestGpu| {
        if g.integrated { format!("{} (integrated)", g.name) } else { format!("{} ({} video memory)", g.name, scpu::bytes(g.vram as usize)) }
    };
    let default = sg::default_gpu(list).map(|g| g.name.clone());
    ui.horizontal(|ui| {
        ui.label(RichText::new("GPU").strong());
        egui::ComboBox::from_id_salt(id).selected_text(label(&current)).show_ui(ui, |ui| {
            for g in list {
                if ui.selectable_label(g.name == current.name, label(g)).clicked() {
                    // The default is not written down: a faster card added later becomes it.
                    sg::choose((Some(&g.name) != default.as_ref()).then(|| g.name.clone()));
                }
            }
        });
        if current.integrated {
            ui.label(RichText::new("Integrated graphics share the processor's power and cooling.").weak());
        }
    });
    ui.add_space(4.0);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Focus {
    Cpu,
    Gpu,
    Both,
}

/// The live sensor bar over the page: CPU (with a small map of its cores), RAM and GPU.
fn top_bar(ui: &mut Ui, snap: &[Sensor], run: Option<&Run>, topo: &Topology) {
    let gpu = |suffix: &str| gpu_sensor(snap, suffix);
    let item = |ui: &mut Ui, name: &str, value: String| {
        ui.label(RichText::new(name).small().weak());
        ui.label(RichText::new(value).strong());
        ui.add_space(6.0);
    };
    // A block moves to the next line when last frame's width no longer fits (egui cannot
    // wrap a nested block by itself).
    let group = |ui: &mut Ui, title: &str, add: &mut dyn FnMut(&mut Ui)| {
        let key = egui::Id::unique(("stress-top-w", title.to_string()));
        let w: f32 = ui.data(|d| d.get_temp(key)).unwrap_or(0.0);
        // In a wrapping layout available_width() is the whole row; the room left is from the cursor.
        if w > ui.max_rect().right() - ui.cursor().min.x {
            ui.end_row();
        }
        let r = egui::Frame::new()
            .fill(super::theme::p().card)
            .stroke(egui::Stroke::new(1.0, super::theme::p().line))
            .corner_radius(8.0)
            .inner_margin(egui::Margin::symmetric(10, 5))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(title).strong().color(super::theme::p().accent));
                    ui.add_space(4.0);
                    add(ui);
                });
            });
        ui.data_mut(|d| d.insert_temp(key, r.response.rect.width()));
    };
    ui.horizontal_wrapped(|ui| {
        group(ui, "CPU", &mut |ui| {
            if let Some(s) = find(snap, "cpu.temp") {
                item(ui, "temp", format!("{:.1} °C", s.value));
            }
            if let Some(s) = find(snap, "cpu.power") {
                item(ui, "power", format!("{:.0} W", s.value));
            }
            if let Some(s) = find(snap, "cpu.vcore") {
                item(ui, "voltage", format!("{:.3} V", s.value));
            }
            if let Some(s) = find(snap, "cpu.load") {
                item(ui, "load", format!("{:.0} %", s.value));
            }
            if let (Some(a), Some(m)) = (find(snap, "cpu.clock.avg"), find(snap, "cpu.clock.max")) {
                item(ui, "clock", format!("{:.0} / {:.0} MHz", a.value, m.value));
            }
            core_map(ui, snap, run, topo);
        });
        group(ui, "RAM", &mut |ui| {
            if let (Some(u), Some(l)) = (find(snap, "mem.used"), find(snap, "mem.load")) {
                item(ui, "used", format!("{:.1} GB ({:.0} %)", u.value / 1e9, l.value));
            }
        });
        group(ui, "GPU", &mut |ui| {
            if let Some(s) = gpu(".temp") {
                let hot = gpu(".hotspot").map(|h| format!(" / {:.0}", h.value)).unwrap_or_default();
                item(ui, "temp", format!("{:.0}{hot} °C", s.value));
            }
            if let Some(s) = gpu(".voltage") {
                item(ui, "voltage", format!("{:.0} mV", s.value));
            }
            if let Some(s) = gpu(".tbp").or_else(|| gpu(".power")) {
                item(ui, "power", format!("{:.0} W", s.value));
            }
            if let Some(s) = gpu(".usage").or_else(|| gpu(".load")) {
                item(ui, "load", format!("{:.0} %", s.value));
            }
            if let Some(s) = gpu(".clock") {
                item(ui, "clock", format!("{:.0} MHz", s.value));
            }
            if let Some(s) = gpu(".vram") {
                let total = crate::stress::gpu::test_gpu().filter(|g| !g.integrated).map(|g| format!(" / {:.1}", g.vram as f64 / 1e9)).unwrap_or_default();
                item(ui, "VRAM", format!("{:.1}{total} GB", s.value / 1e9));
            }
        });
    });
}

/// One small square per physical core: brighter = busier; red = errors on that core in
/// the current run.
fn core_map(ui: &mut Ui, snap: &[Sensor], run: Option<&Run>, topo: &Topology) {
    let side = 13.0;
    for (c, threads) in topo.cores.iter().enumerate() {
        let load = threads.iter().filter_map(|t| find(snap, &format!("cpu.load.{t}"))).map(|s| s.value).fold(0.0, f64::max);
        let clock = threads.iter().filter_map(|t| find(snap, &format!("cpu.clock.{t}"))).map(|s| s.value).fold(0.0, f64::max);
        // Only the CPU tests' threads count (memory blocks are pinned to cores too, but
        // their errors are the RAM's).
        let errors: u64 = run.map_or(0, |r| {
            r.parts.lock().unwrap().iter().filter(|(n, _)| matches!(n.as_str(), "CPU" | "CPU + RAM" | "Linpack")).flat_map(|(_, rg)| r.workers[rg.clone()].iter()).filter(|w| w.core == c).map(|w| w.errors.load(Ordering::Relaxed)).sum()
        });
        let (rect, resp) = ui.allocate_exact_size(vec2(side, side), Sense::hover());
        let k = (load / 100.0).clamp(0.0, 1.0) as f32;
        let fill = if errors > 0 { Color32::from_rgb(200, 50, 50) } else { Color32::from_rgb((40.0 + 20.0 * k) as u8, (60.0 + 120.0 * k) as u8, (70.0 + 30.0 * k) as u8) };
        ui.painter().rect_filled(rect, 2.0, fill);
        resp.on_hover_text(format!("{}: load {load:.0} %, clock {clock:.0} MHz{}", topo.label(c), if errors > 0 { format!(", {errors} errors") } else { String::new() }));
    }
}

fn charts(ui: &mut Ui, snap: &[Sensor], now: f64, run_secs: f64) {
    let ccds: Vec<&Sensor> = snap.iter().filter(|s| s.id.starts_with("cpu.temp.ccd")).collect();
    let w = ((ui.available_width() - 24.0) / 3.0).clamp(200.0, 420.0);
    let size = vec2(w, 90.0);
    // The charts cover the run so far (1 to 10 minutes).
    let window = (run_secs + 15.0).clamp(60.0, 600.0);
    ui.horizontal_top(|ui| {
        if let Some(t) = find(snap, "cpu.temp") {
            ui.vertical(|ui| {
                ui.set_max_width(w);
                let mut series = vec![Series::fill(t, chart::NET)];
                series.extend(ccds.iter().zip([chart::SECOND, chart::THIRD]).map(|(s, c)| Series::line(s, c)));
                chart::labelled(ui, "CPU temperature", size, &series, now, window, None);
            });
        }
        if let Some(p) = find(snap, "cpu.power") {
            ui.vertical(|ui| chart::labelled(ui, "CPU power", size, &[Series::fill(p, chart::GPU)], now, window, None));
        }
        if let Some(l) = find(snap, "cpu.load") {
            ui.vertical(|ui| chart::labelled(ui, "CPU load", size, &[Series::fill(l, chart::CPU)], now, window, Some(100.0)));
        }
    });
}

fn gpu_charts(ui: &mut Ui, snap: &[Sensor], now: f64, run_secs: f64) {
    let w = ((ui.available_width() - 24.0) / 3.0).clamp(200.0, 420.0);
    let size = vec2(w, 90.0);
    let window = (run_secs + 15.0).clamp(60.0, 600.0);
    ui.horizontal_top(|ui| {
        if let Some(t) = gpu_sensor(snap, ".temp") {
            ui.vertical(|ui| {
                ui.set_max_width(w);
                let mut series = vec![Series::fill(t, chart::NET)];
                series.extend([".hotspot", ".memtemp"].iter().filter_map(|k| gpu_sensor(snap, k)).zip([chart::SECOND, chart::THIRD]).map(|(s, c)| Series::line(s, c)));
                chart::labelled(ui, "GPU temperature", size, &series, now, window, None);
            });
        }
        if let Some(p) = gpu_sensor(snap, ".tbp").or_else(|| gpu_sensor(snap, ".power")) {
            ui.vertical(|ui| chart::labelled(ui, "GPU power", size, &[Series::fill(p, chart::GPU)], now, window, None));
        }
        if let Some(l) = gpu_sensor(snap, ".usage") {
            ui.vertical(|ui| chart::labelled(ui, "GPU load", size, &[Series::fill(l, chart::CPU)], now, window, Some(100.0)));
        }
    });
}

/// One row per physical core, one square per thread: green = checked passes and no
/// errors, red = errors, grey = idle (core cycling), dark = not part of the test.
fn thread_grid(ui: &mut Ui, run: &Run, slots: std::ops::Range<usize>, snap: &[Sensor], topo: &Topology) {
    ui.label(RichText::new("Threads").strong());
    let size = vec2(92.0, 40.0);
    egui::Grid::new("stress-threads").num_columns(2).spacing([10.0, 4.0]).show(ui, |ui| {
        for (c, threads) in topo.cores.iter().enumerate() {
            ui.label(topo.label(c));
            ui.horizontal(|ui| {
                for &t in threads {
                    let w = run.workers[slots.clone()].iter().find(|w| w.cpu == t);
                    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
                    let p = ui.painter();
                    let (fill, text) = match w {
                        None => (ui.visuals().faint_bg_color, format!("T{t}\nnot used")),
                        Some(w) => {
                            let (passes, errors, active) = (w.passes.load(Ordering::Relaxed), w.errors.load(Ordering::Relaxed), w.active.load(Ordering::Relaxed));
                            let fill = if errors > 0 {
                                Color32::from_rgb(170, 45, 45)
                            } else if active {
                                Color32::from_rgb(40, 120, 70)
                            } else {
                                Color32::from_rgb(60, 64, 70)
                            };
                            let state = if errors > 0 { format!("{errors} err") } else { format!("{passes} ok") };
                            (fill, format!("T{t}\n{state}"))
                        }
                    };
                    p.rect_filled(rect, 3.0, fill);
                    if let Some(l) = find(snap, &format!("cpu.load.{t}")) {
                        // Load as a bar along the bottom.
                        let bar = egui::Rect::from_min_size(rect.left_bottom() - vec2(0.0, 4.0), vec2(rect.width() * (l.value / 100.0).clamp(0.0, 1.0) as f32, 4.0));
                        p.rect_filled(bar, 0.0, Color32::from_white_alpha(120));
                    }
                    p.text(rect.center(), egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(12.0), Color32::WHITE);
                    if let Some(w) = w {
                        let clock = find(snap, &format!("cpu.clock.{t}")).map(|s| format!("\nClock {:.0} MHz", s.value)).unwrap_or_default();
                        resp.on_hover_text(format!(
                            "{}\nChecked passes: {}\nErrors: {}{clock}",
                            w.label(),
                            w.passes.load(Ordering::Relaxed),
                            w.errors.load(Ordering::Relaxed)
                        ));
                    }
                }
            });
            ui.end_row();
        }
    });
}

fn memory_settings(ui: &mut Ui, s: &mut MemSettings, topo: &Topology) {
    ui.horizontal(|ui| {
        for (src, name) in [(Source::Preset, "Presets"), (Source::Custom, "Custom"), (Source::Legacy, "Legacy")] {
            ui.selectable_value(&mut s.source, src, RichText::new(name).size(14.0));
        }
    });
    ui.add_space(4.0);
    match s.source {
        Source::Preset => {
            egui::Grid::new("mem-presets").num_columns(2).spacing([14.0, 6.0]).show(ui, |ui| {
                for p in Preset::ALL {
                    ui.radio_value(&mut s.preset, p, p.label());
                    ui.label(RichText::new(p.about()).weak());
                    ui.end_row();
                }
            });
            if ui.button("Copy to custom").on_hover_text("Start a custom pattern list from this preset").clicked() {
                s.custom = s.preset.patterns();
                s.custom.dedup();
                s.source = Source::Custom;
            }
        }
        Source::Custom => {
            egui::Grid::new("mem-custom").num_columns(2).spacing([14.0, 6.0]).show(ui, |ui| {
                for p in Pattern::ALL {
                    let mut on = s.custom.contains(&p);
                    if ui.checkbox(&mut on, p.label()).changed() {
                        if on {
                            s.custom.push(p);
                        } else {
                            s.custom.retain(|x| *x != p);
                        }
                    }
                    ui.label(RichText::new(p.about()).weak());
                    ui.end_row();
                }
            });
        }
        Source::Legacy => {
            ui.label(RichText::new(Pattern::Solid.about()).weak());
            ui.label(RichText::new("Fills and checks only: quick, but finds fewer errors than the presets.").weak());
        }
    }
    ui.add_space(6.0);
    egui::Grid::new("mem-amount").num_columns(2).spacing([18.0, 8.0]).show(ui, |ui| {
        ui.label("Amount");
        ui.horizontal(|ui| {
            ui.radio_value(&mut s.by_percent, true, "");
            ui.add_enabled(s.by_percent, egui::DragValue::new(&mut s.percent).range(1..=95).suffix(" % of free RAM"));
            ui.radio_value(&mut s.by_percent, false, "");
            ui.add_enabled(!s.by_percent, egui::DragValue::new(&mut s.megabytes).range(64..=1_048_576).speed(64.0).suffix(" MiB"));
        });
        ui.end_row();
        ui.label("Threads");
        ui.horizontal(|ui| {
            let logical = topo.cores.iter().map(|c| c.len()).sum::<usize>();
            ui.radio_value(&mut s.auto_threads, true, format!("Auto ({logical})"));
            ui.radio_value(&mut s.auto_threads, false, "Fixed");
            ui.add_enabled(!s.auto_threads, egui::DragValue::new(&mut s.threads).range(1..=256));
        });
        ui.end_row();
    });
    let n = s.thread_count(topo);
    let total = s.bytes();
    ui.label(RichText::new(format!("Will test {} in {n} blocks of {} (free now: {}).", scpu::bytes(total as usize), scpu::bytes((total / n as u64) as usize), scpu::bytes(crate::win::available_memory().unwrap_or(0) as usize))).weak());
}

fn vram_settings(ui: &mut Ui, s: &mut VramSettings) {
    let main = crate::stress::gpu::test_gpu().map(|g| (g.name, g.vram));
    egui::Grid::new("vram-amount").num_columns(2).spacing([18.0, 8.0]).show(ui, |ui| {
        ui.label("Amount");
        ui.horizontal(|ui| {
            ui.radio_value(&mut s.by_percent, true, "");
            ui.add_enabled(s.by_percent, egui::DragValue::new(&mut s.percent).range(1..=95).suffix(" % of video memory"));
            ui.radio_value(&mut s.by_percent, false, "");
            ui.add_enabled(!s.by_percent, egui::DragValue::new(&mut s.megabytes).range(64..=262_144).speed(64.0).suffix(" MiB"));
        });
        ui.end_row();
    });
    let total = s.bytes(main.as_ref().map(|m| m.1));
    let line = match &main {
        Some((name, vram)) => format!("Will test {} of the {} on {name}. Games and video running at the same time need video memory too: if the driver cannot give it all, the test takes what it gets.", scpu::bytes(total as usize), scpu::bytes(*vram as usize)),
        None => format!("Will test {}.", scpu::bytes(total as usize)),
    };
    ui.label(RichText::new(line).weak());
    ui.label(RichText::new("Patterns in turn: random, own address, checkerboard, walking ones, walking zeros. Each pass fills all the chunks first and checks them after, so the data waits in memory between the two.").weak());
}

fn gpu3d_settings(ui: &mut Ui, s: &mut Gpu3dSettings) {
    egui::Grid::new("gpu3d-settings").num_columns(2).spacing([18.0, 8.0]).show(ui, |ui| {
        ui.label("Load");
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                for l in GpuLoad::ALL {
                    ui.radio_value(&mut s.load, l, l.label()).on_hover_text(l.about());
                }
            });
            ui.label(RichText::new(s.load.about()).weak());
        });
        ui.end_row();
        if s.load == GpuLoad::Switch {
            ui.label("Switch every");
            ui.add(egui::DragValue::new(&mut s.switch_ms).range(20..=10_000).speed(10.0).suffix(" ms"));
            ui.end_row();
        }
        if s.load != GpuLoad::CoilWhine {
            ui.label("Complexity");
            ui.horizontal(|ui| {
                for c in Complexity::ALL {
                    ui.radio_value(&mut s.complexity, c, c.label());
                }
            });
            ui.end_row();
            if s.complexity == Complexity::Custom {
                ui.label("");
                ui.horizontal(|ui| {
                    ui.add(egui::DragValue::new(&mut s.steps).range(8..=1024).prefix("ray steps ")).on_hover_text("How far each ray may march: more steps, more work per pixel.");
                    ui.add(egui::DragValue::new(&mut s.octaves).range(0..=8).prefix("noise octaves ")).on_hover_text("Layers of noise on every surface: each one adds work to every step.");
                });
                ui.end_row();
            }
            ui.label("Resolution");
            ui.horizontal(|ui| {
                for (i, (w, h)) in s3d::RESOLUTIONS.iter().enumerate() {
                    ui.radio_value(&mut s.resolution, i, format!("{w}×{h}"));
                }
            });
            ui.end_row();
        }
    });
    let (steps, octaves, _) = s.shape();
    let (w, h) = s.size();
    ui.label(RichText::new(format!("Renders off screen at {w}×{h}, up to {steps} ray steps per pixel with {octaves} noise octaves. The window stays usable; games running at the same time compete for the GPU.")).weak());
}

fn storage_settings(ui: &mut Ui, s: &mut StorageSettings, drives: &[sstor::Drive]) {
    ui.label("Drives");
    for d in drives {
        let mut on = s.drives.iter().any(|x| x.eq_ignore_ascii_case(&d.root));
        let name = d.root.trim_end_matches('\\');
        let text = format!("{name}  {}  ({} free of {}){}", d.label, scpu::bytes(d.free as usize), scpu::bytes(d.total as usize), if d.removable { ", removable" } else { "" });
        if ui.checkbox(&mut on, text).changed() {
            s.drives.retain(|x| !x.eq_ignore_ascii_case(&d.root));
            if on {
                s.drives.push(d.root.clone());
            }
        }
    }
    // Forget drives that are gone.
    if !drives.is_empty() {
        s.drives.retain(|x| drives.iter().any(|d| d.root.eq_ignore_ascii_case(x)));
    }
    ui.add_space(4.0);
    egui::Grid::new("storage-settings").num_columns(2).spacing([18.0, 8.0]).show(ui, |ui| {
        ui.label("Test file");
        ui.add(egui::DragValue::new(&mut s.megabytes).range(64..=1_048_576).speed(64.0).suffix(" MiB per drive"));
        ui.end_row();
        ui.label("Passes");
        ui.horizontal(|ui| {
            ui.add(egui::DragValue::new(&mut s.passes).range(0..=1000));
            ui.label(RichText::new(if s.passes == 0 { "until the time limit" } else { "then the test ends by itself" }).weak());
        });
        ui.end_row();
    });
    let written = s.megabytes as f64 / 1024.0 * s.passes.max(1) as f64;
    ui.label(
        RichText::new(format!(
            "Each pass writes the whole file and reads it back ({}). SSDs wear with every write: a few passes are plenty, long unlimited runs only wear the drive. The file sits in TEMP on the system drive and in a pcinfo-stress folder on the others, and is deleted when the test ends.",
            if s.passes == 0 { format!("{:.1} GiB written per pass", s.megabytes as f64 / 1024.0) } else { format!("{written:.1} GiB written in all") }
        ))
        .weak(),
    );
}

fn power_settings(ui: &mut Ui, s: &mut PowerSettings) {
    egui::Grid::new("power-settings").num_columns(2).spacing([18.0, 8.0]).show(ui, |ui| {
        ui.label("CPU part");
        ui.vertical(|ui| {
            ui.radio_value(&mut s.cpu, PowerCpu::Burn, "CPU test, Extreme, small data").on_hover_text("Every thread on the widest instructions the CPU has: steady, very high power.");
            ui.radio_value(&mut s.cpu, PowerCpu::Linpack, "Linpack").on_hover_text("Large matrix solving: often the highest CPU power, in waves between runs.");
        });
        ui.end_row();
        ui.label("GPU part");
        ui.horizontal(|ui| {
            for c in Complexity::ALL.into_iter().filter(|c| *c != Complexity::Custom) {
                ui.radio_value(&mut s.gpu.complexity, c, c.label());
            }
        });
        ui.end_row();
        ui.label("Resolution");
        ui.horizontal(|ui| {
            for (i, (w, h)) in s3d::RESOLUTIONS.iter().enumerate() {
                ui.radio_value(&mut s.gpu.resolution, i, format!("{w}×{h}"));
            }
        });
        ui.end_row();
    });
    if s.gpu.complexity == Complexity::Custom {
        s.gpu.complexity = Complexity::Heavy;
    }
    ui.label(RichText::new("Watch the temperatures and the power supply: this is more than any game draws. Stop it if anything smells hot, a fan screams or the PC turns off.").weak());
}

fn combined_settings(ui: &mut Ui, s: &mut CombinedSettings) {
    egui::Grid::new("combined-settings").num_columns(2).spacing([18.0, 8.0]).show(ui, |ui| {
        ui.label("CPU");
        ui.horizontal(|ui| {
            for (c, name) in [(CpuChoice::None, "none"), (CpuChoice::Cpu, "CPU"), (CpuChoice::CpuRam, "CPU + RAM"), (CpuChoice::Linpack, "Linpack")] {
                ui.radio_value(&mut s.cpu, c, name);
            }
        });
        ui.end_row();
        ui.label("Also");
        ui.horizontal(|ui| {
            ui.checkbox(&mut s.memory, "Memory");
            ui.checkbox(&mut s.gpu3d, "3D Adaptive");
            ui.checkbox(&mut s.vram, "VRAM");
            ui.checkbox(&mut s.storage, "Storage");
        });
        ui.end_row();
        ui.label("Priority");
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                for p in Priority::ALL {
                    ui.radio_value(&mut s.priority, p, p.label());
                }
            });
            ui.label(RichText::new("Of this whole program while the run lasts. Low keeps other programs responsive; High takes the CPU from them (and can make the PC sluggish).").weak());
        });
        ui.end_row();
    });
    ui.label(RichText::new("Each test runs with the settings of its own page. Next to Linpack or CPU + RAM the Memory test takes at most 35 % of the free RAM, and next to 3D Adaptive the VRAM test at most 60 % of the video memory.").weak());
}

/// The last rendered frame of the 3D test, scaled down.
fn preview_image(ui: &mut Ui, run: &Run, tex: &mut Option<(u64, egui::TextureHandle)>) {
    let pic = run.preview.lock().unwrap().clone();
    if let Some(p) = pic
        && tex.as_ref().is_none_or(|t| t.0 != p.n)
    {
        let img = egui::ColorImage::from_rgba_unmultiplied([p.w, p.h], &p.rgba);
        match tex {
            Some((n, t)) => {
                t.set(img, egui::TextureOptions::LINEAR);
                *n = p.n;
            }
            None => *tex = Some((p.n, ui.ctx().load_texture("stress-3d-preview", img, egui::TextureOptions::LINEAR))),
        }
    }
    if let Some((_, t)) = tex {
        ui.label(RichText::new("Rendered picture").strong());
        ui.add(egui::Image::new(&*t).fit_to_exact_size(vec2(480.0, 270.0)).corner_radius(4.0));
        ui.add_space(6.0);
    }
}

/// Workers that are not CPU threads (memory blocks...): one square each.
fn worker_grid(ui: &mut Ui, run: &Run, slots: std::ops::Range<usize>, title: &str) {
    ui.label(RichText::new(title).strong());
    let size = vec2(120.0, 40.0);
    ui.horizontal_wrapped(|ui| {
        for w in run.workers[slots].iter().filter(|w| !w.label().is_empty()) {
            let label = w.label();
            let (passes, errors, active) = (w.passes.load(Ordering::Relaxed), w.errors.load(Ordering::Relaxed), w.active.load(Ordering::Relaxed));
            let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
            let fill = if errors > 0 {
                Color32::from_rgb(170, 45, 45)
            } else if active {
                Color32::from_rgb(40, 120, 70)
            } else {
                Color32::from_rgb(60, 64, 70)
            };
            ui.painter().rect_filled(rect, 3.0, fill);
            let short = label.split(' ').take(2).collect::<Vec<_>>().join(" ");
            let state = if errors > 0 { format!("{errors} err") } else { format!("{passes} passes") };
            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, format!("{short}\n{state}"), egui::FontId::proportional(12.0), Color32::WHITE);
            resp.on_hover_text(format!("{label}\nPasses: {passes}\nErrors: {errors}"));
        }
    });
}

fn linpack_settings(ui: &mut Ui, s: &mut LinpackSettings, topo: &Topology) {
    egui::Grid::new("linpack-settings").num_columns(2).spacing([18.0, 8.0]).show(ui, |ui| {
        ui.label("Version");
        ui.vertical(|ui| {
            ui.radio_value(&mut s.version, Version::Blocked, Version::Blocked.label())
                .on_hover_text("Modern Linpack: the matrix is processed in blocks that fit the caches, mostly as matrix multiplication on all threads at once. The most heat.");
            ui.radio_value(&mut s.version, Version::Classic, Version::Classic.label())
                .on_hover_text("The original column-by-column algorithm, a separate system on each thread. Less heat, more load on the caches; an error names the thread.");
        });
        ui.end_row();
        ui.label("Threads");
        ui.horizontal(|ui| {
            let all = topo.cores.iter().map(|c| c.len()).sum::<usize>();
            ui.radio_value(&mut s.physical_only, false, format!("Physical and virtual ({all})"));
            ui.radio_value(&mut s.physical_only, true, format!("Physical only ({})", topo.cores.len()))
                .on_hover_text("One thread per core, the second SMT thread stays idle. Each thread then gets the whole core: sometimes hotter per core, sometimes faster overall.");
        });
        ui.end_row();
        ui.label("Memory");
        ui.horizontal(|ui| {
            let max = (crate::win::available_memory().unwrap_or(4 << 30) * 4 / 5 >> 20).max(256);
            ui.add(egui::DragValue::new(&mut s.megabytes).range(256..=max).speed(32.0).suffix(" MiB"));
            let threads = s.threads(topo).len();
            let n = s.n(threads);
            let what = match s.version {
                Version::Blocked => format!("one {n} × {n} system ({} of matrix)", scpu::bytes(n * n * 8)),
                Version::Classic => format!("{threads} systems of {n} × {n} ({} each, at most 1536 so they stay fast)", scpu::bytes(n * n * 8)),
            };
            ui.label(RichText::new(what).weak());
        });
        ui.end_row();
        if s.version == Version::Classic {
            ui.label("Instruction set");
            egui::ComboBox::from_id_salt("linpack-isa").selected_text(s.isa.label()).show_ui(ui, |ui| {
                for i in Isa::ALL {
                    ui.add_enabled_ui(i.supported(), |ui| {
                        ui.selectable_value(&mut s.isa, i, i.label());
                    });
                }
            });
            ui.end_row();
        }
    });
    if s.version == Version::Blocked {
        ui.label(RichText::new("A run cannot be interrupted halfway: Stop and the time limit take effect when the current run ends (a few seconds; more with a bigger matrix).").weak());
    }
}
