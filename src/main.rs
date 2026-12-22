#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod adlx;
mod autostart;
mod card;
mod bench;
mod board;
mod collect;
mod crash;
mod ddc;
mod export;
mod fan_curve;
mod fps_log;
mod hw;
mod latency;
mod model;
mod nvapi;
mod nvml;
mod overlay;
mod providers;
mod sensors;
mod single;
mod stress;
mod pawnio;
mod procs;
mod radeon;
mod tray;
mod tuning;
mod tuning_log;
mod usb_log;
mod ui;
mod update;
mod updates;
mod win;

fn main() -> eframe::Result {
    const CLI: [&str; 10] = ["--dump", "--hwtest", "--stress", "--bench", "--export", "--startup", "--fps", "--log", "--latency", "--check-updates"];
    let gui = !std::env::args().any(|a| CLI.contains(&a.as_str()));
    crash::install(gui);
    // `pcinfo --dump`: print every tab as JSON and a few sensor samples, no window.
    if std::env::args().any(|a| a == "--dump") {
        dump();
        return Ok(());
    }
    // `pcinfo --hwtest <file>`: PawnIO reads (memory controller, CPU thermal) written to a
    // file, for checking the register decoding from an elevated prompt.
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--hwtest") {
        hwtest(args.get(i + 1).filter(|a| !a.starts_with("--")).map(|s| s.as_str()));
        return Ok(());
    }
    // `pcinfo --fps [seconds] [file]`: frame rates of the programs that draw, once a second
    // (needs administrator rights), printed and, with a file, written there.
    if let Some(i) = args.iter().position(|a| a == "--fps") {
        let secs = args.get(i + 1).and_then(|a| a.parse::<u64>().ok()).unwrap_or(10);
        let file = args.iter().skip(i + 1).find(|a| a.parse::<u64>().is_err() && !a.starts_with("--")).cloned();
        fps_cli(secs, file.as_deref());
        return Ok(());
    }
    // `pcinfo --latency [seconds] [file]`: DPC / ISR times per driver (administrator).
    if let Some(i) = args.iter().position(|a| a == "--latency") {
        let secs = args.get(i + 1).and_then(|a| a.parse::<u64>().ok()).unwrap_or(10);
        let file = args.iter().skip(i + 1).find(|a| a.parse::<u64>().is_err() && !a.starts_with("--")).cloned();
        latency_cli(secs, file.as_deref());
        return Ok(());
    }
    // `pcinfo --log [seconds]`: record every sensor to a CSV file, no window.
    if let Some(i) = args.iter().position(|a| a == "--log") {
        let secs = args.get(i + 1).and_then(|a| a.parse::<u64>().ok()).unwrap_or(60);
        log_cli(secs);
        return Ok(());
    }
    // `pcinfo --stress <test> <seconds> [key=value ...]`: run a stress test without a window
    // and print the result (for checking the tests from a script).
    if let Some(i) = args.iter().position(|a| a == "--stress") {
        #[cfg(not(debug_assertions))]
        unsafe {
            let _ = windows::Win32::System::Console::AttachConsole(u32::MAX);
        }
        let code = stress::cli(&args[i + 1..]);
        std::process::exit(code);
    }
    // `pcinfo --bench cpu memory gpu disk=D`: run benchmarks without a window.
    if let Some(i) = args.iter().position(|a| a == "--bench") {
        #[cfg(not(debug_assertions))]
        unsafe {
            let _ = windows::Win32::System::Console::AttachConsole(u32::MAX);
        }
        let code = bench::cli(&args[i + 1..]);
        std::process::exit(code);
    }
    // `pcinfo --check-updates [--json]`: driver and BIOS updates, checked now and printed.
    if args.iter().any(|a| a == "--check-updates") {
        #[cfg(not(debug_assertions))]
        unsafe {
            let _ = windows::Win32::System::Console::AttachConsole(u32::MAX);
        }
        std::process::exit(updates::cli::run(&args));
    }
    // `pcinfo --export`: write the HTML + JSON report to Documents\PC Info reports, no window.
    if args.iter().any(|a| a == "--export") {
        #[cfg(not(debug_assertions))]
        unsafe {
            let _ = windows::Win32::System::Console::AttachConsole(u32::MAX);
        }
        let tabs: Vec<(&str, Vec<model::Section>)> = vec![
            ("Overview", collect::overview::collect()),
            ("CPU", collect::cpu::collect()),
            ("GPU", collect::gpu::collect()),
            ("Motherboard & BIOS", collect::board::collect()),
            ("PCIe", collect::pcie::collect()),
            ("Storage", collect::storage::collect()),
            ("Memory", collect::memory::collect()),
            ("Display", collect::display::collect()),
            ("Crash history", collect::stability::collect()),
            ("OS & Drivers", collect::os::collect()),
            ("Network & Audio", collect::netaudio::collect()),
            ("Peripherals / USB", collect::usb::collect()),
        ];
        let store = sensors::start(|| {});
        std::thread::sleep(std::time::Duration::from_millis(3500));
        let snap = store.lock().unwrap().snapshot.clone();
        match export::save(&tabs, &snap) {
            Ok(p) => println!("Saved {}", p.display()),
            Err(e) => println!("Export failed: {e}"),
        }
        return Ok(());
    }
    // `pcinfo --startup`: from the Windows startup entry. Crash check for an unconfirmed
    // GPU preset, then the stable preset chosen for startup. No window.
    if std::env::args().any(|a| a == "--startup") {
        tuning::guard::run_startup();
        return Ok(());
    }
    // `--tray` (the "Start with Windows" task): start hidden in the tray.
    let in_tray = std::env::args().any(|a| a == autostart::TRAY_ARG);
    // Test copies run beside the real one and leave it alone.
    let test = std::env::var_os("PCINFO_RELAUNCHED").is_some();
    // Ask for administrator rights once at start (setting, on by default). Test copies and
    // PCINFO_NO_ELEVATE=1 skip it.
    let elevate = !win::is_admin() && !test && std::env::var_os("PCINFO_NO_ELEVATE").is_none() && ui::settings_read().start_as_admin;
    // Started by a copy that is quitting (rights, update, lost GPU device): wait for it.
    let mut previous = update::after_start();
    // An older build hidden in the tray is closed first, so a new build really starts. If it
    // has administrator rights and this copy does not, the elevated copy closes it.
    if !test {
        match tray::replace_older_instance() {
            tray::Older::Closed => previous = previous.or(Some(false)),
            tray::Older::Left if elevate && win::relaunch_as_admin(in_tray) => return Ok(()),
            _ => {}
        }
    }
    // PC Info already runs: that copy shows its window (not for a second `--tray` start,
    // which nobody sees) and this one is done.
    if !single::claim(previous, !in_tray) {
        return Ok(());
    }
    if !test && previous != Some(true) && tray::show_other_instance() {
        return Ok(());
    }
    // If UAC is declined this copy goes on without the rights.
    if elevate && win::relaunch_as_admin(in_tray) {
        return Ok(());
    }
    // After a lost GPU device (driver update): give the driver time to come back.
    if std::env::args().any(|a| a == GPU_RESET_ARG) {
        std::thread::sleep(std::time::Duration::from_secs(12));
    }
    let mut options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            // eframe still shows the window after its first frame; the app hides it then.
            .with_visible(!in_tray)
            .with_title("PC Info")
            .with_inner_size([1180.0, 800.0])
            .with_min_inner_size([800.0, 500.0])
            .with_icon({
                let (rgba, n) = tray::icon_rgba();
                egui::IconData { rgba, width: n, height: n }
            }),
        ..Default::default()
    };
    crash::step("start");
    let renderer = graphics(&mut options);
    crash::step(&format!("renderer: {renderer}"));
    // A panic is caught here so the cleanup below runs for it too.
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        eframe::run_native("PC Info", options, Box::new(|cc| {
            crash::step("window created");
            Ok(Box::new(ui::App::new(cc)))
        }))
    }));
    // A running game's own AMD settings are taken back.
    radeon::stop();
    // Fans run by PC Info go back to the driver's automatic control.
    fan_curve::stop_all();
    fps_log::recorder().lock().unwrap_or_else(|e| e.into_inner()).stop();
    // A kernel trace session would outlive the process otherwise.
    latency::stop();
    let r = match r {
        Ok(r) => r,
        Err(panic) => {
            // The graphics driver was updated or reset under the window: start again once
            // it is back, as it was (in the tray or not).
            if let Some(hidden) = crash::restart_after_gpu_loss() {
                if restart_after_gpu_loss(hidden) {
                    return Ok(());
                }
                crash::message_box("PC Info stopped", "The graphics driver was updated or reset and PC Info could not start again by itself. Start it again from the Start menu.");
                return Ok(());
            }
            std::panic::resume_unwind(panic);
        }
    };
    if let Err(e) = &r {
        // Started again after a lost GPU device while the driver was still being installed:
        // try again in a moment instead of switching to OpenGL for good.
        if std::env::args().any(|a| a == GPU_RESET_ARG) && restart_after_gpu_loss(std::env::args().any(|a| a == autostart::TRAY_ARG)) {
            crash::step(&format!("renderer failed after a GPU reset ({e}); trying again"));
            return Ok(());
        }
        let log = crash::write("renderer failed", &format!("{renderer}: {e}"));
        // The GPU renderer (Direct3D 12 / Vulkan through wgpu) did not start: old graphics
        // driver, a GPU without the features wgpu needs, or a remote session. OpenGL works
        // almost everywhere; start again with it and remember the choice. A window cannot
        // be opened twice in one process, so this takes a new process.
        if renderer != "OpenGL" && std::env::var_os("PCINFO_GFX").is_none() {
            if let Some(m) = gl_marker() {
                let _ = std::fs::write(&m, format!("{e}"));
            }
            if let Ok(exe) = std::env::current_exe()
                && std::process::Command::new(exe).args(update::restart_args(in_tray)).env("PCINFO_GFX", "gl").env("PCINFO_NO_ELEVATE", "1").spawn().is_ok()
            {
                return Ok(());
            }
        }
        let where_ = log.map(|p| format!("\n\nDetails: {}", p.display())).unwrap_or_default();
        crash::message_box("PC Info could not open its window", &format!("{e}{where_}\n\nUpdating the graphics driver usually helps."));
    }
    r
}

/// Argument of a copy started after the GPU device was lost: it waits for the driver first.
const GPU_RESET_ARG: &str = "--gpu-reset";

/// Starts PC Info again after the GPU device was lost, with this copy's arguments (minus the
/// ones of earlier restarts), hidden in the tray if `hidden`. The new copy waits for this
/// one to quit and for the driver to settle.
fn restart_after_gpu_loss(hidden: bool) -> bool {
    let (n, first) = crash::gpu_restarts();
    if n >= 5 {
        return false;
    }
    let Ok(exe) = std::env::current_exe() else { return false };
    let mut args = update::restart_args(hidden);
    args.push(GPU_RESET_ARG.into());
    crash::step(&format!("starting again after a lost GPU device ({})", if hidden { "in the tray" } else { "with the window" }));
    std::process::Command::new(exe)
        .args(args)
        .env("PCINFO_GPU_RESTARTS", format!("{},{first}", n + 1))
        // Same rights as this copy: no UAC prompt in the middle of a driver update.
        .env("PCINFO_NO_ELEVATE", "1")
        .env_remove("PCINFO_CRASH_TEST")
        .spawn()
        .is_ok()
}

/// (vendor id, device id, name) of the GPU that drives the main screen, when the PC has more
/// than one GPU; None with one GPU (nothing to choose) or if it cannot be told.
fn screen_gpu() -> Option<(u32, u32, String)> {
    let adapters: Vec<win::Adapter> = win::adapters().into_iter().filter(|a| !a.software).collect();
    if adapters.len() < 2 {
        return None;
    }
    // The main screen is the one at the desktop's origin.
    let main = collect::displays_win::displays().into_iter().find(|d| d.position == (0, 0))?;
    let a = adapters.into_iter().find(|a| a.luid.LowPart == main.adapter.LowPart && a.luid.HighPart == main.adapter.HighPart)?;
    Some((a.vendor_id, a.device_id, a.name))
}

/// `%LOCALAPPDATA%\pcinfo\renderer-gl.txt`: present after the GPU renderer failed once, so
/// later starts go straight to OpenGL. Delete it to try the GPU renderer again.
fn gl_marker() -> Option<std::path::PathBuf> {
    crash::dir().map(|d| d.join("renderer-gl.txt"))
}

fn put(o: &mut dyn std::io::Write, s: impl AsRef<str>) {
    let _ = o.write_all(s.as_ref().as_bytes());
}

/// NVIDIA part of `--hwtest`: the GPU's power state before and after NVML starts, all NVML
/// reads, then 20 s with no questions and 20 s asked every second (does NVML keep a laptop
/// GPU awake?). Takes about 45 s. Written line by line, so a crash inside NVML leaves the
/// lines before it.
fn nvidia_nodes() -> Vec<collect::pci::PciDevice> {
    collect::pci::enumerate().into_iter().filter(|d| d.vendor == 0x10DE && d.base_class == 0x03).collect()
}

/// One line per NVIDIA GPU with its PCI power state (D0 awake, D3 asleep).
fn nvidia_states(o: &mut dyn std::io::Write, nodes: &[collect::pci::PciDevice], when: &str) {
    for d in nodes {
        let s = hw::power_state(d.devinst).map_or("unknown".into(), |s| format!("D{s}"));
        put(o, format!("nvidia power state {when}: {} at {:?} = {s}\n", d.name, d.addr));
    }
}

/// NVAPI part of `--hwtest`, run before NVML wakes the GPU: does starting NVAPI wake it,
/// and what NVAPI says about each display (G-SYNC).
fn nvapitest(o: &mut dyn std::io::Write) {
    let nodes = nvidia_nodes();
    if nodes.is_empty() {
        return put(o, "nvapi: no NVIDIA display device\n");
    }
    nvidia_states(o, &nodes, "before NVAPI");
    put(o, format!("nvapi64.dll found: {}\n", nvapi::installed()));
    let t = std::time::Instant::now();
    let n = match nvapi::get() {
        Ok(n) => n,
        Err(e) => return put(o, format!("nvapi: {e}\n")),
    };
    put(o, format!("nvapi started in {} ms, {}\n", t.elapsed().as_millis(), n.version().as_deref().unwrap_or("no version string")));
    nvidia_states(o, &nodes, "after NvAPI_Initialize");
    let gpus = hw::gpus();
    for d in collect::displays_win::displays() {
        let gpu = gpus.iter().find(|g| g.luid.LowPart == d.adapter.LowPart && g.luid.HighPart == d.adapter.HighPart);
        put(o, format!("display {} \"{}\" on {}: ", d.gdi, d.name, gpu.map_or("an unknown GPU", |g| g.name.trim())));
        match n.display_id(&d.gdi) {
            Ok(id) => match n.vrr(id) {
                Ok(v) => put(o, format!("id 0x{id:08X}, {v:?}\n")),
                Err(e) => put(o, format!("id 0x{id:08X}, vrr: {e}\n")),
            },
            Err(e) => put(o, format!("no display id: {e}\n")),
        }
    }
    std::thread::sleep(std::time::Duration::from_secs(3));
    nvidia_states(o, &nodes, "3 s later");
}

/// Each GPU's PCI memory windows and what they say about Resizable BAR (does not wake a
/// sleeping GPU: it reads the resources Windows assigned).
fn bartest() -> String {
    let mut out = String::new();
    for g in hw::gpus() {
        let w = g.devinst.map(collect::bar::windows).unwrap_or_default();
        let verdict = collect::bar::verdict(&w, g.dedicated_vram).map(|v| v.text(g.dedicated_vram).0);
        out += &format!(
            "{}{}: {}\n  {}\n",
            g.name.trim(),
            if g.integrated { " (integrated)" } else { "" },
            verdict.unwrap_or_else(|| "no memory windows".into()),
            collect::bar::list_text(&w).join("; ")
        );
    }
    out
}

/// Measures DPC / ISR times for `secs` seconds and prints the drivers, longest first.
fn latency_cli(secs: u64, file: Option<&str>) {
    #[cfg(not(debug_assertions))]
    unsafe {
        let _ = windows::Win32::System::Console::AttachConsole(u32::MAX);
    }
    let mut out = String::new();
    match latency::start() {
        Err(e) => out += &format!("could not measure: {e}
"),
        Ok(()) => {
            let mut worst = (0.0f64, 0.0f64);
            for _ in 0..secs {
                std::thread::sleep(std::time::Duration::from_secs(1));
                let (d, i, nd, ni) = latency::take_window();
                worst = (worst.0.max(d.unwrap_or(0.0)), worst.1.max(i.unwrap_or(0.0)));
                out += &format!("DPC max {:>7.1} us ({nd}/s)  ISR max {:>7.1} us ({ni}/s)
", d.unwrap_or(0.0), i.unwrap_or(0.0));
            }
            latency::stop();
            out += &format!("
longest: DPC {:.1} us, ISR {:.1} us

", worst.0, worst.1);
            for d in latency::top(15) {
                out += &format!("{:<28} {:?}  max {:>8.1} us  avg {:>6.1} us  {:>8} calls  {:>8.1} ms total
", d.driver, d.kind, d.max_us, d.avg_us, d.count, d.total_ms);
            }
        }
    }
    print!("{out}");
    if let Some(f) = file {
        let _ = std::fs::write(f, &out);
    }
}

/// Records the sensors for `secs` seconds into a CSV file and prints where it went.
fn log_cli(secs: u64) {
    #[cfg(not(debug_assertions))]
    unsafe {
        let _ = windows::Win32::System::Console::AttachConsole(u32::MAX);
    }
    let store = sensors::start(|| {});
    // Wait for the slow sources (GPU, CPU through PawnIO) to report once.
    std::thread::sleep(std::time::Duration::from_secs(4));
    let list = store.lock().unwrap().sensors.clone();
    match sensors::csvlog::start(&list) {
        Ok(p) => {
            println!("recording {} sensors for {secs} s to {}", list.len(), p.display());
            std::thread::sleep(std::time::Duration::from_secs(secs));
            if let Some((p, rows)) = sensors::csvlog::stop() {
                println!("saved {rows} rows: {}", p.display());
            }
        }
        Err(e) => println!("could not record: {e}"),
    }
}

fn nvtest(o: &mut dyn std::io::Write) {
    let nodes = nvidia_nodes();
    if nodes.is_empty() {
        return put(o, "nvidia: no NVIDIA display device\n");
    }
    let states = |o: &mut dyn std::io::Write, when: &str| nvidia_states(o, &nodes, when);
    states(o, "before NVML");
    put(o, format!("nvml.dll found: {}\n", nvml::installed()));
    let t = std::time::Instant::now();
    let n = match nvml::get() {
        Ok(n) => n,
        Err(e) => return put(o, format!("nvml: {e}\n")),
    };
    put(o, format!("nvml started in {} ms\n", t.elapsed().as_millis()));
    states(o, "after nvmlInit");
    for g in n.gpus() {
        put(o, format!("nvml gpu {} | bus {:?} | id {:04X}:{:04X}\n", g.name, g.bus, g.vendor_id, g.device_id));
        for (k, v) in n.details(&g) {
            put(o, format!("  {k}: {v}\n"));
        }
        let m = n.metrics(&g);
        put(o, format!("  metrics: {m:?}\n"));
        if let Some(r) = m.reasons {
            put(o, format!("  clocks held back by: {}\n", nvml::reasons_text(r)));
        }
        // Read only: ranges and current values, nothing is set.
        let t = n.tune_caps(&g);
        put(o, format!("  tuning: {}\n  tuning raw: {t:?}\n", providers::nvidia_gpu::tune_text(&t)));
    }
    states(o, "after the queries");
    // Does the GPU fall asleep again, first with no questions, then while asked every
    // second (as a sensor would)? Each line: seconds, then each GPU's state.
    let line = |o: &mut dyn std::io::Write, label: &str, s: u64| {
        let st: Vec<String> = nodes.iter().map(|d| hw::power_state(d.devinst).map_or("?".into(), |s| format!("D{s}"))).collect();
        put(o, format!("{label} {s:>2} s: {}\n", st.join(" ")));
    };
    for s in 1..=20 {
        std::thread::sleep(std::time::Duration::from_secs(1));
        line(o, "not asked", s);
    }
    let gpus = n.gpus();
    for s in 1..=20 {
        for g in &gpus {
            let _ = n.metrics(g);
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
        line(o, "asked every second", s);
    }
}

/// `--fps`: the busiest drawing programs each second (see `pcinfo_overlay::frames`).
fn fps_cli(secs: u64, file: Option<&str>) {
    #[cfg(not(debug_assertions))]
    unsafe {
        let _ = windows::Win32::System::Console::AttachConsole(u32::MAX);
    }
    let mut out = String::new();
    let mut put = |line: String| {
        println!("{line}");
        out += &line;
        out.push('\n');
    };
    match pcinfo_overlay::frames::start() {
        Err(e) => put(format!("fps: {e}")),
        Ok(f) => {
            put(format!("fps: tracing presents for {secs} s (as administrator: {})", win::is_admin()));
            for s in 1..=secs {
                std::thread::sleep(std::time::Duration::from_secs(1));
                let names: std::collections::HashMap<u32, String> = procs::list_once().into_iter().map(|p| (p.pid, p.name)).collect();
                let mut line = format!("{s:>3} s:");
                for (pid, _) in f.active().into_iter().take(5) {
                    if let Some(st) = f.stats(pid) {
                        let name = names.get(&pid).map_or("?", |n| n.as_str());
                        line += &format!(
                            "  {name} ({pid}) {:.0} fps, avg {:.1}, 1% low {:.1}, {:.2} ms",
                            st.fps, st.avg_fps, st.low1_fps, st.frametime_ms
                        );
                    }
                }
                put(line);
            }
            put(format!("events delivered: {}", pcinfo_overlay::frames::EVENTS.load(std::sync::atomic::Ordering::Relaxed)));
            // PCINFO_ETW_ALL=1: which providers and events each program sent.
            let counts = pcinfo_overlay::frames::counts();
            if !counts.is_empty() {
                let names: std::collections::HashMap<u32, String> = procs::list_once().into_iter().map(|p| (p.pid, p.name)).collect();
                put("events by provider / id / process (most first):".into());
                for (prov, id, pid, n) in counts.into_iter().take(60) {
                    put(format!("  {prov:8} {id:>5}  {:>7}  {} ({pid})", n, names.get(&pid).map_or("?", |s| s.as_str())));
                }
            }
        }
    }
    if let Some(p) = file {
        let _ = std::fs::write(p, out);
    }
}

/// AMD part of `--hwtest`: the driver's ADLX version and what ADLX says about each GPU, one
/// GPU at a time (a crash inside the driver then shows which call it was).
fn adlxtest(o: &mut dyn std::io::Write) {
    if !hw::gpus().iter().any(|g| g.vendor == hw::Vendor::Amd) {
        return put(o, "adlx: no AMD GPU\n");
    }
    if let Err(e) = adlx::init() {
        return put(o, format!("adlx: {e}\n"));
    }
    put(o, format!("adlx version in the driver: {}\n", adlx::version().as_deref().unwrap_or("not reported")));
    for i in 0..adlx::gpu_count() {
        put(o, format!("adlx gpu {i}: info\n"));
        for (sec, k, v) in adlx::gpu_info(i) {
            put(o, format!("  {sec}{}{k} = {v}\n", if sec.is_empty() { "" } else { "." }));
        }
        put(o, format!("adlx gpu {i}: metrics\n"));
        put(o, format!("  {:?}\n", adlx::metrics(i)));
    }
}

/// `pcinfo --hwtest [file]`: what PC Info finds and reads on this machine, for checking it
/// on hardware we do not have here. Without a file (or when its folder does not exist) it
/// goes to the Desktop as `pcinfo-hwtest.txt`. The first line names the version; the file
/// is written part by part (each part starts with "==", the last line is "== done", a
/// crash adds "== crashed: ..."), so a run that stopped still shows how far it got.
fn hwtest(path: Option<&str>) {
    #[cfg(not(debug_assertions))]
    unsafe {
        // Release builds use the GUI subsystem; attach to the parent console for the messages.
        let _ = windows::Win32::System::Console::AttachConsole(u32::MAX);
    }
    let desktop = export::desktop();
    let mut path = match path {
        Some(p) => std::path::absolute(p).unwrap_or_else(|_| p.into()),
        None => desktop.join("pcinfo-hwtest.txt"),
    };
    if path.parent().is_some_and(|d| !d.is_dir()) {
        let name = path.file_name().map_or("pcinfo-hwtest.txt".into(), |n| n.to_owned());
        println!("hwtest: {} does not exist, writing to the Desktop instead", path.parent().unwrap_or(&path).display());
        path = desktop.join(name);
    }
    let mut f = match std::fs::File::create(&path) {
        Ok(f) => f,
        Err(e) => {
            println!("hwtest: cannot write {}: {e}", path.display());
            return;
        }
    };
    println!("hwtest: writing {} (about a minute). Wait for \"hwtest finished\" before sending it.", path.display());
    crash::also_report_to(&path);
    let o: &mut dyn std::io::Write = &mut f;
    put(
        o,
        format!(
            "PC Info {} hwtest, {}, {}\n",
            env!("CARGO_PKG_VERSION"),
            chrono::Local::now().format("%Y-%m-%d %H:%M"),
            if win::is_admin() { "as administrator" } else { "not as administrator" }
        ),
    );
    put(o, "== hardware\n");
    put(o, hw::describe());
    put(o, "== bar\n");
    put(o, bartest());
    put(o, "== spd\n");
    match sensors::spd::find() {
        Ok(h) => put(o, format!("hubs {:02X?}, temperatures {:?}\n", h, sensors::spd::temps(&h))),
        Err(e) => put(o, format!("{e}\n")),
    }
    put(o, "== boot\n");
    {
        let b = collect::boot::section(win::is_admin());
        for r in &b.rows {
            put(o, format!("{}: {}\n", r.key, r.value));
        }
        if let Some(n) = &b.note {
            put(o, format!("note: {n}\n"));
        }
        for c in &b.children {
            put(o, format!("{} ({} rows)\n", c.title, c.table.as_ref().map_or(0, |t| t.rows.len())));
            for r in c.table.iter().flat_map(|t| t.rows.iter().take(5)) {
                put(o, format!("  {}\n", r.cells.join(" | ")));
            }
        }
    }
    put(o, "== superio\n");
    match pawnio::with_lpc(|l| {
        let regs: Vec<u16> = (0x480..=0x48F).chain(0x490..=0x49F).chain(0x4C0..=0x4DF).chain(0x400..=0x40F).chain(0x550..=0x55F).chain([0x27, 0x150, 0x151, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7A, 0x7B, 0x7C, 0x7D, 0x7E]).collect();
        (l.chip, l.port, l.hwm, l.cfg, l.read(&regs).map(|v| regs.iter().zip(v).map(|(r, v)| format!("{r:03X}={v:02X}")).collect::<Vec<_>>().join(" ")))
    }) {
        Ok((chip, port, hwm, cfg, r)) => put(o, format!("chip 0x{chip:04X} at 0x{port:02X}, HWM base 0x{hwm:X}, CR30/CR28 {cfg:02X?}, unlocked now: {}\n{r:?}\n", pawnio::UNLOCKED.load(std::sync::atomic::Ordering::Relaxed))),
        Err(e) => put(o, format!("{e}\n")),
    }
    put(o, "== battery\n");
    put(o, format!("{:?}\n", collect::battery::all()));
    put(o, "== amd adlx\n");
    adlxtest(o);
    put(o, "== nvidia nvapi\n");
    nvapitest(o);
    put(o, "== nvidia\n");
    nvtest(o);
    put(o, "== cpu\n");
    put(o, providers::cpu::get().hwtest());
    put(o, "== sensors\n");
    let store = sensors::start(|| {});
    std::thread::sleep(std::time::Duration::from_millis(3500));
    let st = store.lock().unwrap();
    for n in &st.notes {
        put(o, format!("note: {n}\n"));
    }
    let shown = |id: &str| {
        (id.starts_with("cpu.") && !id.starts_with("cpu.load") && !id.starts_with("cpu.clock")) || (id.starts_with("gpu.") && !id.contains(".engine."))
    };
    for s in st.sensors.iter().filter(|s| shown(&s.id)) {
        put(o, format!("sensor {} = {} ({})\n", s.name, s.unit.format(s.value), s.id));
    }
    put(o, "== done\n");
    println!("hwtest finished: {}", path.display());
}

fn dump() {
    #[cfg(not(debug_assertions))]
    unsafe {
        // Release builds use the GUI subsystem; attach to the parent console for output.
        let _ = windows::Win32::System::Console::AttachConsole(u32::MAX);
    }
    let report = serde_json::json!({
        "overview": collect::overview::collect(),
        "cpu": collect::cpu::collect(),
        "gpu": collect::gpu::collect(),
        "board": collect::board::collect(),
        "pcie": collect::pcie::collect(),
        "storage": collect::storage::collect(),
        "memory": collect::memory::collect(),
        "os": collect::os::collect(),
        "netaudio": collect::netaudio::collect(),
        "usb": collect::usb::collect(),
        "stability": collect::stability::collect(),
        "display": collect::display::collect(),
    });
    println!("{}", serde_json::to_string_pretty(&report).unwrap());
    println!("board: {:#?}", board::topology::collect(false));
    print!("{}", hw::describe());
    match adlx::init() {
        Err(e) => println!("ADLX: {e}"),
        Ok(()) => {
            for i in 0..adlx::gpu_count() {
                for (s, k, v) in adlx::gpu_info(i).iter().chain(adlx::tuning_caps(i).iter()) {
                    println!("adlx gpu{i} [{s}] {k} = {v}");
                }
                println!("adlx gpu{i} metrics {:?}", adlx::metrics(i));
            }
            for (s, k, v) in adlx::displays() {
                println!("adlx display [{s}] {k} = {v}");
            }
        }
    }
    // Tuning: what the crash guard would see (read-only).
    println!("tuning state: {:?}", tuning::store::state());
    println!("tuning presets: {}", tuning::store::presets().len());
    println!("tuning startup entry: {:?}", tuning::store::startup_entry());
    for (t, what) in collect::stability::trouble_since(chrono::Utc::now() - chrono::Duration::days(7)) {
        println!("tuning guard would see: {} {what}", t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M"));
    }
    // DDC/CI: only reads (capabilities and current values), never writes.
    for m in ddc::probe_all() {
        println!("ddc {} [{}] model={:?} status={:?}", m.gdi, m.description, m.model, m.status);
        for c in &m.controls {
            println!("ddc   {:<13} 0x{:02X} current={} max={} values={:?}", c.name, c.code, c.current, c.max, c.values);
        }
        for (k, v) in &m.info {
            println!("ddc   {k}: {v}");
        }
    }
    let store = sensors::start(|| {});
    std::thread::sleep(std::time::Duration::from_millis(3500));
    let st = store.lock().unwrap();
    for n in &st.notes {
        println!("note: {n}");
    }
    for s in &st.sensors {
        println!("{:<34} {:<46} {}", s.group, s.name, s.unit.format(s.value));
    }
}

/// Renderer choice. `PCINFO_GFX` = dx12 | vulkan | gl, `PCINFO_PRESENT` = fifo | mailbox |
/// immediate, `PCINFO_LATENCY` = 1 | 2: for comparing frame pacing.
/// Returns the renderer's name for the startup log.
fn graphics(o: &mut eframe::NativeOptions) -> &'static str {
    use eframe::egui_wgpu::{WgpuSetup, WgpuSetupCreateNew};
    use eframe::wgpu;
    let var = |k: &str| std::env::var(k).ok();
    let gfx = var("PCINFO_GFX").or_else(|| gl_marker().filter(|m| m.exists()).map(|_| "gl".into()));
    match gfx.as_deref() {
        Some("gl") => o.renderer = eframe::Renderer::Glow,
        Some(b @ ("dx12" | "vulkan")) => {
            let backends = if b == "dx12" { wgpu::Backends::DX12 } else { wgpu::Backends::VULKAN };
            let mut setup = WgpuSetupCreateNew::without_display_handle();
            setup.instance_descriptor.backends = backends;
            o.wgpu_options.wgpu_setup = WgpuSetup::CreateNew(setup);
        }
        // `PCINFO_CRASH_TEST=renderer`: no GPU API for wgpu, to check the OpenGL fallback.
        _ if var("PCINFO_CRASH_TEST").as_deref() == Some("renderer") => {
            let mut setup = WgpuSetupCreateNew::without_display_handle();
            setup.instance_descriptor.backends = wgpu::Backends::empty();
            o.wgpu_options.wgpu_setup = WgpuSetup::CreateNew(setup);
        }
        _ => {
            // With two or more GPUs, draw on the one the main screen is connected to. egui's
            // default is the most powerful GPU: on a laptop with switchable graphics that
            // keeps the NVIDIA (or AMD) GPU awake all the time PC Info is open, and every
            // frame is copied over to the integrated GPU that drives the screen anyway.
            if let Some((vendor, device, name)) = screen_gpu() {
                crash::step(&format!("window GPU: {name} (drives the main screen)"));
                let mut setup = WgpuSetupCreateNew::without_display_handle();
                setup.native_adapter_selector = Some(std::sync::Arc::new(move |adapters: &[wgpu::Adapter], surface: Option<&wgpu::Surface<'_>>| {
                    let usable = |a: &&wgpu::Adapter| surface.is_none_or(|s| a.is_surface_supported(s));
                    let same = |a: &&wgpu::Adapter| {
                        let i = a.get_info();
                        i.vendor == vendor && i.device == device
                    };
                    let dx12 = |a: &&wgpu::Adapter| a.get_info().backend == wgpu::Backend::Dx12;
                    adapters
                        .iter()
                        .filter(usable)
                        .filter(same)
                        .max_by_key(dx12)
                        .or_else(|| adapters.iter().filter(usable).max_by_key(|a| (a.get_info().device_type == wgpu::DeviceType::DiscreteGpu, dx12(a))))
                        .cloned()
                        .ok_or_else(|| "no GPU can draw to this window".to_string())
                }));
                o.wgpu_options.wgpu_setup = WgpuSetup::CreateNew(setup);
            }
        }
    }
    match var("PCINFO_PRESENT").as_deref() {
        Some("fifo") => o.wgpu_options.surface.present_mode = wgpu::PresentMode::Fifo,
        Some("mailbox") => o.wgpu_options.surface.present_mode = wgpu::PresentMode::Mailbox,
        Some("immediate") => o.wgpu_options.surface.present_mode = wgpu::PresentMode::Immediate,
        _ => {}
    }
    if let Some(n) = var("PCINFO_LATENCY").and_then(|v| v.parse().ok()) {
        o.wgpu_options.surface.desired_maximum_frame_latency = Some(n);
    }
    if o.renderer == eframe::Renderer::Glow { "OpenGL" } else { "wgpu (Direct3D 12 / Vulkan)" }
}
