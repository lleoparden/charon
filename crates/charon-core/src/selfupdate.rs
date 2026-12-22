//! Charon's own updates from its GitHub releases. The download is checked against the
//! SHA-256 published in the release notes before it replaces the running exe.

use anyhow::{Context, Result, bail, ensure};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};

const API: &str = "https://api.github.com/repos/lleoparden/charon/releases/latest";
const NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    pub notes: String,
    pub url: String,
    pub sha256: String,
}

/// "v0.14.2" or "0.14.2" -> (0, 14, 2).
pub fn parse_version(v: &str) -> Option<(u32, u32, u32)> {
    let mut it = v.trim().trim_start_matches('v').split('.').map(|p| p.parse::<u32>().ok());
    Some((it.next()??, it.next()??, it.next().flatten().unwrap_or(0)))
}

pub fn is_newer(latest: &str, current: &str) -> bool {
    matches!((parse_version(latest), parse_version(current)), (Some(a), Some(b)) if a > b)
}

/// Uses Windows' own curl.exe, so Charon needs no HTTP library.
fn curl(args: &[&str]) -> Result<Vec<u8>> {
    let out = crate::tool("curl.exe")
        .args(["-sSLf", "--connect-timeout", "20", "--speed-limit", "1000", "--speed-time", "30", "-A", "Charon-updater"])
        .args(args)
        .creation_flags(NO_WINDOW)
        .output()
        .context("curl.exe is missing")?;
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(out.stdout)
}

/// The latest release, read-only.
pub fn latest() -> Result<Release> {
    let body = curl(&[API]).context("Couldn't reach GitHub")?;
    parse_release(&String::from_utf8_lossy(&body))
}

fn parse_release(json: &str) -> Result<Release> {
    let v: serde_json::Value = serde_json::from_str(json).context("GitHub sent something unexpected")?;
    let version = v["tag_name"].as_str().context("No version in the release")?.trim_start_matches('v').to_string();
    let notes = v["body"].as_str().unwrap_or("").replace("\r\n", "\n");
    let url = v["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|a| a["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case("charon.exe")))
        .and_then(|a| a["browser_download_url"].as_str())
        .context("The release has no charon.exe")?
        .to_string();
    let sha256 = notes
        .lines()
        .find_map(|l| l.trim().strip_prefix("SHA-256:"))
        .map(|h| h.trim().to_ascii_lowercase())
        .filter(|h| h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit()))
        .context("The release notes have no SHA-256, so the download can't be checked")?;
    let notes = notes.lines().take_while(|l| !l.trim().starts_with("SHA-256:")).collect::<Vec<_>>().join("\n").trim().to_string();
    Ok(Release { version, notes, url, sha256 })
}

fn sha256_of(path: &Path) -> Result<String> {
    // certutil ships with Windows; no hashing crate needed.
    let out = crate::tool("certutil").args(["-hashfile"]).arg(path).arg("SHA256").creation_flags(NO_WINDOW).output()?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines().map(|l| l.replace(' ', "").to_ascii_lowercase()).find(|l| l.len() == 64 && l.chars().all(|c| c.is_ascii_hexdigit())).context("Couldn't hash the download")
}

/// Downloads the release, checks it, and puts it in place of `exe` (the running Charon).
/// The old exe is kept as `charon.exe.old` and removed on the next start.
pub fn install(r: &Release, exe: &Path) -> Result<()> {
    ensure!(r.url.starts_with("https://github.com/lleoparden/charon/releases/download/"), "Unexpected download address: {}", r.url);
    let new = exe.with_extension("exe.new");
    let _ = std::fs::remove_file(&new);
    curl(&["-o", &new.to_string_lossy(), &r.url]).context("Download failed")?;
    let got = sha256_of(&new)?;
    if got != r.sha256 {
        let _ = std::fs::remove_file(&new);
        bail!("The download doesn't match the release's SHA-256, so it wasn't used.");
    }
    swap(exe, &new)
}

/// Windows lets a running exe be renamed, not overwritten: rename it away, then move the new one in.
pub fn swap(exe: &Path, new: &Path) -> Result<()> {
    let old = old_path(exe);
    let _ = std::fs::remove_file(&old);
    std::fs::rename(exe, &old).context("Couldn't set the old version aside")?;
    if let Err(e) = std::fs::rename(new, exe) {
        let _ = std::fs::rename(&old, exe); // put the working version back
        return Err(e).context("Couldn't put the new version in place");
    }
    Ok(())
}

pub fn old_path(exe: &Path) -> PathBuf {
    exe.with_extension("exe.old")
}

/// Removes the previous version left by an update (it was still running then).
pub fn clean_old(exe: &Path) {
    let _ = std::fs::remove_file(old_path(exe));
}

/// The installer's entry in Windows' list of installed apps (AppId in installer/charon.iss).
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{7C1B5E0A-3F0D-4E57-9B1C-5D0C4A9E2F61}_is1";

/// After an update, Windows' installed apps list should show the new version too.
/// Does nothing for a Charon that wasn't installed with the setup.
pub fn note_installed_version(exe: &Path, version: &str) {
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE};
    let hklm = winreg::RegKey::predef(HKEY_LOCAL_MACHINE);
    let Ok(k) = hklm.open_subkey_with_flags(UNINSTALL_KEY, KEY_READ | KEY_SET_VALUE) else { return };
    let dir: String = k.get_value("InstallLocation").unwrap_or_default();
    if exe.parent().is_some_and(|p| p.as_os_str().eq_ignore_ascii_case(dir.trim_end_matches('\\'))) {
        let _ = k.set_value("DisplayVersion", &version);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions() {
        assert!(is_newer("v0.15.0", "0.14.0"));
        assert!(is_newer("0.14.10", "0.14.9"));
        assert!(!is_newer("v0.14.0", "0.14.0"));
        assert!(!is_newer("garbage", "0.14.0"));
    }

    #[test]
    fn reads_release_and_its_hash() {
        let h = "a".repeat(64);
        let json = format!(r#"{{"tag_name":"v0.15.0","body":"New in 0.15.0:\r\n- stuff\r\n\r\nSHA-256: {}","assets":[{{"name":"charon.exe","browser_download_url":"https://github.com/lleoparden/charon/releases/download/v0.15.0/charon.exe"}}]}}"#, h.to_uppercase());
        let r = parse_release(&json).unwrap();
        assert_eq!((r.version.as_str(), r.sha256.as_str(), r.notes.as_str()), ("0.15.0", h.as_str(), "New in 0.15.0:\n- stuff"));
        assert!(parse_release(r#"{"tag_name":"v1.0.0","body":"no hash","assets":[]}"#).is_err());
    }

    #[test]
    fn swaps_and_keeps_old() {
        let d = tempfile::tempdir().unwrap();
        let (exe, new) = (d.path().join("charon.exe"), d.path().join("charon.exe.new"));
        std::fs::write(&exe, "old").unwrap();
        std::fs::write(&new, "new").unwrap();
        swap(&exe, &new).unwrap();
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(old_path(&exe)).unwrap(), "old");
        clean_old(&exe);
        std::fs::write(&new, "abc").unwrap();
        assert_eq!(sha256_of(&new).unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert!(!old_path(&exe).exists());
    }

    #[test]
    fn refuses_foreign_downloads() {
        let r = Release { version: "9.9.9".into(), notes: String::new(), url: "https://evil.example/charon.exe".into(), sha256: "0".repeat(64) };
        assert!(install(&r, Path::new(r"C:\nowhere\charon.exe")).is_err());
    }
}
