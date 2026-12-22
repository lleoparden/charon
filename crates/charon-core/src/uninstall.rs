//! Installed programs (from the registry, like Windows' "Installed apps"),
//! running their uninstaller, and finding + removing what they leave behind.
//!
//! Safety: leftovers are matched by exact (normalized) name only, generic names
//! never match, folders go to the Recycle Bin, and every registry key is exported
//! to a .reg backup before it is deleted.

use crate::fsutil::tree_stats_lossy;
use anyhow::{Context, Result, bail};
use std::collections::HashSet;
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY, KEY_WRITE};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Hive {
    Hklm,
    Hkcu,
}

/// A registry key, e.g. HKCU + `Software\Foo`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RegPath {
    pub hive: Hive,
    pub path: String,
}

impl RegPath {
    pub fn new(hive: Hive, path: impl Into<String>) -> Self {
        Self { hive, path: path.into() }
    }
    fn root(&self) -> RegKey {
        RegKey::predef(match self.hive {
            Hive::Hklm => HKEY_LOCAL_MACHINE,
            Hive::Hkcu => HKEY_CURRENT_USER,
        })
    }
    pub fn open(&self) -> Option<RegKey> {
        self.root().open_subkey_with_flags(&self.path, KEY_READ | KEY_WOW64_64KEY).ok()
    }
    pub fn exists(&self) -> bool {
        self.open().is_some()
    }
    pub fn join(&self, child: &str) -> Self {
        Self::new(self.hive, format!("{}\\{child}", self.path))
    }
    pub fn display(&self) -> String {
        format!("{}\\{}", if self.hive == Hive::Hklm { "HKLM" } else { "HKCU" }, self.path)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledApp {
    pub name: String,
    pub version: String,
    pub publisher: String,
    pub location: Option<PathBuf>,
    pub uninstall: Option<String>,
    pub quiet_uninstall: Option<String>,
    /// From the registry's EstimatedSize (often missing or stale).
    pub size: u64,
    /// YYYYMMDD as written by installers, if any.
    pub install_date: String,
    pub msi: bool,
    pub key: RegPath,
}

fn val(k: &RegKey, name: &str) -> String {
    k.get_value::<String, _>(name).unwrap_or_default().trim().to_string()
}

/// Where Windows keeps the "Installed apps" list.
pub fn uninstall_roots() -> Vec<RegPath> {
    const U: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";
    vec![
        RegPath::new(Hive::Hklm, U),
        RegPath::new(Hive::Hklm, r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall"),
        RegPath::new(Hive::Hkcu, U),
    ]
}

/// Installed programs, the way Settings lists them (no system parts or updates).
pub fn list_installed(roots: &[RegPath]) -> Vec<InstalledApp> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for root in roots {
        let Some(rk) = root.open() else { continue };
        for sub in rk.enum_keys().flatten() {
            let Ok(k) = rk.open_subkey_with_flags(&sub, KEY_READ | KEY_WOW64_64KEY) else { continue };
            let name = val(&k, "DisplayName");
            if name.is_empty()
                || k.get_value::<u32, _>("SystemComponent").unwrap_or(0) == 1
                || !val(&k, "ParentKeyName").is_empty()
                || matches!(val(&k, "ReleaseType").as_str(), "Update" | "Hotfix" | "Security Update")
            {
                continue;
            }
            let version = val(&k, "DisplayVersion");
            if !seen.insert((name.to_lowercase(), version.clone())) {
                continue;
            }
            let uninstall = Some(val(&k, "UninstallString")).filter(|s| !s.is_empty());
            let msi = k.get_value::<u32, _>("WindowsInstaller").unwrap_or(0) == 1;
            if uninstall.is_none() && !msi {
                continue;
            }
            out.push(InstalledApp {
                name,
                version,
                publisher: val(&k, "Publisher"),
                location: Some(val(&k, "InstallLocation")).filter(|s| !s.is_empty()).map(|s| PathBuf::from(s.trim_matches('"'))),
                uninstall,
                quiet_uninstall: Some(val(&k, "QuietUninstallString")).filter(|s| !s.is_empty()),
                size: k.get_value::<u32, _>("EstimatedSize").map(|kb| kb as u64 * 1024).unwrap_or(0),
                install_date: val(&k, "InstallDate"),
                msi,
                key: root.join(&sub),
            });
        }
    }
    out.sort_by_key(|a| a.name.to_lowercase());
    out
}

/// Splits `"C:\x y\unins.exe" /arg` or `C:\x\unins.exe /arg` into program and arguments.
pub fn split_command(cmd: &str) -> Option<(String, String)> {
    let cmd = cmd.trim();
    if let Some(rest) = cmd.strip_prefix('"') {
        let end = rest.find('"')?;
        return Some((rest[..end].to_string(), rest[end + 1..].trim().to_string()));
    }
    let lower = cmd.to_lowercase();
    if let Some(i) = lower.find(".exe") {
        let end = i + 4;
        return Some((cmd[..end].to_string(), cmd[end..].trim().to_string()));
    }
    let mut it = cmd.splitn(2, ' ');
    Some((it.next()?.to_string(), it.next().unwrap_or("").trim().to_string()))
}

/// Starts the app's own uninstaller. MSI apps go through msiexec.
pub fn run_uninstaller(app: &InstalledApp) -> Result<std::process::Child> {
    let (exe, args) = if app.msi && app.key.path.rsplit('\\').next().is_some_and(|g| g.starts_with('{')) {
        ("msiexec.exe".to_string(), format!("/x {}", app.key.path.rsplit('\\').next().unwrap()))
    } else {
        split_command(app.uninstall.as_deref().unwrap_or_default()).context("This program has no uninstaller command")?
    };
    // "MsiExec.exe /X..." and the like: Windows' own tool, never a file beside Charon.
    let program = if exe.contains(['\\', '/']) { PathBuf::from(&exe) } else { crate::tool_path(&exe) };
    std::process::Command::new(program).raw_arg(&args).spawn().with_context(|| format!("Could not start {exe}"))
}

// ---------- leftovers ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeftoverKind {
    Folder,
    File,
    RegistryKey,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Leftover {
    pub kind: LeftoverKind,
    /// File-system path, or the registry key's display form.
    pub path: String,
    pub reg: Option<RegPath>,
    pub bytes: u64,
    pub reason: String,
}

/// Where to look. `system()` for real use; tests pass their own.
pub struct Roots {
    /// Folders whose direct children are app folders (Program Files, AppData, ProgramData...).
    pub folders: Vec<PathBuf>,
    /// Start menu "Programs" folders (app folders and shortcuts).
    pub start_menu: Vec<PathBuf>,
    /// Registry keys whose direct children are app keys (Software, ...).
    pub registry: Vec<RegPath>,
}

fn env_path(var: &str) -> Option<PathBuf> {
    std::env::var_os(var).map(PathBuf::from)
}

impl Roots {
    pub fn system() -> Self {
        let mut folders: Vec<PathBuf> = ["ProgramFiles", "ProgramFiles(x86)", "ProgramData", "APPDATA", "LOCALAPPDATA"].iter().filter_map(|v| env_path(v)).collect();
        if let Some(local) = env_path("LOCALAPPDATA") {
            folders.push(local.join("Programs"));
            if let Some(appdata) = local.parent() {
                folders.push(appdata.join("LocalLow"));
            }
        }
        folders.retain(|p| p.is_dir());
        folders.dedup();
        let start_menu = [env_path("APPDATA").map(|p| p.join(r"Microsoft\Windows\Start Menu\Programs")), env_path("ProgramData").map(|p| p.join(r"Microsoft\Windows\Start Menu\Programs"))]
            .into_iter()
            .flatten()
            .filter(|p| p.is_dir())
            .collect();
        let registry = vec![RegPath::new(Hive::Hkcu, "Software"), RegPath::new(Hive::Hklm, "SOFTWARE"), RegPath::new(Hive::Hklm, r"SOFTWARE\WOW6432Node")];
        Self { folders, start_menu, registry }
    }
}

/// Lower-case letters and digits only: "7-Zip (x64)" -> "7zipx64".
fn norm(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(|c| c.to_lowercase()).collect()
}

/// Names that are folders/keys of many programs or of Windows itself: never leftovers.
const GENERIC: &[&str] = &[
    "microsoft", "windows", "google", "intel", "nvidia", "nvidiacorporation", "amd", "commonfiles", "temp", "tmp", "packages", "programs",
    "apps", "cache", "data", "update", "updater", "crashpad", "crashdumps", "classes", "policies", "wow6432node", "clients", "system",
    "drivers", "logs", "users", "public", "default", "settings", "config", "local", "roaming", "locallow", "mozilla", "apple", "adobe",
    "oracle", "java", "python", "nodejs", "npm", "git", "steam", "epicgames", "unity", "dotnet", "regedit", "odbc", "khronos", "realtek",
    "games", "game", "software", "bin", "app", "application", "applications", "client", "launcher", "install", "tools", "x64", "x86", "win64",
];

/// The names a program's folders and keys usually use.
fn candidates(app: &InstalledApp) -> HashSet<String> {
    let mut out = HashSet::new();
    out.insert(norm(&app.name));
    // "Foo 1.2.3 (x64)" -> "Foo": drop trailing words with digits or brackets.
    let words: Vec<&str> = app.name.split_whitespace().collect();
    let mut keep = words.len();
    while keep > 1 && words[keep - 1].chars().any(|c| c.is_ascii_digit() || "()[]".contains(c) || c == '-') {
        keep -= 1;
    }
    out.insert(norm(&words[..keep].join(" ")));
    if let Some(loc) = &app.location {
        if let Some(n) = loc.file_name() {
            out.insert(norm(&n.to_string_lossy()));
        }
    }
    out.retain(|c| c.len() >= 3 && !GENERIC.contains(&c.as_str()));
    out
}

fn publisher_name(app: &InstalledApp) -> Option<String> {
    let first = app.publisher.split([',', '.']).next().unwrap_or("").trim();
    let p = norm(first.trim_end_matches(" Inc").trim_end_matches(" Ltd").trim_end_matches(" LLC"));
    Some(p).filter(|p| p.len() >= 3 && !GENERIC.contains(&p.as_str()))
}

fn is_real_dir(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
}

fn child_dirs(dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(rd) = fs::read_dir(dir) else { return Vec::new() };
    rd.flatten().map(|e| (e.file_name().to_string_lossy().into_owned(), e.path())).filter(|(_, p)| is_real_dir(p)).collect()
}

/// Looks for what `app` left behind. `include_entry` adds its uninstall key if it's still there.
/// `others` are the other installed apps: a folder that holds any of them is never offered.
pub fn find_leftovers(app: &InstalledApp, roots: &Roots, include_entry: bool, others: &[InstalledApp]) -> Vec<Leftover> {
    let holds_other = |p: &Path| {
        others.iter().filter(|o| o.key != app.key).filter_map(|o| o.location.as_deref()).any(|loc| crate::fsutil::is_within(loc, p))
    };
    // A name another installed program also uses (Blender 4.1 and 4.2 both keep "Blender") stays.
    let taken: HashSet<String> = others.iter().filter(|o| o.key != app.key).flat_map(candidates).collect();
    let names: HashSet<String> = candidates(app).into_iter().filter(|n| !taken.contains(n)).collect();
    let publisher = publisher_name(app);
    let matches = |n: &str| names.contains(&norm(n));
    let mut out: Vec<Leftover> = Vec::new();
    let mut seen = HashSet::new();
    let mut add_folder = |p: PathBuf, reason: String, out: &mut Vec<Leftover>| {
        if !holds_other(&p) && seen.insert(p.to_string_lossy().to_lowercase()) {
            out.push(Leftover { kind: LeftoverKind::Folder, bytes: tree_stats_lossy(&p).bytes, path: p.display().to_string(), reg: None, reason });
        }
    };
    if let Some(loc) = &app.location {
        // Some installers record the shared folder they were put in ("D:\Games"), not their own.
        let shared = loc.file_name().is_none_or(|n| GENERIC.contains(&norm(&n.to_string_lossy()).as_str()));
        if is_real_dir(loc) && is_safe_path(loc) && !shared {
            add_folder(loc.clone(), "Install folder".into(), &mut out);
        }
    }
    for root in &roots.folders {
        for (name, path) in child_dirs(root) {
            if matches(&name) {
                add_folder(path, format!("In {}", root.display()), &mut out);
            } else if publisher.as_deref() == Some(norm(&name).as_str()) {
                for (sub, subpath) in child_dirs(&path) {
                    if matches(&sub) {
                        add_folder(subpath, format!("In {}", path.display()), &mut out);
                    }
                }
            }
        }
    }
    for sm in &roots.start_menu {
        let Ok(rd) = fs::read_dir(sm) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            if is_real_dir(&p) && matches(&e.file_name().to_string_lossy()) {
                add_folder(p, "Start menu folder".into(), &mut out);
            } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")) && matches(&stem) {
                out.push(Leftover { kind: LeftoverKind::File, bytes: e.metadata().map(|m| m.len()).unwrap_or(0), path: p.display().to_string(), reg: None, reason: "Start menu shortcut".into() });
            }
        }
    }
    let mut seen_keys = HashSet::new();
    let mut add_key = |k: RegPath, reason: String, out: &mut Vec<Leftover>| {
        if is_safe_key(&k) && seen_keys.insert(k.display().to_lowercase()) {
            out.push(Leftover { kind: LeftoverKind::RegistryKey, path: k.display(), reg: Some(k), bytes: 0, reason });
        }
    };
    for root in &roots.registry {
        let Some(rk) = root.open() else { continue };
        for sub in rk.enum_keys().flatten() {
            if matches(&sub) {
                add_key(root.join(&sub), "Settings in the registry".into(), &mut out);
            } else if publisher.as_deref() == Some(norm(&sub).as_str()) {
                let pk = root.join(&sub);
                if let Some(prk) = pk.open() {
                    for sub2 in prk.enum_keys().flatten() {
                        if matches(&sub2) {
                            add_key(pk.join(&sub2), "Settings in the registry".into(), &mut out);
                        }
                    }
                }
            }
        }
    }
    if include_entry && app.key.exists() {
        add_key(app.key.clone(), "Its entry in Installed apps is still there".into(), &mut out);
    }
    out
}

/// Folders that must never be deleted as a "leftover", whatever their name.
pub fn is_safe_path(p: &Path) -> bool {
    let s = p.to_string_lossy().trim_end_matches('\\').to_lowercase();
    if p.components().count() < 3 {
        return false; // a drive root or a folder right under it
    }
    let protected: Vec<String> = ["SystemRoot", "ProgramFiles", "ProgramFiles(x86)", "ProgramData", "APPDATA", "LOCALAPPDATA", "USERPROFILE", "PUBLIC"]
        .iter()
        .filter_map(|v| std::env::var(v).ok())
        .map(|v| v.trim_end_matches('\\').to_lowercase())
        .collect();
    !protected.iter().any(|pp| &s == pp || pp.starts_with(&format!("{s}\\"))) && !s.contains("\\windows\\") && !s.ends_with("\\windows")
}

/// Registry keys that must never be deleted: roots and shared branches.
fn is_safe_key(k: &RegPath) -> bool {
    let parts: Vec<String> = k.path.split('\\').map(|p| p.to_lowercase()).collect();
    if parts.len() < 2 || parts[0] != "software" {
        return false;
    }
    let rest = if parts[1] == "wow6432node" { &parts[2..] } else { &parts[1..] };
    match rest.first() {
        None => false,
        Some(f) if !GENERIC.contains(&norm(f).as_str()) => true,
        // Under shared branches (Microsoft, ...) only a single Installed-apps entry may go.
        Some(_) => rest.len() == 5 && rest[1..4] == ["windows", "currentversion", "uninstall"],
    }
}

// ---------- removing ----------

/// How many bytes `letter`'s Recycle Bin holds: 0 if deleting there is for good, None if unknown.
fn bin_limit(letter: char) -> Option<u64> {
    use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetVolumeNameForVolumeMountPointW};
    let root: Vec<u16> = format!("{letter}:\\").encode_utf16().chain([0]).collect();
    let mut buf = [0u16; 64];
    // SAFETY: `root` is NUL-terminated and the buffer's true length is passed.
    unsafe {
        if GetDriveTypeW(root.as_ptr()) != 3 {
            return Some(0); // USB sticks and network drives have no Recycle Bin
        }
        if GetVolumeNameForVolumeMountPointW(root.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) == 0 {
            return None;
        }
    }
    let name = String::from_utf16_lossy(&buf);
    let guid = &name[name.find('{')?..=name.find('}')?];
    let k = RegPath::new(Hive::Hkcu, format!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\BitBucket\Volume\{guid}")).open()?;
    if k.get_value::<u32, _>("NukeOnDelete").unwrap_or(0) == 1 {
        return Some(0);
    }
    k.get_value::<u32, _>("MaxCapacity").ok().map(|mb| mb as u64 * 1024 * 1024)
}

/// Windows drops what doesn't fit in the Recycle Bin for good, and Charon promises a way back.
fn check_fits(items: &[(char, u64)], limit: impl Fn(char) -> Option<u64>) -> Result<()> {
    let mut per_drive = std::collections::BTreeMap::new();
    for (l, b) in items {
        *per_drive.entry(*l).or_insert(0u64) += b;
    }
    let gb = |b: u64| format!("{:.1} GB", b as f64 / (1u64 << 30) as f64);
    for (l, bytes) in per_drive {
        match limit(l) {
            Some(0) => bail!("{l}: has no Recycle Bin (or it's turned off), so this couldn't be undone. Nothing was deleted. Delete it in Explorer if you're sure."),
            Some(max) if bytes > max => bail!("That's {}, but {l}:'s Recycle Bin holds only {}, so it couldn't be restored. Nothing was deleted. Pick less at once, or delete it in Explorer if you're sure.", gb(bytes), gb(max)),
            _ => {}
        }
    }
    Ok(())
}

/// Moves files/folders to the Recycle Bin (one undoable shell operation). Refuses what the bin can't hold.
pub fn recycle(paths: &[PathBuf]) -> Result<()> {
    use windows_sys::Win32::UI::Shell::{FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, SHFILEOPSTRUCTW, SHFileOperationW};
    if paths.is_empty() {
        return Ok(());
    }
    let sizes: Vec<(char, u64)> = paths
        .iter()
        .filter_map(|p| Some((crate::drives::letter_of(p)?, fs::symlink_metadata(p).map(|m| if m.is_dir() { tree_stats_lossy(p).bytes } else { m.len() }).unwrap_or(0))))
        .collect();
    check_fits(&sizes, bin_limit)?;
    let mut from: Vec<u16> = Vec::new();
    for p in paths {
        from.extend(p.as_os_str().encode_wide());
        from.push(0);
    }
    from.push(0);
    let mut op = SHFILEOPSTRUCTW {
        hwnd: std::ptr::null_mut(),
        wFunc: FO_DELETE,
        pFrom: from.as_ptr(),
        pTo: std::ptr::null(),
        // Undoable; if an item is too big for the bin, Windows asks instead of silently erasing it.
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI | FOF_WANTNUKEWARNING) as u16,
        fAnyOperationsAborted: 0,
        hNameMappings: std::ptr::null_mut(),
        lpszProgressTitle: std::ptr::null(),
    };
    // SAFETY: `from` is double-NUL-terminated and outlives the call; other pointers are null.
    let r = unsafe { SHFileOperationW(&mut op) };
    if r != 0 || op.fAnyOperationsAborted != 0 {
        bail!("Windows could not move some items to the Recycle Bin (code {r}).");
    }
    Ok(())
}

/// Exports `key` to a .reg file in `backup_dir` with reg.exe, then deletes it.
pub fn backup_and_delete_key(key: &RegPath, backup_dir: &Path) -> Result<PathBuf> {
    if !is_safe_key(key) {
        bail!("Refusing to delete {}: it's shared by other programs or Windows.", key.display());
    }
    fs::create_dir_all(backup_dir)?;
    let leaf = key.path.rsplit('\\').next().unwrap_or("key");
    let file = backup_dir.join(format!("{}-{}.reg", crate::store::now_secs(), norm(leaf)));
    let status = crate::tool("reg.exe")
        .args(["export", &key.display(), &file.to_string_lossy(), "/y"])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .status()
        .context("Could not run reg.exe")?;
    if !status.success() || !file.exists() {
        bail!("Could not back up {}, so it was not deleted.", key.display());
    }
    let (parent, leaf) = key.path.rsplit_once('\\').context("bad key")?;
    let pk = key.root().open_subkey_with_flags(parent, KEY_READ | KEY_WRITE | KEY_WOW64_64KEY).with_context(|| format!("Cannot open {parent}"))?;
    pk.delete_subkey_all(leaf).with_context(|| format!("Cannot delete {}", key.display()))?;
    // A publisher key left completely empty goes too (never shared branches).
    let parent_key = RegPath::new(key.hive, parent);
    let empty = pk.query_info().is_ok_and(|i| i.sub_keys == 0 && i.values == 0);
    let generic = parent.rsplit('\\').next().is_some_and(|n| GENERIC.contains(&norm(n).as_str()));
    if empty && !generic && is_safe_key(&parent_key) {
        if let Some((gp, pleaf)) = parent.rsplit_once('\\') {
            if let Ok(g) = key.root().open_subkey_with_flags(gp, KEY_READ | KEY_WRITE | KEY_WOW64_64KEY) {
                let _ = g.delete_subkey(pleaf); // fails harmlessly if something appeared meanwhile
            }
        }
    }
    Ok(file)
}

#[derive(Debug, Default)]
pub struct RemoveReport {
    pub removed: usize,
    pub freed: u64,
    pub backups: Vec<PathBuf>,
    pub errors: Vec<String>,
}

/// Removes the chosen leftovers: files and folders to the Recycle Bin, registry keys after a .reg backup.
pub fn remove_leftovers(items: &[Leftover], backup_dir: &Path) -> RemoveReport {
    let mut rep = RemoveReport::default();
    let mut files = Vec::new();
    for it in items {
        match it.kind {
            LeftoverKind::Folder | LeftoverKind::File => {
                let p = PathBuf::from(&it.path);
                let ok_kind = fs::symlink_metadata(&p).is_ok_and(|m| !m.file_type().is_symlink());
                if !ok_kind || (it.kind == LeftoverKind::Folder && !is_safe_path(&p)) {
                    rep.errors.push(format!("Skipped {} (not a plain folder or file, or a protected place).", it.path));
                } else {
                    files.push((p, it.bytes));
                }
            }
            LeftoverKind::RegistryKey => match it.reg.as_ref().map(|k| backup_and_delete_key(k, backup_dir)) {
                Some(Ok(b)) => {
                    rep.removed += 1;
                    rep.backups.push(b);
                }
                Some(Err(e)) => rep.errors.push(format!("{e:#}")),
                None => {}
            },
        }
    }
    let paths: Vec<PathBuf> = files.iter().map(|f| f.0.clone()).collect();
    match recycle(&paths) {
        Ok(()) => {
            rep.removed += files.len();
            rep.freed += files.iter().map(|f| f.1).sum::<u64>();
            // A publisher folder left empty goes too (remove_dir only removes empty folders).
            for p in &paths {
                let generic = |pp: &Path| pp.file_name().is_some_and(|n| GENERIC.contains(&norm(&n.to_string_lossy()).as_str()));
                if let Some(parent) = p.parent().filter(|pp| is_safe_path(pp) && !generic(pp)) {
                    let _ = fs::remove_dir(parent);
                }
            }
        }
        Err(e) => rep.errors.push(format!("{e:#}")),
    }
    rep
}

/// `%ProgramData%\Charon\backups`
pub fn backup_dir() -> PathBuf {
    env_path("ProgramData").unwrap_or_else(|| PathBuf::from(r"C:\ProgramData")).join(r"Charon\backups")
}

#[cfg(test)]
mod tests {
    use super::*;
    use winreg::enums::KEY_ALL_ACCESS;

    fn app(name: &str, publisher: &str, location: Option<PathBuf>, key: RegPath) -> InstalledApp {
        InstalledApp {
            name: name.into(),
            version: "1.0".into(),
            publisher: publisher.into(),
            location,
            uninstall: Some("x".into()),
            quiet_uninstall: None,
            size: 0,
            install_date: String::new(),
            msi: false,
            key,
        }
    }

    #[test]
    fn splits_commands() {
        assert_eq!(split_command(r#""C:\Program Files\Foo\unins000.exe" /SILENT"#), Some((r"C:\Program Files\Foo\unins000.exe".into(), "/SILENT".into())));
        assert_eq!(split_command(r"C:\Foo\uninstall.exe --x"), Some((r"C:\Foo\uninstall.exe".into(), "--x".into())));
        assert_eq!(split_command(r"MsiExec.exe /X{1234}"), Some(("MsiExec.exe".into(), "/X{1234}".into())));
    }

    #[test]
    fn names_ignore_versions_and_generic_words() {
        let a = app("Charon Dummy App 2.1.0 (x64)", "CharonTestCo", None, RegPath::new(Hive::Hkcu, "Software\\x"));
        let c = candidates(&a);
        assert!(c.contains("charondummyapp"), "{c:?}");
        let g = app("Intel", "Intel", None, RegPath::new(Hive::Hkcu, "Software\\x"));
        assert!(candidates(&g).is_empty());
    }

    #[test]
    fn protects_roots_and_shared_keys() {
        assert!(!is_safe_path(Path::new(r"C:\")));
        assert!(!is_safe_path(Path::new(r"C:\Program Files")));
        assert!(!is_safe_path(Path::new(&std::env::var("APPDATA").unwrap())));
        assert!(is_safe_path(Path::new(&format!("{}\\SomeApp", std::env::var("APPDATA").unwrap()))));
        assert!(!is_safe_key(&RegPath::new(Hive::Hkcu, "Software")));
        assert!(!is_safe_key(&RegPath::new(Hive::Hkcu, r"Software\Microsoft")));
        assert!(!is_safe_key(&RegPath::new(Hive::Hklm, r"SOFTWARE\WOW6432Node")));
        assert!(!is_safe_key(&RegPath::new(Hive::Hkcu, r"Control Panel\Desktop")));
        assert!(is_safe_key(&RegPath::new(Hive::Hkcu, r"Software\SomeApp")));
        assert!(is_safe_key(&RegPath::new(Hive::Hkcu, r"Software\Microsoft\Windows\CurrentVersion\Uninstall\SomeApp")));
        assert!(is_safe_key(&RegPath::new(Hive::Hklm, r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\{GUID}")));
        assert!(!is_safe_key(&RegPath::new(Hive::Hkcu, r"Software\Microsoft\Windows")));
        assert!(!is_safe_key(&RegPath::new(Hive::Hkcu, r"Software\Microsoft\Windows\CurrentVersion\Uninstall")));
        assert!(!is_safe_key(&RegPath::new(Hive::Hkcu, r"Software\Microsoft\Windows\CurrentVersion\Run")));
        assert!(!is_safe_key(&RegPath::new(Hive::Hkcu, r"Software\Microsoft\Office\16.0")));
    }

    #[test]
    fn finds_and_removes_leftovers() {
        let t = tempfile::tempdir_in(std::env::var("LOCALAPPDATA").unwrap()).unwrap();
        let roaming = t.path().join("Roaming");
        let local = t.path().join("Local");
        fs::create_dir_all(roaming.join("Charon Dummy App")).unwrap();
        fs::write(roaming.join("Charon Dummy App/settings.json"), b"{}").unwrap();
        fs::create_dir_all(local.join("CharonTestCo/Charon Dummy App/cache")).unwrap();
        fs::create_dir_all(local.join("CharonTestCo/Other Product")).unwrap();
        fs::create_dir_all(local.join("Unrelated")).unwrap();
        fs::create_dir_all(local.join("Temp")).unwrap();
        // registry: a private test branch under HKCU
        let base = format!(r"Software\CharonUnitTest{}U", std::process::id());
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        hkcu.create_subkey(format!(r"{base}\Charon Dummy App")).unwrap();
        hkcu.create_subkey(format!(r"{base}\CharonTestCo\Charon Dummy App")).unwrap();
        hkcu.create_subkey(format!(r"{base}\Unrelated")).unwrap();
        let roots = Roots { folders: vec![roaming.clone(), local.clone()], start_menu: vec![], registry: vec![RegPath::new(Hive::Hkcu, base.clone())] };
        let a = app("Charon Dummy App 1.0", "CharonTestCo, Inc.", None, RegPath::new(Hive::Hkcu, format!(r"{base}\NoSuchKey")));

        let found = find_leftovers(&a, &roots, true, &[]);
        // a folder holding another installed app is never offered
        let mut other = app("Other Product", "CharonTestCo", Some(local.join("CharonTestCo/Charon Dummy App/cache")), RegPath::new(Hive::Hkcu, "Software\\other"));
        other.version = "2".into();
        let guarded = find_leftovers(&a, &roots, true, &[other]);
        assert!(!guarded.iter().any(|l| l.kind == LeftoverKind::Folder && l.path.ends_with("CharonTestCo\\Charon Dummy App")), "{guarded:#?}");
        assert_eq!(guarded.len(), 3);
        let paths: Vec<&str> = found.iter().map(|l| l.path.as_str()).collect();
        assert_eq!(found.len(), 4, "{paths:#?}");
        assert!(found.iter().all(|l| !l.path.contains("Unrelated") && !l.path.contains("Other Product") && !l.path.contains("Temp")));

        let rep = remove_leftovers(&found, &t.path().join("backups"));
        assert!(rep.errors.is_empty(), "{:?}", rep.errors);
        assert_eq!(rep.removed, 4);
        assert_eq!(rep.backups.len(), 2);
        assert!(rep.backups.iter().all(|b| fs::read(b).unwrap().len() > 10));
        assert!(!roaming.join("Charon Dummy App").exists());
        assert!(local.join("CharonTestCo/Other Product").exists(), "publisher folder with other content stays");
        assert!(!local.join("Temp").read_dir().unwrap().next().is_some() && local.join("Temp").exists(), "unrelated empty folders are untouched");
        assert!(local.join("Unrelated").exists());
        assert!(hkcu.open_subkey(format!(r"{base}\Unrelated")).is_ok());
        assert!(hkcu.open_subkey(format!(r"{base}\Charon Dummy App")).is_err());
        assert!(hkcu.open_subkey(format!(r"{base}\CharonTestCo")).is_err(), "the emptied publisher key goes too");
        assert!(hkcu.open_subkey(&base).is_ok(), "a key that still holds others stays");
        hkcu.delete_subkey_all(&base).unwrap();
        let _ = KEY_ALL_ACCESS;
    }

    #[test]
    fn leftovers_skip_what_another_version_still_uses() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir_all(t.path().join("Charonblend")).unwrap();
        let roots = Roots { folders: vec![t.path().to_path_buf()], start_menu: vec![], registry: vec![] };
        let old = app("Charonblend 4.1", "X", None, RegPath::new(Hive::Hkcu, "Software\\a"));
        let new = app("Charonblend 4.2", "X", None, RegPath::new(Hive::Hkcu, "Software\\b"));
        assert_eq!(find_leftovers(&old, &roots, false, &[]).len(), 1);
        assert!(find_leftovers(&old, &roots, false, &[new]).is_empty(), "would delete the settings of the version that stays");
    }

    /// Some installers record the shared folder they were put in, not their own.
    #[test]
    fn a_shared_install_location_is_never_a_leftover() {
        let t = tempfile::tempdir().unwrap();
        let games = t.path().join("Games");
        fs::create_dir_all(games.join("Someone else's game")).unwrap();
        let a = app("Charon Dummy Game", "X", Some(games.clone()), RegPath::new(Hive::Hkcu, "Software\\a"));
        let roots = Roots { folders: vec![t.path().to_path_buf()], start_menu: vec![], registry: vec![] };
        assert!(find_leftovers(&a, &roots, false, &[]).is_empty(), "would delete the whole Games folder");
    }

    #[test]
    fn refuses_what_the_recycle_bin_would_lose() {
        const GB: u64 = 1 << 30;
        let limit = |l| match l { 'C' => Some(25 * GB), 'U' => Some(0), _ => None };
        assert!(check_fits(&[('C', 10 * GB), ('C', 10 * GB), ('E', 90 * GB)], limit).is_ok());
        assert!(check_fits(&[('C', 90 * GB)], limit).is_err());
        assert!(check_fits(&[('C', 15 * GB), ('C', 15 * GB)], limit).is_err(), "together they push each other out");
        assert!(check_fits(&[('U', 1)], limit).is_err(), "a USB stick has no bin");
        if let Some(b) = bin_limit('C') {
            assert!(b == 0 || b > 100 << 20, "{b}");
        }
    }
}
