//! Duplicate file finder: same size, then same first 64 KB, then same full hash.
//! Hard links (one file under two names) are not counted as duplicates.

use rayon::prelude::*;
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub size: u64,
    pub files: Vec<PathBuf>,
}

impl Group {
    /// Space freed if all but one copy go.
    pub fn wasted(&self) -> u64 {
        self.size * (self.files.len() as u64 - 1)
    }
}

#[derive(Default)]
pub struct DupProgress {
    pub listed: AtomicU64,
    pub compared: AtomicU64,
    pub to_compare: AtomicU64,
}

/// Folders where duplicates belong to programs or Windows and must not be touched.
fn skip_dir(name: &str) -> bool {
    const SKIP: &[&str] = &["windows", "program files", "program files (x86)", "programdata", "appdata", "system volume information", "recovery", "node_modules", ".git", "windowsapps"];
    name.starts_with('$') || SKIP.contains(&name.to_lowercase().as_str())
}

fn walk(dir: &Path, min: u64, out: &Mutex<Vec<(u64, PathBuf)>>, p: &DupProgress, cancel: &AtomicBool) {
    if cancel.load(Ordering::Relaxed) {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else { return };
    let mut subdirs = Vec::new();
    let mut mine = Vec::new();
    for e in rd.flatten() {
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            if !skip_dir(&e.file_name().to_string_lossy()) {
                subdirs.push(e.path());
            }
        } else if let Ok(m) = e.metadata() {
            if m.len() >= min && !crate::fsutil::is_online_only(&m) {
                mine.push((m.len(), e.path()));
            }
        }
    }
    p.listed.fetch_add(mine.len() as u64, Ordering::Relaxed);
    out.lock().unwrap().extend(mine);
    subdirs.par_iter().for_each(|d| walk(d, min, out, p, cancel));
}

/// (volume serial, file index): equal for hard links of the same file.
fn file_id(f: &fs::File) -> Option<(u32, u64)> {
    use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: the handle is open for the call; info is a valid out-struct.
    let ok = unsafe { GetFileInformationByHandle(f.as_raw_handle() as _, &mut info) };
    (ok != 0).then(|| (info.dwVolumeSerialNumber, ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64))
}

fn hash(path: &Path, limit: Option<usize>, cancel: &AtomicBool) -> Option<([u8; 32], (u32, u64))> {
    let mut f = fs::File::open(path).ok()?;
    let id = file_id(&f)?;
    let mut h = blake3::Hasher::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut left = limit.unwrap_or(usize::MAX);
    while left > 0 {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let n = f.read(&mut buf[..left.min(1 << 20)]).ok()?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        left -= n;
    }
    Some((*h.finalize().as_bytes(), id))
}

/// Splits each group by hash; hard links of one file collapse into one entry.
fn refine(groups: Vec<Vec<PathBuf>>, limit: Option<usize>, p: &DupProgress, cancel: &AtomicBool) -> Vec<Vec<PathBuf>> {
    groups
        .into_par_iter()
        .flat_map_iter(|g| {
            let mut by: HashMap<[u8; 32], Vec<((u32, u64), PathBuf)>> = HashMap::new();
            for path in g {
                if let Some((digest, id)) = hash(&path, limit, cancel) {
                    by.entry(digest).or_default().push((id, path));
                }
                p.compared.fetch_add(1, Ordering::Relaxed);
            }
            by.into_values()
                .map(|mut v| {
                    // Same file id = a hard link, not a copy: keep one name per file.
                    v.sort();
                    v.dedup_by(|a, b| a.0 == b.0);
                    let mut paths: Vec<PathBuf> = v.into_iter().map(|(_, p)| p).collect();
                    paths.sort();
                    paths
                })
                .filter(|v| v.len() > 1)
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Before recycling the ticked copies: every group must still have an unticked one on disk,
/// since files can change between the search and the click.
pub fn check_kept(groups: &[(Group, Vec<bool>)]) -> anyhow::Result<()> {
    for (g, ticked) in groups.iter().filter(|(_, t)| t.contains(&true)) {
        let kept = g.files.iter().zip(ticked).any(|(f, t)| !t && fs::metadata(f).is_ok_and(|m| m.len() == g.size));
        anyhow::ensure!(kept, "The copy of {} you're keeping has changed or is gone. Search again first. Nothing was deleted.", g.files[0].display());
    }
    Ok(())
}

/// Finds duplicate files of at least `min_size` bytes under `root`, most wasted space first.
pub fn find(root: &Path, min_size: u64, p: &DupProgress, cancel: &AtomicBool) -> Vec<Group> {
    let all = Mutex::new(Vec::new());
    walk(root, min_size.max(1), &all, p, cancel);
    let mut by_size: HashMap<u64, Vec<PathBuf>> = HashMap::new();
    for (size, path) in all.into_inner().unwrap() {
        by_size.entry(size).or_default().push(path);
    }
    let candidates: Vec<(u64, Vec<PathBuf>)> = by_size.into_iter().filter(|(_, v)| v.len() > 1).collect();
    p.to_compare.store(candidates.iter().map(|(_, v)| v.len() as u64 * 2).sum(), Ordering::Relaxed);
    let sizes: HashMap<PathBuf, u64> = candidates.iter().flat_map(|(s, v)| v.iter().map(move |p| (p.clone(), *s))).collect();
    let quick = refine(candidates.into_iter().map(|(_, v)| v).collect(), Some(64 * 1024), p, cancel);
    let full = refine(quick, None, p, cancel);
    let mut out: Vec<Group> = full.into_iter().map(|files| Group { size: sizes[&files[0]], files }).collect();
    out.sort_by(|a, b| b.wasted().cmp(&a.wasted()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_real_copies_only() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        fs::create_dir_all(r.join("a/b")).unwrap();
        fs::create_dir_all(r.join("node_modules")).unwrap();
        let data: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        fs::write(r.join("photo.jpg"), &data).unwrap();
        fs::write(r.join("a/photo copy.jpg"), &data).unwrap();
        fs::write(r.join("a/b/photo (2).jpg"), &data).unwrap();
        let mut other = data.clone();
        *other.last_mut().unwrap() ^= 1; // same size and first 64 KB, different end
        fs::write(r.join("a/almost.jpg"), &other).unwrap();
        fs::hard_link(r.join("photo.jpg"), r.join("a/b/hardlink.jpg")).unwrap();
        fs::write(r.join("node_modules/photo.jpg"), &data).unwrap();
        fs::write(r.join("tiny1"), b"x").unwrap();
        fs::write(r.join("tiny2"), b"x").unwrap();

        let g = find(r, 1024, &DupProgress::default(), &AtomicBool::new(false));
        assert_eq!(g.len(), 1, "{g:#?}");
        assert_eq!(g[0].files.len(), 3, "the hard link and node_modules don't count: {:#?}", g[0].files);
        assert_eq!(g[0].wasted(), 400_000);
        assert!(!g[0].files.iter().any(|f| f.ends_with("almost.jpg")));
    }

    /// Reading an online-only OneDrive file downloads it: comparing them would fill the disk.
    #[test]
    fn online_only_files_are_left_alone() {
        let t = tempfile::tempdir().unwrap();
        for n in ["a", "b"] {
            fs::write(t.path().join(n), vec![7u8; 5000]).unwrap();
            assert!(crate::tool("attrib").arg("+O").arg(t.path().join(n)).status().unwrap().success());
        }
        assert!(find(t.path(), 1, &DupProgress::default(), &AtomicBool::new(false)).is_empty());
    }

    #[test]
    fn the_kept_copy_must_still_be_there() {
        let t = tempfile::tempdir().unwrap();
        let files: Vec<PathBuf> = ["a", "b"].iter().map(|n| t.path().join(n)).collect();
        files.iter().for_each(|f| fs::write(f, b"same").unwrap());
        let g = [(Group { size: 4, files: files.clone() }, vec![true, false])];
        assert!(check_kept(&g).is_ok());
        fs::remove_file(&files[1]).unwrap();
        assert!(check_kept(&g).is_err(), "would delete the last copy");
    }
}
