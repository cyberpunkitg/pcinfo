//! Processes tab: live list like Task Manager's Details view, sortable, with a details
//! panel for the selected process. Only rows on screen are drawn, so hundreds of processes
//! cost nothing.

use crate::model::fmt_bytes;
use crate::procs::{self, Proc, Shared};
use egui::{Align2, Color32, FontId, RichText, Sense, Ui, pos2, vec2};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, PartialEq)]
enum Col {
    Name,
    Pid,
    Cpu,
    Memory,
    Disk,
    Threads,
    Handles,
}

const COLS: [(Col, &str, f32); 7] = [
    (Col::Name, "Name", 0.0),
    (Col::Pid, "PID", 70.0),
    (Col::Cpu, "CPU", 70.0),
    (Col::Memory, "Memory", 100.0),
    (Col::Disk, "Disk", 100.0),
    (Col::Threads, "Threads", 70.0),
    (Col::Handles, "Handles", 80.0),
];

const ROW: f32 = 22.0;

/// One line of the list: a process, or all processes of one name when grouped.
#[derive(Clone, Default)]
struct Line {
    name: String,
    pid: u32,
    count: usize,
    cpu: f64,
    memory: u64,
    disk: f64,
    threads: u32,
    handles: u32,
}

pub struct ProcessesUi {
    data: Shared,
    active: Arc<AtomicBool>,
    sort: Col,
    desc: bool,
    grouped: bool,
    /// Selected PID (or name when grouped).
    selected: Option<(u32, String)>,
    paths: HashMap<u32, Option<String>>,
    confirm_end: Option<(u32, String)>,
    message: Option<String>,
}

impl ProcessesUi {
    pub fn new(ctx: &egui::Context) -> Self {
        let active = Arc::new(AtomicBool::new(false));
        let a = active.clone();
        let c = ctx.clone();
        let data = procs::start(std::time::Duration::from_secs(1), move || a.load(Ordering::Relaxed), move || c.request_repaint());
        ProcessesUi { data, active, sort: Col::Cpu, desc: true, grouped: false, selected: None, paths: HashMap::new(), confirm_end: None, message: None }
    }

    /// Called every frame: the sampler runs only while the tab is shown.
    pub fn set_active(&self, on: bool) {
        self.active.store(on, Ordering::Relaxed);
    }

    fn lines(&self, procs: &[Proc], filter: &str) -> Vec<Line> {
        // "System Idle Process" is the time the CPU has nothing to do: at the top of the list
        // it looked like the busiest program. The summary shows it as "CPU free" instead.
        let matches = |p: &Proc| p.pid != 0 && (filter.is_empty() || p.name.to_lowercase().contains(filter) || p.pid.to_string() == filter);
        let mut lines: Vec<Line> = if self.grouped {
            let mut map: HashMap<String, Line> = HashMap::new();
            for p in procs.iter().filter(|p| matches(p)) {
                let l = map.entry(p.name.to_lowercase()).or_insert_with(|| Line { name: p.name.clone(), pid: p.pid, ..Default::default() });
                l.count += 1;
                l.cpu += p.cpu;
                l.memory += p.memory;
                l.disk += p.disk;
                l.threads += p.threads;
                l.handles += p.handles;
            }
            map.into_values().collect()
        } else {
            procs
                .iter()
                .filter(|p| matches(p))
                .map(|p| Line { name: p.name.clone(), pid: p.pid, count: 1, cpu: p.cpu, memory: p.memory, disk: p.disk, threads: p.threads, handles: p.handles })
                .collect()
        };
        let key = self.sort;
        lines.sort_by(|a, b| {
            let o = match key {
                Col::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
                Col::Pid => a.pid.cmp(&b.pid),
                Col::Cpu => a.cpu.total_cmp(&b.cpu),
                Col::Memory => a.memory.cmp(&b.memory),
                Col::Disk => a.disk.total_cmp(&b.disk),
                Col::Threads => a.threads.cmp(&b.threads),
                Col::Handles => a.handles.cmp(&b.handles),
            };
            let o = if self.desc { o.reverse() } else { o };
            o.then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())).then(a.pid.cmp(&b.pid))
        });
        lines
    }

    pub fn show(&mut self, ui: &mut Ui, filter: &str) {
        self.set_active(true);
        let (procs, total) = {
            let s = self.data.lock().unwrap();
            (s.procs.clone(), s.cpu_total)
        };
        if procs.is_empty() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Reading the process list…");
            });
            return;
        }
        // Summary and options.
        ui.horizontal(|ui| {
            let threads: u32 = procs.iter().map(|p| p.threads).sum();
            let handles: u32 = procs.iter().map(|p| p.handles).sum();
            let mem: u64 = procs.iter().map(|p| p.memory).sum();
            for (k, v) in [
                ("Processes", (procs.len() - 1).to_string()),
                ("Threads", threads.to_string()),
                ("Handles", handles.to_string()),
                ("CPU used", format!("{:.0} %", total.round())),
                ("CPU free", format!("{:.0} %", 100.0 - total.round())),
                ("Memory (private)", fmt_bytes(mem)),
            ] {
                ui.vertical(|ui| {
                    ui.label(RichText::new(k).small().weak());
                    ui.label(RichText::new(v).size(17.0).strong());
                });
                ui.add_space(14.0);
            }
            ui.separator();
            ui.checkbox(&mut self.grouped, "Group by name").on_hover_text("One line per program, adding up all its processes (browsers run dozens).");
        });
        if !filter.is_empty() {
            ui.label(RichText::new(format!("Filtered by \"{filter}\" (search box at the top)")).small().weak());
        }
        if let Some(m) = &self.message {
            ui.label(RichText::new(m).color(ui.visuals().warn_fg_color));
        }
        ui.add_space(4.0);
        let lines = self.lines(&procs, filter);

        // Details of the selection, at the bottom.
        let sel_proc = self.selected.as_ref().and_then(|(pid, name)| {
            if self.grouped { procs.iter().find(|p| p.name.eq_ignore_ascii_case(name)) } else { procs.iter().find(|p| p.pid == *pid) }
        });
        if let Some(p) = sel_proc.cloned() {
            egui::Panel::bottom("proc-details").resizable(false).show(ui, |ui| self.details(ui, &p, &procs));
        }

        // Header.
        let w = ui.available_width();
        let fixed: f32 = COLS.iter().map(|c| c.2).sum();
        let name_w = (w - fixed - 12.0).max(160.0);
        let widths: Vec<f32> = COLS.iter().map(|c| if c.0 == Col::Name { name_w } else { c.2 }).collect();
        let (head, _) = ui.allocate_exact_size(vec2(w, ROW), Sense::hover());
        let mut x = head.left();
        for (i, (col, title, _)) in COLS.iter().enumerate() {
            let r = egui::Rect::from_min_size(pos2(x, head.top()), vec2(widths[i], ROW));
            let resp = ui.interact(r, ui.scope_id().with(("proc-head", i)), Sense::click());
            let arrow = if self.sort == *col { if self.desc { " ▼" } else { " ▲" } } else { "" };
            let color = if resp.hovered() { ui.visuals().strong_text_color() } else { ui.visuals().text_color() };
            let (pos, align) = if *col == Col::Name { (r.left_center() + vec2(6.0, 0.0), Align2::LEFT_CENTER) } else { (r.right_center() - vec2(8.0, 0.0), Align2::RIGHT_CENTER) };
            ui.painter().text(pos, align, format!("{title}{arrow}"), FontId::proportional(13.0), color);
            if resp.clicked() {
                if self.sort == *col {
                    self.desc = !self.desc;
                } else {
                    self.sort = *col;
                    self.desc = !matches!(col, Col::Name | Col::Pid);
                }
            }
            x += widths[i];
        }
        ui.painter().hline(head.x_range(), head.bottom(), ui.visuals().widgets.noninteractive.bg_stroke);

        // Rows (only the visible ones are drawn).
        let max_mem = lines.iter().map(|l| l.memory).max().unwrap_or(1).max(1) as f64;
        let mut clicked = None;
        super::smooth::vertical(ui, "proc-rows", false, |ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(w, ROW * lines.len() as f32), Sense::hover());
            let clip = ui.clip_rect();
            let first = (((clip.top() - rect.top()) / ROW).floor().max(0.0)) as usize;
            let last = (((clip.bottom() - rect.top()) / ROW).ceil().max(0.0) as usize).min(lines.len());
            let p = ui.painter();
            let text = ui.visuals().text_color();
            let strong = ui.visuals().strong_text_color();
            let sel_bg = ui.visuals().selection.bg_fill;
            for (i, l) in lines.iter().enumerate().take(last).skip(first) {
                let row = egui::Rect::from_min_size(pos2(rect.left(), rect.top() + i as f32 * ROW), vec2(w, ROW));
                let resp = ui.interact(row, ui.scope_id().with(("proc-row", l.pid, &l.name)), Sense::click());
                let selected = self.selected.as_ref().is_some_and(|(pid, name)| if self.grouped { name.eq_ignore_ascii_case(&l.name) } else { *pid == l.pid });
                if selected {
                    p.rect_filled(row, 2.0, sel_bg);
                } else if resp.hovered() {
                    p.rect_filled(row, 2.0, ui.visuals().widgets.hovered.weak_bg_fill);
                } else if i % 2 == 1 {
                    p.rect_filled(row, 0.0, ui.visuals().faint_bg_color);
                }
                if resp.clicked() {
                    clicked = Some((l.pid, l.name.clone()));
                }
                let mut x = row.left();
                for (c, (col, _, _)) in COLS.iter().enumerate() {
                    let cell = egui::Rect::from_min_size(pos2(x, row.top()), vec2(widths[c], ROW));
                    // Heat tint like Task Manager for CPU and memory.
                    let heat = match col {
                        Col::Cpu => (l.cpu / 25.0).min(1.0),
                        Col::Memory => (l.memory as f64 / max_mem).min(1.0) * 0.6,
                        _ => 0.0,
                    };
                    if heat > 0.02 && !selected {
                        p.rect_filled(cell.shrink2(vec2(1.0, 1.0)), 0.0, Color32::from_rgb(255, 196, 0).gamma_multiply(0.06 + 0.3 * heat as f32));
                    }
                    let s = match col {
                        Col::Name => if l.count > 1 { format!("{}  ({})", l.name, l.count) } else { l.name.clone() },
                        Col::Pid => if self.grouped && l.count > 1 { String::new() } else { l.pid.to_string() },
                        Col::Cpu => if l.cpu >= 0.05 { format!("{:.1} %", l.cpu) } else { "0 %".into() },
                        Col::Memory => fmt_bytes(l.memory),
                        Col::Disk => if l.disk >= 1.0 { format!("{}/s", fmt_bytes(l.disk as u64)) } else { "0".into() },
                        Col::Threads => l.threads.to_string(),
                        Col::Handles => l.handles.to_string(),
                    };
                    let color = if selected { strong } else { text };
                    if *col == Col::Name {
                        let clipped = p.with_clip_rect(cell.intersect(clip));
                        clipped.text(cell.left_center() + vec2(6.0, 0.0), Align2::LEFT_CENTER, s, FontId::proportional(13.0), color);
                    } else {
                        p.text(cell.right_center() - vec2(8.0, 0.0), Align2::RIGHT_CENTER, s, FontId::proportional(13.0), color);
                    }
                    x += widths[c];
                }
            }
        });
        if let Some(c) = clicked {
            self.selected = Some(c);
            self.message = None;
        }
        self.end_modal(ui.ctx());
    }

    fn details(&mut self, ui: &mut Ui, p: &Proc, all: &[Proc]) {
        ui.add_space(6.0);
        let path = self.paths.entry(p.pid).or_insert_with(|| procs::image_path(p.pid)).clone();
        ui.horizontal(|ui| {
            ui.label(RichText::new(&p.name).size(18.0).strong());
            ui.label(RichText::new(format!("PID {}", p.pid)).weak());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Close").clicked() {
                    self.selected = None;
                }
                let critical = procs::critical(&p.name, p.pid);
                let end = ui.add_enabled(!critical && !self.grouped, egui::Button::new("End process…"));
                let end = if critical {
                    end.on_disabled_hover_text("Windows needs this process: ending it would crash Windows or log you off.")
                } else if self.grouped {
                    end.on_disabled_hover_text("Turn off \"Group by name\" to end one process.")
                } else {
                    end
                };
                if end.clicked() {
                    self.confirm_end = Some((p.pid, p.name.clone()));
                }
                if let Some(path) = &path
                    && ui.button("Open file location").clicked()
                {
                    let _ = std::process::Command::new("explorer.exe").arg(format!("/select,{path}")).spawn();
                }
            });
        });
        let parent = all.iter().find(|q| q.pid == p.parent).map(|q| format!("{} ({})", q.name, q.pid)).unwrap_or_else(|| format!("{} (exited)", p.parent));
        let started = procs::filetime_local(p.create_time);
        egui::Grid::new("proc-detail-grid").num_columns(4).spacing([18.0, 3.0]).show(ui, |ui| {
            let kv = |ui: &mut Ui, k: &str, v: String| {
                ui.label(RichText::new(k).weak());
                ui.label(v);
            };
            kv(ui, "Path", path.clone().unwrap_or_else(|| "(not accessible: system or elevated process)".into()));
            kv(ui, "Parent", parent);
            ui.end_row();
            kv(
                ui,
                "Started",
                started
                    .map(|t| {
                        let up = (chrono::Local::now() - t).num_seconds().max(0) as u64;
                        format!("{} (running {})", t.format("%Y-%m-%d %H:%M:%S"), crate::model::fmt_duration(up))
                    })
                    .unwrap_or_else(|| "at boot".into()),
            );
            kv(ui, "CPU time", format!("{:.1} s", p.cpu_time.as_secs_f64()));
            ui.end_row();
            kv(ui, "Memory (private working set)", fmt_bytes(p.memory));
            kv(ui, "Working set / committed", format!("{} / {}", fmt_bytes(p.working_set), fmt_bytes(p.commit)));
            ui.end_row();
            kv(ui, "Disk read / written (total)", format!("{} / {}", fmt_bytes(p.io_read), fmt_bytes(p.io_write)));
            kv(ui, "Page faults", p.page_faults.to_string());
            ui.end_row();
            kv(ui, "Threads / handles", format!("{} / {}", p.threads, p.handles));
            kv(ui, "Priority / session", format!("{} / {}", p.priority, p.session));
            ui.end_row();
        });
        ui.add_space(6.0);
    }

    fn end_modal(&mut self, ctx: &egui::Context) {
        let Some((pid, name)) = self.confirm_end.clone() else { return };
        let mut decision = None;
        egui::Modal::new(egui::Id::unique("proc-end")).show(ctx, |ui| {
            ui.set_max_width(480.0);
            ui.heading(format!("End {name} (PID {pid})?"));
            ui.label("The program closes at once, without saving: unsaved work in it is lost.");
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("End process").clicked() {
                    decision = Some(true);
                }
                if ui.button("Cancel").clicked() {
                    decision = Some(false);
                }
            });
        });
        match decision {
            Some(true) => {
                self.message = Some(match procs::terminate(pid) {
                    Ok(()) => format!("{name} (PID {pid}) was ended."),
                    Err(e) => format!("Could not end {name} (PID {pid}): {e}. Elevated processes need PC Info running as administrator."),
                });
                self.confirm_end = None;
                self.selected = None;
            }
            Some(false) => self.confirm_end = None,
            None => {}
        }
    }
}

/// All processes as a table, by memory use (for the report).
pub fn report_section() -> crate::model::Section {
    use crate::model::{Level, Section, Table};
    let mut list = procs::list_once();
    list.retain(|p| p.pid != 0);
    list.sort_by(|a, b| b.memory.cmp(&a.memory));
    let mut s = Section::new(format!("Processes ({})", list.len()));
    s.note("Sorted by memory use (private working set). CPU and disk rates are not part of a snapshot.");
    let mut t = Table::new(&["Name", "PID", "Memory", "Threads", "Handles", "Path"]);
    for p in &list {
        t.row(Level::Normal, vec![p.name.clone(), p.pid.to_string(), fmt_bytes(p.memory), p.threads.to_string(), p.handles.to_string(), procs::image_path(p.pid).unwrap_or_default()]);
    }
    s.table = Some(t);
    s
}
