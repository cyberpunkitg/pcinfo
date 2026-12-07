# Third-party notices

PC Info is built from its own code plus the libraries and files below. No code from closed-source
programs (HWiNFO, GPU-Z, OCCT, AIDA64, CrystalDiskMark...) is used. PC Info itself does not declare a
license yet; every component below allows use in a closed or open program under the terms listed.

## Rust crates (direct dependencies)

| Crate | Version | License | Used for |
|---|---|---|---|
| eframe / egui | 0.38 | MIT OR Apache-2.0 | window, UI; eframe brings wgpu (MIT OR Apache-2.0), used for the GPU tests too |
| egui_plot | 0.39 | MIT OR Apache-2.0 | plots |
| windows | 0.101 | MIT OR Apache-2.0 | Windows API |
| wmi | 0.18 | MIT OR Apache-2.0 | WMI queries |
| chrono | 0.4 | MIT OR Apache-2.0 | dates and times |
| serde, serde_json | 1.0 | MIT OR Apache-2.0 | settings, reports, history |
| roxmltree | 0.21 | MIT OR Apache-2.0 | XML (event log) |
| faer | 0.24.4 | MIT | Linpack stress test (blocked LU), CPU benchmark (matrix multiply) |
| rayon | 1.12 | MIT OR Apache-2.0 | threads for faer |
| pollster | 1.0.3 | MIT OR Apache-2.0 | waiting on wgpu futures |
| cc (build) | 1.13 | MIT OR Apache-2.0 | building the ADLX shim |

All transitive dependencies (`cargo metadata`) are under permissive licenses: MIT, Apache-2.0, Zlib, BSD-2/3-Clause,
ISC, BSL-1.0, Unicode-3.0, Unlicense, 0BSD; the default egui fonts are under OFL-1.1 and the Ubuntu Font Licence.
Where a crate offers a choice that includes a copyleft license (LGPL/GPL), the permissive option is the one used.

## AMD ADLX SDK

`third_party/adlx/` holds the ADLX headers (AMD, see `ADLX SDK License Agreement.pdf` there). The ADLX runtime
(`amdadlx64.dll`) is part of the AMD graphics driver and is loaded at run time, not shipped.

## NVIDIA NVML

NVIDIA GPUs are read through NVML (`nvml.dll`), which is part of the NVIDIA graphics driver and is loaded at run
time, not shipped. PC Info includes no NVIDIA headers or code: `src/nvml.rs` declares the few functions, structures
and constants it calls (all read-only) from NVIDIA's public NVML API reference documentation and looks them up in
the DLL by name.

## PawnIO modules

`assets/pawnio/AMDFamily17.bin`, `assets/pawnio/RyzenSMU.bin` and `assets/pawnio/IntelMSR.bin` are module
blobs from [namazso/PawnIO.Modules](https://github.com/namazso/PawnIO.Modules) 0.2.12, LGPL-2.1-or-later (full
text in `assets/pawnio/COPYING`). They are embedded unmodified and run by the PawnIO driver, which the user
installs separately (pawnio.eu). PC Info calls only their read functions: SMN/MSR reads, and the SMU table
functions (resolve, refresh, read); IntelMSR's write function is never called. `SmbusPIIX4.bin` is kept for later
and not embedded.

To comply with the LGPL, the module sources are available from the repository above, and the blobs can be
replaced by rebuilding PC Info with other files at the same paths.

## Facts taken from open-source projects

The positions of values in the AMD SMU power-management table (which float is the core voltage, FCLK, PPT...) are
facts about AMD's firmware. PC Info's table (`src/sensors/smu.rs`) was written from the layouts documented in
[LibreHardwareMonitor](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor) (MPL-2.0) and
[ZenStates-Core](https://github.com/irusanov/ZenStates-Core) (GPL-3.0), and checked against readings on a
Ryzen 7 9850X3D. No code from either project is used.
