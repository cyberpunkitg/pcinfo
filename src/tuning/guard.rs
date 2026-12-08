//! Crash protection and conflict warnings.
//!
//! While a preset is applied but not confirmed, any of these sends the GPU back to stock:
//! - Windows started after the preset was applied without a normal shutdown in between
//!   (crash, freeze or power loss; a shutdown or restart from Windows itself is logged and
//!   keeps the preset waiting for confirmation);
//! - a GPU driver timeout, blue screen or unexpected restart logged since then (black-screen
//!   reports are not counted: Windows files them on monitor wake-ups too);
//! - the driver itself dropped the settings (it goes to stock after a driver timeout): then
//!   only the state is cleared.
//!
//! [`check`] runs when PC Info starts, every 20 s while the GUI is open and a preset waits
//! for confirmation, and at logon through the startup entry (`pcinfo --startup`).

use super::store::{self, State};
use super::{Caps, GpuTuner, tuners};
use chrono::{DateTime, Duration, Local, Utc};

pub const INTERVAL: std::time::Duration = std::time::Duration::from_secs(20);

fn tuner_for(state: &State) -> Option<std::sync::Arc<dyn GpuTuner>> {
    tuners().ok()?.into_iter().find(|t| t.name() == state.gpu)
}

#[derive(Debug, PartialEq)]
enum Decision {
    Keep,
    /// Reset the GPU to stock, with the reason.
    Reset(String),
    /// The driver is at stock already; forget the state.
    Forget,
}

/// What to do about `state`. `clean_shutdown` says whether Windows logged a normal shutdown
/// between two times, `trouble` lists incidents since a time, `at_factory` reads the driver;
/// each is only called when needed.
fn decide(
    state: &State,
    boot: DateTime<Utc>,
    clean_shutdown: impl FnOnce(DateTime<Utc>, DateTime<Utc>) -> bool,
    trouble: impl FnOnce(DateTime<Utc>) -> Vec<(DateTime<Utc>, String)>,
    at_factory: impl FnOnce() -> Option<bool>,
) -> Decision {
    if state.confirmed {
        return Decision::Keep;
    }
    let Some(applied) = state.applied().map(|t| t.with_timezone(&Utc)) else { return Decision::Keep };
    let fmt = |t: DateTime<Utc>| t.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string();
    // A crash or freeze leaves no shutdown event; an unexpected restart is also caught by
    // `trouble` below (Kernel-Power 41, EventLog 6008).
    if boot > applied + Duration::seconds(30) && !clean_shutdown(applied, boot) {
        return Decision::Reset(format!(
            "Windows started at {} after preset \"{}\" was applied at {} and before it was confirmed, without a normal shutdown in between (a crash, freeze or power loss)",
            fmt(boot),
            state.preset,
            fmt(applied)
        ));
    }
    if let Some((t, what)) = trouble(applied).into_iter().next() {
        return Decision::Reset(format!("{what} at {} while preset \"{}\" was not confirmed", fmt(t), state.preset));
    }
    if !state.settings.is_stock() && at_factory() == Some(true) {
        return Decision::Forget;
    }
    Decision::Keep
}

/// Runs the checks; returns a message for the user when it reset something.
pub fn check() -> Option<String> {
    let state = store::state()?;
    if state.confirmed {
        return None;
    }
    let tuner = tuner_for(&state)?;
    let decision = decide(&state, crate::win::boot_time(), crate::collect::stability::clean_shutdown_between, crate::collect::stability::trouble_since, || {
        tuner.caps().ok().and_then(|c| c.at_factory)
    });
    match decision {
        Decision::Keep => None,
        Decision::Reset(reason) => Some(match store::reset(tuner.as_ref(), &format!("by PC Info: {reason}")) {
            Ok(()) => format!("{reason}. The GPU was reset to stock."),
            Err(e) => format!("{reason}. Resetting to stock failed: {e}. Press \"Reset to stock\" or reset it in AMD Software."),
        }),
        // NVIDIA starts at stock after every restart: that is not the driver giving up.
        Decision::Forget if !tuner.keeps_after_restart() && state.applied().is_some_and(|t| crate::win::boot_time() > t.with_timezone(&Utc)) => {
            store::forget_state(&state.gpu, &format!("preset \"{}\" ended with the restart (the NVIDIA driver starts at stock)", state.preset));
            None
        }
        Decision::Forget => {
            store::forget_state(&state.gpu, &format!("the driver dropped preset \"{}\" by itself", state.preset));
            Some(format!(
                "The driver went back to stock by itself while preset \"{}\" was not confirmed. It does this after a GPU driver timeout, so treat the preset as unstable.",
                state.preset
            ))
        }
    }
}

/// Other tools that tune the GPU, and tuning in the driver that PC Info did not apply.
pub fn conflicts(caps: Option<&Caps>, state: Option<&State>) -> Vec<String> {
    let procs = crate::win::process_names();
    let running = |names: &[&str]| names.iter().any(|n| procs.iter().any(|p| p == n));
    let mut out = Vec::new();
    let tools: [(&[&str], &str); 6] = [
        (&["precisionx_x64.exe", "precisionx1.exe", "precision x1.exe"], "EVGA Precision X1"),
        (&["msiafterburner.exe"], "MSI Afterburner"),
        (&["gpu tweak iii.exe", "gputweak.exe", "gputweakiii.exe"], "ASUS GPU Tweak"),
        (&["trixx.exe", "sapphiretrixx.exe"], "Sapphire TRIXX"),
        (&["overdriventool.exe"], "OverdriveNTool"),
        (&["devilzone.exe"], "PowerColor DevilZone"),
    ];
    for (names, tool) in tools {
        if running(names) {
            out.push(format!(
                "{tool} is running. It can apply its own clocks, voltage, power limit and fan curve over PC Info's, also at Windows startup if a profile is set to load. Close it while you use PC Info presets."
            ));
        }
    }
    if running(&["radeonsoftware.exe"]) {
        out.push("AMD Software (Adrenalin) is running. Its Performance › Tuning page changes the same driver settings as PC Info: whichever changes them last wins.".into());
    }
    if let Some(c) = caps
        && c.at_factory == Some(false)
        && !state.is_some_and(|s| s.settings.matches(c))
    {
        let what = c.state.as_ref().map(|s| s.0.clone()).unwrap_or_else(|| "Custom".into());
        out.push(format!("The driver has tuning PC Info did not apply ({what}): set in AMD Software or another tool. Applying a preset or \"Reset to stock\" replaces it."));
    }
    out
}

/// `pcinfo --startup`, from the startup entry at logon: the crash check, then the stable
/// preset chosen for startup. No window.
pub fn run_startup() {
    // The driver and ADLX may not be ready right at logon, and ADLX's init result is final
    // for the process, so wait first.
    std::thread::sleep(std::time::Duration::from_secs(20));
    let reset = check();
    if reset.is_none()
        && let Some(p) = store::presets().into_iter().find(|p| p.startup && p.stable.is_some())
        && let Ok(list) = tuners()
        && let Some(t) = list.iter().find(|t| t.name() == p.gpu)
        && let Ok(caps) = t.caps()
    {
        let (settings, notes) = p.settings.clamp(&caps);
        // Applied only as confirmed and unchanged: if the driver's ranges moved, skip.
        if notes.is_empty() && !settings.matches(&caps) {
            let _ = store::apply(t.as_ref(), &p, &settings, true);
        }
    }
    let _ = store::sync_startup();
    // This process ends now: a software fan curve it started hands the fans back to the
    // driver, and the GUI (tray) starts the curve again for the applied preset.
    crate::fan_curve::stop_all();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tuning::{Knob, Settings};

    fn state(applied: DateTime<Utc>, confirmed: bool) -> State {
        let mut settings = Settings::default();
        settings.values.insert(Knob::Voltage, -80);
        State { gpu: "GPU".into(), preset_id: 1, preset: "Daily".into(), settings, applied_at: applied.to_rfc3339(), confirmed }
    }

    #[test]
    fn decisions() {
        let now = Utc::now();
        let boot = now - Duration::hours(2);
        let none = |_| Vec::new();
        let crashed = |_, _| false;
        let shut_down = |_, _| true;
        let applied = now - Duration::minutes(10);
        // Confirmed: never touched, and the driver is not even asked.
        assert_eq!(decide(&state(applied, true), now, |_, _| panic!(), |_| panic!(), || panic!()), Decision::Keep);
        // Applied before the current boot, no normal shutdown logged: reset.
        let before = state(boot - Duration::minutes(5), false);
        assert!(matches!(decide(&before, boot, crashed, none, || Some(false)), Decision::Reset(_)));
        // Applied before the current boot, Windows shut down normally: keep waiting.
        assert_eq!(decide(&before, boot, shut_down, none, || Some(false)), Decision::Keep);
        // ... unless an unexpected restart is logged too.
        let restart = |t: DateTime<Utc>| vec![(t + Duration::minutes(1), "Unexpected restart".to_string())];
        assert!(matches!(decide(&before, boot, shut_down, restart, || Some(false)), Decision::Reset(r) if r.starts_with("Unexpected restart")));
        // A driver timeout since applying: reset.
        let tdr = |t: DateTime<Utc>| vec![(t + Duration::minutes(3), "GPU driver timeout".to_string())];
        assert!(matches!(decide(&state(applied, false), boot, crashed, tdr, || Some(false)), Decision::Reset(r) if r.starts_with("GPU driver timeout")));
        // The driver went to stock by itself: forget.
        assert_eq!(decide(&state(applied, false), boot, crashed, none, || Some(true)), Decision::Forget);
        // Still running fine: keep waiting for the user.
        assert_eq!(decide(&state(applied, false), boot, crashed, none, || Some(false)), Decision::Keep);
    }
}
