//! One PC Info per Windows session: a second start brings the window of the running copy to
//! the front and quits, before it creates a window, a tray icon or any sensor.
//!
//! The running copy holds a named mutex and waits on a named event, both on a thread of
//! their own: that works while the window is hidden and egui draws nothing. The names are
//! `Local\`, so another user signed in on the same PC has a copy of their own.
//!
//! The running copy usually has administrator rights (the "Start with Windows" task) and
//! the second one does not. By default an object made by an elevated process can only be
//! read by others, so both get an explicit security descriptor.

use std::sync::mpsc;
use windows::Win32::Foundation::{HANDLE, HLOCAL, LocalFree, WAIT_ABANDONED, WAIT_FAILED, WAIT_OBJECT_0};
use windows::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::System::Threading::{
    CREATE_EVENT, CreateEventExW, CreateMutexExW, EVENT_MODIFY_STATE, INFINITE, MUTEX_MODIFY_STATE, SYNCHRONIZATION_SYNCHRONIZE, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
use windows::core::HSTRING;

/// How long a copy started by the previous one waits for it to let go of the mutex.
const TAKE_OVER_MS: u32 = 15_000;

/// The name of the mutex and event, or None for a test copy (`PCINFO_RELAUNCHED`), which
/// runs beside the real one. `PCINFO_INSTANCE=<name>` gives test copies a name of their own.
fn name() -> Option<String> {
    match std::env::var("PCINFO_INSTANCE") {
        Ok(n) if !n.is_empty() => Some(format!(r"Local\PCInfo.Single.{n}")),
        _ if std::env::var_os("PCINFO_RELAUNCHED").is_some() => None,
        _ => Some(r"Local\PCInfo.Single".into()),
    }
}

/// SYSTEM and administrators may do everything, any program in this interactive session may
/// use `rights`. The medium label lets copies without administrator rights write to an
/// object made by an elevated one (and keeps sandboxed programs out).
fn sddl(rights: u32) -> String {
    format!("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;{rights:#x};;;IU)S:(ML;;NW;;;ME)")
}

/// Calls `make` with security attributes for `rights`.
fn with_security<T>(rights: u32, make: impl FnOnce(*const SECURITY_ATTRIBUTES) -> windows::core::Result<T>) -> windows::core::Result<T> {
    let mut sd = PSECURITY_DESCRIPTOR::default();
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(&HSTRING::from(sddl(rights)), SDDL_REVISION_1, &mut sd, None)?;
        let sa = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd.0, bInheritHandle: false.into() };
        let r = make(&sa);
        LocalFree(Some(HLOCAL(sd.0)));
        r
    }
}

/// Opens or creates the mutex and the (auto-reset) event. Only the rights needed are asked
/// for: asking for more fails when the other copy is the elevated one.
fn objects(name: &str) -> windows::core::Result<(HANDLE, HANDLE)> {
    let rights = SYNCHRONIZATION_SYNCHRONIZE.0 | MUTEX_MODIFY_STATE.0;
    let mutex = with_security(rights, |sa| unsafe { CreateMutexExW(Some(sa), &HSTRING::from(name), 0, rights) })?;
    let rights = SYNCHRONIZATION_SYNCHRONIZE.0 | EVENT_MODIFY_STATE.0;
    let event = with_security(rights, |sa| unsafe { CreateEventExW(Some(sa), &HSTRING::from(format!("{name}.Show")), CREATE_EVENT(0), rights) })?;
    Ok((mutex, event))
}

/// Returns true if this copy should go on, false if another one runs (it has been asked to
/// show its window if `show`) and this one should quit.
///
/// `previous`: None for a normal start. For a copy started by one that is quitting
/// (administrator rights, update, lost GPU device), whether that one still runs after
/// `update::after_start` waited for it: then it hangs, and this copy goes on regardless and
/// takes the mutex over when it gets free.
pub fn claim(previous: Option<bool>, show: bool) -> bool {
    let Some(name) = name() else { return true };
    let (tx, rx) = mpsc::channel();
    let thread = std::thread::Builder::new().name("single-instance".into()).spawn(move || hold(&name, previous, show, tx));
    // Without the thread there is no check, but PC Info still has to start.
    thread.is_err() || rx.recv().unwrap_or(true)
}

/// The thread that owns the mutex (a mutex belongs to a thread) until the process ends, and
/// shows the window whenever another start asks for it.
fn hold(name: &str, previous: Option<bool>, show: bool, go_on: mpsc::Sender<bool>) {
    let Ok((mutex, event)) = objects(name) else {
        let _ = go_on.send(true);
        return;
    };
    let wait = if previous == Some(false) { TAKE_OVER_MS } else { 0 };
    // "Abandoned": the copy that had it was ended without cleaning up. It is ours all the same.
    let mut mine = matches!(unsafe { WaitForSingleObject(mutex, wait) }, WAIT_OBJECT_0 | WAIT_ABANDONED);
    if !mine && previous != Some(true) {
        if show {
            unsafe {
                // If Windows lets this copy take the focus, the other one may do so instead.
                let _ = AllowSetForegroundWindow(ASFW_ANY);
                let _ = SetEvent(event);
            }
        }
        let _ = go_on.send(false);
        return;
    }
    let _ = go_on.send(true);
    let handles = [event, mutex];
    loop {
        match unsafe { WaitForMultipleObjects(&handles[..if mine { 1 } else { 2 }], false, INFINITE) } {
            WAIT_OBJECT_0 => crate::tray::show_when_ready(),
            WAIT_FAILED => return,
            _ => mine = true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A mutex can be taken again by the thread that has it, so each copy is a thread here.
    fn copy(name: &str, previous: Option<bool>) -> bool {
        let (tx, rx) = mpsc::channel();
        let name = name.to_string();
        std::thread::spawn(move || hold(&name, previous, false, tx));
        rx.recv().unwrap()
    }

    #[test]
    fn second_copy_quits_and_a_restarted_one_goes_on() {
        let name = format!(r"Local\PCInfo.Test.{}", std::process::id());
        assert!(copy(&name, None), "the first copy starts");
        assert!(!copy(&name, None), "the second one quits");
        assert!(copy(&name, Some(true)), "a restarted copy goes on although the old one hangs");
    }

    #[test]
    fn restarted_copy_waits_for_the_old_one() {
        let name = format!(r"Local\PCInfo.TestWait.{}", std::process::id());
        let (held, wait) = mpsc::channel();
        let n = name.clone();
        let old = std::thread::spawn(move || {
            let (mutex, _) = objects(&n).unwrap();
            assert_eq!(unsafe { WaitForSingleObject(mutex, 0) }, WAIT_OBJECT_0);
            held.send(()).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(400));
        });
        wait.recv().unwrap();
        assert!(copy(&name, Some(false)));
        assert!(old.is_finished(), "the new copy started before the old one was gone");
    }
}
