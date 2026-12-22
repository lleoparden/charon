//! Microsoft Store apps (AppX) for the current user: list and remove.
//! Removing affects only this user and the app can be reinstalled from the Store.

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::os::windows::process::CommandExt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreApp {
    /// Readable name made from the package name ("Microsoft.BingWeather" -> "Bing Weather").
    pub name: String,
    pub package: String,
    pub full_name: String,
    pub version: String,
    /// On the list of apps most people never use.
    pub often_unused: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Raw {
    name: String,
    package_full_name: String,
    version: Option<String>,
}

/// Parts of Windows that are packaged like apps but must stay.
fn essential(name: &str) -> bool {
    const KEEP: &[&str] = &[
        "microsoft.windowsstore", "microsoft.desktopappinstaller", "microsoft.storepurchaseapp", "microsoft.sechealthui", "microsoft.windows.shellexperiencehost",
        "microsoft.windows.startmenuexperiencehost", "microsoft.aad.brokerplugin", "microsoft.accountscontrol", "windows.immersivecontrolpanel", "microsoft.win32webviewhost",
        "microsoft.windowsappruntime", "microsoft.services.store.engagement", "microsoft.windows.cloudexperiencehost", "microsoft.lockapp", "microsoft.windows.search",
        "microsoftwindows.client.webexperience", "microsoft.windowsterminal", "microsoft.applicationcompatibilityenhancements",
    ];
    let n = name.to_lowercase();
    KEEP.contains(&n.as_str()) || n.contains("vclibs") || n.contains(".net.native") || n.contains("ui.xaml") || n.contains("extension") || n.starts_with("microsoft.windows.")
}

/// Preinstalled apps people most often remove (the usual "debloat" list).
fn often_unused(name: &str) -> bool {
    const LIST: &[&str] = &[
        "clipchamp.clipchamp", "microsoft.bingnews", "microsoft.bingweather", "microsoft.bingsearch", "microsoft.getstarted", "microsoft.gethelp", "microsoft.microsoftsolitairecollection",
        "microsoft.people", "microsoft.powerautomatedesktop", "microsoft.todos", "microsoft.windowsfeedbackhub", "microsoft.microsoftofficehub", "microsoft.outlookforwindows",
        "microsoft.windowsmaps", "microsoft.zunevideo", "microsoft.zunemusic", "microsoft.yourphone", "microsoft.windowscommunicationsapps", "microsoft.copilot", "microsoft.549981c3f5f10",
        "msteams", "microsoftcorporationii.quickassist", "microsoft.mixedreality.portal", "microsoft.skypeapp", "microsoft.messaging", "microsoft.oneconnect", "microsoft.wallet",
        "microsoft.microsoft3dviewer", "microsoft.print3d", "microsoft.windowsalarms", "microsoft.devhome", "microsoftcorporationii.microsofffamily", "microsoft.bingfinance", "microsoft.bingsports",
    ];
    let n = name.to_lowercase();
    LIST.contains(&n.as_str()) || n.contains("linkedin") || n.contains("spotify") || n.contains("disney") || n.contains("tiktok") || n.contains("candycrush")
}

/// "Microsoft.XboxGamingOverlay" -> "Xbox Gaming Overlay".
pub fn pretty(package: &str) -> String {
    let mut parts: Vec<&str> = package.split('.').filter(|p| !p.eq_ignore_ascii_case("microsoft") && !p.eq_ignore_ascii_case("microsoftcorporationii")).collect();
    parts.dedup_by(|a, b| a.eq_ignore_ascii_case(b)); // "Clipchamp.Clipchamp" -> "Clipchamp"
    let last = parts.join(" ");
    let mut out = String::new();
    let chars: Vec<char> = last.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        let split = i > 0 && c.is_uppercase() && (chars[i - 1].is_lowercase() || chars.get(i + 1).is_some_and(|n| n.is_lowercase())) && chars[i - 1] != ' ';
        if split {
            out.push(' ');
        }
        out.push(*c);
    }
    if out.is_empty() { package.to_string() } else { out }
}

const NO_WINDOW: u32 = 0x0800_0000;

fn powershell(script: &str) -> Result<std::process::Output> {
    crate::tool("powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command", script]).creation_flags(NO_WINDOW).output().context("Could not run PowerShell")
}

/// Store apps this user can remove, often-unused ones first.
pub fn list() -> Result<Vec<StoreApp>> {
    let out = powershell(
        "[Console]::OutputEncoding=[Text.Encoding]::UTF8; Get-AppxPackage | Where-Object { -not $_.IsFramework -and -not $_.NonRemovable -and $_.SignatureKind -eq 'Store' } | Select-Object Name, PackageFullName, Version | ConvertTo-Json -Compress",
    )?;
    let text = String::from_utf8_lossy(&out.stdout);
    let text = text.trim();
    if text.is_empty() {
        anyhow::ensure!(out.status.success(), "Windows PowerShell failed: {}", String::from_utf8_lossy(&out.stderr).lines().next().unwrap_or("").trim());
        return Ok(Vec::new());
    }
    // One package comes back as an object, several as an array.
    let raw: Vec<Raw> = if text.starts_with('[') { serde_json::from_str(text)? } else { vec![serde_json::from_str(text)?] };
    let mut apps: Vec<StoreApp> = raw
        .into_iter()
        .filter(|r| !essential(&r.name))
        .map(|r| StoreApp { name: pretty(&r.name), often_unused: often_unused(&r.name), package: r.name, full_name: r.package_full_name, version: r.version.unwrap_or_default() })
        .collect();
    apps.sort_by(|a, b| b.often_unused.cmp(&a.often_unused).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    apps.dedup_by(|a, b| a.package == b.package);
    Ok(apps)
}

/// Removes a Store app for the current user.
pub fn remove(app: &StoreApp) -> Result<()> {
    if essential(&app.package) {
        bail!("{} is part of Windows and stays.", app.name);
    }
    if app.full_name.is_empty() || !app.full_name.chars().all(|c| c.is_ascii_alphanumeric() || "._~-".contains(c)) {
        bail!("Not a package name: {}", app.full_name);
    }
    let out = powershell(&format!("Remove-AppxPackage -Package '{}' -ErrorAction Stop", app.full_name))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        bail!("Couldn't remove {}: {}", app.name, err.lines().find(|l| !l.trim().is_empty()).unwrap_or("Windows refused").trim());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_rules() {
        assert_eq!(pretty("Microsoft.XboxGamingOverlay"), "Xbox Gaming Overlay");
        assert_eq!(pretty("Microsoft.BingWeather"), "Bing Weather");
        assert_eq!(pretty("Clipchamp.Clipchamp"), "Clipchamp");
        assert!(essential("Microsoft.WindowsStore") && essential("Microsoft.DesktopAppInstaller") && essential("Microsoft.VCLibs.140.00"));
        assert!(essential("Microsoft.HEIFImageExtension"));
        assert!(!essential("Microsoft.BingNews") && often_unused("Microsoft.BingNews"));
        let fake = StoreApp { name: "x".into(), package: "Microsoft.WindowsStore".into(), full_name: "a".into(), version: String::new(), often_unused: false };
        assert!(remove(&fake).is_err(), "never removes Windows parts");
        let bad = StoreApp { package: "Foo".into(), full_name: "x'; Remove-Item C:\\ #".into(), ..fake };
        assert!(remove(&bad).is_err(), "never runs odd names");
    }

    #[test]
    fn lists_without_error() {
        let apps = list().unwrap();
        assert!(apps.iter().all(|a| !essential(&a.package)));
    }
}
