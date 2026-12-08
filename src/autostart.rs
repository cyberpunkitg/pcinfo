//! "Start with Windows": a Task Scheduler task that starts PC Info hidden in the tray when
//! the user logs on. A task rather than the Run key because a task can run with the
//! highest rights without a UAC prompt at every logon (timings, CPU sensors and frame
//! times need them). Creating such a task needs administrator rights once.
//!
//! The task is made from XML (`schtasks /Create /XML`) because the plain command line
//! would keep Windows' defaults that do not suit a program that stays open: stop after
//! 72 hours, do not start on battery, stop when the laptop goes on battery.

use std::os::windows::process::CommandExt;
use std::process::Command;

const TASK: &str = "PC Info";
/// No console window flashing up for schtasks.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// The argument that starts PC Info hidden in the tray.
pub const TRAY_ARG: &str = "--tray";

fn schtasks(args: &[&str]) -> std::io::Result<std::process::Output> {
    Command::new("schtasks").args(args).creation_flags(CREATE_NO_WINDOW).output()
}

/// The task's XML, or None if there is no task.
fn query() -> Option<String> {
    let o = schtasks(&["/Query", "/TN", TASK, "/XML"]).ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).into_owned())
}

pub fn is_on() -> bool {
    query().is_some()
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// DOMAIN\user of the current user.
fn user() -> String {
    let name = std::env::var("USERNAME").unwrap_or_default();
    match std::env::var("USERDOMAIN") {
        Ok(d) if !d.is_empty() => format!("{d}\\{name}"),
        _ => name,
    }
}

fn task_xml(exe: &str, user: &str) -> String {
    let (exe, user) = (escape(exe), escape(user));
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>Starts PC Info in the tray at logon, with administrator rights and without a UAC prompt. Turn it off in PC Info (Start with Windows).</Description>
  </RegistrationInfo>
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
      <UserId>{user}</UserId>
      <Delay>PT10S</Delay>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>{user}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>false</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <IdleSettings>
      <StopOnIdleEnd>false</StopOnIdleEnd>
      <RestartOnIdle>false</RestartOnIdle>
    </IdleSettings>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>5</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{exe}</Command>
      <Arguments>{TRAY_ARG}</Arguments>
    </Exec>
  </Actions>
</Task>
"#
    )
}

fn exe() -> Result<String, String> {
    std::env::current_exe().map(|p| p.display().to_string()).map_err(|e| e.to_string())
}

fn create() -> Result<(), String> {
    if !crate::win::is_admin() {
        return Err("needs administrator rights once: restart PC Info as administrator and turn it on again".into());
    }
    let xml = task_xml(&exe()?, &user());
    // schtasks wants the file in UTF-16 with a byte order mark.
    let mut bytes = vec![0xFF, 0xFE];
    bytes.extend(xml.encode_utf16().flat_map(|u| u.to_le_bytes()));
    let path = std::env::temp_dir().join(format!("pcinfo-task-{}.xml", std::process::id()));
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
    let o = schtasks(&["/Create", "/TN", TASK, "/XML", &path.display().to_string(), "/F"]);
    let _ = std::fs::remove_file(&path);
    let o = o.map_err(|e| e.to_string())?;
    if o.status.success() {
        Ok(())
    } else {
        Err(format!("Task Scheduler refused: {}", String::from_utf8_lossy(&o.stderr).trim()))
    }
}

pub fn set(on: bool) -> Result<(), String> {
    if on {
        create()
    } else if is_on() {
        let o = schtasks(&["/Delete", "/TN", TASK, "/F"]).map_err(|e| e.to_string())?;
        if o.status.success() { Ok(()) } else { Err(format!("Task Scheduler refused: {}", String::from_utf8_lossy(&o.stderr).trim())) }
    } else {
        Ok(())
    }
}

/// At start: if the task exists but points to another copy of PC Info (a new version in
/// another folder), point it here. Needs administrator rights; otherwise nothing changes.
pub fn sync() {
    let Ok(here) = exe() else { return };
    // schtasks prints in the console code page: compare only plain ASCII paths.
    if !here.is_ascii() || !crate::win::is_admin() {
        return;
    }
    if let Some(xml) = query()
        && !xml.to_lowercase().contains(&escape(&here).to_lowercase())
    {
        let _ = create();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_is_escaped_and_has_no_time_limit() {
        let x = task_xml(r"C:\Games & Tools\pcinfo.exe", r"PC\me");
        assert!(x.contains(r"<Command>C:\Games &amp; Tools\pcinfo.exe</Command>"));
        assert!(x.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"));
        assert!(x.contains("<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>"));
        assert!(x.contains("<Arguments>--tray</Arguments>"));
        assert!(x.contains("<RunLevel>HighestAvailable</RunLevel>"));
    }
}
