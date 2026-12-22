//! Disk usage scan (like WizTree / TreeSize). Walks in parallel, never follows
//! junctions or symlinks, and keeps only folders as nodes (files are summed).

use rayon::prelude::*;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[derive(Debug, Clone)]
pub struct Node {
    pub name: String,
    /// Total bytes below this folder.
    pub size: u64,
    /// Total files below this folder.
    pub files: u64,
    /// Bytes of files directly in this folder.
    pub own_bytes: u64,
    pub parent: Option<u32>,
    /// Sub-folders, biggest first.
    pub children: Vec<u32>,
}

#[derive(Debug, Clone)]
pub struct BigFile {
    pub path: PathBuf,
    pub size: u64,
}

#[derive(Debug, Clone)]
pub struct TypeStat {
    /// Lower-case extension without the dot, or "" for none.
    pub ext: String,
    pub bytes: u64,
    pub count: u64,
}

#[derive(Debug, Clone)]
pub struct Scan {
    pub root: PathBuf,
    /// `nodes[0]` is the root.
    pub nodes: Vec<Node>,
    /// Biggest files, biggest first.
    pub largest: Vec<BigFile>,
    /// Space per file type, biggest first.
    pub types: Vec<TypeStat>,
    /// Folders that could not be read (permissions).
    pub unreadable: u64,
    pub cancelled: bool,
}

impl Scan {
    /// Subtracts `bytes`/`files` from `id` and every folder above it.
    fn shrink(&mut self, mut id: Option<u32>, bytes: u64, files: u64) {
        while let Some(i) = id {
            let n = &mut self.nodes[i as usize];
            n.size = n.size.saturating_sub(bytes);
            n.files = n.files.saturating_sub(files);
            id = n.parent;
        }
    }

    /// Forgets a folder that was deleted: totals above it shrink, it leaves its parent's list.
    pub fn forget_dir(&mut self, id: u32) {
        let (size, files, parent) = {
            let n = &self.nodes[id as usize];
            (n.size, n.files, n.parent)
        };
        let Some(p) = parent else { return };
        self.shrink(Some(p), size, files);
        self.nodes[p as usize].children.retain(|&c| c != id);
        let n = &mut self.nodes[id as usize];
        (n.size, n.files) = (0, 0);
        let gone = self.path_of(id);
        self.largest.retain(|f| !crate::fsutil::is_within(&f.path, &gone));
    }

    /// The folder node for a path inside the scan, if it was scanned.
    pub fn find(&self, path: &Path) -> Option<u32> {
        let rel = path.strip_prefix(&self.root).ok()?;
        let mut cur = 0u32;
        for part in rel.components() {
            let name = part.as_os_str().to_string_lossy();
            cur = *self.nodes[cur as usize].children.iter().find(|&&c| self.nodes[c as usize].name.eq_ignore_ascii_case(&name))?;
        }
        Some(cur)
    }

    /// Forgets a file that was deleted.
    pub fn forget_file(&mut self, path: &Path, size: u64) {
        if let Some(dir) = path.parent().and_then(|d| self.find(d)) {
            let n = &mut self.nodes[dir as usize];
            n.own_bytes = n.own_bytes.saturating_sub(size);
            self.shrink(Some(dir), size, 1);
        }
        self.largest.retain(|f| f.path != path);
    }

    pub fn path_of(&self, id: u32) -> PathBuf {
        let mut parts = Vec::new();
        let mut cur = Some(id);
        while let Some(i) = cur {
            let n = &self.nodes[i as usize];
            if n.parent.is_some() {
                parts.push(n.name.as_str());
            }
            cur = n.parent;
        }
        let mut p = self.root.clone();
        for part in parts.iter().rev() {
            p.push(part);
        }
        p
    }
}

/// Folders that look like any other but hold Windows, someone's profile, or what Charon moved.
fn off_limits(path: &Path, name: &str) -> bool {
    use crate::fsutil::is_within;
    let env = |v: &str| std::env::var_os(v).map(PathBuf::from);
    let child_of = |v: &str| env(v).is_some_and(|d| path.parent().is_some_and(|p| is_within(p, &d) && is_within(&d, p)));
    let inside = |v: &str, sub: &str| env(v).is_some_and(|d| is_within(path, &d.join(sub)));
    let mut parts = path.components().skip(2).map(|c| c.as_os_str().to_string_lossy().to_lowercase());
    match parts.next().as_deref() {
        Some("charon") => return true,                               // X:\Charon: the Moved page handles these
        Some("users") if path.components().count() == 4 => return true, // a whole profile
        _ => {}
    }
    crate::scan::is_drive_root_folder(path)
        || ((["ProgramFiles", "ProgramFiles(x86)"].iter().any(|v| child_of(v)) || path.parent().is_some_and(crate::scan::is_drive_root_folder)) && crate::scan::is_blocked(name))
        || inside("ProgramFiles", "WindowsApps")
        || ["Microsoft", "Package Cache", "Charon"].iter().any(|s| inside("ProgramData", s))
        || (["APPDATA", "LOCALAPPDATA"].iter().any(|v| child_of(v)) && ["microsoft", "packages"].contains(&name))
}

/// Whether the analyzer may offer to recycle `path`: never Windows' own places,
/// shared folders, anything directly in a drive root, or `$`-system folders.
pub fn can_delete(path: &Path) -> bool {
    const SYSTEM: &[&str] = &["system volume information", "recovery", "config.msi", "boot", "efi", "msocache", "documents and settings", "onedrivetemp"];
    let in_root = path.parent().is_some_and(|p| p.parent().is_none());
    let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let dollar = path.components().any(|c| c.as_os_str().to_string_lossy().starts_with('$'));
    // In a drive root only real folders; anything unreadable (pagefile.sys, ...) counts as not one.
    let is_dir = fs::symlink_metadata(path).is_ok_and(|m| m.is_dir());
    crate::uninstall::is_safe_path(path) && !off_limits(path, &name) && !dollar && !SYSTEM.contains(&name.as_str()) && !(in_root && !is_dir) && !name.is_empty()
}

#[derive(Default)]
pub struct ScanProgress {
    pub files: AtomicU64,
    pub bytes: AtomicU64,
}

struct Tmp {
    name: String,
    size: u64,
    files: u64,
    own_bytes: u64,
    kids: Vec<Tmp>,
}

struct Ctx<'a> {
    progress: &'a ScanProgress,
    cancel: &'a AtomicBool,
    big: Mutex<Vec<BigFile>>,
    types: Mutex<HashMap<String, (u64, u64)>>,
    unreadable: AtomicU64,
}

const BIG_FILE: u64 = 10 * 1024 * 1024;
const KEEP_LARGEST: usize = 500;

fn walk(dir: &Path, name: String, ctx: &Ctx) -> Tmp {
    let mut t = Tmp { name, size: 0, files: 0, own_bytes: 0, kids: Vec::new() };
    if ctx.cancel.load(Ordering::Relaxed) {
        return t;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        ctx.unreadable.fetch_add(1, Ordering::Relaxed);
        return t;
    };
    let mut subdirs = Vec::new();
    let mut types: HashMap<String, (u64, u64)> = HashMap::new();
    let mut big = Vec::new();
    for e in entries.flatten() {
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_symlink() {
            continue; // junctions and symlinks point elsewhere: not followed, not counted
        }
        if ft.is_dir() {
            subdirs.push((e.path(), e.file_name().to_string_lossy().into_owned()));
            continue;
        }
        // On Windows this comes from the directory listing itself: no extra disk access.
        let len = e.metadata().map(|m| if crate::fsutil::is_online_only(&m) { 0 } else { m.len() }).unwrap_or(0);
        t.files += 1;
        t.own_bytes += len;
        let path = e.path();
        let ext = path.extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default();
        let s = types.entry(ext).or_default();
        s.0 += len;
        s.1 += 1;
        if len >= BIG_FILE {
            big.push(BigFile { path, size: len });
        }
    }
    ctx.progress.files.fetch_add(t.files, Ordering::Relaxed);
    ctx.progress.bytes.fetch_add(t.own_bytes, Ordering::Relaxed);
    if !types.is_empty() {
        let mut all = ctx.types.lock().unwrap();
        for (k, (b, c)) in types {
            let s = all.entry(k).or_default();
            s.0 += b;
            s.1 += c;
        }
    }
    if !big.is_empty() {
        ctx.big.lock().unwrap().extend(big);
    }
    t.kids = subdirs.into_par_iter().map(|(p, n)| walk(&p, n, ctx)).collect();
    t.size = t.own_bytes + t.kids.iter().map(|k| k.size).sum::<u64>();
    t.files += t.kids.iter().map(|k| k.files).sum::<u64>();
    t
}

fn flatten(t: Tmp, parent: Option<u32>, nodes: &mut Vec<Node>) -> u32 {
    let id = nodes.len() as u32;
    nodes.push(Node { name: t.name, size: t.size, files: t.files, own_bytes: t.own_bytes, parent, children: Vec::new() });
    let mut kids = t.kids;
    kids.sort_by(|a, b| b.size.cmp(&a.size));
    let ids: Vec<u32> = kids.into_iter().map(|k| flatten(k, Some(id), nodes)).collect();
    nodes[id as usize].children = ids;
    id
}

/// Scans `root`. Cancelling returns what was found so far, marked `cancelled`.
pub fn scan(root: &Path, progress: &ScanProgress, cancel: &AtomicBool) -> Scan {
    let ctx = Ctx { progress, cancel, big: Mutex::new(Vec::new()), types: Mutex::new(HashMap::new()), unreadable: AtomicU64::new(0) };
    let tmp = walk(root, root.display().to_string(), &ctx);
    let mut nodes = Vec::new();
    flatten(tmp, None, &mut nodes);
    let mut largest = ctx.big.into_inner().unwrap();
    largest.sort_by(|a, b| b.size.cmp(&a.size));
    largest.truncate(KEEP_LARGEST);
    let mut types: Vec<TypeStat> =
        ctx.types.into_inner().unwrap().into_iter().map(|(ext, (bytes, count))| TypeStat { ext, bytes, count }).collect();
    types.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    Scan { root: root.to_path_buf(), nodes, largest, types, unreadable: ctx.unreadable.load(Ordering::Relaxed), cancelled: cancel.load(Ordering::Relaxed) }
}

/// Folder sizes from an earlier scan of the same place, to show what grew.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct History {
    /// Unix seconds.
    pub when: u64,
    /// Lower-case folder path -> bytes.
    pub sizes: HashMap<String, u64>,
}

impl History {
    /// The top `depth` levels of a scan (enough to see what grew, small on disk).
    pub fn of(s: &Scan, depth: usize) -> Self {
        let mut sizes = HashMap::new();
        let mut stack = vec![(0u32, 0usize)];
        while let Some((id, d)) = stack.pop() {
            sizes.insert(s.path_of(id).to_string_lossy().to_lowercase(), s.nodes[id as usize].size);
            if d < depth {
                stack.extend(s.nodes[id as usize].children.iter().map(|&c| (c, d + 1)));
            }
        }
        Self { when: crate::store::now_secs(), sizes }
    }

    /// Bytes gained (positive) or lost since this history, if the folder was recorded.
    pub fn change(&self, path: &Path, now: u64) -> Option<i64> {
        self.sizes.get(&path.to_string_lossy().to_lowercase()).map(|&then| now as i64 - then as i64)
    }

    fn file(dir: &Path, root: &Path) -> PathBuf {
        let name: String = root.to_string_lossy().chars().map(|c| if c.is_alphanumeric() { c.to_ascii_lowercase() } else { '_' }).collect();
        dir.join(format!("{name}.json"))
    }

    pub fn load(dir: &Path, root: &Path) -> Option<Self> {
        serde_json::from_slice(&fs::read(Self::file(dir, root)).ok()?).ok()
    }

    pub fn save(&self, dir: &Path, root: &Path) -> std::io::Result<()> {
        fs::create_dir_all(dir)?;
        fs::write(Self::file(dir, root), serde_json::to_vec(self).unwrap_or_default())
    }
}

/// `%ProgramData%\Charon\scans`
pub fn history_dir() -> PathBuf {
    std::env::var_os("ProgramData").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\ProgramData")).join(r"Charon\scans")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Advice {
    /// Charon can move it to another drive.
    Move,
    /// It's a cache: the Cleanup page clears it.
    Clean,
    /// Something else should move it; the text says how.
    Tip,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub node: u32,
    pub path: PathBuf,
    pub size: u64,
    pub advice: Advice,
    pub title: String,
    pub text: String,
}

const GB: u64 = 1024 * 1024 * 1024;

/// Big folders in a scan that are worth moving or cleaning, biggest first.
pub fn suggestions(s: &Scan) -> Vec<Suggestion> {
    let env = |v: &str| std::env::var_os(v).map(PathBuf::from);
    let (home, local) = (env("USERPROFILE").unwrap_or_default(), env("LOCALAPPDATA").unwrap_or_default());
    let pf86 = env("ProgramFiles(x86)").unwrap_or_default();
    let known: Vec<(PathBuf, Advice, &str, &str)> = vec![
        (home.join(".ollama"), Advice::Move, "Ollama AI models", "Move them to a bigger drive. Ollama keeps working through the link (close Ollama first)."),
        (home.join(r".cache\huggingface"), Advice::Move, "Hugging Face AI models", "Downloaded models and datasets. Move them to another drive."),
        (home.join(r".cache\lm-studio"), Advice::Move, "LM Studio models", "Move them to another drive."),
        (home.join("curseforge"), Advice::Move, "CurseForge / Minecraft", "Mod packs and worlds. Move the folder; close CurseForge first."),
        (home.join(r".gradle\caches"), Advice::Clean, "Gradle cache", "Rebuilt on the next build. Delete it from the analyzer if you don't need it."),
        (home.join(r".nuget\packages"), Advice::Move, "NuGet packages", "Developer packages; safe to move."),
        (home.join(r".cargo\registry"), Advice::Move, "Rust crates", "Downloaded Rust packages; safe to move."),
        (home.join(".rustup"), Advice::Move, "Rust toolchains", "Safe to move; close editors and terminals first."),
        (local.join(r"NVIDIA\DXCache"), Advice::Clean, "NVIDIA shader cache", "Clean it under Clean up junk (Game graphics files). Games rebuild it."),
        (local.join(r"AMD\DxCache"), Advice::Clean, "AMD shader cache", "Clean it under Clean up junk (Game graphics files)."),
        (local.join(r"Docker\wsl"), Advice::Tip, "Docker's disk", "Move it in Docker Desktop: Settings › Resources › Advanced › Disk image location."),
        (local.join("wsl"), Advice::Tip, "Linux (WSL) disks", "In a terminal run as admin: wsl --shutdown, then wsl --manage <name> --move <new folder>."),
        (local.join(r"Temp"), Advice::Clean, "Temporary files", "Clean them under Clean up junk."),
        (PathBuf::from(r"C:\AMD"), Advice::Clean, "AMD driver installer leftovers", "Clean them under Clean up junk (Driver installer leftovers). Your drivers keep working."),
        (PathBuf::from(r"C:\NVIDIA"), Advice::Clean, "NVIDIA driver installer leftovers", "Clean them under Clean up junk (Driver installer leftovers)."),
        (local.join(r"Spotify\Data"), Advice::Clean, "Spotify cache", "Clean it under Clean up junk (Temporary files of popular apps). Spotify downloads songs again as you play them."),
        (env("APPDATA").unwrap_or_default().join(r"discord\Cache"), Advice::Clean, "Discord cache", "Clean it under Clean up junk (Temporary files of popular apps)."),
        (local.join(r"Steam\htmlcache"), Advice::Clean, "Steam web cache", "Clean it under Clean up junk (Temporary files of popular apps)."),
        (pf86.join(r"Steam\steamapps"), Advice::Tip, "Steam games", "Use Steam: Settings › Storage, pick a game and Move, so Steam keeps track of it."),
    ];
    let mut out: Vec<Suggestion> = Vec::new();
    let mut taken: Vec<PathBuf> = Vec::new();
    for (path, advice, title, text) in known {
        if let Some(id) = s.find(&path) {
            let size = s.nodes[id as usize].size;
            if size >= if advice == Advice::Clean { 200 << 20 } else { GB } {
                taken.push(path.clone());
                out.push(Suggestion { node: id, path, size, advice, title: title.into(), text: text.into() });
            }
        }
    }
    // Any other big folder right in the user's profile (not the standard ones).
    if let Some(hid) = s.find(&home) {
        for &c in &s.nodes[hid as usize].children {
            let n = &s.nodes[c as usize];
            let p = home.join(&n.name);
            if n.size >= 5 * GB && !taken.iter().any(|t| crate::fsutil::is_within(t, &p)) && crate::scan::can_move(&p).is_ok() {
                out.push(Suggestion { node: c, path: p, size: n.size, advice: Advice::Move, title: n.name.clone(), text: "A big folder in your user folder. Move it if you don't need it on C:.".into() });
            }
        }
    }
    out.sort_by(|a, b| b.size.cmp(&a.size));
    out
}

/// A rectangle as (x, y, width, height).
pub type Rect = (f32, f32, f32, f32);

/// Squarified treemap: lays `values` (biggest first works best) into a w×h box.
/// Returns one rectangle per value, in the same order; zero values get zero rects.
pub fn treemap(values: &[u64], w: f32, h: f32) -> Vec<Rect> {
    let mut out = vec![(0.0, 0.0, 0.0, 0.0); values.len()];
    let total: f64 = values.iter().map(|&v| v as f64).sum();
    if total <= 0.0 || w <= 0.0 || h <= 0.0 {
        return out;
    }
    let scale = (w as f64 * h as f64) / total;
    let idx: Vec<usize> = (0..values.len()).filter(|&i| values[i] > 0).collect();
    let area: Vec<f64> = idx.iter().map(|&i| values[i] as f64 * scale).collect();
    let (mut x, mut y, mut rw, mut rh) = (0.0f64, 0.0f64, w as f64, h as f64);
    let worst = |row: &[f64], short: f64| -> f64 {
        let s: f64 = row.iter().sum();
        let mx = row.iter().cloned().fold(f64::MIN, f64::max);
        let mn = row.iter().cloned().fold(f64::MAX, f64::min);
        (short * short * mx / (s * s)).max(s * s / (short * short * mn))
    };
    let mut i = 0;
    while i < area.len() {
        let short = rw.min(rh).max(1e-9);
        let mut j = i + 1;
        let mut best = worst(&area[i..j], short);
        while j < area.len() {
            let next = worst(&area[i..=j], short);
            if next > best {
                break;
            }
            best = next;
            j += 1;
        }
        let sum: f64 = area[i..j].iter().sum();
        if rw >= rh {
            let col = sum / rh;
            let mut yy = y;
            for k in i..j {
                let hh = area[k] / col;
                out[idx[k]] = (x as f32, yy as f32, col as f32, hh as f32);
                yy += hh;
            }
            x += col;
            rw -= col;
        } else {
            let row = sum / rw;
            let mut xx = x;
            for k in i..j {
                let ww = area[k] / row;
                out[idx[k]] = (xx as f32, y as f32, ww as f32, row as f32);
                xx += ww;
            }
            y += row;
            rh -= row;
        }
        i = j;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_sums_and_skips_links() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path().join("root");
        fs::create_dir_all(r.join("a/deep")).unwrap();
        fs::create_dir_all(r.join("b")).unwrap();
        fs::write(r.join("top.txt"), vec![0u8; 10]).unwrap();
        fs::write(r.join("a/x.bin"), vec![0u8; 1000]).unwrap();
        fs::write(r.join("a/deep/y.BIN"), vec![0u8; 500]).unwrap();
        fs::write(r.join("b/z"), vec![0u8; 20]).unwrap();
        let outside = t.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("huge"), vec![0u8; 99_999]).unwrap();
        junction::create(&outside, r.join("link")).unwrap();

        let s = scan(&r, &ScanProgress::default(), &AtomicBool::new(false));
        let root = &s.nodes[0];
        assert_eq!((root.size, root.files, root.own_bytes), (1530, 4, 10));
        let names: Vec<&str> = root.children.iter().map(|&c| s.nodes[c as usize].name.as_str()).collect();
        assert_eq!(names, vec!["a", "b"], "biggest first, link not followed");
        let a = root.children[0];
        assert_eq!(s.nodes[a as usize].size, 1500);
        let deep = s.nodes[a as usize].children[0];
        assert_eq!(s.path_of(deep), r.join("a").join("deep"));
        assert_eq!(s.types[0].ext, "bin");
        assert_eq!((s.types[0].bytes, s.types[0].count), (1500, 2));
        assert!(!s.cancelled);

        // after deleting things, totals above them shrink
        let mut s = s;
        let deep_id = s.find(&r.join("a").join("deep")).unwrap();
        assert_eq!(deep_id, deep);
        s.forget_dir(deep_id);
        assert_eq!(s.nodes[a as usize].size, 1000);
        assert_eq!(s.nodes[0].size, 1030);
        assert!(s.nodes[a as usize].children.is_empty());
        s.forget_file(&r.join("top.txt"), 10);
        assert_eq!((s.nodes[0].size, s.nodes[0].own_bytes), (1020, 0));
        assert!(s.find(&t.path().join("elsewhere")).is_none());
    }

    #[test]
    fn suggestions_find_known_big_folders() {
        // Read-only: a real scan of the user folder; only checks the result is sane.
        let home = PathBuf::from(std::env::var("USERPROFILE").unwrap());
        let s = scan(&home, &ScanProgress::default(), &AtomicBool::new(false));
        let sug = suggestions(&s);
        assert!(sug.windows(2).all(|w| w[0].size >= w[1].size));
        assert!(sug.iter().all(|x| x.size >= 200 << 20 && crate::fsutil::is_within(&x.path, &home)));
        assert!(sug.iter().filter(|x| x.advice == Advice::Move).all(|x| crate::scan::can_move(&x.path).is_ok()), "{sug:#?}");
    }

    #[test]
    fn history_shows_what_grew() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path().join("root");
        fs::create_dir_all(r.join("a/b")).unwrap();
        fs::write(r.join("a/b/f"), vec![0u8; 100]).unwrap();
        let s1 = scan(&r, &ScanProgress::default(), &AtomicBool::new(false));
        let hist_dir = t.path().join("hist");
        History::of(&s1, 3).save(&hist_dir, &r).unwrap();
        fs::write(r.join("a/b/g"), vec![0u8; 50]).unwrap();
        let s2 = scan(&r, &ScanProgress::default(), &AtomicBool::new(false));
        let prev = History::load(&hist_dir, &r).unwrap();
        let b = s2.find(&r.join("a").join("b")).unwrap();
        assert_eq!(prev.change(&s2.path_of(b), s2.nodes[b as usize].size), Some(50));
        assert_eq!(prev.change(&r.join("never"), 5), None);
        assert!(History::load(&hist_dir, &t.path().join("other")).is_none());
    }

    #[test]
    fn delete_guard() {
        for p in [r"C:\", r"C:\Windows", r"C:\Windows\Temp", r"C:\$Recycle.Bin", r"C:\$Recycle.Bin\S-1-5", r"C:\System Volume Information", r"C:\Recovery", r"C:\Program Files", r"C:\Users"] {
            assert!(!can_delete(Path::new(p)), "{p}");
        }
        assert!(!can_delete(Path::new(r"C:\pagefile.sys")), "files in a drive root");
        assert!(can_delete(tempfile::tempdir().unwrap().path()));
        assert!(can_delete(&PathBuf::from(std::env::var("LOCALAPPDATA").unwrap()).join("SomeApp")));
    }

    #[test]
    fn treemap_fills_box_proportionally() {
        let vals = [600u64, 300, 50, 50, 0];
        let rects = treemap(&vals, 100.0, 50.0);
        let total_area: f32 = rects.iter().map(|r| r.2 * r.3).sum();
        assert!((total_area - 5000.0).abs() < 1.0, "{total_area}");
        for (v, r) in vals.iter().zip(&rects) {
            let expect = *v as f32 / 1000.0 * 5000.0;
            assert!((r.2 * r.3 - expect).abs() < 1.0, "{v}: {r:?}");
            assert!(r.0 >= -0.01 && r.1 >= -0.01 && r.0 + r.2 <= 100.01 && r.1 + r.3 <= 50.01, "{r:?}");
        }
        assert_eq!(rects[4], (0.0, 0.0, 0.0, 0.0));
        assert!(treemap(&[], 10.0, 10.0).is_empty());
    }

    #[test]
    fn windows_other_people_and_moved_programs_are_off_limits() {
        let env = |v: &str| std::env::var(v).unwrap();
        let (pf, pd, l, r) = (env("ProgramFiles"), env("ProgramData"), env("LOCALAPPDATA"), env("APPDATA"));
        for p in [
            r"C:\Users\Default".to_string(), r"C:\Users\SomeoneElse".into(), r"E:\Charon".into(), r"E:\Charon\Program Files\Foo".into(),
            format!(r"{pd}\Microsoft"), format!(r"{pd}\Microsoft\Windows"), format!(r"{pd}\Package Cache"), format!(r"{pd}\Charon"),
            format!(r"{pf}\WindowsApps"), format!(r"{pf}\WindowsApps\SomeApp"), format!(r"{pf}\Common Files"), format!(r"{pf}\Windows Defender"),
            format!(r"{l}\Microsoft"), format!(r"{l}\Packages"), format!(r"{r}\Microsoft"),
        ] {
            assert!(!can_delete(Path::new(&p)), "{p}");
        }
        for p in [format!(r"{pf}\SomeApp"), format!(r"{pd}\SomeApp"), format!(r"{l}\SomeApp\Cache"), format!(r"{l}\Microsoft\SomeApp"), r"E:\Games\Foo".into()] {
            assert!(can_delete(Path::new(&p)), "{p} is fine to delete");
        }
    }

    #[test]
    fn online_only_files_take_no_space() {
        let t = tempfile::tempdir().unwrap();
        for n in ["here.bin", "cloud.bin"] {
            fs::write(t.path().join(n), vec![0u8; 5000]).unwrap();
        }
        assert!(crate::tool("attrib").arg("+O").arg(t.path().join("cloud.bin")).status().unwrap().success());
        let s = scan(t.path(), &ScanProgress::default(), &AtomicBool::new(false));
        assert_eq!(s.nodes[0].size, 5000);
    }
}
