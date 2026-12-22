//! Lists the program folders in Program Files that are safe to offer.

use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    pub name: String,
    pub path: PathBuf,
}

/// `C:\Program Files`, `C:\Program Files (x86)`, the per-user `%LOCALAPPDATA%\Programs`
/// (Discord, VS Code, ...) and the program folders on other fixed drives, whichever exist.
pub fn program_roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = ["ProgramFiles", "ProgramFiles(x86)"].iter().filter_map(std::env::var_os).map(PathBuf::from).collect();
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        roots.push(PathBuf::from(local).join("Programs"));
    }
    let system = std::env::var_os("SystemDrive").and_then(|d| crate::drives::letter_of(Path::new(&d))).unwrap_or('C');
    for d in crate::drives::list().into_iter().filter(|d| !d.removable && d.letter != system) {
        roots.extend(drive_roots(Path::new(&format!("{}:\\", d.letter))));
    }
    roots.retain(|p| p.is_dir());
    roots.dedup();
    roots
}

/// Program folders at the top of a drive that isn't Windows' own.
const DRIVE_ROOTS: &[&str] = &["Program Files", "Program Files (x86)", "Programs"];

fn drive_roots(drive: &Path) -> Vec<PathBuf> {
    // A second Windows lives here: its programs know their folders by other drive letters.
    if drive.join(r"Windows\System32").is_dir() {
        return Vec::new();
    }
    DRIVE_ROOTS.iter().map(|n| drive.join(n)).filter(|p| p.is_dir()).collect()
}

/// `E:\Program Files` itself, on any drive: holds many programs, so it's never moved or deleted whole.
pub fn is_drive_root_folder(path: &Path) -> bool {
    path.parent().is_some_and(|p| p.parent().is_none()) && path.file_name().is_some_and(|n| DRIVE_ROOTS.iter().any(|r| n.eq_ignore_ascii_case(r)))
}

/// Whether any folder the user picks may be moved: a real folder, not part of
/// Windows, not a shared root (Program Files, AppData, your profile...), and not
/// one of the user's standard folders (Windows has its own way to move those).
pub fn can_move(path: &Path) -> Result<(), String> {
    let real = fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink());
    if !real {
        return Err("That isn't a plain folder (it may already be a link).".into());
    }
    if !crate::analyzer::can_delete(path) {
        return Err("That folder is part of Windows, holds many programs' data, or was already moved by Charon (see the Moved page).".into());
    }
    if let Some(home) = std::env::var_os("USERPROFILE").map(PathBuf::from) {
        const KNOWN: &[&str] = &["Desktop", "Documents", "Downloads", "Pictures", "Music", "Videos", "OneDrive", "AppData", "Favorites", "Links", "Saved Games", "Contacts", "Searches"];
        if KNOWN.iter().any(|k| crate::fsutil::is_within(&home.join(k), path)) {
            return Err("That's one of your standard folders. Move it with its Properties › Location tab in Explorer instead.".into());
        }
    }
    if path.components().any(|c| c.as_os_str().eq_ignore_ascii_case("WindowsApps")) {
        return Err("Store apps are moved in Settings › Apps.".into());
    }
    Ok(())
}

/// Windows' own folders and shared runtimes that must never move.
const BLOCKED: &[&str] = &[
    "common files",
    "modifiablewindowsapps",
    "internet explorer",
    "microsoft.net",
    "reference assemblies",
    "msbuild",
    "uninstall information",
    "dotnet",
    "microsoft update health tools",
    "windowsapps",
    "windowspowershell",
    "charon",
    // Edge and WebView2 (many apps depend on it), and Office's Click-to-Run service.
    "microsoft",
    "microsoft office",
];

/// Folder names that often hold drivers or background services: moving them
/// usually works, but the user should know what to undo if something breaks.
const CAUTION: &[&str] = &[
    "nvidia", "intel", "amd", "realtek", "asus", "msi", "dell", "hp", "lenovo", "razer", "corsair", "vmware",
    "virtualbox", "oracle", "logitech", "steelseries", "acer", "gigabyte", "qualcomm", "broadcom",
];

pub fn needs_caution(name: &str) -> bool {
    let n = name.to_lowercase();
    n.split(|c: char| !c.is_alphanumeric()).any(|w| CAUTION.contains(&w))
}

pub fn is_blocked(name: &str) -> bool {
    let n = name.to_lowercase();
    n.starts_with("windows") || n.ends_with(".charon-old") || n.ends_with(".charon-partial") || BLOCKED.contains(&n.as_str())
}

/// Real (non-link) folders directly inside each root that are not blocked.
/// Folders already turned into junctions are skipped: they are moved already.
pub fn list_programs(roots: &[PathBuf]) -> Vec<Program> {
    let mut out = Vec::new();
    for root in roots {
        let Ok(entries) = fs::read_dir(root) else { continue };
        for e in entries.flatten() {
            let path = e.path();
            let Ok(m) = fs::symlink_metadata(&path) else { continue };
            let name = e.file_name().to_string_lossy().into_owned();
            if m.is_dir() && !m.file_type().is_symlink() && !is_blocked(&name) {
                out.push(Program { name, path });
            }
        }
    }
    out.sort_by_key(|p| p.name.to_lowercase());
    out
}

/// `C:\Program Files\Foo` on drive E -> `E:\Charon\Program Files\Foo`.
pub fn dest_for(source: &Path, drive: char) -> Option<PathBuf> {
    let s = source.to_str()?;
    let rest = s.get(3..).filter(|_| s.get(1..3) == Some(":\\"))?;
    if rest.is_empty() {
        return None;
    }
    Some(PathBuf::from(format!("{}:\\Charon\\{rest}", drive.to_ascii_uppercase())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocklist() {
        assert!(is_blocked("Windows Defender"));
        assert!(is_blocked("WindowsApps"));
        assert!(is_blocked("Common Files"));
        assert!(is_blocked("Foo.charon-old"));
        assert!(!is_blocked("Mozilla Firefox"));
        assert!(!is_blocked("Epic Games"));
        assert!(is_blocked("Microsoft"));
        assert!(!is_blocked("Microsoft Visual Studio"));
        assert!(needs_caution("NVIDIA Corporation"));
        assert!(needs_caution("Oracle VM VirtualBox"));
        assert!(!needs_caution("Mozilla Firefox"));
        assert!(!needs_caution("Shpitzer")); // "hp" only as a whole word
    }

    #[test]
    fn any_folder_rules() {
        let home = PathBuf::from(std::env::var("USERPROFILE").unwrap());
        let t = tempfile::tempdir_in(&home).unwrap(); // e.g. C:\Users\me\.tmpXYZ, like .ollama
        assert!(can_move(t.path()).is_ok());
        for bad in [home.clone(), home.join("Downloads"), home.join("Documents").join("x"), PathBuf::from(r"C:\Windows"), PathBuf::from(r"C:\Program Files"), PathBuf::from(r"C:\"), PathBuf::from(std::env::var("LOCALAPPDATA").unwrap())] {
            assert!(can_move(&bad).is_err(), "{}", bad.display());
        }
        let link = home.join(format!("charon-link-test-{}", std::process::id()));
        junction::create(t.path(), &link).unwrap();
        assert!(can_move(&link).is_err(), "links are not moved again");
        fs::remove_dir(&link).unwrap();
        assert!(program_roots().iter().all(|r| r.is_dir()));
    }

    #[test]
    fn finds_program_folders_on_other_drives() {
        let t = tempfile::tempdir().unwrap();
        for d in [r"Program Files\App", r"Programs\Tool", "Photos"] {
            fs::create_dir_all(t.path().join(d)).unwrap();
        }
        assert_eq!(drive_roots(t.path()), vec![t.path().join("Program Files"), t.path().join("Programs")]);
        fs::create_dir_all(t.path().join(r"Windows\System32")).unwrap();
        assert!(drive_roots(t.path()).is_empty(), "another Windows is left alone");
        assert!(is_drive_root_folder(Path::new(r"E:\program files")));
        assert!(!is_drive_root_folder(Path::new(r"E:\Program Files\App")));
        assert!(!is_drive_root_folder(Path::new(r"E:\Games")));
        assert!(!crate::analyzer::can_delete(Path::new(r"E:\Program Files")));
    }

    #[test]
    fn dest_paths() {
        assert_eq!(dest_for(Path::new(r"C:\Program Files\Foo"), 'e'), Some(PathBuf::from(r"E:\Charon\Program Files\Foo")));
        assert_eq!(
            dest_for(Path::new(r"D:\EPIC GAMES\Fortnite"), 'E'),
            Some(PathBuf::from(r"E:\Charon\EPIC GAMES\Fortnite"))
        );
        assert_eq!(dest_for(Path::new(r"C:\"), 'E'), None);
    }

    #[test]
    fn lists_real_folders_only() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("pf");
        fs::create_dir_all(root.join("App A")).unwrap();
        fs::create_dir_all(root.join("Windows Mail")).unwrap();
        fs::write(root.join("desktop.ini"), b"").unwrap();
        junction::create(root.join("App A"), root.join("Moved App")).unwrap();
        let names: Vec<_> = list_programs(&[root]).into_iter().map(|p| p.name).collect();
        assert_eq!(names, vec!["App A"]);
    }
}
