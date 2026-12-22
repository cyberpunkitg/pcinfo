# PC Info

Hardware information and monitoring for Windows (Rust + egui).

```powershell
cargo run --release            # window
cargo run --release -- --dump  # every tab as JSON + a sensor snapshot, no window
cargo run --release -- --export  # save the HTML + JSON report to Documents\PC Info reports, no window
cargo run --release -- --tab pcie  # open on a given tab
cargo run --release -- --tab sensors --page gpu  # sensors page: cpu, mem, disk, net, gpu, custom, combined
cargo run --release -- --stress cpu 60      # a stress test without a window (see `--stress` alone for the list)
cargo run --release -- --stress 3d 600 save # ... and write its HTML report and history entry
cargo run --release -- --bench cpu memory gpu disk=C  # benchmarks without a window
cargo run --release -- --bench score gpu=uhd          # ... on the GPU whose name contains "uhd" (also for --stress)
cargo run --release -- --log 600            # record every sensor to a CSV file for 10 minutes, no window
cargo run --release -- --latency 30 out.txt # DPC / ISR times per driver for 30 s (administrator)
```

`pcinfo --startup` is what the Windows startup entry runs (added only while a GPU preset waits for
confirmation or a stable preset is set to apply at startup): crash check, then that preset, no window.

Set `PCINFO_PROFILE` to a file path to log UI frame time and CPU use every 3 seconds (add
`PCINFO_PROFILE_PASSIVE=1` to see the real frame rhythm instead of forcing repaints).
`PCINFO_GFX=dx12|vulkan|gl` picks the renderer, for comparing smoothness.

Building needs the MSVC Build Tools (the ADLX shim in `native/` is C++).

Tabs: Home (Board View), Overview, Games, Sensors, CPU, GPU, Motherboard & BIOS, PCIe, Storage, Memory, Display (with DDC/CI monitor controls), GPU Tuning (AMD and NVIDIA, presets with crash protection), Stress tests, Benchmarks, Crash history, OS & Drivers, Network & Audio, Peripherals / USB (with a live connect/disconnect log), Processes (live list, details, end process). Plan, architecture and what each later feature
can and cannot do on this hardware: [ROADMAP.md](ROADMAP.md).

**Home / Board View**: a map of the motherboard with every connector under its printed name: green when something is
plugged in, grey when free, a ring when the hardware cannot tell. The CPU socket, the GPU slot and the SSDs show live
temperatures; hovering shows the device, its link and whether the CPU or the chipset feeds it; a click opens the
device in its tab. Beside it are the displays, the USB tree and "Unassigned devices" (anything with no known
connector); below it a table of all connectors. Any board gets a map drawn from its SMBIOS tables; boards with a file
in [`layouts/`](layouts) get their real layout. Right-click the map, "Edit layout", to drag connectors (Shift
resizes) and to say what is on a fan header, SATA or rear port; the result is saved in
`%LOCALAPPDATA%\pcinfo\layouts`. To add a board, put such a file in `layouts/` next to `pcinfo.exe`; its `product`
must be part of the board's SMBIOS product name.

**Home** shows the board with its devices, the live cards, and beside the board what needs attention, the last game and
what keeps the PC busy (the limit, the network, the top programs),
today's highest temperatures and power, and the crashes of the last 30 days.

**Games**: play time per day and frame rates per session for every game, and the settings of AMD Software: Anti-Lag,
Chill, Boost, Enhanced Sync, VSync, FPS limit, Fluid Motion Frames, FSR upgrades, Super Resolution, sharpening,
anti-aliasing, tessellation, video upscaling, FreeSync, scaling, color. "All games" changes them for the whole GPU;
each game can have its own. AMD's public API (ADLX) has no per-game settings, so PC Info switches a game's settings on
when its program starts and puts the old ones back when it ends (it has to run, the tray is enough; after a crash it
does so at its next start). AMD Software's profile files are never written; its play history
(`%LOCALAPPDATA%\AMD\CN`) is read from a copy. Settings need an AMD graphics card.

**Checkup** (top of the Overview, with a short status on Home): every row any tab marked yellow or red, in one list, problems first, each
linking to its tab.

**More sensors**: DDR5 module temperatures from the SPD hubs (AMD chipsets, PawnIO, administrator; read-only SMBus
transactions under the shared SMBus mutex), laptop battery (charge, charge/discharge power, voltage; health and
cycle count on the Overview), network latency (ping, jitter and packet loss to the router, and to 1.1.1.1 when
turned on), motherboard fans, voltages and temperatures from the Nuvoton Super I/O chip (PawnIO, administrator; on
boards where the BIOS locked the chip's monitor ports, PC Info clears that lock until the next boot), and DPC / ISR latency per driver like LatencyMon (Sensors tab, "DPC latency", administrator).

**Sensors tab tools**: "Record CSV" writes every sensor once per sample to `Documents\PC Info reports` (also while
in the tray); "Alerts" sends a Windows notification when CPU, GPU, hotspot, VRM or drive temperature, RAM load or
battery charge stays past a limit (each with its own limit, delay and switch).

**Game sessions** (Benchmarks tab): every game played for a minute or more with the overlay on, or with "Record game
sessions" ticked, is saved with its play time, average FPS, 1 % and 0.1 % lows, hitches over 50 ms and the highest CPU
and GPU temperatures, so the same game can be compared before and after a change.

**Limited by** (Sensors tab, overlay, game sessions): what holds performance back now: CPU power / current limits
(PPT, TDC, EDC) or temperature limit, GPU power limit or temperature, GPU-bound, or CPU-bound (the GPU waits for one
busy CPU thread). Game sessions also record the GPU tuning state, and games played with more than one state are
compared by it.

**Health over time**: SSD wear per day with a forecast of when the drive reaches its rated endurance (Storage tab);
Windows startup time, what slowed it and the startup programs (OS tab, administrator); a cooling check in the stress
history (degrees above the case air per watt, against the first runs of the same test); Wi-Fi signal, strength,
channel and link rates.

**Copy system card** (top bar): the PC's specs as a Markdown table or Discord text, without the computer name or
serial numbers. The overlay can be dragged anywhere ("Move"), or put in a corner, at 75-200 % size.

**Resizable BAR**: the Motherboard & BIOS tab checks it three ways: the size of the window the BIOS gave the card (any GPU, any Windows: 256 MB means off, a window as large as VRAM means on, and a window placed above 4 GB means Above 4G Decoding is on), Windows' D3D12 GPU upload heaps (Windows 11 24H2+) and AMD Smart Access Memory (ADLX). NVIDIA cards also show their BAR1 size from NVML. When it is off, the tab says what to change (and whether the PC boots in Legacy/CSM mode, which rules it out). The GPU tab lists every PCI memory window of the card.

**Export report** (top bar) saves every tab, the USB log, the process list and a sensor snapshot as one
self-contained HTML page plus a JSON file in `Documents\PC Info reports`.

**Tray**: PC Info shows an icon in the notification area; its tooltip has CPU load and temperature, GPU
temperature and RAM load, left click brings the window back, right click has Open and Exit. With **Close to
tray** (bottom of the side bar) the window's close button hides it and PC Info keeps running (USB log, GPU tuning
crash protection); starting PC Info again brings back the hidden copy.

**Stress tests**: CPU, CPU + RAM, Linpack, Memory, 3D Adaptive (Steady / Variable / Switch / Coil whine), VRAM,
Storage, Power (CPU + GPU), Monitoring only and Combined. Every test checks its results and names where an error
happened (thread, address, pixel, drive offset); limits on temperatures, power and voltages stop a run. Test
plans run tests one after another (also while the window is hidden in the tray). After each run an HTML report
with charts goes to `Documents\PC Info reports` and the run goes into the history (with the GPU tuning preset
applied at the time); optionally a clean 3D run of 10 minutes or more marks the applied preset stable.

**Benchmarks**: CPU (six kinds of work, one thread and all threads, in points), memory (read / write / copy speed,
delay of each cache level and the RAM), GPU (FP32 TFLOPS, video memory speed), a drive (sequential and random 4 KB
reads and writes, 1 and 32 at once). Results are kept with the GPU preset applied at the time and can be compared
with any earlier result.

**3D score** (Benchmarks tab, or `pcinfo --bench score`): two scores for comparing PCs, **gaming** and **work**.
Graphics test 1 draws 16 384 rocks (about 38 million triangles, twice per frame: a shadow map and the picture) with
soft sun shadows, 64 moving lights, HDR and glow, the way games draw; graphics test 2 is the ray-marched tunnel of the
3D stress test (96 steps, 2 noise octaves): long compute loops per pixel. Both render 2560×1440 off screen (monitor
and V-Sync do not matter) after a 3 s warm-up, along the same camera path each time, through Direct3D 12 (Vulkan only
if there is no Direct3D 12; `PCINFO_GPU_BACKEND=vulkan` forces it), and the tab shows what they draw. Two CPU tests
simulate a flock of birds (neighbour search in a grid, like game physics) and check that every round computes the
same result; the rate is the median round's, so a background program waking up does not move it. The gaming CPU
test is a world of 1 048 576 birds (about 55 MB, more than a usual L3 cache) on at most 8 threads, like a game; the
work CPU test is 131 072 birds on every thread.

- Gaming score = weighted harmonic mean of gaming graphics (80 %: 64 × harmonic mean of the frame rates, test 1
  counting 75 %) and gaming CPU (20 %: 690 × the big flock's steps per second).
- Work score = harmonic mean of GPU compute (87 × test 2's frame rate) and CPU (59 × the small flock's steps per
  second), half each.

Points grow with speed. The reference PC (Ryzen 7 9850X3D, RX 9070 XT at −50 mV / +10 % power) scores about 10 000
in each part. Before 0.1.12 there was one 3D score that rated ray marching as high as the game-like test and every
CPU thread fully, so many-core CPUs and some GPUs scored above faster gaming PCs. `PCINFO_BENCH_QUICK=1` runs it at 640×360 for about a second per test (for
checking the code; not saved), `PCINFO_BENCH_SHOT=<folder>` saves the last picture of each graphics test as BMP.

**Administrator rights and the tray**: the window asks for administrator rights (UAC) when it starts, because memory
timings, CPU sensors and disk health need them; declining just starts it without them. The close button hides the
window to the notification area (Exit is in the tray icon's menu), so the USB log and GPU tuning crash protection keep
running. Both are checkboxes at the bottom of the tab list ("Start as administrator", "Close to tray"), saved in
`%LOCALAPPDATA%\pcinfo\settings.json`; `PCINFO_NO_ELEVATE=1` skips the UAC question once. Command-line runs
(`--dump`, `--hwtest`, `--stress`...) never ask.

**One copy at a time**: starting `pcinfo.exe` again (from a shortcut or a macro key) shows the window of the copy that
already runs, also from the tray and when that copy has administrator rights, and quits. Command-line runs are not
affected.

**Start with Windows** (switch at the bottom of the tab list): a Task Scheduler task named "PC Info" starts PC Info
hidden in the tray (`pcinfo --tray`) 10 s after you log on, with administrator rights and without a UAC prompt.
Turning it on needs PC Info to run as administrator once. The task has no time limit and also runs on battery; if
PC Info moves to another folder, the next start as administrator points the task there.

**If PC Info closes by itself**: it writes `%LOCALAPPDATA%\pcinfo\crash.log` (Rust panics with the place in the
code; native crashes with the exception code and the DLL, e.g. a graphics driver) and shows where the file is;
`%LOCALAPPDATA%\pcinfo\startup.log` lists the steps of the last start. If the GPU renderer (wgpu: Direct3D 12 /
Vulkan) cannot open the window, PC Info starts again with OpenGL and keeps using it
(`%LOCALAPPDATA%\pcinfo\renderer-gl.txt`; delete it to try the GPU renderer again). With two or more GPUs the
window is drawn on the GPU of the main screen, so a laptop's NVIDIA/AMD GPU can sleep while PC Info is open.
`PCINFO_CRASH_TEST=panic|native|renderer` checks this handling, `PCINFO_NO_DIALOGS=1` hides the message box.

**NVIDIA GPUs** are read through NVML, the library that comes with the NVIDIA driver (`nvml.dll`; nothing of
NVIDIA's is shipped with PC Info): temperature, board power and its limit, core and memory clocks, usage, fan
speed on the Sensors tab (same names as for AMD, so limits and reports work alike), and on the GPU tab
architecture, CUDA cores, memory bus, VBIOS, power limit range, slowdown / shutdown temperatures, P-state and what
holds the clocks back. NVML has no hotspot, memory temperature or voltage for GeForce cards. A laptop's NVIDIA GPU
sleeps while nothing uses it and NVML would wake it, so on a laptop PC Info asks NVML only while Windows reports
the GPU awake and busy (its power state and Task Manager's load counters, which do not wake it); otherwise the
NVIDIA sensors pause. `pcinfo --hwtest nv.txt` (no administrator rights needed for this part, about 45 s) writes
every NVML read and whether the GPU falls asleep again with and without questions. G-SYNC (supported / on) for monitors
connected to an NVIDIA GPU comes from NVAPI (`nvapi64.dll`, also part of the driver) and shows on the Displays tab,
like FreeSync for AMD; a laptop's built-in screen usually hangs on the integrated GPU, so there it shows only for an
external monitor on the NVIDIA GPU's port. The `== nvidia nvapi` part of `--hwtest` lists what NVAPI says about
each display.

**Several GPUs** (a laptop with integrated and discrete graphics, or two cards): the GPU tests, the 3D score and the
GPU benchmark run on the discrete GPU with the most video memory, or on the one chosen on the Stress or Benchmarks tab
(one choice for both, kept in `%LOCALAPPDATA%\pcinfo\test-gpu.txt`). GPU limits, live values, charts and reports
use only that GPU's sensors, and a clean run marks a tuning preset stable only if it ran on the preset's GPU. The
GPU Tuning tab lists the tunable GPUs, discrete first, each with its own presets.

**NVIDIA tuning** goes through NVML, NVIDIA's documented management library in every driver, and covers what
MSI Afterburner offers except its curve editor: power limit (in % of the default, within the card's range), core
and memory clock offsets, a **max core clock** cap, and **fans**. Offset + cap is the undervolt (the capped clock is
reached at a lower voltage); "Undervolt starting point" fills in +150 MHz and a cap 200 MHz under the top clock.
The driver takes only a fixed fan speed, so PC Info runs the fan curve itself while it runs (also in the tray) and
hands the fans back to automatic control when it exits or the temperature cannot be read. Where the driver refuses
something, the tab says what it answered (with NVML's code). Not offered: the voltage/frequency curve editor and a
voltage offset, which only undocumented NVIDIA interfaces reach. NVIDIA cards start at stock after every restart,
so a crash undoes a preset by itself; a stable preset marked "apply at startup" is applied again at logon. Being
tested on an RTX 3070.

Diagnostics: `PCINFO_GPU_BACKEND=dx12|vulkan` picks the API of the GPU tests, `PCINFO_GPU_TRACE=<file>` logs the
steps of opening the GPU, `PCINFO_STRESS_FAULT=<logical processor>|vram|3d` injects an error to check that a test catches it.

Third-party components and their licenses: [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

## Game overlay

"Game overlay" at the bottom of the tab list (or **Ctrl+Alt+O**, changeable: Ctrl+Shift+O is taken by AMD Software's own overlay) shows a small panel in the top-left corner over
games: frame rate (green from 60, yellow from 30), average, 1 % low, the last frame time and a chart of recent frame
times (hitches in red), then GPU temperature, hotspot, power, load and video memory, CPU temperature, power and load,
and RAM, and a **Sync** line: whether FreeSync / G-SYNC is on for the game's monitor and whether the frame rate is
inside its range ("working", "working (LFC)", or "above range: cap the frame rate"). The panel refreshes every
250 ms by default (100 / 250 / 500 / 1000 ms under the switch) and is built to cost the game next to nothing: its
threads run below normal priority, it redraws only when a value changed, Windows filters the traced events down to
presents, and the driver is asked about VRR only every 15 s. The game is the program in front that draws frames. Clicks pass through the panel and it never takes the
focus. Frame times come from Windows' event tracing (the same events PresentMon uses): nothing is injected into the
game, so anti-cheat systems are not involved. It is visible over borderless and windowed games, not over exclusive
fullscreen. `pcinfo --fps [seconds]` prints the frame rates of the programs that draw.

## Tested hardware

| Machine | CPU | GPU | Memory | What was checked |
|---|---|---|---|---|
| Desktop (ASUS ROG STRIX X870E-H) | Ryzen 7 9850X3D | Radeon RX 9070 XT | DDR5-5600, 2 × 16 GB | everything: sensors incl. SMU table, DDR5 timings, GPU tuning and crash protection, FreeSync, stress tests, benchmarks |
| Laptop MSI GF63 12UC | Core i5-12450H (4 P + 4 E) | UHD Graphics + RTX 3050 Laptop (Optimus) | DDR4-3200, 2 × 8 GB | Intel CPU sensors (per-core temperatures, TjMax and TCC offset, RAPL power, VID), DDR4 timings, P/E core labels, NVIDIA sensors through NVML and the sleeping GPU, GPU choice for tests |
| Laptop MSI (Ryzen 6000) | Ryzen 7 / 5 6000 (Rembrandt) | Radeon 660M + RTX 4050 Laptop | DDR5 | starts and runs the 3D score, AMD integrated GPU through ADLX, NVIDIA through NVML; CPU sensors not checked (no PawnIO) |

Not checked yet: **G-SYNC** (needs a monitor on an NVIDIA GPU's port), Intel desktop CPUs, Intel Core Ultra (Meteor / Arrow / Lunar Lake: no timings yet), NVIDIA desktop cards, Ryzen 5000 and older (CPU sensors and timings are read on Ryzen 7000 / 9000 with DDR5), Radeon RX 6000 / 7000. Intel Arc and Intel integrated graphics show only what Windows reports. **Testers wanted**: run `pcinfo.exe --hwtest` (as administrator, with PawnIO for the CPU part) and open an issue with the file.

## PawnIO (optional)

With the free [PawnIO](https://pawnio.eu) driver installed and PC Info running as administrator, the Memory tab
shows the DDR5 timings the memory controller runs and the Sensors tab shows CPU temperature (Tctl, per CCD) and
package power (AMD Ryzen 7000/9000). From the SMU's power-management table it also shows the core voltage
(VDDCR_VDD), SoC, VDDG, VDDP and VDD_MISC voltages, FCLK / UCLK / MCLK, PPT / TDC / EDC against their limits, and
per-core voltage, power, temperature and clock (Ryzen 9000; table layouts 0x00620105, 0x00621102, 0x00620205,
0x00621202; Ryzen 7000: 0x00540004). The stress tests use the core voltage for their CPU voltage limit.

On Intel Core CPUs (2nd generation and newer) the IntelMSR module gives each core's temperature (read on that core),
the package temperature against TjMax, package / cores / integrated graphics power (RAPL energy counters) and the
core voltage the CPU requests (VID: a request, not a measurement). Hybrid CPUs (12th generation and newer) show P and
E cores on the CPU tab, in the per-core views and in the stress test's core map, and the single-thread benchmark runs
on the P cores only. Memory timings are not read on Intel yet.

The modules come from namazso/PawnIO.Modules (LGPL-2.1, `assets/pawnio/`); only read functions are called.
`pcinfo --hwtest <file>` writes the raw register reads and the whole SMU table to a file. Without a file name (or when
the folder does not exist) it goes to the Desktop as `pcinfo-hwtest.txt` (the real Desktop, also when OneDrive moved
it). Its first line names the version; it is written part by part and ends with `== done` (a crash adds
`== crashed: ...`), and the console says when it has finished.
