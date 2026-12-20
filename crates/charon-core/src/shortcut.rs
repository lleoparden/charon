//! Start menu and desktop shortcuts to Charon (it's a single exe with no installer).

use anyhow::{Context, Result, ensure};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn start_menu() -> PathBuf {
    std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_default().join(r"Microsoft\Windows\Start Menu\Programs\Charon.lnk")
}

pub fn desktop() -> PathBuf {
    std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default().join(r"Desktop\Charon.lnk")
}

/// Writes a .lnk pointing at `target`, through Windows' own shell (WScript.Shell).
pub fn create(lnk: &Path, target: &Path) -> Result<()> {
    // Paths go in as environment variables, never pasted into the script text.
    let script = "$s = (New-Object -ComObject WScript.Shell).CreateShortcut($env:CHARON_LNK); $s.TargetPath = $env:CHARON_TARGET; $s.WorkingDirectory = Split-Path $env:CHARON_TARGET; $s.Description = 'Charon: free up your C: drive'; $s.Save()";
    if let Some(dir) = lnk.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let out = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("CHARON_LNK", lnk)
        .env("CHARON_TARGET", target)
        .creation_flags(0x0800_0000)
        .output()
        .context("Couldn't run PowerShell")?;
    ensure!(lnk.exists(), "Windows didn't make the shortcut: {}", String::from_utf8_lossy(&out.stderr).trim());
    Ok(())
}

pub fn remove(lnk: &Path) -> Result<()> {
    ensure!(lnk.file_name().is_some_and(|n| n == "Charon.lnk"), "Not Charon's shortcut");
    if lnk.exists() {
        std::fs::remove_file(lnk)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn makes_and_removes_a_shortcut() {
        let d = tempfile::tempdir().unwrap();
        let lnk = d.path().join("it's here").join("Charon.lnk");
        create(&lnk, Path::new(r"C:\Windows\notepad.exe")).unwrap();
        assert!(lnk.exists());
        remove(&lnk).unwrap();
        assert!(!lnk.exists());
        assert!(remove(&d.path().join("Other.lnk")).is_err());
    }
}
