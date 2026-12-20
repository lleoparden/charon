//! Programs that start with Windows, switched on/off exactly like Task Manager
//! does (the `StartupApproved` flags). Nothing is deleted, so it's always reversible.

use crate::uninstall::{Hive, RegPath};
use anyhow::{Context, Result};
use std::fs;
use std::path::PathBuf;
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY, KEY_WRITE, REG_BINARY};
use winreg::RegValue;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupItem {
    pub name: String,
    pub command: String,
    /// Where it's registered, in words ("Registry (this user)", "Startup folder", ...).
    pub source: String,
    pub enabled: bool,
    /// Needs admin to change (machine-wide entries).
    pub machine_wide: bool,
    approved: RegPath,
    value: String,
}

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";

fn hive_key(h: Hive) -> RegKey {
    RegKey::predef(if h == Hive::Hklm { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER })
}

/// Task Manager's flag: missing or an even first byte means enabled.
fn is_enabled(approved: &RegPath, value: &str) -> bool {
    approved
        .open()
        .and_then(|k| k.get_raw_value(value).ok())
        .map(|v| v.bytes.first().is_none_or(|b| b % 2 == 0))
        .unwrap_or(true)
}

/// Where the program list lives: (Run key, its StartupApproved key, label, machine-wide).
pub struct Sources {
    pub run_keys: Vec<(RegPath, RegPath, &'static str, bool)>,
    pub folders: Vec<(PathBuf, RegPath, &'static str, bool)>,
}

impl Sources {
    pub fn system() -> Self {
        let env = |v: &str| std::env::var_os(v).map(PathBuf::from);
        let mut folders = Vec::new();
        if let Some(a) = env("APPDATA") {
            folders.push((a.join(r"Microsoft\Windows\Start Menu\Programs\Startup"), RegPath::new(Hive::Hkcu, format!(r"{APPROVED}\StartupFolder")), "Startup folder (this user)", false));
        }
        if let Some(p) = env("ProgramData") {
            folders.push((p.join(r"Microsoft\Windows\Start Menu\Programs\StartUp"), RegPath::new(Hive::Hklm, format!(r"{APPROVED}\StartupFolder")), "Startup folder (all users)", true));
        }
        Self {
            run_keys: vec![
                (RegPath::new(Hive::Hkcu, RUN), RegPath::new(Hive::Hkcu, format!(r"{APPROVED}\Run")), "Registry (this user)", false),
                (RegPath::new(Hive::Hklm, RUN), RegPath::new(Hive::Hklm, format!(r"{APPROVED}\Run")), "Registry (all users)", true),
                (RegPath::new(Hive::Hklm, r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Run"), RegPath::new(Hive::Hklm, format!(r"{APPROVED}\Run32")), "Registry (all users, 32-bit)", true),
            ],
            folders,
        }
    }
}

pub fn list(src: &Sources) -> Vec<StartupItem> {
    let mut out = Vec::new();
    for (run, approved, label, machine) in &src.run_keys {
        let Some(k) = run.open() else { continue };
        for (name, v) in k.enum_values().flatten() {
            let command = v.to_string();
            if name.is_empty() || command.is_empty() {
                continue;
            }
            out.push(StartupItem { enabled: is_enabled(approved, &name), name: name.clone(), command, source: label.to_string(), machine_wide: *machine, approved: approved.clone(), value: name });
        }
    }
    for (dir, approved, label, machine) in &src.folders {
        let Ok(rd) = fs::read_dir(dir) else { continue };
        for e in rd.flatten() {
            let file = e.file_name().to_string_lossy().into_owned();
            if file.eq_ignore_ascii_case("desktop.ini") || !e.path().is_file() {
                continue;
            }
            let name = e.path().file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or(file.clone());
            out.push(StartupItem { enabled: is_enabled(approved, &file), name, command: e.path().display().to_string(), source: label.to_string(), machine_wide: *machine, approved: approved.clone(), value: file });
        }
    }
    out.sort_by_key(|i| i.name.to_lowercase());
    out
}

/// Turns an item on or off the way Task Manager does.
pub fn set_enabled(item: &StartupItem, on: bool) -> Result<()> {
    let root = hive_key(item.approved.hive);
    let (k, _) = root.create_subkey_with_flags(&item.approved.path, KEY_READ | KEY_WRITE | KEY_WOW64_64KEY).with_context(|| format!("Cannot open {}", item.approved.display()))?;
    let mut bytes = vec![if on { 0x02 } else { 0x03 }, 0, 0, 0];
    let filetime: u64 = if on {
        0
    } else {
        // Windows FILETIME of "now": 100 ns ticks since 1601.
        (crate::store::now_secs() + 11_644_473_600) * 10_000_000
    };
    bytes.extend(filetime.to_le_bytes());
    k.set_raw_value(&item.value, &RegValue { bytes: bytes.into(), vtype: REG_BINARY }).with_context(|| format!("Cannot change {}", item.name))
}

/// A Task Scheduler task that starts when you sign in or when Windows starts
/// (many updaters and tray tools use these instead of the Run key).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogonTask {
    pub name: String,
    pub path: String,
    pub command: String,
    pub enabled: bool,
}

#[derive(serde::Deserialize)]
struct RawTask {
    #[serde(rename = "TaskName")]
    name: String,
    #[serde(rename = "TaskPath")]
    path: String,
    #[serde(rename = "State")]
    state: String,
    #[serde(rename = "Exec", default)]
    exec: Option<String>,
}

fn ps(script: &str) -> Result<std::process::Output> {
    use std::os::windows::process::CommandExt;
    std::process::Command::new("powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command", script]).creation_flags(0x0800_0000).output().context("Could not run PowerShell")
}

/// PowerShell single-quoted string.
fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Logon/boot tasks that aren't Microsoft's own.
pub fn logon_tasks() -> Result<Vec<LogonTask>> {
    let out = ps("[Console]::OutputEncoding=[Text.Encoding]::UTF8; Get-ScheduledTask | Where-Object { $_.TaskPath -notlike '\\Microsoft\\*' -and ($_.Triggers | Where-Object { $_.CimClass.CimClassName -in 'MSFT_TaskLogonTrigger','MSFT_TaskBootTrigger' }) } | Select-Object TaskName, TaskPath, @{n='State';e={[string]$_.State}}, @{n='Exec';e={[string]($_.Actions | Select-Object -First 1).Execute}} | ConvertTo-Json -Compress")?;
    let text = String::from_utf8_lossy(&out.stdout);
    let text = text.trim();
    if text.is_empty() {
        return Ok(Vec::new());
    }
    let raw: Vec<RawTask> = if text.starts_with('[') { serde_json::from_str(text)? } else { vec![serde_json::from_str(text)?] };
    let mut v: Vec<LogonTask> = raw.into_iter().map(|r| LogonTask { enabled: r.state != "Disabled", command: r.exec.unwrap_or_default().trim_matches('"').to_string(), name: r.name, path: r.path }).collect();
    v.sort_by_key(|t| t.name.to_lowercase());
    Ok(v)
}

pub fn set_task_enabled(t: &LogonTask, on: bool) -> Result<()> {
    if t.path.to_lowercase().starts_with("\\microsoft\\") {
        anyhow::bail!("Windows' own tasks stay as they are.");
    }
    let verb = if on { "Enable-ScheduledTask" } else { "Disable-ScheduledTask" };
    let out = ps(&format!("{verb} -TaskName {} -TaskPath {} -ErrorAction Stop | Out-Null", quote(&t.name), quote(&t.path)))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        anyhow::bail!("Couldn't change {}: {}", t.name, err.lines().find(|l| !l.trim().is_empty()).unwrap_or("access denied (it may need admin)").trim());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logon_tasks_toggle() {
        // Uses the "Charon Dummy Task" made for testing (skips if it isn't there).
        let tasks = logon_tasks().unwrap();
        assert!(tasks.iter().all(|t| !t.path.to_lowercase().starts_with("\\microsoft\\")));
        let Some(t) = tasks.into_iter().find(|t| t.name == "Charon Dummy Task") else { return };
        set_task_enabled(&t, false).unwrap();
        assert!(!logon_tasks().unwrap().iter().find(|x| x.name == t.name).unwrap().enabled);
        set_task_enabled(&t, true).unwrap();
        assert!(logon_tasks().unwrap().iter().find(|x| x.name == t.name).unwrap().enabled);
        assert_eq!(quote("it's"), "'it''s'");
        let ms = LogonTask { path: "\\Microsoft\\Windows\\".into(), ..t };
        assert!(set_task_enabled(&ms, false).is_err());
    }

    #[test]
    fn lists_and_toggles_like_task_manager() {
        let base = format!(r"Software\CharonUnitTest{}S", std::process::id());
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let (run, _) = hkcu.create_subkey(format!(r"{base}\Run")).unwrap();
        run.set_value("Charon Dummy Startup", &r#""C:\CharonTest\dummy.exe" --tray"#).unwrap();
        let t = tempfile::tempdir().unwrap();
        fs::write(t.path().join("Dummy Link.lnk"), b"x").unwrap();
        fs::write(t.path().join("desktop.ini"), b"x").unwrap();
        let src = Sources {
            run_keys: vec![(RegPath::new(Hive::Hkcu, format!(r"{base}\Run")), RegPath::new(Hive::Hkcu, format!(r"{base}\Approved\Run")), "Registry (this user)", false)],
            folders: vec![(t.path().to_path_buf(), RegPath::new(Hive::Hkcu, format!(r"{base}\Approved\StartupFolder")), "Startup folder (this user)", false)],
        };
        let items = list(&src);
        assert_eq!(items.len(), 2, "{items:#?}");
        let d = items.iter().find(|i| i.name == "Charon Dummy Startup").unwrap();
        assert!(d.enabled);
        assert!(d.command.contains("dummy.exe"));

        set_enabled(d, false).unwrap();
        let off = list(&src).into_iter().find(|i| i.name == "Charon Dummy Startup").unwrap();
        assert!(!off.enabled);
        let raw = hkcu.open_subkey(format!(r"{base}\Approved\Run")).unwrap().get_raw_value("Charon Dummy Startup").unwrap();
        assert_eq!((raw.bytes[0], raw.bytes.len()), (3, 12), "same format Task Manager writes");
        assert!(run.get_value::<String, _>("Charon Dummy Startup").is_ok(), "the entry itself is never deleted");

        set_enabled(&off, true).unwrap();
        assert!(list(&src).iter().all(|i| i.enabled));
        let lnk = list(&src).into_iter().find(|i| i.name == "Dummy Link").unwrap();
        set_enabled(&lnk, false).unwrap();
        assert!(!list(&src).into_iter().find(|i| i.name == "Dummy Link").unwrap().enabled);
        hkcu.delete_subkey_all(&base).unwrap();
    }
}
