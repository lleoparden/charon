//! Junk cleanup: temp files, caches, crash dumps, the Recycle Bin.
//!
//! Safety: only the *contents* of known cache folders are deleted, never the
//! folder itself; links are skipped (never followed); files in use are skipped;
//! temp files changed in the last day are kept.

use crate::fsutil::{is_within, tree_stats_lossy};
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Delete what's inside these folders.
    Folders(Vec<PathBuf>),
    /// Empty the Recycle Bin on every drive.
    RecycleBin,
    /// Turn off hibernation, which deletes hiberfil.sys (also turns off Fast Startup).
    Hibernation,
    /// Windows' own cleanup of superseded update files (DISM).
    ComponentStore,
    /// The user's own files not changed for a while: these go to the Recycle Bin.
    OldFiles(PathBuf),
    /// Empty folder trees in the user's folder (to the Recycle Bin). `measure` counts folders.
    EmptyFolders(PathBuf),
}

/// Topmost empty folders under `home`: no files anywhere inside, no links.
/// Skips AppData, dot-folders (tools keep settings there) and never lists `home`'s
/// own children (Documents, Downloads... stay even when empty).
pub fn empty_dirs(home: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, top: bool, out: &mut Vec<PathBuf>) -> bool {
        let Ok(rd) = fs::read_dir(dir) else { return false };
        let mut empty = true;
        let mut kids = Vec::new();
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_lowercase();
            let Ok(m) = fs::symlink_metadata(e.path()) else {
                empty = false;
                continue;
            };
            if m.is_dir() && !m.file_type().is_symlink() && !name.starts_with('.') && name != "appdata" {
                let p = e.path();
                if walk(&p, false, out) {
                    kids.push(p);
                } else {
                    empty = false;
                }
            } else {
                empty = false; // a file, a link, or a skipped folder
            }
        }
        // Only the topmost empty folder of a tree is listed.
        if !empty || top {
            out.extend(kids);
        }
        empty && !top
    }
    let mut out = Vec::new();
    if let Ok(rd) = fs::read_dir(home) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_lowercase();
            if fs::symlink_metadata(e.path()).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink()) && !name.starts_with('.') && name != "appdata" {
                walk(&e.path(), true, &mut out);
            }
        }
    }
    out
}

#[derive(Clone, Debug)]
pub struct Target {
    pub id: &'static str,
    pub name: &'static str,
    pub about: &'static str,
    pub kind: Kind,
    /// Files changed more recently than this are kept (temp folders in use).
    pub keep_newer_than: Duration,
    /// Needs Charon to run as administrator.
    pub admin: bool,
    /// Ticked by default.
    pub default_on: bool,
}

fn env(var: &str) -> Option<PathBuf> {
    std::env::var_os(var).map(PathBuf::from)
}

/// Sub-folders of every browser profile (`Default`, `Profile 1`, ...) under `user_data`.
fn chromium_caches(user_data: &Path) -> Vec<PathBuf> {
    let Ok(rd) = fs::read_dir(user_data) else { return Vec::new() };
    let mut out = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        let n = e.file_name().to_string_lossy().to_string();
        if n == "Default" || n.starts_with("Profile ") || n == "Guest Profile" {
            for c in ["Cache", "Code Cache", "GPUCache", r"Service Worker\CacheStorage"] {
                out.push(p.join(c));
            }
        }
    }
    out.push(user_data.join("ShaderCache"));
    out.push(user_data.join("GrShaderCache"));
    out
}

fn firefox_caches(local: &Path) -> Vec<PathBuf> {
    let profiles = local.join(r"Mozilla\Firefox\Profiles");
    fs::read_dir(&profiles).map(|rd| rd.flatten().map(|e| e.path().join("cache2")).collect()).unwrap_or_default()
}

const DAY: Duration = Duration::from_secs(24 * 3600);

/// The cleanup list for this PC.
pub fn targets() -> Vec<Target> {
    let local = env("LOCALAPPDATA").unwrap_or_default();
    let win = env("SystemRoot").unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let pdata = env("ProgramData").unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
    let user_temp = env("TEMP").unwrap_or_else(|| local.join("Temp"));
    let mut browsers = Vec::new();
    for ud in [r"Google\Chrome\User Data", r"Microsoft\Edge\User Data", r"BraveSoftware\Brave-Browser\User Data", r"Vivaldi\User Data"] {
        browsers.extend(chromium_caches(&local.join(ud)));
    }
    browsers.extend(firefox_caches(&local));
    let t = |id, name, about, dirs: Vec<PathBuf>, keep, admin, on| Target { id, name, about, kind: Kind::Folders(dirs), keep_newer_than: keep, admin, default_on: on };
    vec![
        t("user-temp", "Temporary files", "Files programs left in your temp folder. Anything changed in the last day is kept.", vec![user_temp], DAY, false, true),
        t("win-temp", "Windows temporary files", "Windows' own temp folder.", vec![win.join("Temp")], DAY, true, true),
        t("wu-cache", "Windows Update downloads", "Update files Windows already installed. It downloads again what it still needs.", vec![win.join(r"SoftwareDistribution\Download")], Duration::ZERO, true, true),
        t(
            "delivery-opt",
            "Delivery Optimization cache",
            "Update pieces Windows keeps to share with other PCs.",
            vec![win.join(r"ServiceProfiles\NetworkService\AppData\Local\Microsoft\Windows\DeliveryOptimization\Cache")],
            Duration::ZERO,
            true,
            true,
        ),
        t(
            "crash",
            "Crash dumps and error reports",
            "Memory dumps and reports saved when programs or Windows crashed.",
            vec![local.join("CrashDumps"), local.join(r"Microsoft\Windows\WER"), pdata.join(r"Microsoft\Windows\WER"), win.join("Minidump"), win.join("LiveKernelReports")],
            Duration::ZERO,
            false,
            true,
        ),
        t(
            "win-logs",
            "Windows log files",
            "Old logs from Windows updates and setup (CBS, DISM, setup). Logs from the last day are kept.",
            vec![win.join(r"Logs\CBS"), win.join(r"Logs\DISM"), win.join(r"Logs\MoSetup"), win.join(r"Logs\WindowsUpdate"), win.join(r"Panther\UnattendGC")],
            DAY,
            true,
            false,
        ),
        t("thumbs", "Thumbnail cache", "Small previews Explorer makes of pictures and videos. It rebuilds them as you browse.", vec![local.join(r"Microsoft\Windows\Explorer")], Duration::ZERO, false, false),
        t("browsers", "Browser caches", "Cached pages and images in Chrome, Edge, Brave, Vivaldi and Firefox. Your logins, history and bookmarks are not touched. Close the browser first.", browsers, Duration::ZERO, false, true),
        t(
            "shaders",
            "Graphics shader caches",
            "Shaders saved by NVIDIA, AMD and DirectX. Games rebuild them, so the next launch can be a bit slower.",
            vec![local.join(r"NVIDIA\DXCache"), local.join(r"NVIDIA\GLCache"), local.join(r"NVIDIA Corporation\NV_Cache"), local.join("D3DSCache"), local.join(r"AMD\DxCache"), local.join(r"AMD\DxcCache"), local.join(r"AMD\GLCache"), local.join(r"AMD\VkCache")],
            Duration::ZERO,
            false,
            false,
        ),
        t(
            "dev",
            "Developer caches",
            "Download caches of npm, pip, uv, Yarn and Go. They download again when needed.",
            vec![local.join("npm-cache"), local.join(r"pip\Cache"), local.join(r"uv\cache"), local.join(r"Yarn\Cache"), local.join("go-build")],
            Duration::ZERO,
            false,
            false,
        ),
        t(
            "app-caches",
            "App caches",
            "Caches of Discord, Spotify, Teams, Slack, VS Code and Steam's built-in browser. Close those apps first; they rebuild their caches.",
            {
                let roaming = env("APPDATA").unwrap_or_default();
                let mut v = Vec::new();
                for app in ["discord", "Slack", "Microsoft\\Teams", "Code"] {
                    for c in ["Cache", "Code Cache", "GPUCache", "CachedData", "Service Worker\\CacheStorage"] {
                        v.push(roaming.join(app).join(c));
                    }
                }
                v.extend([local.join(r"Spotify\Data"), local.join(r"Steam\htmlcache"), local.join(r"Packages\MSTeams_8wekyb3d8bbwe\LocalCache")]);
                v
            },
            Duration::ZERO,
            false,
            false,
        ),
        t(
            "launchers",
            "Game launcher caches",
            "Web caches of the Epic, Battle.net and Ubisoft launchers (their store pages). Your games and settings are not touched. Close the launchers first.",
            {
                // Epic names its cache webcache, webcache_4147, webcache_4430, ...
                let epic = local.join(r"EpicGamesLauncher\Saved");
                let mut v: Vec<PathBuf> = fs::read_dir(&epic).map(|rd| rd.flatten().filter(|e| e.file_name().to_string_lossy().starts_with("webcache")).map(|e| e.path()).collect()).unwrap_or_default();
                v.extend([local.join(r"Battle.net\Cache"), local.join(r"Battle.net\BrowserCaches"), local.join(r"Ubisoft Game Launcher\cache\http"), local.join(r"Ubisoft Game Launcher\cache\http2")]);
                v
            },
            Duration::ZERO,
            false,
            false,
        ),
        t(
            "driver-installers",
            "Driver installer leftovers",
            "Files AMD and NVIDIA driver installers unpacked and left behind. Your installed drivers keep working.",
            vec![PathBuf::from(format!("{}\\AMD", system_drive().display().to_string().trim_end_matches('\\'))), PathBuf::from(format!("{}\\NVIDIA", system_drive().display().to_string().trim_end_matches('\\'))), pdata.join(r"NVIDIA Corporation\Downloader")],
            Duration::ZERO,
            false,
            false,
        ),
        Target { id: "recycle", name: "Recycle Bin", about: "Files you deleted. Emptying it removes them for good.", kind: Kind::RecycleBin, keep_newer_than: Duration::ZERO, admin: false, default_on: false },
        Target {
            id: "old-downloads",
            name: "Old downloads",
            about: "Files in your Downloads folder you haven't changed in 3 months. They go to the Recycle Bin, so you can still get them back.",
            kind: Kind::OldFiles(env("USERPROFILE").unwrap_or_default().join("Downloads")),
            keep_newer_than: Duration::from_secs(90 * 86400),
            admin: false,
            default_on: false,
        },
        Target {
            id: "empty-folders",
            name: "Empty folders",
            about: "Folders in your user folder with nothing inside (AppData and settings folders are skipped). They go to the Recycle Bin.",
            kind: Kind::EmptyFolders(env("USERPROFILE").unwrap_or_default()),
            keep_newer_than: Duration::ZERO,
            admin: false,
            default_on: false,
        },
        Target {
            id: "hibernation",
            name: "Hibernation file",
            about: "Turns off hibernation, which removes hiberfil.sys. Also turns off Fast Startup. To undo, run: powercfg /hibernate on",
            kind: Kind::Hibernation,
            keep_newer_than: Duration::ZERO,
            admin: true,
            default_on: false,
        },
        Target {
            id: "components",
            name: "Old Windows update files",
            about: "Windows' own cleanup (DISM) of update files that newer updates replaced. Can take several minutes.",
            kind: Kind::ComponentStore,
            keep_newer_than: Duration::ZERO,
            admin: true,
            default_on: false,
        },
    ]
}

fn system_drive() -> PathBuf {
    PathBuf::from(format!("{}\\", std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into())))
}

/// hiberfil.sys size, read from the drive's folder listing (the file itself is locked).
fn hiberfil_size() -> u64 {
    fs::read_dir(system_drive())
        .map(|rd| rd.flatten().filter(|e| e.file_name().eq_ignore_ascii_case("hiberfil.sys")).filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum())
        .unwrap_or(0)
}

/// Runs a Windows tool without a console window; returns whether it succeeded.
fn run_quiet(exe: &str, args: &[&str]) -> bool {
    use std::os::windows::process::CommandExt;
    crate::tool(exe).args(args).creation_flags(0x0800_0000).status().is_ok_and(|s| s.success())
}

/// Frees space by running `f`, measured as the system drive's free space before and after.
fn freed_by(f: impl FnOnce() -> bool) -> u64 {
    let before = crate::drives::free_bytes(&system_drive()).unwrap_or(0);
    if !f() {
        return 0;
    }
    crate::drives::free_bytes(&system_drive()).unwrap_or(0).saturating_sub(before)
}

/// Which thumbnail files the Explorer folder target may delete (it also holds other data).
fn allowed_in(dir: &Path, name: &str) -> bool {
    if dir.ends_with(r"Microsoft\Windows\Explorer") {
        let n = name.to_lowercase();
        return (n.starts_with("thumbcache_") || n.starts_with("iconcache_")) && n.ends_with(".db");
    }
    true
}

/// Folders a cleanup root must never be, nor contain.
fn safe_root(p: &Path) -> bool {
    let meta = fs::symlink_metadata(p);
    if !meta.as_ref().is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink()) || p.components().count() < 3 {
        return false;
    }
    let forbidden: Vec<PathBuf> = ["SystemRoot", "ProgramFiles", "ProgramFiles(x86)", "ProgramData", "APPDATA", "LOCALAPPDATA", "USERPROFILE"].iter().filter_map(|v| env(v)).collect();
    !forbidden.iter().any(|f| is_within(f, p))
}

pub fn recycle_bin_size() -> u64 {
    use windows_sys::Win32::UI::Shell::{SHQUERYRBINFO, SHQueryRecycleBinW};
    let mut info = SHQUERYRBINFO { cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32, i64Size: 0, i64NumItems: 0 };
    // SAFETY: null root = all drives; info is a valid, sized struct.
    let r = unsafe { SHQueryRecycleBinW(std::ptr::null(), &mut info) };
    if r == 0 { info.i64Size.max(0) as u64 } else { 0 }
}

fn empty_recycle_bin() -> bool {
    use windows_sys::Win32::UI::Shell::{SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI, SHERB_NOSOUND, SHEmptyRecycleBinW};
    // SAFETY: null window and root (all drives).
    unsafe { SHEmptyRecycleBinW(std::ptr::null_mut(), std::ptr::null(), SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND) == 0 }
}

/// When a file arrived or last changed, whichever is later: unzipping and installers keep
/// a file's old date, but Windows notes when it was created here.
fn touched(m: &fs::Metadata) -> SystemTime {
    let t = |r: std::io::Result<SystemTime>| r.unwrap_or(SystemTime::UNIX_EPOCH);
    t(m.modified()).max(t(m.created()))
}

/// Files under `dir` (not following links) that arrived and last changed before `cutoff`.
fn old_files(dir: &Path, cutoff: SystemTime) -> Vec<(PathBuf, u64)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let Ok(m) = fs::symlink_metadata(e.path()) else { continue };
            if m.file_type().is_symlink() {
                continue;
            }
            if m.is_dir() {
                stack.push(e.path());
            } else if !crate::fsutil::is_online_only(&m) && touched(&m) < cutoff && !e.file_name().eq_ignore_ascii_case("desktop.ini") {
                out.push((e.path(), m.len()));
            }
        }
    }
    out
}

/// Bytes the target would free (read-only).
pub fn measure(t: &Target) -> u64 {
    match &t.kind {
        Kind::RecycleBin => recycle_bin_size(),
        Kind::Hibernation => hiberfil_size(),
        // Measuring takes DISM a minute; the real number comes from cleaning.
        Kind::ComponentStore => 0,
        Kind::OldFiles(dir) => old_files(dir, SystemTime::now() - t.keep_newer_than).iter().map(|f| f.1).sum(),
        Kind::EmptyFolders(home) => empty_dirs(home).len() as u64,
        Kind::Folders(dirs) => dirs
            .iter()
            .filter(|d| safe_root(d))
            .map(|d| {
                if d.ends_with(r"Microsoft\Windows\Explorer") {
                    fs::read_dir(d).map(|rd| rd.flatten().filter(|e| allowed_in(d, &e.file_name().to_string_lossy())).filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum()).unwrap_or(0)
                } else if t.keep_newer_than.is_zero() {
                    tree_stats_lossy(d).bytes
                } else {
                    old_files(d, SystemTime::now() - t.keep_newer_than).iter().map(|f| f.1).sum()
                }
            })
            .sum(),
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct CleanResult {
    pub freed: u64,
    pub files: u64,
    /// In use, too new, or not allowed.
    pub skipped: u64,
}

fn clean_dir(dir: &Path, root: &Path, cutoff: SystemTime, cancel: &AtomicBool, res: &mut CleanResult) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let p = e.path();
        let Ok(m) = fs::symlink_metadata(&p) else { continue };
        if m.file_type().is_symlink() {
            res.skipped += 1; // never follow, never delete links
            continue;
        }
        if m.is_dir() {
            if dir == root && !allowed_in(root, &e.file_name().to_string_lossy()) && root.ends_with(r"Microsoft\Windows\Explorer") {
                continue;
            }
            clean_dir(&p, root, cutoff, cancel, res);
            if touched(&m) <= cutoff {
                let _ = fs::remove_dir(&p); // only succeeds once empty
            }
            continue;
        }
        if !allowed_in(dir, &e.file_name().to_string_lossy()) || touched(&m) > cutoff {
            res.skipped += 1;
            continue;
        }
        if m.permissions().readonly() {
            let mut perm = m.permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            perm.set_readonly(false);
            let _ = fs::set_permissions(&p, perm);
        }
        match fs::remove_file(&p) {
            Ok(()) => {
                res.freed += m.len();
                res.files += 1;
            }
            Err(_) => res.skipped += 1,
        }
    }
}

/// Cleans one target. Deleting is permanent (that's what frees the space).
pub fn clean(t: &Target, cancel: &AtomicBool) -> CleanResult {
    let mut res = CleanResult::default();
    match &t.kind {
        Kind::RecycleBin => {
            let size = recycle_bin_size();
            if empty_recycle_bin() {
                res.freed = size;
            }
        }
        Kind::Hibernation => res.freed = freed_by(|| run_quiet("powercfg.exe", &["/hibernate", "off"])),
        Kind::ComponentStore => res.freed = freed_by(|| run_quiet("Dism.exe", &["/Online", "/Cleanup-Image", "/StartComponentCleanup", "/Quiet"])),
        Kind::EmptyFolders(home) => {
            let dirs = empty_dirs(home);
            match crate::uninstall::recycle(&dirs) {
                Ok(()) => res.files = dirs.len() as u64,
                Err(_) => res.skipped = dirs.len() as u64,
            }
        }
        Kind::OldFiles(dir) => {
            let files = old_files(dir, SystemTime::now() - t.keep_newer_than);
            let paths: Vec<PathBuf> = files.iter().map(|f| f.0.clone()).collect();
            match crate::uninstall::recycle(&paths) {
                Ok(()) => {
                    res.freed = files.iter().map(|f| f.1).sum();
                    res.files = files.len() as u64;
                }
                Err(_) => res.skipped = files.len() as u64,
            }
        }
        Kind::Folders(dirs) => {
            let cutoff = SystemTime::now() - t.keep_newer_than;
            for d in dirs.iter().filter(|d| safe_root(d)) {
                clean_dir(d, d, cutoff, cancel, &mut res);
            }
        }
    }
    res
}

/// What the weekly automatic cleanup may touch: only folder caches that are ticked
/// by default (never the Recycle Bin, hibernation or DISM), and only those this
/// account can clean.
pub fn auto_targets(all: Vec<Target>, admin: bool) -> Vec<Target> {
    all.into_iter().filter(|t| t.default_on && matches!(t.kind, Kind::Folders(_)) && (admin || !t.admin)).collect()
}

/// Runs a cleanup without any window and appends one line to `log`.
pub fn run_auto(targets: &[Target], log: &Path) -> CleanResult {
    let cancel = AtomicBool::new(false);
    let mut total = CleanResult::default();
    for t in targets {
        let r = clean(t, &cancel);
        total.freed += r.freed;
        total.files += r.files;
        total.skipped += r.skipped;
    }
    if let Some(d) = log.parent() {
        let _ = fs::create_dir_all(d);
    }
    let line = format!("{} freed {} bytes, {} files, {} kept\n", crate::store::now_secs(), total.freed, total.files, total.skipped);
    use std::io::Write;
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(log) {
        let _ = f.write_all(line.as_bytes());
    }
    total
}

pub const AUTO_TASK: &str = "Charon weekly cleanup";

fn ps(script: &str) -> anyhow::Result<std::process::Output> {
    use std::os::windows::process::CommandExt;
    Ok(crate::tool("powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command", script]).creation_flags(0x0800_0000).output()?)
}

pub fn auto_clean_scheduled() -> bool {
    ps(&format!("if (Get-ScheduledTask -TaskName '{AUTO_TASK}' -ErrorAction SilentlyContinue) {{ 'yes' }}")).is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("yes"))
}

/// Turns the weekly cleanup on (a Task Scheduler task for this user, Sundays at noon) or off.
pub fn schedule_auto_clean(on: bool, exe: &Path) -> anyhow::Result<()> {
    let script = if on {
        let exe = crate::ps_quote(&exe.to_string_lossy());
        format!(
            "$a = New-ScheduledTaskAction -Execute {exe} -Argument '--auto-clean'; $t = New-ScheduledTaskTrigger -Weekly -DaysOfWeek Sunday -At 12pm; $s = New-ScheduledTaskSettingsSet -StartWhenAvailable -DontStopIfGoingOnBatteries; Register-ScheduledTask -TaskName '{AUTO_TASK}' -Action $a -Trigger $t -Settings $s -Description 'Cleans temp files and caches once a week (Charon).' -Force -ErrorAction Stop | Out-Null"
        )
    } else {
        format!("Unregister-ScheduledTask -TaskName '{AUTO_TASK}' -Confirm:$false -ErrorAction SilentlyContinue")
    };
    let out = ps(&script)?;
    if !out.status.success() {
        anyhow::bail!("Task Scheduler said no: {}", String::from_utf8_lossy(&out.stderr).lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim());
    }
    Ok(())
}

/// `%ProgramData%\Charon\autoclean.log`
pub fn auto_log() -> PathBuf {
    env("ProgramData").unwrap_or_else(|| PathBuf::from(r"C:\ProgramData")).join(r"Charon\autoclean.log")
}

/// A target pointing at test folders, for the CHARON_TEST_ROOT switch and tests.
pub fn test_targets(root: &Path) -> Vec<Target> {
    let dirs = |names: &[&str]| names.iter().map(|n| root.join(n)).collect::<Vec<_>>();
    vec![
        Target { id: "t-temp", name: "Test temp files", about: "Dummy temp folder.", kind: Kind::Folders(dirs(&["Temp"])), keep_newer_than: DAY, admin: false, default_on: true },
        Target { id: "t-cache", name: "Test caches", about: "Dummy cache folders.", kind: Kind::Folders(dirs(&["CacheA", "CacheB"])), keep_newer_than: Duration::ZERO, admin: false, default_on: true },
    ]
}

#[allow(dead_code)]
fn wide(p: &Path) -> Vec<u16> {
    p.as_os_str().encode_wide().chain(Some(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::fs::{FileTimesExt, OpenOptionsExt};

    fn age(p: &Path, days: u64) {
        let f = fs::OpenOptions::new().write(true).custom_flags(0x0200_0000 /* opens folders too */).open(p).unwrap();
        let t = SystemTime::now() - Duration::from_secs(days * 86400);
        f.set_times(fs::FileTimes::new().set_modified(t).set_created(t)).unwrap();
    }

    #[test]
    fn cleans_contents_keeps_root_new_files_and_link_targets() {
        let t = tempfile::tempdir_in(std::env::var("LOCALAPPDATA").unwrap()).unwrap();
        let root = t.path().join("Caches");
        fs::create_dir_all(root.join("Temp/sub")).unwrap();
        fs::create_dir_all(root.join("CacheA")).unwrap();
        fs::write(root.join("Temp/old.tmp"), vec![1u8; 1000]).unwrap();
        age(&root.join("Temp/old.tmp"), 3);
        fs::write(root.join("Temp/sub/old2.tmp"), vec![1u8; 500]).unwrap();
        age(&root.join("Temp/sub/old2.tmp"), 3);
        age(&root.join("Temp/sub"), 3);
        fs::write(root.join("Temp/fresh.tmp"), b"in use").unwrap();
        fs::write(root.join("CacheA/x.bin"), vec![1u8; 2000]).unwrap();
        let outside = t.path().join("precious");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("keep.txt"), b"keep").unwrap();
        junction::create(&outside, root.join("CacheA/link")).unwrap();

        assert!(fs::symlink_metadata(root.join("CacheA").join("link")).unwrap().file_type().is_symlink(), "link made");
        let targets = test_targets(&root);
        assert_eq!(measure(&targets[0]), 1000 + 500, "a fresh file is not counted: it would be kept");
        let r0 = clean(&targets[0], &AtomicBool::new(false));
        assert_eq!((r0.freed, r0.files, r0.skipped), (1500, 2, 1));
        assert!(root.join("Temp").is_dir(), "the folder itself stays");
        assert!(root.join("Temp/fresh.tmp").exists(), "new temp files are kept");
        assert!(!root.join("Temp/sub").exists(), "emptied sub-folders go");
        let r1 = clean(&targets[1], &AtomicBool::new(false));
        assert_eq!(r1.freed, 2000);
        assert!(outside.join("keep.txt").exists(), "links are never followed");
        let lm = fs::symlink_metadata(root.join("CacheA").join("link"));
        assert!(lm.is_ok(), "and never deleted: {lm:?} skipped={}", r1.skipped);
    }

    #[test]
    fn old_files_go_to_recycle_bin_only_when_old() {
        let t = tempfile::tempdir_in(std::env::var("LOCALAPPDATA").unwrap()).unwrap();
        let d = t.path().join("Downloads");
        fs::create_dir_all(d.join("sub")).unwrap();
        fs::write(d.join("old.zip"), vec![0u8; 700]).unwrap();
        age(&d.join("old.zip"), 200);
        fs::write(d.join("sub/old2.pdf"), vec![0u8; 300]).unwrap();
        age(&d.join("sub/old2.pdf"), 120);
        fs::write(d.join("new.exe"), vec![0u8; 50]).unwrap();
        let target = Target { id: "x", name: "x", about: "x", kind: Kind::OldFiles(d.clone()), keep_newer_than: Duration::from_secs(90 * 86400), admin: false, default_on: false };
        assert_eq!(measure(&target), 1000);
        let r = clean(&target, &AtomicBool::new(false));
        assert_eq!((r.freed, r.files), (1000, 2));
        assert!(d.join("new.exe").exists() && !d.join("old.zip").exists());
        assert!(!auto_targets(targets(), true).iter().any(|t| matches!(t.kind, Kind::OldFiles(_))), "never automatic");
    }

    #[test]
    fn empty_folders_topmost_only_and_safe() {
        let t = tempfile::tempdir_in(std::env::var("LOCALAPPDATA").unwrap()).unwrap();
        let h = t.path().join("home");
        fs::create_dir_all(h.join("Documents/old/a/b")).unwrap(); // empty tree under a standard folder
        fs::create_dir_all(h.join("Documents/keep")).unwrap();
        fs::write(h.join("Documents/keep/f.txt"), b"x").unwrap();
        fs::create_dir_all(h.join("Music")).unwrap(); // top-level, empty: stays
        fs::create_dir_all(h.join(".ssh")).unwrap();
        fs::create_dir_all(h.join("AppData/Local/Empty")).unwrap();
        fs::create_dir_all(h.join("Projects/x/.git")).unwrap(); // has a dot folder: not empty
        let d = empty_dirs(&h);
        assert_eq!(d, vec![h.join("Documents").join("old")], "{d:#?}");
        let target = Target { id: "e", name: "e", about: "e", kind: Kind::EmptyFolders(h.clone()), keep_newer_than: Duration::ZERO, admin: false, default_on: false };
        assert_eq!(measure(&target), 1);
        assert_eq!(clean(&target, &AtomicBool::new(false)).files, 1);
        assert!(!h.join("Documents/old").exists() && h.join("Music").exists() && h.join(".ssh").exists() && h.join("AppData/Local/Empty").exists());
        assert!(!auto_targets(targets(), true).iter().any(|t| matches!(t.kind, Kind::EmptyFolders(_))));
    }

    #[test]
    fn auto_clean_only_safe_targets() {
        let auto = auto_targets(targets(), true);
        assert!(auto.iter().all(|t| t.default_on && matches!(t.kind, Kind::Folders(_))));
        assert!(!auto.iter().any(|t| matches!(t.id, "recycle" | "hibernation" | "components")));
        assert!(auto_targets(targets(), false).iter().all(|t| !t.admin));
        let t = tempfile::tempdir().unwrap();
        fs::create_dir_all(t.path().join("CacheA")).unwrap();
        fs::write(t.path().join("CacheA/x"), vec![0u8; 300]).unwrap();
        let log = t.path().join("log/auto.log");
        let r = run_auto(&auto_targets(test_targets(t.path()), false), &log);
        assert_eq!(r.freed, 300);
        assert!(fs::read_to_string(&log).unwrap().contains("freed 300 bytes"));
    }

    #[test]
    fn refuses_dangerous_roots() {
        assert!(!safe_root(Path::new(r"C:\")));
        assert!(!safe_root(&env("LOCALAPPDATA").unwrap()));
        assert!(!safe_root(&env("SystemRoot").unwrap()));
        assert!(!safe_root(&env("USERPROFILE").unwrap()));
        assert!(!safe_root(Path::new(r"C:\Users")));
    }

    #[test]
    fn real_targets_point_inside_known_places() {
        for t in targets() {
            if let Kind::Folders(dirs) = &t.kind {
                for d in dirs {
                    let min = if t.id == "driver-installers" { 3 } else { 4 }; // C:\AMD sits in the drive root on purpose
                    assert!(d.components().count() >= min, "{} -> {}", t.id, d.display());
                }
            }
        }
        let _ = measure(&targets()[0]); // read-only, must not panic
        let hib = targets().into_iter().find(|t| t.kind == Kind::Hibernation).unwrap();
        assert!(hib.admin && !hib.default_on, "system changes are never ticked by default");
        let _ = measure(&hib);
    }

    /// Unzipping and installers keep a file's old date, so "changed long ago" alone would
    /// take files that arrived a minute ago.
    #[test]
    fn files_that_just_arrived_are_kept_whatever_their_date() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("temp");
        fs::create_dir_all(root.join("installer/empty-work-folder")).unwrap();
        let f = root.join("installer/setup.dat");
        fs::write(&f, b"x").unwrap();
        fs::OpenOptions::new().write(true).open(&f).unwrap().set_modified(SystemTime::now() - Duration::from_secs(400 * 86400)).unwrap();
        assert!(old_files(&root, SystemTime::now() - DAY).is_empty(), "offered as an old download");
        let target = Target { id: "x", name: "x", about: "", kind: Kind::Folders(vec![root.clone()]), keep_newer_than: DAY, admin: false, default_on: false };
        assert_eq!(measure(&target), 0, "promises space it won't free");
        clean(&target, &AtomicBool::new(false));
        assert!(f.exists(), "deleted a running installer's file");
        assert!(root.join("installer/empty-work-folder").exists(), "deleted a folder made a moment ago");
    }
}
