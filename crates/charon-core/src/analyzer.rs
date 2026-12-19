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

#[derive(Debug)]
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
        let len = e.metadata().map(|m| m.len()).unwrap_or(0);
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
}
