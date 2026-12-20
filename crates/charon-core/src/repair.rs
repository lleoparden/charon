//! Windows' own repair tools (SFC, DISM, network resets), run quietly.

use anyhow::{Context, Result};
use std::os::windows::process::CommandExt;

#[derive(Debug, Clone)]
pub struct Tool {
    pub id: &'static str,
    pub name: &'static str,
    pub about: &'static str,
    pub exe: &'static str,
    pub args: &'static [&'static str],
    pub admin: bool,
    /// Shown to the user before starting.
    pub takes: &'static str,
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            id: "restore-point",
            name: "Create a restore point",
            about: "Saves Windows' settings so you can roll back with System Restore if a change goes wrong. Windows makes at most one a day; System Protection must be on for C:.",
            exe: "powershell.exe",
            args: &["-NoProfile", "-NonInteractive", "-Command", "Checkpoint-Computer -Description 'Charon' -RestorePointType MODIFY_SETTINGS -ErrorAction Stop"],
            admin: true,
            takes: "about a minute",
        },
        Tool {
            id: "sfc",
            name: "Check system files",
            about: "Windows checks its own files and replaces damaged ones (sfc /scannow).",
            exe: "sfc.exe",
            args: &["/scannow"],
            admin: true,
            takes: "about 10 minutes",
        },
        Tool {
            id: "dism",
            name: "Repair the Windows image",
            about: "Downloads clean copies of damaged Windows parts (DISM /RestoreHealth). Run it before Check system files if that one can't fix everything.",
            exe: "Dism.exe",
            args: &["/Online", "/Cleanup-Image", "/RestoreHealth"],
            admin: true,
            takes: "10 to 30 minutes, needs internet",
        },
        Tool { id: "dns", name: "Flush the DNS cache", about: "Fixes websites that don't load after a network change.", exe: "ipconfig.exe", args: &["/flushdns"], admin: false, takes: "a second" },
        Tool {
            id: "winsock",
            name: "Reset network settings",
            about: "Resets Windows' network stack (netsh winsock reset). Fixes many \"connected but no internet\" problems. Restart afterwards.",
            exe: "netsh.exe",
            args: &["winsock", "reset"],
            admin: true,
            takes: "a second, then a restart",
        },
    ]
}

/// Console tools write UTF-16 when piped (sfc) or the OEM code page (others).
pub fn decode_console(bytes: &[u8]) -> String {
    let zeros = bytes.iter().skip(1).step_by(2).filter(|b| **b == 0).count();
    if bytes.len() >= 4 && zeros * 3 > bytes.len() / 2 {
        let u: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        return String::from_utf16_lossy(&u).replace('\0', "");
    }
    String::from_utf8_lossy(bytes).into_owned()
}

/// The last few meaningful lines of a tool's output.
pub fn summary(out: &str, lines: usize) -> String {
    let clean: Vec<&str> = out.lines().map(|l| l.rsplit('\r').next().unwrap_or(l).trim()).filter(|l| !l.is_empty() && !l.chars().all(|c| "=.-%0123456789[] ".contains(c))).collect();
    clean[clean.len().saturating_sub(lines)..].join("\n")
}

/// Runs a tool to the end and returns (success, short summary of its output).
pub fn run(t: &Tool) -> Result<(bool, String)> {
    let out = std::process::Command::new(t.exe).args(t.args).creation_flags(0x0800_0000).output().with_context(|| format!("Could not start {}", t.exe))?;
    let mut text = decode_console(&out.stdout);
    text.push_str(&decode_console(&out.stderr));
    Ok((out.status.success(), summary(&text, 3)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_utf16_and_summarizes() {
        let s = "Verification 100% complete.\r\n\r\nWindows Resource Protection did not find any integrity violations.\r\n";
        let utf16: Vec<u8> = s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        let d = decode_console(&utf16);
        assert!(d.contains("integrity violations"));
        assert_eq!(summary(&d, 1), "Windows Resource Protection did not find any integrity violations.");
        assert_eq!(decode_console(b"Successfully flushed the DNS Resolver Cache."), "Successfully flushed the DNS Resolver Cache.");
        let spinner = "[==========                 18.4%                  ]\r[=====100.0%=====]\r\nThe restore operation completed successfully.";
        assert_eq!(summary(spinner, 1), "The restore operation completed successfully.");
    }

    #[test]
    fn tools_are_windows_own() {
        for t in tools() {
            assert!(t.exe.ends_with(".exe") && !t.exe.contains('\\'), "{}", t.id);
        }
    }
}
