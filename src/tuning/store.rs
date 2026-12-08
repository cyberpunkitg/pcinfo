//! Presets, the "applied but not confirmed" state and the Windows startup entry, plus the
//! three operations that change the GPU: apply a preset, reset to stock, confirm.
//!
//! Files in `%LOCALAPPDATA%\pcinfo\`:
//! - `tuning_presets.json`: the user's presets;
//! - `tuning_state.json`: the preset PC Info applied last, when, and whether the user has
//!   confirmed it is stable. Written *before* the driver is touched, so a crash during
//!   applying is caught too.

use super::{GpuTuner, Settings};
use crate::tuning_log;
use chrono::{DateTime, Local, Utc};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Preset {
    pub id: u64,
    pub name: String,
    /// GPU name the preset was made for.
    pub gpu: String,
    pub settings: Settings,
    /// Date the user confirmed it stable (cleared when the settings change).
    #[serde(default)]
    pub stable: Option<String>,
    /// Apply at Windows startup (only allowed when stable).
    #[serde(default)]
    pub startup: bool,
}

impl Preset {
    pub fn new(name: String, gpu: String, settings: Settings) -> Preset {
        let id = Utc::now().timestamp_nanos_opt().unwrap_or_default() as u64;
        Preset { id, name, gpu, settings, stable: None, startup: false }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub gpu: String,
    pub preset_id: u64,
    pub preset: String,
    pub settings: Settings,
    /// RFC 3339.
    pub applied_at: String,
    pub confirmed: bool,
}

impl State {
    pub fn applied(&self) -> Option<DateTime<Local>> {
        DateTime::parse_from_rfc3339(&self.applied_at).ok().map(|t| t.with_timezone(&Local))
    }
}

fn dir() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("pcinfo"))
}

pub(crate) fn read_json<T: for<'de> Deserialize<'de>>(name: &str) -> Option<T> {
    // A file saved by Notepad or PowerShell may start with a UTF-8 BOM, which serde rejects.
    let text = std::fs::read_to_string(dir()?.join(name)).ok()?;
    serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()
}

/// Write through a temporary file so a crash never leaves half a file.
pub(crate) fn write_json<T: Serialize>(name: &str, v: &T) -> Result<(), String> {
    let d = dir().ok_or("LOCALAPPDATA is not set")?;
    std::fs::create_dir_all(&d).map_err(|e| e.to_string())?;
    let tmp = d.join(format!("{name}.tmp"));
    std::fs::write(&tmp, serde_json::to_string_pretty(v).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, d.join(name)).map_err(|e| e.to_string())
}

pub fn presets() -> Vec<Preset> {
    read_json("tuning_presets.json").unwrap_or_default()
}

pub fn save_presets(p: &[Preset]) -> Result<(), String> {
    write_json("tuning_presets.json", &p)
}

pub fn state() -> Option<State> {
    read_json("tuning_state.json")
}

fn save_state(s: &State) -> Result<(), String> {
    write_json("tuning_state.json", s)
}

fn clear_state() {
    if let Some(d) = dir() {
        let _ = std::fs::remove_file(d.join("tuning_state.json"));
    }
}

// ---------------------------------------------------------------------------------------------
// Windows startup entry (HKCU Run: needs no administrator rights, unlike a logon task)

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "PC Info GPU tuning";

/// Whether PC Info has to run at logon: to check an unconfirmed preset after a restart, or
/// to apply the stable preset chosen for startup.
fn startup_needed(presets: &[Preset], state: Option<&State>) -> bool {
    state.is_some_and(|s| !s.confirmed) || presets.iter().any(|p| p.startup && p.stable.is_some())
}

pub fn startup_entry() -> Option<String> {
    crate::win::reg_string_in(windows::Win32::System::Registry::HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE)
}

/// Adds or removes the startup entry to match what is needed now.
pub fn sync_startup() -> Result<(), String> {
    let need = startup_needed(&presets(), state().as_ref());
    if need {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let cmd = format!("\"{}\" --startup", exe.display());
        if startup_entry().as_deref() != Some(cmd.as_str()) {
            crate::win::hkcu_set_string(RUN_KEY, RUN_VALUE, &cmd)?;
        }
    } else if startup_entry().is_some() {
        crate::win::hkcu_delete_value(RUN_KEY, RUN_VALUE)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Operations

fn log(source: &str, gpu: &str, state: String, stock: bool) {
    tuning_log::record(source, gpu, state, stock);
}

/// Applies `settings` (already clamped and confirmed by the user). `confirmed` is true only
/// for a stable preset applied at startup. Returns notes for the user (values the driver
/// reports differently afterwards).
pub fn apply(tuner: &dyn GpuTuner, preset: &Preset, settings: &Settings, confirmed: bool) -> Result<Vec<String>, String> {
    let st = State {
        gpu: tuner.name().to_string(),
        preset_id: preset.id,
        preset: preset.name.clone(),
        settings: settings.clone(),
        applied_at: Local::now().to_rfc3339(),
        confirmed,
    };
    // The flag goes to disk before the driver is touched.
    save_state(&st)?;
    let startup = sync_startup().err();
    if let Err(e) = tuner.apply(settings) {
        clear_state();
        let _ = sync_startup();
        if let Ok(c) = tuner.caps() {
            let (text, stock) = c.state.clone().unwrap_or(("Unknown".into(), false));
            log("applied", tuner.name(), format!("{text} (applying \"{}\" failed)", preset.name), stock);
        }
        return Err(e);
    }
    let mut notes = Vec::new();
    match tuner.caps() {
        Ok(c) => {
            let diff = settings.mismatches(&c);
            if !diff.is_empty() {
                notes.push(format!("The driver reports different values than requested: {}.", diff.join("; ")));
            }
        }
        Err(e) => notes.push(format!("Could not read the values back: {e}")),
    }
    if let Some(e) = startup {
        notes.push(format!("Could not add PC Info to Windows startup ({e}): after a restart the preset will not be checked until you open PC Info."));
    }
    let what = if confirmed { "applied at startup" } else { "not confirmed yet" };
    log("applied", tuner.name(), format!("Preset \"{}\" ({what}): {}", preset.name, settings.describe(None)), settings.is_stock());
    Ok(notes)
}

/// Factory settings now. `why` goes into the tuning log ("by the user", or the guard's reason).
pub fn reset(tuner: &dyn GpuTuner, why: &str) -> Result<(), String> {
    let r = tuner.reset();
    if r.is_ok() {
        clear_state();
    }
    let _ = sync_startup();
    let text = match &r {
        Ok(()) => format!("Stock (reset {why})"),
        Err(e) => format!("Reset {why} failed: {e}"),
    };
    log("applied", tuner.name(), text, r.is_ok());
    r
}

/// The user says the applied preset is stable: no more reset after a crash, and the preset
/// is marked stable if it still has the settings that were applied.
pub fn confirm() -> Result<(), String> {
    let mut st = state().ok_or("No preset is waiting for confirmation")?;
    st.confirmed = true;
    save_state(&st)?;
    let mut list = presets();
    if let Some(p) = list.iter_mut().find(|p| p.id == st.preset_id && p.settings == st.settings) {
        p.stable = Some(Local::now().format("%Y-%m-%d").to_string());
        save_presets(&list)?;
    }
    log("applied", &st.gpu, format!("Preset \"{}\" confirmed stable: {}", st.preset, st.settings.describe(None)), st.settings.is_stock());
    sync_startup()
}

/// Forgets the state file without touching the driver (it already went back to stock).
pub fn forget_state(gpu: &str, why: &str) {
    clear_state();
    let _ = sync_startup();
    log("applied", gpu, format!("Stock ({why})"), true);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_only_when_needed() {
        let mut p = Preset::new("A".into(), "GPU".into(), Settings::default());
        let st = State { gpu: "GPU".into(), preset_id: p.id, preset: "A".into(), settings: Settings::default(), applied_at: String::new(), confirmed: false };
        assert!(!startup_needed(std::slice::from_ref(&p), None));
        assert!(startup_needed(&[], Some(&st)));
        assert!(!startup_needed(&[], Some(&State { confirmed: true, ..st.clone() })));
        // A startup preset counts only once it is stable.
        p.startup = true;
        assert!(!startup_needed(std::slice::from_ref(&p), None));
        p.stable = Some("2026-12-06".into());
        assert!(startup_needed(&[p], None));
    }
}
