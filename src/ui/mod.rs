//! Main window: tab list on the left, search and admin banner on top.

mod chart;
mod display;
mod live;
mod profile;
mod sections;
mod processes;
mod sensors;
mod smooth;
mod stress;
mod bench;
mod board_view;
mod tuning;
pub mod theme;
mod dashboard;
mod games;
mod home;
mod home_side;
mod updates;

use crate::collect::{Loader, board, cpu, display as display_info, gpu, overview, pcie, stability, storage};
use crate::board::DeviceId;
use crate::model::Section;
use crate::win;
use egui::{RichText, Ui};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tab {
    Home,
    Overview,
    Games,
    Sensors,
    Cpu,
    Gpu,
    Board,
    Pcie,
    Storage,
    Memory,
    Display,
    Tuning,
    Stress,
    Bench,
    Crash,
    Os,
    NetAudio,
    Usb,
    Processes,
    Updates,
    Settings,
}

/// The side menu: groups of tabs.
const NAV: [(&str, &[Tab]); 4] = [
    ("MONITOR", &[Tab::Home, Tab::Overview, Tab::Games, Tab::Sensors, Tab::Processes]),
    ("HARDWARE", &[Tab::Cpu, Tab::Gpu, Tab::Memory, Tab::Board, Tab::Storage, Tab::Display, Tab::Pcie, Tab::Usb]),
    ("TUNE & TEST", &[Tab::Tuning, Tab::Stress, Tab::Bench]),
    ("SYSTEM", &[Tab::Os, Tab::NetAudio, Tab::Crash, Tab::Updates]),
];

fn tab_icon(t: Tab) -> &'static str {
    use theme::icon;
    match t {
        Tab::Home => icon::HOUSE,
        Tab::Overview => icon::CLIPBOARD_TEXT,
        Tab::Games => icon::GAME_CONTROLLER,
        Tab::Sensors => icon::PULSE,
        Tab::Cpu => icon::CPU,
        Tab::Gpu => icon::GRAPHICS_CARD,
        Tab::Board => icon::CIRCUITRY,
        Tab::Pcie => icon::PLUGS_CONNECTED,
        Tab::Storage => icon::HARD_DRIVES,
        Tab::Memory => icon::MEMORY,
        Tab::Display => icon::MONITOR,
        Tab::Tuning => icon::SLIDERS_HORIZONTAL,
        Tab::Stress => icon::FLAME,
        Tab::Bench => icon::GAUGE,
        Tab::Crash => icon::FIRST_AID,
        Tab::Os => icon::WINDOWS_LOGO,
        Tab::NetAudio => icon::WIFI_HIGH,
        Tab::Usb => icon::USB,
        Tab::Processes => icon::LIST_BULLETS,
        Tab::Updates => icon::CLOUD_ARROW_DOWN,
        Tab::Settings => icon::GEAR_SIX,
    }
}

/// A device / part under the open tab in the menu.
fn sub_item(ui: &mut Ui, title: &str, selected: bool) -> egui::Response {
    let h = 24.0;
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), h), egui::Sense::click());
    let p = ui.painter();
    let inner = rect.shrink2(egui::vec2(6.0, 1.0));
    if selected {
        p.rect_filled(inner, 5.0, theme::p().accent_dim);
    } else if resp.hovered() {
        p.rect_filled(inner, 5.0, theme::p().card);
    }
    // The tree line.
    let x = inner.min.x + 20.0;
    p.line_segment([egui::pos2(x, rect.min.y), egui::pos2(x, rect.max.y)], egui::Stroke::new(1.0, theme::p().line));
    p.line_segment([egui::pos2(x, rect.center().y), egui::pos2(x + 8.0, rect.center().y)], egui::Stroke::new(1.0, theme::p().line));
    // "Disk 0: CT1000P310SSD8 (1.00 TB)" → "CT1000P310SSD8 (1.00 TB)".
    let short = title.split_once(": ").filter(|(a, _)| a.len() <= 8).map_or(title, |(_, b)| b);
    let max = ((rect.width() - 50.0) / 6.6) as usize;
    let shown = if short.chars().count() > max { format!("{}…", short.chars().take(max - 1).collect::<String>()) } else { short.to_string() };
    let fg = if selected || resp.hovered() { theme::p().text } else { theme::p().weak };
    p.text(egui::pos2(x + 13.0, rect.center().y), egui::Align2::LEFT_CENTER, shown, egui::FontId::proportional(12.5), fg);
    resp.on_hover_text(title)
}

fn tab_name(t: Tab) -> &'static str {
    TABS.iter().find(|x| x.0 == t).map_or("Settings", |x| x.1)
}

/// One menu row: icon and name, a red bar and lighter background when selected.
fn nav_item(ui: &mut Ui, icon: &str, label: &str, selected: bool, collapsed: bool) -> egui::Response {
    let h = 32.0;
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), h), egui::Sense::click());
    let p = ui.painter();
    let inner = rect.shrink2(egui::vec2(6.0, 1.0));
    if selected {
        p.rect_filled(inner, 6.0, theme::p().card_hi);
        p.rect_filled(egui::Rect::from_min_size(inner.min + egui::vec2(0.0, 6.0), egui::vec2(3.0, h - 14.0)), 2.0, theme::p().accent);
    } else if resp.hovered() {
        p.rect_filled(inner, 6.0, theme::p().card);
    }
    let fg = if selected { theme::p().text } else if resp.hovered() { theme::p().text } else { theme::p().weak };
    let icon_x = if collapsed { rect.center().x } else { inner.min.x + 20.0 };
    p.text(egui::pos2(icon_x, rect.center().y), egui::Align2::CENTER_CENTER, icon, egui::FontId::proportional(18.0), if selected { theme::p().accent } else { fg });
    if !collapsed {
        p.text(egui::pos2(inner.min.x + 40.0, rect.center().y), egui::Align2::LEFT_CENTER, label, egui::FontId::proportional(14.0), fg);
    }
    if collapsed { resp.on_hover_text(label) } else { resp }
}

const TABS: [(Tab, &str); 20] = [
    (Tab::Home, "Home"),
    (Tab::Overview, "Overview"),
    (Tab::Games, "Games"),
    (Tab::Sensors, "Sensors"),
    (Tab::Cpu, "CPU"),
    (Tab::Gpu, "GPU"),
    (Tab::Board, "Motherboard & BIOS"),
    (Tab::Pcie, "PCIe"),
    (Tab::Storage, "Storage"),
    (Tab::Memory, "Memory"),
    (Tab::Display, "Display"),
    (Tab::Tuning, "GPU Tuning"),
    (Tab::Stress, "Stress tests"),
    (Tab::Bench, "Benchmarks"),
    (Tab::Crash, "Crash history"),
    (Tab::Os, "OS & Drivers"),
    (Tab::NetAudio, "Network & Audio"),
    (Tab::Usb, "Peripherals / USB"),
    (Tab::Processes, "Processes"),
    (Tab::Updates, "Updates"),
];

/// `--tab <name>` opens the app on that tab (the name as in the side panel, any case,
/// or one of its words: `--tab pcie`, `--tab motherboard`, `--tab tuning`).
fn start_tab() -> Tab {
    let args: Vec<String> = std::env::args().collect();
    let Some(want) = args.iter().position(|a| a == "--tab").and_then(|i| args.get(i + 1)) else { return Tab::Home };
    let want = want.to_lowercase();
    if want == "settings" {
        return Tab::Settings;
    }
    TABS.iter()
        .find(|(_, name)| {
            let n = name.to_lowercase();
            n == want || n.split_whitespace().any(|w| w == want)
        })
        .map_or(Tab::Home, |(t, _)| *t)
}

/// The update check and install, run on a thread.
#[derive(Default, Clone)]
enum Update {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(crate::update::Release),
    Installing,
    Failed(String),
}

#[derive(Default)]
enum ShaderClear {
    #[default]
    Idle,
    Confirm,
    Done(std::sync::Arc<std::sync::Mutex<Option<String>>>),
}

type GamingChecks = std::sync::Arc<std::sync::Mutex<Option<Vec<crate::collect::gaming::Check>>>>;

/// Reads the gaming settings on a thread (WMI and the registry: a fraction of a second).
fn load_gaming(slot: &GamingChecks, ctx: egui::Context) {
    let slot = slot.clone();
    let _ = std::thread::Builder::new().name("gaming-checks".into()).spawn(move || {
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(crate::collect::gaming::checks());
        ctx.request_repaint();
    });
}

pub struct App {
    gaming: GamingChecks,
    /// Shader cache clearing: asked, running, or what it did.
    shader_clear: ShaderClear,
    /// A device picked under its tab in the menu: only its section is shown.
    focus: Option<(Tab, String)>,
    tab: Tab,
    loaders: Vec<(Tab, Loader)>,
    sensors: crate::sensors::Shared,
    sensors_ui: sensors::SensorsUi,
    home: home::HomeUi,
    /// What is plugged in where, kept current by its own thread.
    board: crate::board::watch::Board,
    /// A device clicked on the board: its tab scrolls to it once its data is there.
    focus_device: Option<DeviceId>,
    /// The device being shown: when its outline appeared (None before the first frame) and
    /// how many frames it has been scrolled to.
    marked: Option<(DeviceId, f64, u8)>,
    topo: cpu::Topology,
    search: String,
    admin: bool,
    profile: Option<profile::Profile>,
    display_ui: display::DisplayUi,
    tuning_ui: tuning::TuningUi,
    processes_ui: processes::ProcessesUi,
    stress_ui: stress::StressUi,
    bench_ui: bench::BenchUi,
    games_ui: games::GamesUi,
    /// Close to tray, start as administrator.
    settings: Settings,
    background: theme::Background,
    /// Theme and "picture behind" the style was last built for.
    applied_look: (String, bool),
    update: std::sync::Arc<std::sync::Mutex<Update>>,
    /// "Start with Windows": whether the logon task exists, and why changing it failed.
    autostart: bool,
    autostart_error: Option<String>,
    /// Started with `--tray`: frames left until the window is hidden (eframe shows it
    /// after its first frame, so it is hidden right after that).
    hide_in: u8,
    /// Result of the last report export: message and the HTML file.
    export_msg: Option<(String, Option<std::path::PathBuf>)>,
    /// USB log generation the Peripherals tab was last collected at.
    usb_gen: u64,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let ctx = cc.egui_ctx.clone();
        // A graphics driver update or reset takes the device away; note why, so the panic
        // that follows in egui's renderer restarts PC Info instead of reporting a crash.
        if let Some(rs) = cc.wgpu_render_state.as_ref() {
            rs.device.set_device_lost_callback(|reason, msg| {
                if !matches!(reason, eframe::wgpu::DeviceLostReason::Destroyed) {
                    crate::crash::gpu_lost(format!("{reason:?}: {msg}"));
                }
            });
        }
        let saved = settings_read();
        // The overlay as it was at the last run (before anything saves the settings again).
        if saved.overlay_on {
            crate::overlay::set_on(true);
        }
        theme::apply(&ctx, &saved.theme, !saved.background.is_empty());
        let mut background = theme::Background::new();
        background.set(&ctx, &saved.background, saved.background_dim);
        // egui glides for up to 0.3 s after each wheel notch, which reads as lag; keep it short.
        ctx.all_styles_mut(|s| s.scroll_animation = egui::style::ScrollAnimation { points_per_second: 3000.0, duration: egui::Rangef::new(0.05, 0.12) });
        // Remember the GPU tuning state for crash history (reads the driver, writes only the log).
        std::thread::spawn(crate::tuning_log::record_observed);
        crate::crash::step("app: starting tab loaders and sensors");
        let app = App {
            gaming: Default::default(),
            shader_clear: ShaderClear::Idle,
            focus: None,
            tab: start_tab(),
            loaders: vec![
                (Tab::Overview, Loader::new("overview", overview::collect)),
                (Tab::Cpu, Loader::new("cpu", cpu::collect)),
                (Tab::Gpu, Loader::new("gpu", gpu::collect)),
                (Tab::Board, Loader::new("board", board::collect)),
                (Tab::Pcie, Loader::new("pcie", pcie::collect)),
                (Tab::Storage, Loader::new("storage", storage::collect)),
                (Tab::Display, Loader::new("display", display_info::collect)),
                (Tab::Crash, Loader::new("crash", stability::collect)),
                (Tab::Memory, Loader::new("memory", crate::collect::memory::collect)),
                (Tab::Os, Loader::new("os", crate::collect::os::collect)),
                (Tab::NetAudio, Loader::new("netaudio", crate::collect::netaudio::collect)),
                (Tab::Usb, Loader::new("usb", crate::collect::usb::collect)),
            ],
            sensors: crate::sensors::start({
                let ctx = ctx.clone();
                move || ctx.request_repaint()
            }),
            sensors_ui: sensors::SensorsUi::new(),
            home: home::HomeUi::default(),
            board: crate::board::watch::start({
                let ctx = ctx.clone();
                move || ctx.request_repaint()
            }),
            focus_device: None,
            marked: None,
            topo: cpu::topology(),
            search: String::new(),
            admin: win::is_admin(),
            profile: profile::Profile::from_env(),
            display_ui: display::DisplayUi::default(),
            tuning_ui: tuning::TuningUi::new(&ctx),
            processes_ui: processes::ProcessesUi::new(&ctx),
            stress_ui: stress::StressUi::new(),
            bench_ui: bench::BenchUi::new(),
            games_ui: games::GamesUi::default(),
            export_msg: None,
            applied_look: (saved.theme.clone(), !saved.background.is_empty()),
            update: Default::default(),
            background,
            settings: saved,
            autostart: crate::autostart::is_on(),
            autostart_error: None,
            hide_in: if std::env::args().any(|a| a == crate::autostart::TRAY_ARG) { 2 } else { 0 },
            usb_gen: crate::usb_log::generation(),
        };
        crate::tray::start(
            {
                let ctx = ctx.clone();
                move || ctx.send_viewport_cmd(egui::ViewportCommand::Close)
            },
            {
                let sensors = app.sensors.clone();
                move || tray_tip(&sensors.lock().unwrap().snapshot)
            },
        );
        crate::fps_log::set_recording(app.settings.record_sessions);
        crate::overlay::set_layout(app.settings.overlay_corner, app.settings.overlay_pos, app.settings.overlay_scale, theme::p().accent);
        crate::overlay::set_lines(app.settings.overlay_lines.clone().complete());
        load_gaming(&app.gaming, ctx.clone());
        crate::overlay::start(app.sensors.clone());
        crate::updates::start(
            {
                let ctx = ctx.clone();
                move || ctx.request_repaint()
            },
            || settings_read().driver_update_toasts,
        );
        // A task left by a copy of PC Info in another folder now points here.
        std::thread::spawn(crate::autostart::sync);
        crate::radeon::start({
            let ctx = ctx.clone();
            move || ctx.request_repaint()
        });
        let _ = std::thread::Builder::new().name("tuning-resume".into()).spawn(crate::tuning::resume_loop);
        crate::usb_log::start({
            let ctx = ctx.clone();
            move || ctx.request_repaint()
        });
        for (_, l) in &app.loaders {
            let ctx = ctx.clone();
            l.start(move || ctx.request_repaint());
        }
        app
    }

    fn loader(&self, tab: Tab) -> Option<&Loader> {
        self.loaders.iter().find(|(t, _)| *t == tab).map(|(_, l)| l)
    }

    fn top_bar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label("Search");
            let r = ui.add(egui::TextEdit::singleline(&mut self.search).hint_text("any parameter, value or sensor").desired_width(320.0));
            if ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::F)) {
                r.request_focus();
            }
            if !self.search.is_empty() && ui.small_button("✖").clicked() {
                self.search.clear();
            }
            if let Some(l) = self.loader(self.tab)
                && ui.button(format!("{} Refresh", theme::icon::ARROW_CLOCKWISE)).clicked()
            {
                let ctx = ui.ctx().clone();
                l.start(move || ctx.request_repaint());
            }
            if self.tab == Tab::Home && ui.button(format!("{} Refresh", theme::icon::ARROW_CLOCKWISE)).clicked() {
                self.board.refresh();
            }
            if self.tab == Tab::Games && ui.button(format!("{} Refresh", theme::icon::ARROW_CLOCKWISE)).clicked() {
                self.games_ui.refresh(ui.ctx());
            }
            if ui.button(format!("{} Export report", theme::icon::EXPORT)).on_hover_text(r"Saves every tab and a sensor snapshot as an HTML page and a JSON file in Documents\PC Info reports.").clicked() {
                self.export();
            }
            ui.menu_button(format!("{} System card", theme::icon::COPY), |ui| {
                let data = |t: Tab| self.loader(t).and_then(|l| l.get()).map(|(s, _)| s);
                match (data(Tab::Overview), data(Tab::Display)) {
                    (Some(o), d) => {
                        let d = d.map(|d| d.to_vec()).unwrap_or_default();
                        for (label, f) in [("For Reddit / forums (table)", crate::card::Format::Markdown), ("For Discord (text)", crate::card::Format::Discord)] {
                            if ui.button(label).clicked() {
                                ui.ctx().copy_text(crate::card::text(&o, &d, f));
                                self.export_msg = Some(("System card copied: paste it with Ctrl+V".into(), None));
                                ui.close();
                            }
                        }
                    }
                    (None, _) => {
                        ui.label("Still collecting…");
                    }
                }
            })
            .response
            .on_hover_text("Copies a short description of this PC (CPU, GPU and driver, RAM, motherboard and BIOS, drives, monitors, Windows) to paste when someone asks for your specs. The computer's name and serial numbers are left out.");
            if let Some((msg, path)) = self.export_msg.clone() {
                ui.label(RichText::new(msg).small());
                if let Some(p) = path {
                    if ui.small_button("Open").clicked() {
                        let _ = std::process::Command::new("explorer.exe").arg(&p).spawn();
                    }
                    if ui.small_button("Show in folder").clicked() {
                        let _ = std::process::Command::new("explorer.exe").arg(format!("/select,{}", p.display())).spawn();
                    }
                }
                if ui.small_button("✖").clicked() {
                    self.export_msg = None;
                }
            }
            if let Update::Available(r) = &*self.update.lock().unwrap_or_else(|e| e.into_inner()) {
                ui.separator();
                if ui.button(RichText::new(format!("{} Update to {}", theme::icon::ARROW_CIRCLE_UP, r.version)).color(theme::p().good)).on_hover_text("A new version is out: see Settings > Updates").clicked() {
                    self.tab = Tab::Settings;
                    self.focus = None;
                }
            }
            if !self.admin {
                ui.separator();
                if ui.button(format!("{} Restart as administrator", theme::icon::SHIELD_CHECK)).on_hover_text("Not running as administrator: memory timings, CPU sensors and disk health are hidden.").clicked() && win::relaunch_as_admin(false) {
                    // Exit for real, not to the tray.
                    crate::tray::QUITTING.store(true, std::sync::atomic::Ordering::Relaxed);
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        });
    }

    /// Writes the report from what the tabs have collected so far.
    fn export(&mut self) {
        let mut tabs: Vec<(&str, Vec<crate::model::Section>)> = Vec::new();
        let mut pending = Vec::new();
        for (tab, name) in TABS {
            let mut sections = Vec::new();
            if tab == Tab::Usb {
                sections.push(usb_log_section());
            }
            if tab == Tab::Processes {
                sections.push(processes::report_section());
            }
            match self.loader(tab).map(|l| l.get()) {
                Some(Some((s, _))) => sections.extend(s.iter().cloned()),
                Some(None) => pending.push(name),
                None => {}
            }
            if !sections.is_empty() {
                tabs.push((name, sections));
            }
        }
        let sensors = self.sensors.lock().unwrap().snapshot.clone();
        self.export_msg = Some(match crate::export::save(&tabs, &sensors) {
            Ok(p) => {
                let still = if pending.is_empty() { String::new() } else { format!(" ({} still loading, left out)", pending.join(", ")) };
                (format!("Saved {}{still}", p.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default()), Some(p))
            }
            Err(e) => (format!("Export failed: {e}"), None),
        });
    }

    fn side_bar(&mut self, ui: &mut Ui) {
        use theme::icon;
        let collapsed = self.settings.nav_collapsed;
        ui.add_space(10.0);
        // Brand and the collapse button.
        ui.horizontal(|ui| {
            ui.add_space(if collapsed { 8.0 } else { 12.0 });
            if !collapsed {
                let (mark, color) = theme::brand_icon();
                ui.label(RichText::new(mark).size(22.0).color(color));
                ui.label(RichText::new("PC Info").size(18.0).strong().color(theme::p().text));
                ui.label(RichText::new(env!("CARGO_PKG_VERSION")).small().color(theme::p().weak));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(6.0);
                let tip = if collapsed { "Show the menu names" } else { "Icons only" };
                if ui.add(egui::Button::new(RichText::new(icon::SIDEBAR_SIMPLE).size(18.0)).frame(false)).on_hover_text(tip).clicked() {
                    self.settings.nav_collapsed = !collapsed;
                    settings_write(&self.settings);
                }
            });
        });
        ui.add_space(8.0);
        egui::ScrollArea::vertical().id_salt("nav").auto_shrink([false, false]).max_height(ui.available_height() - 86.0).show(ui, |ui| {
            for (group, tabs) in NAV {
                if collapsed {
                    ui.add_space(6.0);
                    ui.separator();
                } else {
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.add_space(14.0);
                        ui.label(RichText::new(group).size(10.5).strong().color(theme::p().weak));
                    });
                }
                for &t in tabs {
                    if nav_item(ui, tab_icon(t), tab_name(t), self.tab == t, collapsed).clicked() {
                        self.tab = t;
                        self.focus = None;
                    }
                    // Like HWiNFO: the open tab lists its devices / parts; one click shows only that one.
                    if self.tab == t && !collapsed {
                        let titles: Vec<String> = self.loader(t).and_then(|l| l.get()).map(|(secs, _)| secs.iter().map(|s| s.title.clone()).collect()).unwrap_or_default();
                        if titles.len() > 1 || matches!(t, Tab::Gpu | Tab::Display | Tab::Storage) {
                            for title in titles.into_iter().take(16) {
                                let on = self.focus.as_ref().is_some_and(|f| f.0 == t && f.1 == title);
                                if sub_item(ui, &title, on).clicked() {
                                    self.focus = if on { None } else { Some((t, title)) };
                                }
                            }
                        }
                    }
                }
            }
        });
        // Bottom: the overlay switch and Settings.
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            ui.add_space(8.0);
            if nav_item(ui, icon::GEAR_SIX, "Settings", self.tab == Tab::Settings, collapsed).clicked() {
                self.tab = Tab::Settings;
            }
            let on = crate::overlay::is_on();
            let label = if on { "Overlay on" } else { "Overlay off" };
            let r = nav_item(ui, icon::GAME_CONTROLLER, label, on, collapsed).on_hover_text(format!(
                "The game overlay: frame rate, 1 % low, frame times, GPU, CPU and RAM over games ({}). Its options are in Settings.",
                self.settings.overlay_hotkey
            ));
            if r.clicked() {
                crate::overlay::switch(!on);
            }
            ui.separator();
        });
    }

    /// Every option of the app, in cards (moved out of the side panel).
    fn start_update_check(&mut self, ctx: &egui::Context) {
        *self.update.lock().unwrap_or_else(|e| e.into_inner()) = Update::Checking;
        self.settings.update_last = chrono::Utc::now().timestamp();
        settings_write(&self.settings);
        let (slot, ctx) = (self.update.clone(), ctx.clone());
        std::thread::spawn(move || {
            let v = match crate::update::check() {
                Ok(Some(r)) => Update::Available(r),
                Ok(None) => Update::UpToDate,
                Err(e) => Update::Failed(e),
            };
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = v;
            ctx.request_repaint();
        });
    }

    fn settings_page(&mut self, ui: &mut Ui) {
        use theme::icon;
        smooth::vertical(ui, "settings-page", false, |ui| {
            ui.add_space(4.0);
            ui.heading(format!("{} Settings", icon::GEAR_SIX));
            ui.add_space(8.0);
            theme::card(ui, |ui| {
                ui.label(RichText::new(format!("{} Appearance", icon::PALETTE)).strong().size(16.0));
                ui.add_space(4.0);
                let mut changed = false;
                ui.horizontal(|ui| {
                    ui.label("Theme");
                    for (key, label) in theme::THEMES {
                        if ui.selectable_label(self.settings.theme == key, label).clicked() && self.settings.theme != key {
                            self.settings.theme = key.to_string();
                            changed = true;
                        }
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Background picture");
                    if self.settings.background.is_empty() {
                        ui.label(RichText::new("none").weak());
                    } else {
                        let name = std::path::Path::new(&self.settings.background).file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
                        ui.label(name).on_hover_text(&self.settings.background);
                    }
                    if ui.button(format!("{} Choose…", icon::IMAGE)).clicked()
                        && let Some(path) = theme::pick_picture()
                    {
                        self.settings.background = path;
                        changed = true;
                    }
                    if !self.settings.background.is_empty() && ui.button("Remove").clicked() {
                        self.settings.background.clear();
                        changed = true;
                    }
                });
                if let Some(e) = &self.background.error {
                    ui.label(RichText::new(format!("Could not open the picture: {e}")).small().color(theme::p().warn));
                }
                if !self.settings.background.is_empty() {
                    ui.horizontal(|ui| {
                        ui.label("Picture visibility");
                        let mut show = 1.0 - self.settings.background_dim;
                        if ui.add(egui::Slider::new(&mut show, 0.1..=0.8).show_value(false)).on_hover_text("Lower keeps text easier to read").changed() {
                            self.settings.background_dim = 1.0 - show;
                            changed = true;
                        }
                    });
                }
                ui.label(RichText::new("The picture stays on this PC: PC Info only remembers where it is.").weak().small());
                if changed {
                    self.background.set(ui.ctx(), &self.settings.background, self.settings.background_dim);
                    settings_write(&self.settings);
                }
            });
            ui.add_space(8.0);
            theme::card(ui, |ui| {
                ui.label(RichText::new(format!("{} Updates", icon::ARROW_CIRCLE_UP)).strong().size(16.0));
                ui.add_space(4.0);
                let state = self.update.lock().unwrap_or_else(|e| e.into_inner()).clone();
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!("This is version {}.", env!("CARGO_PKG_VERSION")));
                    let busy = matches!(state, Update::Checking | Update::Installing);
                    if ui.add_enabled(!busy, egui::Button::new(format!("{} Check now", icon::ARROWS_CLOCKWISE))).clicked() {
                        self.start_update_check(ui.ctx());
                    }
                });
                match &state {
                    Update::Idle => {}
                    Update::Checking => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Asking GitHub…");
                        });
                    }
                    Update::UpToDate => {
                        ui.label(RichText::new("You have the newest version.").color(theme::p().good));
                    }
                    Update::Failed(e) => {
                        ui.label(RichText::new(e).color(theme::p().warn));
                    }
                    Update::Installing => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Downloading and checking the new version… PC Info restarts by itself.");
                        });
                    }
                    Update::Available(r) => {
                        ui.label(RichText::new(format!("Version {} is out: {}", r.version, r.name)).color(theme::p().good).strong());
                        if !r.notes.is_empty() {
                            egui::ScrollArea::vertical().id_salt("update-notes").max_height(160.0).show(ui, |ui| {
                                ui.label(RichText::new(r.notes.replace("\r\n", "\n")).small());
                            });
                        }
                        ui.horizontal_wrapped(|ui| {
                            if ui.button(format!("{} Download and install", icon::DOWNLOAD_SIMPLE)).on_hover_text("Downloads pcinfo.exe from the GitHub release, checks its SHA-256 and restarts PC Info").clicked() {
                                *self.update.lock().unwrap_or_else(|e| e.into_inner()) = Update::Installing;
                                let (slot, ctx, r) = (self.update.clone(), ui.ctx().clone(), r.clone());
                                std::thread::spawn(move || {
                                    match crate::update::install(&r) {
                                        Ok(()) if crate::update::restart() => {
                                            crate::tray::QUITTING.store(true, std::sync::atomic::Ordering::Relaxed);
                                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                                        }
                                        Ok(()) => *slot.lock().unwrap_or_else(|e| e.into_inner()) = Update::Failed("Installed: start PC Info again to use the new version.".into()),
                                        Err(e) => *slot.lock().unwrap_or_else(|e| e.into_inner()) = Update::Failed(e),
                                    }
                                    ctx.request_repaint();
                                });
                            }
                            if !r.page.is_empty() && ui.button("Release page").clicked() {
                                crate::collect::gaming::open(&r.page);
                            }
                        });
                    }
                }
                if ui.checkbox(&mut self.settings.update_check, "Check for updates once a day").on_hover_text("Asks GitHub's public release list; nothing about this PC is sent. Installing always waits for your click.").changed() {
                    settings_write(&self.settings);
                }
                if ui.checkbox(&mut self.settings.driver_update_toasts, "Notify about new driver and BIOS updates").on_hover_text("A tray notification when the daily driver / BIOS check (Updates tab) finds something new.").changed() {
                    settings_write(&self.settings);
                }
            });
            ui.add_space(8.0);
            theme::card(ui, |ui| {
                ui.label(RichText::new(format!("{} Startup", icon::POWER)).strong().size(16.0));
                ui.add_space(4.0);
                    if let Some(e) = &self.autostart_error {
                        ui.label(RichText::new(e).small().color(egui::Color32::from_rgb(240, 194, 74)));
                    }
                    let mut auto = self.autostart;
                    if ui
                        .checkbox(&mut auto, "Start with Windows")
                        .on_hover_text(
                            "Starts PC Info hidden in the tray when you log on, with administrator rights and without a UAC prompt                      (a Task Scheduler task named \"PC Info\"). Turning it on needs PC Info to run as administrator.",
                        )
                        .changed()
                    {
                        match crate::autostart::set(auto) {
                            Ok(()) => self.autostart_error = None,
                            Err(e) => self.autostart_error = Some(e),
                        }
                        self.autostart = crate::autostart::is_on();
                    }
                    let tray = ui
                        .checkbox(&mut self.settings.close_to_tray, "Close to tray")
                        .on_hover_text("Closing the window keeps PC Info running in the notification area (USB log, GPU tuning crash protection). Exit from the tray icon's menu.")
                        .changed();
                    let admin = ui
                        .checkbox(&mut self.settings.start_as_admin, "Start as administrator")
                        .on_hover_text("PC Info asks for administrator rights (UAC) when it starts: memory timings, CPU sensors and disk health need them. Declining just starts it without them.")
                        .changed();
                    if tray || admin {
                        settings_write(&self.settings);
                    }
            });
            ui.add_space(8.0);
            theme::card(ui, |ui| {
                ui.label(RichText::new(format!("{} Game overlay", icon::GAME_CONTROLLER)).strong().size(16.0));
                ui.add_space(4.0);
                    let mut on = crate::overlay::is_on();
                    let r = ui.checkbox(&mut on, format!("Game overlay ({})", self.settings.overlay_hotkey)).on_hover_text(
                        "A small panel over games: frame rate, 1 % low, frame time chart, GPU, CPU and RAM. Clicks pass through it. \
                         Visible over borderless and windowed games, not over exclusive fullscreen.",
                    );
                    if r.changed() {
                        crate::overlay::switch(on);
                    }
                    if let Some(e) = crate::overlay::error() {
                        ui.label(RichText::new(e).small().weak());
                    }
                    // Where the panel sits: a corner, or where it was dragged; and its size.
                    if let Some(p) = crate::overlay::take_moved() {
                        self.settings.overlay_pos = Some(p);
                        settings_write(&self.settings);
                    }
                    let mut changed = false;
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Place").small());
                        const PLACES: [&str; 4] = ["Top left", "Top right", "Bottom left", "Bottom right"];
                        let now = if self.settings.overlay_pos.is_some() { "Dragged" } else { PLACES[self.settings.overlay_corner.min(3) as usize] };
                        egui::ComboBox::from_id_salt("overlay-place").width(74.0).selected_text(now).show_ui(ui, |ui| {
                            for (i, p) in PLACES.iter().enumerate() {
                                if ui.selectable_label(self.settings.overlay_pos.is_none() && self.settings.overlay_corner == i as u8, *p).clicked() {
                                    self.settings.overlay_corner = i as u8;
                                    self.settings.overlay_pos = None;
                                    changed = true;
                                }
                            }
                        });
                        let moving = crate::overlay::moving();
                        if ui
                            .small_button(if moving { "Done" } else { "Move" })
                            .on_hover_text("Shows the overlay and lets you drag it anywhere with the mouse; press Done when it is where you want it.")
                            .clicked()
                        {
                            crate::overlay::set_moving(!moving);
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Size").small());
                        egui::ComboBox::from_id_salt("overlay-size").width(70.0).selected_text(format!("{:.0} %", self.settings.overlay_scale * 100.0)).show_ui(ui, |ui| {
                            for k in [0.75f32, 1.0, 1.25, 1.5, 2.0] {
                                if ui.selectable_label((self.settings.overlay_scale - k).abs() < 0.01, format!("{:.0} %", k * 100.0)).clicked() {
                                    self.settings.overlay_scale = k;
                                    changed = true;
                                }
                            }
                        });
                    });
                    if changed {
                        crate::overlay::set_layout(self.settings.overlay_corner, self.settings.overlay_pos, self.settings.overlay_scale, theme::p().accent);
                        settings_write(&self.settings);
                    }
                    let mut hk = self.settings.overlay_hotkey.clone();
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Hotkey").small());
                        egui::ComboBox::from_id_salt("overlay-hotkey").selected_text(hk.clone()).show_ui(ui, |ui| {
                            for h in pcinfo_overlay::window::HOTKEYS {
                                ui.selectable_value(&mut hk, h.to_string(), h);
                            }
                        });
                    });
                    if hk != self.settings.overlay_hotkey {
                        self.settings.overlay_hotkey = hk;
                        crate::overlay::set_hotkey(&self.settings.overlay_hotkey);
                        settings_write(&self.settings);
                    }
                    let mut ms = self.settings.overlay_refresh_ms;
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Refresh").small());
                        egui::ComboBox::from_id_salt("overlay-refresh").selected_text(format!("{ms} ms")).show_ui(ui, |ui| {
                            for v in OVERLAY_REFRESH {
                                ui.selectable_value(&mut ms, v, format!("{v} ms"));
                            }
                        });
                    });
                    if ms != self.settings.overlay_refresh_ms {
                        self.settings.overlay_refresh_ms = ms;
                        crate::overlay::set_refresh_ms(ms);
                        settings_write(&self.settings);
                    }
                    if !crate::overlay::hotkey_ok() {
                        ui.label(RichText::new("This hotkey is taken by another program: choose another.").small().color(egui::Color32::from_rgb(240, 194, 74)));
                    }
                ui.add_space(6.0);
                theme::collapsing(ui, "Lines on the panel", "overlay-lines", false, |ui| {
                    let mut l = self.settings.overlay_lines.clone().complete();
                    let before = l.clone();
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Graph").small());
                        for (m, name) in crate::overlay::GRAPH_MODES {
                            ui.selectable_value(&mut l.graph, m, name);
                        }
                    });
                    if l.graph != crate::overlay::GraphMode::Off {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Size").small());
                            for (i, name) in crate::overlay::GRAPH_SIZES.iter().enumerate() {
                                ui.selectable_value(&mut l.graph_size, i as u8, *name);
                            }
                            ui.add_space(12.0);
                            ui.label(RichText::new("Window").small());
                            for secs in crate::overlay::GRAPH_SECS {
                                ui.selectable_value(&mut l.graph_secs, secs, format!("{secs} s"));
                            }
                        });
                        ui.label(RichText::new("Red: stutters (frames over twice the usual). Dotted line: the monitor's refresh rate.").small().weak());
                    }
                    let n = l.order.len();
                    let mut swap = None;
                    egui::Grid::new("overlay-lines-grid").num_columns(3).spacing([10.0, 4.0]).show(ui, |ui| {
                        for i in 0..n {
                            let key = l.order[i].0.clone();
                            let label = crate::overlay::LINE_KEYS.iter().find(|(k, _)| *k == key).map_or(key.as_str(), |(_, v)| *v).to_string();
                            ui.horizontal(|ui| {
                                if ui.add_enabled(i > 0, egui::Button::new(icon::ARROW_UP).small()).on_hover_text("Move up").clicked() {
                                    swap = Some((i, i - 1));
                                }
                                if ui.add_enabled(i + 1 < n, egui::Button::new(icon::ARROW_DOWN).small()).on_hover_text("Move down").clicked() {
                                    swap = Some((i, i + 1));
                                }
                            });
                            ui.checkbox(&mut l.order[i].1, label);
                            ui.horizontal(|ui| {
                                let parts: Option<(&[&str], &mut [bool])> = match key.as_str() {
                                    "gpu" => Some((&crate::overlay::GPU_PARTS, &mut l.gpu[..])),
                                    "cpu" => Some((&crate::overlay::CPU_PARTS, &mut l.cpu[..])),
                                    _ => None,
                                };
                                if let Some((names, on)) = parts {
                                    for (name, v) in names.iter().zip(on.iter_mut()) {
                                        ui.checkbox(v, RichText::new(*name).small());
                                    }
                                }
                            });
                            ui.end_row();
                        }
                    });
                    if let Some((a, b)) = swap {
                        l.order.swap(a, b);
                    }
                    if ui.small_button("Reset to default").clicked() {
                        l = Default::default();
                    }
                    if l != before {
                        crate::overlay::set_lines(l.clone());
                        self.settings.overlay_lines = l;
                        settings_write(&self.settings);
                    }
                });
            });
            ui.add_space(8.0);
            theme::card(ui, |ui| {
                ui.label(RichText::new(format!("{} Game sessions", icon::CHART_LINE)).strong().size(16.0));
                ui.add_space(4.0);
                    let mut rec = self.settings.record_sessions;
                    if ui
                        .checkbox(&mut rec, "Record game sessions")
                        .on_hover_text("Saves average FPS, 1 % low and temperatures of every game you play for a minute or more, also with the overlay hidden. The list is in Benchmarks › Game sessions.")
                        .changed()
                    {
                        self.settings.record_sessions = rec;
                        crate::fps_log::set_recording(rec);
                        settings_write(&self.settings);
                    }
            });
        });
    }

    fn info_tab(&mut self, ui: &mut Ui, tab: Tab) {
        // A USB device came or went: read the tree again (quietly, old data stays meanwhile).
        let g = crate::usb_log::generation();
        if tab == Tab::Usb && g != self.usb_gen {
            self.usb_gen = g;
            if let Some(l) = self.loader(Tab::Usb) {
                let ctx = ui.ctx().clone();
                l.reload(move || ctx.request_repaint());
            }
        }
        let Some(loader) = self.loader(tab) else { return };
        let id = format!("{tab:?}");
        match loader.get() {
            None => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Collecting…");
                });
            }
            Some((sections, secs)) => {
                // A device picked in the menu: only its section, with a way back.
                let sections = match self.focus.clone().filter(|f| f.0 == tab) {
                    Some((_, title)) if sections.iter().any(|s| s.title == title) => {
                        let mut all = false;
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(format!("{} {}", tab_name(tab), theme::icon::CARET_RIGHT)).color(theme::p().weak));
                            ui.label(RichText::new(&title).strong());
                            if ui.small_button("Show all").clicked() {
                                all = true;
                            }
                        });
                        ui.add_space(4.0);
                        if all {
                            self.focus = None;
                            sections
                        } else {
                            std::sync::Arc::new(sections.iter().filter(|s| s.title == title).cloned().collect())
                        }
                    }
                    _ => sections,
                };
                // The USB connect/disconnect log goes on top of the Peripherals tab.
                let sections = if tab == Tab::Usb {
                    let mut v = vec![usb_log_section()];
                    v.extend(sections.iter().cloned());
                    std::sync::Arc::new(v)
                } else {
                    sections
                };
                let mark = self.mark(ui, tab);
                smooth::vertical(ui, &id, false, |ui| {
                    if tab == Tab::Overview && self.focus.is_none() {
                        self.checkup(ui);
                        self.gaming_setup(ui);
                    }
                    let (sensors, display_ui, admin) = (&self.sensors, &mut self.display_ui, self.admin);
                    let mut restart = false;
                    sections::show_sections_ext(ui, &sections, &id, mark.as_ref(), |ui, s| {
                        if tab == Tab::Cpu && s.title == "Temperatures, voltages, power limits" {
                            restart |= live::cpu_sensors(ui, sensors, admin);
                        }
                        if tab == Tab::Gpu {
                            live::gpu_metrics(ui, sensors, &s.title);
                        }
                        // DDC/CI controls under each monitor, found through its Windows display name.
                        if tab == Tab::Display
                            && let Some(r) = s.rows.iter().find(|r| r.key == display_info::OUTPUT_KEY)
                        {
                            let gdi = r.value.split(' ').next().unwrap_or_default();
                            display_ui.panel(ui, gdi, &s.title);
                        }
                    });
                    if restart && win::relaunch_as_admin(false) {
                        crate::tray::QUITTING.store(true, std::sync::atomic::Ordering::Relaxed);
                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    if tab == Tab::Cpu {
                        live::cpu_cores(ui, &self.sensors, &self.topo);
                    }
                    ui.add_space(6.0);
                    ui.label(RichText::new(format!("Collected in {secs:.1} s")).weak().small());
                });
            }
        }
    }

    /// Every warning and problem the information tabs found, problems first, and how many
    /// tabs are still loading.
    fn checkup_items(&self) -> (Vec<(Tab, &'static str, String, crate::model::Row)>, usize) {
        fn walk<'a>(s: &'a Section, path: &mut Vec<&'a str>, out: &mut Vec<(String, &'a crate::model::Row)>) {
            path.push(&s.title);
            for r in s.rows.iter().filter(|r| matches!(r.level, crate::model::Level::Warn | crate::model::Level::Bad)) {
                out.push((path.join(" › "), r));
            }
            for c in &s.children {
                walk(c, path, out);
            }
            path.pop();
        }
        let mut items: Vec<(Tab, &'static str, String, crate::model::Row)> = Vec::new();
        let mut loading = 0;
        for (tab, name) in TABS {
            let Some(loader) = self.loader(tab) else { continue };
            let Some((sections, _)) = loader.get() else {
                loading += 1;
                continue;
            };
            let mut found = Vec::new();
            for s in sections.iter() {
                walk(s, &mut Vec::new(), &mut found);
            }
            for (path, r) in found {
                if !items.iter().any(|i| i.3.key == r.key && i.3.value == r.value) {
                    items.push((tab, name, path, r.clone()));
                }
            }
        }
        // Driver and BIOS updates (not from a loader): yellow, a critical BIOS red.
        for (component, value, critical) in updates::checkup_items() {
            let level = if critical { crate::model::Level::Bad } else { crate::model::Level::Warn };
            let row = crate::model::Row { key: component, value, hint: Some("Found by the update check: the Updates tab links to the download page.".into()), level };
            items.push((Tab::Updates, "Updates", "Driver and BIOS updates".into(), row));
        }
        items.sort_by_key(|i| i.3.level != crate::model::Level::Bad);
        (items, loading)
    }

    /// The checkup list on the Overview; each line links to its tab.
    fn checkup(&mut self, ui: &mut Ui) {
        let (items, loading) = self.checkup_items();
        let bad = items.iter().filter(|i| i.3.level == crate::model::Level::Bad).count();
        let title = match (items.len(), loading) {
            (0, 0) => "Checkup: nothing to fix found".to_string(),
            (0, _) => "Checkup: still collecting…".to_string(),
            (n, _) => format!("Checkup: {n} thing{} to look at{}", if n == 1 { "" } else { "s" }, if bad > 0 { format!(" ({bad} problem{})", if bad == 1 { "" } else { "s" }) } else { String::new() }),
        };
        let color = if bad > 0 {
            theme::p().bad
        } else if items.is_empty() {
            theme::p().good
        } else {
            ui.visuals().warn_fg_color
        };
        let mut go = None;
        egui::Frame::new().fill(ui.visuals().faint_bg_color).inner_margin(10.0).corner_radius(6.0).show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::CollapsingHeader::new(RichText::new(title).strong().color(color)).id_salt(("checkup", bad > 0)).default_open(bad > 0).show(ui, |ui| {
                ui.label(RichText::new("Everything the other tabs marked yellow or red, in one place. Click a tab name to see it in context.").weak().small());
                ui.add_space(4.0);
                for (tab, name, path, r) in &items {
                    let c = if r.level == crate::model::Level::Bad { theme::p().bad } else { ui.visuals().warn_fg_color };
                    ui.horizontal_wrapped(|ui| {
                        ui.colored_label(c, if r.level == crate::model::Level::Bad { "●" } else { "▲" });
                        if ui.link(*name).on_hover_text(path).clicked() {
                            go = Some(*tab);
                        }
                        ui.label(RichText::new(format!("{}:", r.key)).strong());
                        ui.colored_label(c, &r.value);
                    });
                    if let Some(h) = &r.hint {
                        ui.indent(("checkup-hint", &r.key), |ui| {
                            ui.label(RichText::new(h).weak().small());
                        });
                    }
                }
            });
        });
        ui.add_space(8.0);
        if let Some(t) = go {
            self.tab = t;
        }
    }

    /// The start page: the board in the middle, the live cards beside it.
    fn home_tab(&mut self, ui: &mut Ui) {
        if self.home.histories_due() {
            let ctx = ui.ctx().clone();
            if let Some(l) = self.loader(Tab::Crash) {
                l.reload(move || ctx.request_repaint());
            }
            self.games_ui.load(ui.ctx());
        }
        let overview = self.loader(Tab::Overview).and_then(|l| l.get()).map(|(s, _)| s);
        let row = |t: &str, k: &str| overview.as_ref()?.iter().find(|s| s.title == t)?.rows.iter().find(|r| r.key == k).map(|r| r.value.clone());
        let names = dashboard::Names {
            cpu: row("CPU", "Name").unwrap_or_default().replace(" Processor", "").replace(" 8-Core", "").replace(" 6-Core", "").replace(" 12-Core", "").replace(" 16-Core", ""),
            ram: row("Memory", "Installed").unwrap_or_default(),
            ram_speed: row("Memory", "Speed"),
        };
        let (items, loading) = self.checkup_items();
        let bad = items.iter().filter(|i| i.3.level == crate::model::Level::Bad).count();
        let checkup = home::Checkup { bad, warn: items.len() - bad, loading: loading > 0 };
        let (snap, now) = {
            let st = self.sensors.lock().unwrap();
            (st.snapshot.clone(), st.last_sample)
        };
        let notes: Vec<home_side::Note> = items.into_iter().map(|(tab, tab_name, _, row)| home_side::Note { tab, tab_name, row }).collect();
        let side = home_side::Side { notes: &notes, checkup, game: self.games_ui.last_played(ui.ctx()) };
        match self.home.show(ui, &self.board, &snap, now, &names, &side) {
            Some(home::Go::Overview) => self.open(Tab::Overview),
            Some(home::Go::Part(p)) => self.open(match p {
                dashboard::Part::Cpu => Tab::Cpu,
                dashboard::Part::Gpu => Tab::Gpu,
                dashboard::Part::Memory => Tab::Memory,
                dashboard::Part::Storage => Tab::Storage,
            }),
            Some(home::Go::Device(d)) => self.open_device(d),
            Some(home::Go::Tab(t)) => self.open(t),
            Some(home::Go::Game(g)) => {
                self.games_ui.open(g);
                self.open(Tab::Games);
            }
            None => {}
        }
    }

    fn open(&mut self, tab: Tab) {
        self.tab = tab;
        self.focus = None;
        self.focus_device = None;
        self.marked = None;
    }

    /// Opens the tab that describes a device and points at it there.
    fn open_device(&mut self, d: DeviceId) {
        self.open(device_tab(&d));
        if let DeviceId::Fan(n) = d {
            self.sensors_ui.reveal(format!("board.fan{n}"));
        } else {
            self.focus_device = Some(d);
        }
    }

    /// The outline for the device this tab was opened for, while it lasts.
    fn mark(&mut self, ui: &Ui, tab: Tab) -> Option<sections::Mark> {
        let now = ui.input(|i| i.time);
        if let Some(d) = self.focus_device.take() {
            self.marked = Some((d, now, 0));
        }
        let (d, since, frames) = self.marked.as_mut()?;
        let strength = mark_strength(now - *since);
        if device_tab(d) != tab || strength <= 0.0 {
            self.marked = None;
            return None;
        }
        // Grids settle their column widths in the first frames, so the place is found again.
        let scroll = *frames < 4;
        *frames = frames.saturating_add(1);
        let m = sections::Mark { target: device_target(d), strength, scroll };
        ui.ctx().request_repaint();
        Some(m)
    }

    /// Windows settings that matter for games, with a button to the page where each is set,
    /// plus EXPO and the monitor's refresh rate from the collected tabs.
    fn gaming_setup(&mut self, ui: &mut Ui) {
        use crate::collect::gaming::Check;
        let mut list: Vec<Check> = match self.gaming.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            Some(l) => l,
            None => return,
        };
        let row = |s: &Section, k: &str| s.rows.iter().find(|r| r.key == k).cloned();
        if let Some((o, _)) = self.loader(Tab::Overview).and_then(|l| l.get())
            && let Some(m) = o.iter().find(|s| s.title == "Memory")
        {
            let num = |k: &str| row(m, k).and_then(|r| r.value.split_whitespace().next()?.parse::<u32>().ok());
            if let (Some(now), Some(jedec)) = (num("Speed"), num("JEDEC default speed")) {
                list.push(Check {
                    name: "Memory profile (EXPO / XMP)",
                    state: if now > jedec { format!("On: {now} MT/s") } else { format!("Off: {now} MT/s (the modules' standard speed)") },
                    good: Some(now > jedec),
                    hint: "The memory's rated speed is a profile turned on in the BIOS (AMD EXPO, Intel XMP); without it the RAM runs at the slower JEDEC standard speed and games lose FPS, X3D CPUs less so.".into(),
                    open: None,
                });
            }
        }
        if let Some((d, _)) = self.loader(Tab::Display).and_then(|l| l.get()) {
            for s in d.iter() {
                if let Some(r) = row(s, "Refresh rate") {
                    let low = r.level == crate::model::Level::Warn;
                    list.push(Check {
                        name: "Monitor refresh rate",
                        state: format!("{}: {}", s.title, r.value),
                        good: Some(!low),
                        hint: r.hint.clone().unwrap_or_else(|| "The monitor runs at its highest refresh rate.".into()),
                        open: Some(("Open Advanced display", "ms-settings:display-advanced")),
                    });
                }
            }
        }
        let bad = list.iter().filter(|c| c.good == Some(false)).count();
        let title = if bad == 0 { "Gaming setup: all set".to_string() } else { format!("Gaming setup: {bad} setting{} worth changing", if bad == 1 { "" } else { "s" }) };
        let color = if bad == 0 { theme::p().good } else { ui.visuals().warn_fg_color };
        let mut reload = false;
        egui::Frame::new().fill(ui.visuals().faint_bg_color).inner_margin(10.0).corner_radius(6.0).show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::CollapsingHeader::new(RichText::new(title).strong().color(color)).id_salt(("gaming-setup", bad > 0)).default_open(bad > 0).show(ui, |ui| {
                ui.label(RichText::new("Windows settings that change how games run. \"Open\" takes you to the page where the setting is; PC Info changes nothing itself.").weak().small());
                ui.add_space(4.0);
                egui::Grid::new("gaming-grid").num_columns(4).spacing([12.0, 6.0]).show(ui, |ui| {
                    for c in &list {
                        let (mark, col) = match c.good {
                            Some(true) => ("●", theme::p().good),
                            Some(false) => ("▲", ui.visuals().warn_fg_color),
                            None => ("○", ui.visuals().weak_text_color()),
                        };
                        ui.colored_label(col, mark);
                        ui.label(RichText::new(c.name).strong()).on_hover_text(&c.hint);
                        ui.label(&c.state).on_hover_text(&c.hint);
                        match c.open {
                            Some((label, target)) => {
                                if ui.small_button(label).clicked() {
                                    if target == crate::collect::gaming::CLEAR_SHADERS {
                                        self.shader_clear = ShaderClear::Confirm;
                                    } else {
                                        crate::collect::gaming::open(target);
                                    }
                                }
                            }
                            None if c.good == Some(false) => {
                                ui.label(RichText::new("in the BIOS").weak().small());
                            }
                            None => {
                                ui.label("");
                            }
                        }
                        ui.end_row();
                    }
                });
                ui.add_space(2.0);
                match &self.shader_clear {
                    ShaderClear::Confirm => {
                        egui::Frame::new().fill(theme::p().card_hi).corner_radius(6.0).inner_margin(8.0).show(ui, |ui| {
                            ui.label(RichText::new("Delete the shader caches? Close your games first. Each game builds its cache again on its next start, which takes a little longer once.").color(theme::p().warn));
                            ui.horizontal(|ui| {
                                if ui.button("Delete caches").clicked() {
                                    let slot = std::sync::Arc::new(std::sync::Mutex::new(None));
                                    let (s2, ctx) = (slot.clone(), ui.ctx().clone());
                                    std::thread::spawn(move || {
                                        let (freed, skipped) = crate::collect::shadercache::clear();
                                        let msg = if skipped > 0 {
                                            format!("Freed {}. {skipped} files were in use (a running game or the driver) and stay.", crate::collect::shadercache::gb(freed))
                                        } else {
                                            format!("Freed {}.", crate::collect::shadercache::gb(freed))
                                        };
                                        *s2.lock().unwrap_or_else(|e| e.into_inner()) = Some(msg);
                                        ctx.request_repaint();
                                    });
                                    self.shader_clear = ShaderClear::Done(slot);
                                }
                                if ui.button("Cancel").clicked() {
                                    self.shader_clear = ShaderClear::Idle;
                                }
                            });
                        });
                    }
                    ShaderClear::Done(slot) => {
                        match slot.lock().unwrap_or_else(|e| e.into_inner()).clone() {
                            Some(msg) => {
                                ui.label(RichText::new(msg).color(theme::p().good));
                            }
                            None => {
                                ui.horizontal(|ui| {
                                    ui.spinner();
                                    ui.label("Deleting shader caches…");
                                });
                            }
                        }
                    }
                    _ => {}
                }
                if ui.small_button("Check again").on_hover_text("After changing a setting").clicked() {
                    reload = true;
                    if matches!(self.shader_clear, ShaderClear::Done(_)) {
                        self.shader_clear = ShaderClear::Idle;
                    }
                }
            });
        });
        ui.add_space(8.0);
        if reload {
            load_gaming(&self.gaming, ui.ctx().clone());
        }
    }

    /// With a search query, show matches from every tab at once.
    fn search_all(&mut self, ui: &mut Ui) {
        let q = self.search.trim().to_lowercase();
        smooth::vertical(ui, "search", false, |ui| {
            let mut any = false;
            for (tab, name) in TABS {
                let Some(loader) = self.loader(tab) else { continue };
                let Some((sections, _)) = loader.get() else { continue };
                let hits: Vec<Section> = sections.iter().filter_map(|s| s.filtered(&q)).collect();
                if hits.is_empty() {
                    continue;
                }
                any = true;
                ui.add_space(8.0);
                if ui.link(RichText::new(format!("{name} ›")).size(18.0)).clicked() {
                    self.tab = tab;
                    self.search.clear();
                }
                sections::show_sections(ui, &hits, &format!("search/{name}"));
            }
            let st = self.sensors.lock().unwrap();
            let sensor_hits: Vec<String> = st
                .sensors
                .iter()
                .filter(|s| s.name.to_lowercase().contains(&q) || s.group.to_lowercase().contains(&q))
                .map(|s| format!("{} — {}: {}", s.group, s.name, s.unit.format(s.value)))
                .collect();
            drop(st);
            if !sensor_hits.is_empty() {
                any = true;
                ui.add_space(8.0);
                if ui.link(RichText::new("Sensors ›").size(18.0)).clicked() {
                    self.tab = Tab::Sensors;
                }
                for h in sensor_hits {
                    ui.label(h);
                }
            }
            if !any {
                ui.label("Nothing matches the search.");
            }
        });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        let started = std::time::Instant::now();
        static FIRST: std::sync::Once = std::sync::Once::new();
        FIRST.call_once(|| {
            crate::crash::step("first frame");
            // `PCINFO_CRASH_TEST=panic|native`: check that a crash is logged and reported.
            match std::env::var("PCINFO_CRASH_TEST").as_deref() {
                Ok("panic") => panic!("crash test requested with PCINFO_CRASH_TEST=panic"),
                Ok("native") => unsafe { std::ptr::null_mut::<u32>().write_volatile(1) },
                _ => {}
            }
        });
        // `PCINFO_CRASH_TEST=gpu-lost`: after 5 s act as if the graphics driver went away.
        if ui.input(|i| i.time) > 5.0 && std::env::var("PCINFO_CRASH_TEST").as_deref() == Ok("gpu-lost") {
            crate::crash::gpu_lost("Unknown: crash test".into());
            panic!("Failed to create staging buffer for index data (crash test PCINFO_CRASH_TEST=gpu-lost)");
        }
        self.draw(ui);
        static DRAWN: std::sync::Once = std::sync::Once::new();
        DRAWN.call_once(|| crate::crash::step("first frame drawn"));
        if let Some(p) = &mut self.profile {
            let label = format!("{:?}", self.tab);
            let gap = {
                let st = self.sensors.lock().unwrap();
                st.snapshot.iter().find(|s| s.id == "cpu.load").map_or(0.0, |s| {
                    let h: Vec<f64> = s.history.iter().map(|v| v[0]).filter(|t| st.last_sample - t < 4.0).collect();
                    h.windows(2).map(|w| w[1] - w[0]).fold(0.0, f64::max)
                })
            };
            p.frame(ui.ctx(), started.elapsed().as_secs_f32() * 1000.0, frame.info().cpu_usage, &label, gap);
        }
    }
}

impl App {
    fn draw(&mut self, ui: &mut Ui) {
        let look = (self.settings.theme.clone(), self.background.active());
        if look != self.applied_look {
            theme::apply(ui.ctx(), &look.0, look.1);
            self.applied_look = look;
            // The overlay takes the theme's accent too.
            crate::overlay::set_layout(self.settings.overlay_corner, self.settings.overlay_pos, self.settings.overlay_scale, theme::p().accent);
        }
        self.background.paint(ui.ctx());
        // Daily update check, a minute after start so it never slows the start.
        if self.settings.update_check
            && matches!(*self.update.lock().unwrap_or_else(|e| e.into_inner()), Update::Idle)
            && ui.input(|i| i.time) > 60.0
            && chrono::Utc::now().timestamp() - self.settings.update_last > 24 * 3600
            && std::env::var_os("PCINFO_RELAUNCHED").is_none()
        {
            self.start_update_check(ui.ctx());
        }
        self.display_ui.tick(ui.ctx());
        if self.hide_in > 0 {
            self.hide_in -= 1;
            if self.hide_in == 0 {
                crate::tray::hide_at_start();
            } else {
                ui.ctx().request_repaint();
            }
        }
        // Close button: hide to the tray when asked to (unless Exit was chosen in the tray menu).
        if ui.ctx().input(|i| i.viewport().close_requested()) {
            if self.settings.close_to_tray && !crate::tray::QUITTING.load(std::sync::atomic::Ordering::Relaxed) {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::CancelClose);
                crate::tray::hide_main();
            } else {
                crate::tray::stop();
            }
        }
        egui::Panel::top("top").show(ui, |ui| {
            ui.add_space(4.0);
            self.top_bar(ui);
            ui.add_space(2.0);
        });
        let w = if self.settings.nav_collapsed { 58.0 } else { 204.0 };
        egui::Panel::left("tabs").resizable(false).exact_size(w).frame(egui::Frame::new().fill(theme::p().side)).show(ui, |ui| self.side_bar(ui));
        egui::CentralPanel::default().show(ui, |ui| {
            let searching = !self.search.trim().is_empty();
            self.processes_ui.set_active(self.tab == Tab::Processes);
            match self.tab {
                Tab::Processes => {
                    let q = self.search.trim().to_lowercase();
                    self.processes_ui.show(ui, &q);
                }
                Tab::Sensors => {
                    let q = self.search.trim().to_lowercase();
                    self.sensors_ui.show(ui, &self.sensors, &q, &self.topo);
                }
                Tab::Games => {
                    let q = self.search.trim().to_lowercase();
                    self.games_ui.show(ui, &q);
                }
                Tab::Bench => {
                    let busy = self.stress_ui.running();
                    self.bench_ui.show(ui, busy);
                }
                Tab::Stress => {
                    if self.stress_ui.show(ui, &self.sensors, &self.topo) {
                        self.tab = Tab::Tuning;
                    }
                }
                Tab::Settings => self.settings_page(ui),
                // Hidden in the tray: nobody sees it, so nothing is laid out or painted.
                Tab::Home if crate::tray::main_hidden() => {}
                Tab::Updates => updates::show(ui),
                _ if searching => self.search_all(ui),
                Tab::Tuning => self.tuning_ui.show(ui, &self.sensors),
                Tab::Home => self.home_tab(ui),
                t => self.info_tab(ui, t),
            }
        });
    }
}

/// The outline stays for two seconds, then fades.
fn mark_strength(age: f64) -> f32 {
    (1.0 - (age - 2.0) / 0.8).clamp(0.0, 1.0) as f32
}

/// The tab that describes a device.
fn device_tab(d: &DeviceId) -> Tab {
    match d {
        DeviceId::Cpu => Tab::Cpu,
        DeviceId::Chipset => Tab::Board,
        DeviceId::Gpu(_) => Tab::Gpu,
        DeviceId::Drive(_) => Tab::Storage,
        DeviceId::Dimm(_) => Tab::Memory,
        DeviceId::Usb { .. } => Tab::Usb,
        DeviceId::Monitor(_) => Tab::Display,
        DeviceId::Fan(_) => Tab::Sensors,
        DeviceId::Pci { .. } => Tab::Pcie,
    }
}

/// Where in its tab a device is.
fn device_target(d: &DeviceId) -> sections::Target {
    use sections::Target;
    match d {
        DeviceId::Cpu => Target::Section("Processor".into()),
        DeviceId::Chipset => Target::Row { section: "Motherboard".into(), key: "Chipset".into() },
        DeviceId::Gpu(n) | DeviceId::Monitor(n) => Target::Section(n.clone()),
        DeviceId::Drive(n) => Target::Section(format!("Disk {n}:")),
        DeviceId::Dimm(slot) => Target::Line { section: "Modules".into(), cells: vec![slot.clone()] },
        DeviceId::Usb { controller, port, ids } => Target::Line { section: controller.clone(), cells: vec![port.clone(), ids.clone()] },
        DeviceId::Fan(n) => Target::Section(format!("board.fan{n}")),
        DeviceId::Pci { bdf, .. } => Target::Address(bdf.clone()),
    }
}

/// The live USB log as a section (newest first).
fn usb_log_section() -> crate::model::Section {
    use crate::model::{Level, Section, Table};
    let entries = crate::usb_log::entries();
    let mut s = Section::new("Connect / disconnect log");
    let flaky = entries.iter().filter(|e| !e.note.is_empty()).count();
    s.note(format!(
        "USB devices plugged in and out, recorded while PC Info runs (kept between runs). A device that drops out and comes back within {} s is marked.",
        crate::usb_log::FLAKY_SECS
    ));
    if flaky > 0 {
        s.kv_level("Drop-outs", format!("{flaky} in this log"), Level::Warn, Some("A device that disconnects by itself usually has a loose or long cable, a worn port, a passive hub or not enough power from the port. Try another port (on the back of the PC) or cable.".into()));
    }
    if entries.is_empty() {
        s.kv("Events", "None yet: plug or unplug a device to see it here");
        return s;
    }
    let mut t = Table::new(&["When", "Event", "Device", "VID:PID", "Note"]);
    for e in entries.iter().take(200) {
        let level = if e.note.is_empty() { Level::Normal } else { Level::Warn };
        t.row(
            level,
            vec![
                e.time.format("%Y-%m-%d %H:%M:%S").to_string(),
                if e.connected { "Connected" } else { "Disconnected" }.into(),
                e.name.clone(),
                crate::usb_log::vid_pid(&e.id),
                e.note.clone(),
            ],
        );
    }
    s.table = Some(t);
    s
}

/// `%LOCALAPPDATA%\pcinfo\settings.json`. Missing keys take the defaults below.
#[derive(serde::Serialize, serde::Deserialize, Clone)]
pub struct Settings {
    /// The close button hides the window to the tray (Exit is in the tray menu).
    #[serde(default = "yes")]
    pub close_to_tray: bool,
    /// Starting the window asks UAC for administrator rights (timings, CPU sensors, SMART
    /// need them). Declining UAC just starts without them.
    #[serde(default = "yes")]
    pub start_as_admin: bool,
    /// The overlay's hotkey, one of `pcinfo_overlay::window::HOTKEYS`.
    #[serde(default = "default_hotkey")]
    pub overlay_hotkey: String,
    /// How often the overlay refreshes (ms), one of `OVERLAY_REFRESH`.
    #[serde(default = "default_refresh")]
    pub overlay_refresh_ms: u32,
    /// Record game sessions (FPS history) while the overlay is hidden too.
    #[serde(default)]
    pub record_sessions: bool,
    /// Overlay corner: 0 top left, 1 top right, 2 bottom left, 3 bottom right.
    #[serde(default)]
    pub overlay_corner: u8,
    /// A dragged position (shares of the free room), instead of the corner.
    #[serde(default)]
    pub overlay_pos: Option<(f32, f32)>,
    #[serde(default = "default_scale")]
    pub overlay_scale: f32,
    /// The side menu shows icons only.
    #[serde(default)]
    pub nav_collapsed: bool,
    /// "red" or "snow".
    #[serde(default = "default_theme")]
    pub theme: String,
    /// A picture behind the window (a path on this PC), empty for none.
    #[serde(default)]
    pub background: String,
    /// How much the theme colour covers the picture, 0..1.
    #[serde(default = "default_dim")]
    pub background_dim: f32,
    /// Lines of the game overlay and their order.
    #[serde(default)]
    pub overlay_lines: crate::overlay::Lines,
    /// Look for a new release once a day.
    #[serde(default = "yes")]
    pub update_check: bool,
    /// When it last looked (Unix seconds).
    #[serde(default)]
    pub update_last: i64,
    /// A tray notification when the driver / BIOS check finds something new.
    #[serde(default = "yes")]
    pub driver_update_toasts: bool,
    /// The game overlay was on when PC Info last ran: it comes back on at start.
    #[serde(default)]
    pub overlay_on: bool,
}


fn default_theme() -> String {
    "red".into()
}

fn default_dim() -> f32 {
    0.6
}

fn default_scale() -> f32 {
    1.0
}

/// Overlay refresh intervals to choose from (ms).
pub const OVERLAY_REFRESH: [u32; 4] = [100, 250, 500, 1000];

fn default_refresh() -> u32 {
    250
}

fn default_hotkey() -> String {
    pcinfo_overlay::window::HOTKEYS[0].to_string()
}

fn yes() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Settings {
        Settings { close_to_tray: true, start_as_admin: true, overlay_hotkey: default_hotkey(), overlay_refresh_ms: default_refresh(), record_sessions: false, overlay_corner: 0, overlay_pos: None, overlay_scale: 1.0, nav_collapsed: false, theme: default_theme(), background: String::new(), background_dim: default_dim(), overlay_lines: Default::default(), update_check: true, update_last: 0, driver_update_toasts: true, overlay_on: false }
    }
}

fn settings_path() -> Option<std::path::PathBuf> {
    Some(std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("pcinfo").join("settings.json"))
}

pub fn settings_read() -> Settings {
    settings_path().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// Saves the settings. Whether the overlay is on is taken from the overlay itself: its
/// hotkey switches it from another thread, so the App's copy may be behind.
pub(crate) fn settings_write(s: &Settings) {
    if let Some(p) = settings_path() {
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let s = Settings { overlay_on: crate::overlay::is_on(), ..s.clone() };
        let _ = std::fs::write(p, serde_json::to_string_pretty(&s).unwrap_or_default());
    }
}

/// Tray tooltip: CPU load and temperature, GPU temperature, RAM load.
fn tray_tip(snap: &[crate::sensors::Sensor]) -> String {
    let v = |id: &str| snap.iter().find(|s| s.id == id).map(|s| s.value);
    let mut parts = vec!["PC Info".to_string()];
    if let Some(l) = v("cpu.load") {
        let t = v("cpu.temp").map(|t| format!(", {t:.0} \u{b0}C")).unwrap_or_default();
        parts.push(format!("CPU {l:.0} %{t}"));
    }
    if let Some(s) = snap.iter().find(|s| s.id.starts_with("gpu.") && s.id.ends_with(".temp")) {
        parts.push(format!("GPU {:.0} \u{b0}C", s.value));
    }
    if let Some(m) = v("mem.load") {
        parts.push(format!("RAM {m:.0} %"));
    }
    parts.join("\n")
}

#[cfg(test)]
mod tests {
    use crate::sensors::{Sensor, Unit};

    #[test]
    fn tray_tooltip() {
        let snap = [
            Sensor::one("cpu.load", Unit::Percent, 12.4),
            Sensor::one("cpu.temp", Unit::Celsius, 49.0),
            Sensor::one("gpu.AMD Radeon RX 9070 XT.temp", Unit::Celsius, 44.2),
            Sensor::one("mem.load", Unit::Percent, 38.0),
        ];
        let tip = super::tray_tip(&snap);
        assert_eq!(tip, "PC Info\nCPU 12 %, 49 \u{b0}C\nGPU 44 \u{b0}C\nRAM 38 %");
        // The notification-area tooltip holds at most 127 characters.
        assert!(tip.encode_utf16().count() < 128);
        // Missing sensors are left out.
        assert_eq!(super::tray_tip(&[]), "PC Info");
    }
}
