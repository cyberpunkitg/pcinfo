#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod adlx;
mod bench;
mod collect;
mod ddc;
mod export;
mod model;
mod sensors;
mod stress;
mod pawnio;
mod procs;
mod tray;
mod tuning;
mod tuning_log;
mod usb_log;
mod ui;
mod win;

fn main() -> eframe::Result {
    // `pcinfo --dump`: print every tab as JSON and a few sensor samples, no window.
    if std::env::args().any(|a| a == "--dump") {
        dump();
        return Ok(());
    }
    // `pcinfo --hwtest <file>`: PawnIO reads (memory controller, CPU thermal) written to a
    // file, for checking the register decoding from an elevated prompt.
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--hwtest") {
        let out = args.get(i + 1).cloned().unwrap_or_else(|| "hwtest.txt".into());
        let _ = std::fs::write(out, hwtest());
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
    // Started again while a copy waits hidden in the tray: bring that one back instead.
    if tray::show_other_instance() {
        return Ok(());
    }
    let mut options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("PC Info")
            .with_inner_size([1180.0, 800.0])
            .with_min_inner_size([800.0, 500.0])
            .with_icon({
                let (rgba, n) = tray::icon_rgba();
                egui::IconData { rgba, width: n, height: n }
            }),
        ..Default::default()
    };
    graphics(&mut options);
    eframe::run_native("PC Info", options, Box::new(|cc| Ok(Box::new(ui::App::new(cc)))))
}

fn hwtest() -> String {
    let mut o = String::new();
    let r = pawnio::with_amd(|a| {
        let mut o = String::new();
        for umc in [0x50000u32, 0x150000] {
            for off in [0x200u32, 0x204, 0x208, 0x20C, 0x210, 0x214, 0x218, 0x220, 0x224, 0x228, 0x230, 0x260, 0x264, 0x2C0, 0xD6C] {
                o += &format!("smn {:#08x} = {:?}
", umc + off, a.smn(umc + off).map(|v| format!("{v:#010x}")));
            }
        }
        for addr in [0x59800u32, 0x59954, 0x59958, 0x59b08, 0x59b0c, 0x59b10] {
            o += &format!("smn {addr:#08x} = {:?}
", a.smn(addr).map(|v| format!("{v:#010x}")));
        }
        for msr in [0xC0010299u32, 0xC001029B, 0xC0010064, 0xC0010293] {
            o += &format!("msr {msr:#x} = {:?}
", a.msr(msr).map(|v| format!("{v:#018x}")));
        }
        o += &format!("ddr5: {:?}
", collect::memory::read_ddr5(&|x| a.smn(x).ok()));
        o
    });
    match r {
        Ok(s) => o += &s,
        Err(e) => o += &format!("PawnIO: {e}
"),
    }
    // The SMU's power-management table: every value with its position, then the sensors
    // PC Info makes of it (for checking a layout against what other tools show).
    let cores = collect::cpu::topology().cores.len();
    match pawnio::with_smu(|s| (s.code_name, s.version, s.table(1024))) {
        Ok((code, version, table)) => {
            o += &format!("smu code name {code}, table version {version:#010x}\n");
            match table {
                Ok(t) => {
                    if let Some(l) = sensors::smu::layout(version) {
                        let mut rs = Vec::new();
                        sensors::smu::readings(l, &t, cores, &mut rs);
                        for r in rs {
                            o += &format!("smu sensor {} = {} ({})\n", r.name, r.unit.format(r.value), r.id);
                        }
                    } else {
                        o += "smu layout: not known\n";
                    }
                    for (i, v) in t.iter().enumerate() {
                        o += &format!("pm[{i}] = {v}\n");
                    }
                }
                Err(e) => o += &format!("smu table: {e}\n"),
            }
        }
        Err(e) => o += &format!("smu: {e}\n"),
    }
    let store = sensors::start(|| {});
    std::thread::sleep(std::time::Duration::from_millis(3500));
    let st = store.lock().unwrap();
    for n in &st.notes {
        o += &format!("note: {n}
");
    }
    for s in st.sensors.iter().filter(|s| s.id.starts_with("cpu.") && !s.id.starts_with("cpu.load") && !s.id.starts_with("cpu.clock")) {
        o += &format!("sensor {} = {}
", s.name, s.unit.format(s.value));
    }
    o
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
fn graphics(o: &mut eframe::NativeOptions) {
    use eframe::egui_wgpu::{WgpuSetup, WgpuSetupCreateNew};
    use eframe::wgpu;
    let var = |k: &str| std::env::var(k).ok();
    match var("PCINFO_GFX").as_deref() {
        Some("gl") => o.renderer = eframe::Renderer::Glow,
        Some(b @ ("dx12" | "vulkan")) => {
            let backends = if b == "dx12" { wgpu::Backends::DX12 } else { wgpu::Backends::VULKAN };
            let mut setup = WgpuSetupCreateNew::without_display_handle();
            setup.instance_descriptor.backends = backends;
            o.wgpu_options.wgpu_setup = WgpuSetup::CreateNew(setup);
        }
        _ => {}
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
}
