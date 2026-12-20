//! App updates through winget (Windows' own package manager).

use anyhow::{Context, Result, bail};
use std::os::windows::process::CommandExt;
use std::process::Command;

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

/// Apps with a newer version, via `winget upgrade` (read-only).
pub fn list() -> Result<Vec<Update>> {
    let out = Command::new("winget")
        .args(["upgrade", "--accept-source-agreements", "--disable-interactivity"])
        .creation_flags(NO_WINDOW)
        .output()
        .context("winget isn't available. Install \"App Installer\" from the Microsoft Store.")?;
    Ok(parse_upgrade_table(&String::from_utf8_lossy(&out.stdout)))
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
    let out = Command::new("winget")
        .args(args)
        .args(["--accept-source-agreements", "--accept-package-agreements", "--disable-interactivity"])
        .creation_flags(NO_WINDOW)
        .output()
        .context("Could not run winget")?;
    if !out.status.success() {
        let text = String::from_utf8_lossy(&out.stdout);
        let last = text.lines().map(|l| l.rsplit('\r').next().unwrap_or(l).trim()).rfind(|l| !l.is_empty()).unwrap_or("").to_string();
        bail!("{id}: {}", if last.is_empty() { format!("winget exit code {:?}", out.status.code()) } else { last });
    }
    Ok(())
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
}
