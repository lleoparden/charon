//! App updates through winget (Windows' own package manager).

use anyhow::{Context, Result, bail};
use std::os::windows::process::CommandExt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Update {
    pub name: String,
    pub id: String,
    pub current: String,
    pub available: String,
    pub source: String,
}

const NO_WINDOW: u32 = 0x0800_0000;

/// Splits a winget table into rows of cells. Columns are found by position under
/// the header (whose words are translated), so it works in any Windows language.
pub fn parse_table(out: &str) -> Vec<Vec<String>> {
    // winget draws a spinner with \r before the table: keep what comes after the last \r.
    let lines: Vec<&str> = out.lines().map(|l| l.rsplit('\r').next().unwrap_or(l)).collect();
    let Some(dash) = lines.iter().position(|l| l.trim().len() > 10 && l.trim().chars().all(|c| c == '-')) else { return Vec::new() };
    let Some(header) = dash.checked_sub(1).map(|i| lines[i]) else { return Vec::new() };
    let hc: Vec<char> = header.chars().collect();
    let starts: Vec<usize> = (0..hc.len()).filter(|&i| hc[i] != ' ' && (i == 0 || hc[i - 1] == ' ')).collect();
    let mut rows = Vec::new();
    for line in &lines[dash + 1..] {
        if line.trim().is_empty() {
            break;
        }
        let c: Vec<char> = line.chars().collect();
        rows.push(
            (0..starts.len())
                .map(|i| {
                    let a = starts[i].min(c.len());
                    let b = starts.get(i + 1).copied().unwrap_or(c.len()).min(c.len());
                    c[a..b].iter().collect::<String>().trim().trim_end_matches('…').trim().to_string()
                })
                .collect(),
        );
    }
    rows
}

/// Parses `winget upgrade`'s table.
pub fn parse_upgrade_table(out: &str) -> Vec<Update> {
    parse_table(out)
        .into_iter()
        .filter(|r| r.len() >= 4)
        .map(|r| Update { name: r[0].clone(), id: r[1].clone(), current: r[2].clone(), available: r[3].clone(), source: r.get(4).cloned().unwrap_or_default() })
        .filter(|u| !u.id.is_empty() && !u.id.contains(' ') && !u.available.is_empty())
        .collect()
}

/// winget's answer, or why there is none. Offline, it prints an error instead of a table,
/// which must not read as "nothing found".
pub(crate) fn answer(ok: bool, code: Option<i32>, stdout: &[u8]) -> Result<String> {
    const NO_PACKAGES_FOUND: i32 = 0x8A15_0014_u32 as i32;
    let text = String::from_utf8_lossy(stdout).into_owned();
    if !ok && code != Some(NO_PACKAGES_FOUND) && parse_table(&text).is_empty() {
        bail!("winget couldn't check. Are you online? ({})", last_line(&text, code));
    }
    Ok(text)
}

fn last_line(text: &str, code: Option<i32>) -> String {
    let last = text.lines().map(|l| l.rsplit('\r').next().unwrap_or(l).trim()).rfind(|l| !l.is_empty()).unwrap_or("");
    if last.is_empty() { format!("winget exit code 0x{:X}", code.unwrap_or(-1)) } else { last.to_string() }
}

/// Apps with a newer version, via `winget upgrade` (read-only).
pub fn list() -> Result<Vec<Update>> {
    let out = crate::tool("winget")
        .args(["upgrade", "--accept-source-agreements", "--disable-interactivity"])
        .creation_flags(NO_WINDOW)
        .output()
        .context("winget isn't available. Install \"App Installer\" from the Microsoft Store.")?;
    Ok(parse_upgrade_table(&answer(out.status.success(), out.status.code(), &out.stdout)?))
}

/// Updates one app silently. The user agreed to the apps' license terms in Charon's dialog.
pub fn update(id: &str) -> Result<()> {
    winget(&["upgrade", "--id", id, "--exact", "--silent"], id)
}

/// Runs a winget command for one package, quietly, and returns its last line as the error.
pub(crate) fn winget(args: &[&str], id: &str) -> Result<()> {
    if id.is_empty() || id.contains(' ') || id.starts_with('-') {
        bail!("Not a package id: {id}");
    }
    let out = crate::tool("winget")
        .args(args)
        .args(["--accept-source-agreements", "--accept-package-agreements", "--disable-interactivity"])
        .creation_flags(NO_WINDOW)
        .output()
        .context("Could not run winget")?;
    let mut code = out.status.code().unwrap_or(-1);
    let mut why = last_line(&String::from_utf8_lossy(&out.stdout), out.status.code());
    // Some installers (Spotify) refuse to run as admin, which Charon always is.
    const PROHIBITS_ELEVATION: i32 = 0x8A15_0056_u32 as i32;
    if code == PROHIBITS_ELEVATION {
        let line = format!("{} --accept-source-agreements --accept-package-agreements --disable-interactivity", args.join(" "));
        code = run_as_user(&crate::tool_path("winget"), &line)?;
        why = format!("winget exit code 0x{code:X}");
    }
    if !finished(code) {
        bail!("{id}: {why}");
    }
    Ok(())
}

/// Exit codes that mean the app is on the PC, though winget reports them as errors.
fn finished(code: i32) -> bool {
    const UPDATE_NOT_APPLICABLE: u32 = 0x8A15_002B; // already installed, nothing newer
    const REBOOT_TO_FINISH: u32 = 0x8A15_0109;
    const ALREADY_INSTALLED: u32 = 0x8A15_010D;
    code == 0 || [UPDATE_NOT_APPLICABLE, REBOOT_TO_FINISH, ALREADY_INSTALLED].contains(&(code as u32))
}

/// Runs a program without admin rights from an admin Charon, through a one-time scheduled
/// task that is removed right after. Returns its exit code.
fn run_as_user(exe: &std::path::Path, args: &str) -> Result<i32> {
    let inner = format!("& {} {args}; exit $LASTEXITCODE", crate::ps_quote(&exe.to_string_lossy()));
    let script = format!(
        "$ErrorActionPreference='Stop'; $n='Charon one-time install'; \
         $a=New-ScheduledTaskAction -Execute {} -Argument {}; \
         $p=New-ScheduledTaskPrincipal -UserId ([Security.Principal.WindowsIdentity]::GetCurrent().Name) -LogonType Interactive -RunLevel Limited; \
         $s=New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries; \
         Register-ScheduledTask -TaskName $n -Action $a -Principal $p -Settings $s -Force | Out-Null; \
         try {{ $t=Get-Date; Start-ScheduledTask -TaskName $n; do {{ Start-Sleep -Milliseconds 500; $i=Get-ScheduledTaskInfo -TaskName $n }} while ((Get-ScheduledTask -TaskName $n).State -in 'Running','Queued' -or ($i.LastTaskResult -eq 267011 -and (Get-Date) -lt $t.AddSeconds(20))); $i=Get-ScheduledTaskInfo -TaskName $n; 'result=' + $i.LastTaskResult }} \
         finally {{ Unregister-ScheduledTask -TaskName $n -Confirm:$false }}",
        crate::ps_quote(&crate::tool_path("powershell").to_string_lossy()),
        crate::ps_quote(&format!("-NoProfile -WindowStyle Hidden -Command \"{inner}\"")),
    );
    let out = crate::tool("powershell").args(["-NoProfile", "-NonInteractive", "-Command", &script]).creation_flags(NO_WINDOW).output()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let code = text.lines().find_map(|l| l.trim().strip_prefix("result=")).and_then(|c| c.parse::<i64>().ok());
    code.map(|c| c as i32).with_context(|| format!("Couldn't start it without admin rights: {}", String::from_utf8_lossy(&out.stderr).lines().next().unwrap_or("").trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_any_language_table() {
        let sample = "\r-\r\\\r   \rName                          Id                  Version   Verfügbar Quelle\r\n\
-------------------------------------------------------------------------------------\r\n\
Spotify                       Spotify.Spotify     1.3.13    1.3.14    winget\r\n\
Visual Studio Build Tools 20… Microsoft.VS.Build  17.14.41  17.14.47  winget\r\n\
Ubisoft Connect               Ubisoft.Connect     < 175.4   175.4.0   winget\r\n\
2 upgrades available.\r\n";
        let u = parse_upgrade_table(sample);
        assert_eq!(u.len(), 3, "{u:#?}");
        assert_eq!(u[0], Update { name: "Spotify".into(), id: "Spotify.Spotify".into(), current: "1.3.13".into(), available: "1.3.14".into(), source: "winget".into() });
        assert_eq!(u[1].name, "Visual Studio Build Tools 20");
        assert_eq!(u[2].current, "< 175.4");
        assert!(parse_upgrade_table("No installed package found matching input criteria.").is_empty());
    }

    #[test]
    fn rejects_bad_ids() {
        assert!(update("--force").is_err());
        assert!(update("a b").is_err());
    }

    #[test]
    fn a_failed_check_is_not_up_to_date() {
        assert!(answer(false, Some(-1), b"Failed when opening source(s)").is_err());
        assert!(answer(false, Some(0x8A15_0014_u32 as i32), b"No package found matching input criteria.").is_ok());
        assert!(answer(true, Some(0), b"").is_ok());
        assert!(finished(0) && finished(0x8A15_0109_u32 as i32) && !finished(0x8A15_010A_u32 as i32) && !finished(1));
    }

    /// Makes a real one-time task, so it's run by hand: cargo test runs_without_admin -- --ignored
    #[test]
    #[ignore]
    fn runs_without_admin() {
        assert_eq!(run_as_user(&crate::tool_path("cmd"), "/c exit 7").unwrap(), 7);
    }
}
