//! New-PC installer: pick apps (or a ready-made set) and winget installs them.

use anyhow::{Context, Result};
use std::os::windows::process::CommandExt;
use std::process::Command;

/// (winget id, name, group). Every id was checked with `winget show --exact`.
pub const APPS: &[(&str, &str, &str)] = &[
    ("Google.Chrome", "Google Chrome", "Browsers"),
    ("Mozilla.Firefox", "Firefox", "Browsers"),
    ("Brave.Brave", "Brave", "Browsers"),
    ("7zip.7zip", "7-Zip", "Essentials"),
    ("VideoLAN.VLC", "VLC media player", "Essentials"),
    ("Notepad++.Notepad++", "Notepad++", "Essentials"),
    ("voidtools.Everything", "Everything (instant file search)", "Essentials"),
    ("Microsoft.PowerToys", "PowerToys", "Essentials"),
    ("ShareX.ShareX", "ShareX (screenshots)", "Essentials"),
    ("Bitwarden.Bitwarden", "Bitwarden (passwords)", "Essentials"),
    ("qBittorrent.qBittorrent", "qBittorrent", "Essentials"),
    ("Spotify.Spotify", "Spotify", "Essentials"),
    ("Discord.Discord", "Discord", "Chat & meetings"),
    ("Zoom.Zoom", "Zoom", "Chat & meetings"),
    ("Microsoft.Teams", "Microsoft Teams", "Chat & meetings"),
    ("Telegram.TelegramDesktop", "Telegram", "Chat & meetings"),
    ("Microsoft.VisualStudioCode", "Visual Studio Code", "Development"),
    ("Git.Git", "Git", "Development"),
    ("GitHub.cli", "GitHub CLI", "Development"),
    ("OpenJS.NodeJS.LTS", "Node.js LTS", "Development"),
    ("Python.Python.3.13", "Python 3.13", "Development"),
    ("Rustlang.Rustup", "Rust (rustup)", "Development"),
    ("Microsoft.DotNet.SDK.9", ".NET 9 SDK", "Development"),
    ("Docker.DockerDesktop", "Docker Desktop", "Development"),
    ("Microsoft.WindowsTerminal", "Windows Terminal", "Development"),
    ("Postman.Postman", "Postman", "Development"),
    ("JetBrains.Toolbox", "JetBrains Toolbox", "Development"),
    ("Figma.Figma", "Figma", "Design & media"),
    ("GIMP.GIMP.3", "GIMP", "Design & media"),
    ("Inkscape.Inkscape", "Inkscape", "Design & media"),
    ("KDE.Krita", "Krita", "Design & media"),
    ("BlenderFoundation.Blender", "Blender", "Design & media"),
    ("OBSProject.OBSStudio", "OBS Studio", "Design & media"),
    ("Audacity.Audacity", "Audacity", "Design & media"),
    ("HandBrake.HandBrake", "HandBrake (video converter)", "Design & media"),
    ("Valve.Steam", "Steam", "Gaming"),
    ("EpicGames.EpicGamesLauncher", "Epic Games Launcher", "Gaming"),
    ("GOG.Galaxy", "GOG Galaxy", "Gaming"),
    ("TheDocumentFoundation.LibreOffice", "LibreOffice", "Study & office"),
    ("Obsidian.Obsidian", "Obsidian (notes)", "Study & office"),
    ("Notion.Notion", "Notion", "Study & office"),
    ("Adobe.Acrobat.Reader.64-bit", "Adobe Acrobat Reader", "Study & office"),
    ("Google.GoogleDrive", "Google Drive", "Study & office"),
    ("CrystalDewWorld.CrystalDiskInfo", "CrystalDiskInfo", "PC health"),
    ("CPUID.HWMonitor", "HWMonitor", "PC health"),
];

/// Ready-made sets: (name, who it's for, ids).
pub const TEMPLATES: &[(&str, &str, &[&str])] = &[
    ("Essentials", "What almost every PC needs", &["Google.Chrome", "7zip.7zip", "VideoLAN.VLC", "Notepad++.Notepad++", "voidtools.Everything", "Microsoft.PowerToys"]),
    ("Developer", "Code, terminals and tools", &["Microsoft.VisualStudioCode", "Git.Git", "GitHub.cli", "OpenJS.NodeJS.LTS", "Python.Python.3.13", "Microsoft.WindowsTerminal", "Docker.DockerDesktop", "Postman.Postman", "Microsoft.PowerToys", "voidtools.Everything"]),
    ("Designer", "Graphics, 3D and video", &["Figma.Figma", "GIMP.GIMP.3", "Inkscape.Inkscape", "KDE.Krita", "BlenderFoundation.Blender", "OBSProject.OBSStudio", "HandBrake.HandBrake"]),
    ("Gamer", "Stores, chat and recording", &["Valve.Steam", "EpicGames.EpicGamesLauncher", "GOG.Galaxy", "Discord.Discord", "OBSProject.OBSStudio"]),
    ("Student", "Notes, documents and classes", &["Google.Chrome", "TheDocumentFoundation.LibreOffice", "Obsidian.Obsidian", "Notion.Notion", "Zoom.Zoom", "Adobe.Acrobat.Reader.64-bit", "Google.GoogleDrive"]),
    ("Office worker", "Meetings and documents", &["Google.Chrome", "Microsoft.Teams", "Zoom.Zoom", "Adobe.Acrobat.Reader.64-bit", "7zip.7zip", "Notepad++.Notepad++"]),
];

const NO_WINDOW: u32 = 0x0800_0000;

/// Which of `APPS` are already installed, from one `winget list` (read-only).
pub fn installed() -> Result<Vec<&'static str>> {
    let out = Command::new("winget")
        .args(["list", "--accept-source-agreements", "--disable-interactivity"])
        .creation_flags(NO_WINDOW)
        .output()
        .context("winget isn't available. Install \"App Installer\" from the Microsoft Store.")?;
    Ok(installed_in(&String::from_utf8_lossy(&out.stdout)))
}

// shortcut: ids winget cuts with "…" in narrow tables aren't seen as installed; then winget just says "already installed".
fn installed_in(out: &str) -> Vec<&'static str> {
    let words: std::collections::HashSet<String> = out.split_whitespace().map(str::to_lowercase).collect();
    APPS.iter().map(|a| a.0).filter(|id| words.contains(&id.to_lowercase())).collect()
}

/// A winget package found by search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub name: String,
    pub id: String,
    pub version: String,
}

/// Searches winget's own catalog (read-only). Store results are left out: they install from the Store.
pub fn search(query: &str) -> Result<Vec<Found>> {
    let q = query.trim();
    if q.is_empty() || q.starts_with('-') {
        return Ok(Vec::new());
    }
    let out = Command::new("winget")
        .args(["search", q, "--source", "winget", "--accept-source-agreements", "--disable-interactivity"])
        .creation_flags(NO_WINDOW)
        .output()
        .context("winget isn't available. Install \"App Installer\" from the Microsoft Store.")?;
    Ok(parse_search(&String::from_utf8_lossy(&out.stdout)))
}

fn parse_search(out: &str) -> Vec<Found> {
    crate::updates::parse_table(out)
        .into_iter()
        .filter(|r| r.len() >= 3 && is_id(&r[1]))
        .map(|r| Found { name: r[0].clone(), id: r[1].clone(), version: r[2].clone() })
        .collect()
}

/// A winget id: Publisher.Name, no spaces or switches.
fn is_id(id: &str) -> bool {
    id.contains('.') && !id.starts_with('-') && id.chars().all(|c| c.is_ascii_alphanumeric() || "._-+".contains(c))
}

/// Installs a package the user picked from search results.
pub fn install_found(id: &str) -> Result<()> {
    anyhow::ensure!(is_id(id), "Not a package id: {id}");
    crate::updates::winget(&["install", "--id", id, "--exact", "--silent", "--source", "winget"], id)
}

/// Installs one app silently. The user accepted the license terms in Charon's dialog.
pub fn install(id: &str) -> Result<()> {
    // Only ids from our own list: nothing typed or read from elsewhere reaches winget.
    anyhow::ensure!(APPS.iter().any(|a| a.0 == id), "Not in Charon's list: {id}");
    crate::updates::winget(&["install", "--id", id, "--exact", "--silent", "--source", "winget"], id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_only_use_listed_apps() {
        for (name, _, ids) in TEMPLATES {
            for id in *ids {
                assert!(APPS.iter().any(|a| a.0 == *id), "{name}: {id}");
            }
        }
    }

    #[test]
    fn finds_installed_ids() {
        let out = "Name      Id              Version\n-----------------------------\nGit       Git.Git         2.47\nSomething Not.InList      1.0\n";
        assert_eq!(installed_in(out), vec!["Git.Git"]);
        assert!(install("Evil.Thing --override x").is_err());
        assert!(install_found("Evil.Thing --override x").is_err());
        assert!(install_found("--override").is_err());
    }

    #[test]
    fn parses_search_results() {
        let out = "\r-\r   \rName                       Id                    Version  Match     Source\r\n------------------------------------------------------------------------------\r\nVLC media player           VideoLAN.VLC          3.0.21   Moniker: vlc winget\r\nStreamlink                 Streamlink.Streamlink 8.6.3-1  Tag: vlc  winget\r\n";
        let f = parse_search(out);
        assert_eq!(f.len(), 2, "{f:?}");
        assert_eq!((f[0].name.as_str(), f[0].id.as_str(), f[0].version.as_str()), ("VLC media player", "VideoLAN.VLC", "3.0.21"));
    }
}
