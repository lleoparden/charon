//! Lists the program folders in Program Files that are safe to offer.

use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    pub name: String,
    pub path: PathBuf,
}

/// `C:\Program Files` and `C:\Program Files (x86)` (whichever exist).
pub fn program_roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = ["ProgramFiles", "ProgramFiles(x86)"]
        .iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .collect();
    roots.dedup();
    roots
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
