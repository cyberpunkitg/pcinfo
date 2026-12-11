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
| roxmltree | 0.21 | MIT OR Apache-2.0 | XML (event log, NVIDIA product list) |
| ureq (+ native-tls, schannel) | 3.6 | MIT OR Apache-2.0 | HTTPS for the driver / BIOS update checks |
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

## NVIDIA NVAPI headers (MIT)

G-SYNC is read through NVAPI (`nvapi64.dll`), which is part of the NVIDIA graphics driver and is loaded at run
time, not shipped. `src/nvapi.rs` declares the few interface numbers, function signatures and the
`NV_GET_VRR_INFO_V1` structure it calls (all read-only), taken from NVIDIA's public NVAPI headers
([NVIDIA/nvapi](https://github.com/NVIDIA/nvapi), `nvapi.h` and `nvapi_interface.h`), which carry this notice:

```
SPDX-FileCopyrightText: Copyright (c) 2019-2026 NVIDIA CORPORATION & AFFILIATES. All rights reserved.
SPDX-License-Identifier: MIT

Permission is hereby granted, free of charge, to any person obtaining a
copy of this software and associated documentation files (the "Software"),
to deal in the Software without restriction, including without limitation
the rights to use, copy, modify, merge, publish, distribute, sublicense,
and/or sell copies of the Software, and to permit persons to whom the
Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in
all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT.  IN NO EVENT SHALL
THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING
FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
DEALINGS IN THE SOFTWARE.
```

## PawnIO modules

`assets/pawnio/AMDFamily17.bin`, `assets/pawnio/RyzenSMU.bin`, `assets/pawnio/IntelMSR.bin` and `assets/pawnio/IntelMCHBAR.bin` are module
blobs from [namazso/PawnIO.Modules](https://github.com/namazso/PawnIO.Modules) 0.2.12, LGPL-2.1-or-later (full
text in `assets/pawnio/COPYING`). They are embedded unmodified and run by the PawnIO driver, which the user
installs separately (pawnio.eu). PC Info calls only their read functions: SMN/MSR reads, and the SMU table
functions (resolve, refresh, read), the MCHBAR register reads; IntelMSR's write function is never called and
IntelMCHBAR has none. The Intel memory controller register layout (offsets and bit fields, facts only, no code) is
the one documented in Intel's datasheets and used by memtest86+ (`system/imc/x86/intel_adl.c`). `SmbusPIIX4.bin` (embedded since 0.1.15)
is called only for SMBus read transactions on port 0 (DDR5 SPD hub device type and temperature registers), holding the shared
`Global\Access_SMBUS.HTP.Method` mutex; it never switches the port and never writes. The SPD5118 register layout is JEDEC's. `LpcIO.bin` (embedded since 0.1.15)
reads the motherboard's Nuvoton Super I/O hardware monitor: the writes are selections (config-mode key and exit, logical-device
select, the hardware monitor's index and bank-select registers) and, when the BIOS locked the monitor's ports, clearing that
lock (CR28 bit 4, set again on the next boot), under the shared `Global\Access_ISABUS.HTP.Method` mutex.
The NCT67xx register facts are from Nuvoton's datasheets as documented by the Linux `nct6775` driver (facts only, no code).

To comply with the LGPL, the module sources are available from the repository above, and the blobs can be
replaced by rebuilding PC Info with other files at the same paths.

## Facts taken from open-source projects

The positions of values in the AMD SMU power-management table (which float is the core voltage, FCLK, PPT...) are
facts about AMD's firmware. PC Info's table (`src/sensors/smu.rs`) was written from the layouts documented in
[LibreHardwareMonitor](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor) (MPL-2.0) and
[ZenStates-Core](https://github.com/irusanov/ZenStates-Core) (GPL-3.0), and checked against readings on a
Ryzen 7 9850X3D. No code from either project is used.

## egui-phosphor 0.15 and the Phosphor icon font

- egui-phosphor: https://github.com/amPerl/egui-phosphor, MIT OR Apache-2.0 (used under MIT).
- Phosphor Icons (the embedded font, Regular weight): https://github.com/phosphor-icons/core, MIT License,
  Copyright (c) 2023 Phosphor Icons.

## image 0.25 (JPEG and PNG decoding for the background picture)

- image: https://github.com/image-rs/image, MIT OR Apache-2.0 (used under MIT).
- zune-jpeg: https://github.com/etemesi254/zune-image, MIT OR Apache-2.0 OR Zlib (used under MIT).
- png: https://github.com/image-rs/image-png, MIT OR Apache-2.0 (used under MIT).
