//! Tree walking, copying and verifying. Nothing here ever follows a link.

use anyhow::{Context, Result, bail};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::{fs, io};

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct TreeStats {
    pub bytes: u64,
    pub files: u64,
    /// Junctions and symlinks found inside the tree (never followed).
    pub links: u64,
}

/// Strict walk: any unreadable entry is an error. Used before moving.
pub fn tree_stats(root: &Path) -> Result<TreeStats> {
    walk(root, false)
}

/// Lenient walk for display sizes: skips what it cannot read.
pub fn tree_stats_lossy(root: &Path) -> TreeStats {
    walk(root, true).unwrap_or_default()
}

fn walk(root: &Path, lossy: bool) -> Result<TreeStats> {
    let mut s = TreeStats::default();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(e) => e,
            Err(_) if lossy => continue,
            Err(e) => return Err(e).with_context(|| format!("cannot read {}", dir.display())),
        };
        for e in entries {
            let meta = match e.and_then(|e| fs::symlink_metadata(e.path()).map(|m| (e.path(), m))) {
                Ok(m) => m,
                Err(_) if lossy => continue,
                Err(e) => return Err(e).with_context(|| format!("cannot read inside {}", dir.display())),
            };
            let (path, m) = meta;
            // is_symlink is true for junctions and symlinks, false for WOF-compressed
            // or cloud files, which are reparse points too but behave like normal files.
            if m.file_type().is_symlink() {
                s.links += 1;
            } else if m.is_dir() {
                stack.push(path);
            } else {
                s.files += 1;
                s.bytes += m.len();
            }
        }
    }
    Ok(s)
}

/// Copies `src` into a new directory `dst` (which must not exist).
/// Refuses trees that contain links. `on_bytes` gets byte deltas.
pub fn copy_tree(src: &Path, dst: &Path, on_bytes: &mut dyn FnMut(u64), cancel: &AtomicBool) -> Result<()> {
    fs::create_dir(dst).with_context(|| format!("cannot create {}", dst.display()))?;
    let mut stack = vec![(src.to_path_buf(), dst.to_path_buf())];
    while let Some((s, d)) = stack.pop() {
        for e in fs::read_dir(&s).with_context(|| format!("cannot read {}", s.display()))? {
            let e = e?;
            let sp = e.path();
            let dp = d.join(e.file_name());
            let m = fs::symlink_metadata(&sp)?;
            if m.file_type().is_symlink() {
                bail!("{} is a link; folders containing links are not supported", sp.display());
            }
            if m.is_dir() {
                fs::create_dir(&dp).with_context(|| format!("cannot create {}", dp.display()))?;
                stack.push((sp, dp));
            } else {
                copy_file(&sp, &dp, on_bytes, cancel)?;
            }
        }
    }
    Ok(())
}

struct CopyCtx<'a> {
    on_bytes: &'a mut dyn FnMut(u64),
    cancel: &'a AtomicBool,
    last: i64,
}

unsafe extern "system" fn progress(
    _total: i64,
    transferred: i64,
    _stream_size: i64,
    _stream_transferred: i64,
    _stream_number: u32,
    _reason: u32,
    _src: windows_sys::Win32::Foundation::HANDLE,
    _dst: windows_sys::Win32::Foundation::HANDLE,
    data: *const c_void,
) -> u32 {
    // SAFETY: `data` is the &mut CopyCtx passed to CopyFileExW below, alive for the whole call.
    let ctx = unsafe { &mut *(data as *mut CopyCtx) };
    let delta = transferred - ctx.last;
    if delta > 0 {
        (ctx.on_bytes)(delta as u64);
        ctx.last = transferred;
    }
    if ctx.cancel.load(Ordering::Relaxed) { 1 /* PROGRESS_CANCEL */ } else { 0 /* PROGRESS_CONTINUE */ }
}

fn wide(p: &Path) -> Vec<u16> {
    p.as_os_str().encode_wide().chain(Some(0)).collect()
}

/// CopyFileExW keeps attributes, timestamps and alternate data streams.
fn copy_file(src: &Path, dst: &Path, on_bytes: &mut dyn FnMut(u64), cancel: &AtomicBool) -> Result<()> {
    use windows_sys::Win32::Storage::FileSystem::{COPY_FILE_FAIL_IF_EXISTS, CopyFileExW};
    let mut ctx = CopyCtx { on_bytes, cancel, last: 0 };
    let (s, d) = (wide(src), wide(dst));
    // SAFETY: both strings are NUL-terminated and outlive the call; ctx outlives the call.
    let ok = unsafe {
        CopyFileExW(
            s.as_ptr(),
            d.as_ptr(),
            Some(progress),
            &mut ctx as *mut CopyCtx as *const c_void,
            std::ptr::null_mut(),
            COPY_FILE_FAIL_IF_EXISTS,
        )
    };
    if ok == 0 {
        if cancel.load(Ordering::Relaxed) {
            bail!("cancelled");
        }
        return Err(io::Error::last_os_error()).with_context(|| format!("cannot copy {}", src.display()));
    }
    Ok(())
}

/// Relative path -> file size (None for directories), walking without following links.
fn listing(root: &Path) -> Result<BTreeMap<PathBuf, Option<u64>>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for e in fs::read_dir(&dir).with_context(|| format!("cannot read {}", dir.display()))? {
            let p = e?.path();
            let m = fs::symlink_metadata(&p)?;
            let rel = p.strip_prefix(root)?.to_path_buf();
            if m.file_type().is_symlink() {
                bail!("{} is a link", p.display());
            } else if m.is_dir() {
                out.insert(rel, None);
                stack.push(p);
            } else {
                out.insert(rel, Some(m.len()));
            }
        }
    }
    Ok(out)
}

/// Checks that `copy` has exactly the same files and sizes as `orig`.
pub fn verify_copy(orig: &Path, copy: &Path) -> Result<()> {
    let a = listing(orig)?;
    let b = listing(copy)?;
    if a.len() != b.len() {
        bail!("copy check failed: {} entries in original, {} in copy", a.len(), b.len());
    }
    for (k, v) in &a {
        match b.get(k) {
            Some(w) if w == v => {}
            _ => bail!("copy check failed at {}", k.display()),
        }
    }
    Ok(())
}

/// Deletes a real directory tree. Refuses if `path` itself is a link, and never
/// follows links inside (Rust's remove_dir_all removes the link, not its target).
pub fn delete_tree(path: &Path) -> Result<()> {
    let m = fs::symlink_metadata(path).with_context(|| format!("cannot read {}", path.display()))?;
    if m.file_type().is_symlink() || !m.is_dir() {
        bail!("refusing to delete {}: not a real folder", path.display());
    }
    clear_readonly(path)?;
    fs::remove_dir_all(path).with_context(|| format!("cannot delete {}", path.display()))
}

fn clear_readonly(root: &Path) -> Result<()> {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for e in fs::read_dir(&dir)? {
            let p = e?.path();
            let m = fs::symlink_metadata(&p)?;
            if m.file_type().is_symlink() {
                continue;
            }
            if m.is_dir() {
                stack.push(p);
            } else if m.permissions().readonly() {
                let mut perm = m.permissions();
                #[allow(clippy::permissions_set_readonly_false)]
                perm.set_readonly(false);
                fs::set_permissions(&p, perm)?;
            }
        }
    }
    Ok(())
}

/// `C:\Program Files\Foo` + suffix -> `C:\Program Files\Foo<suffix>`.
pub fn with_suffix(p: &Path, suffix: &str) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

/// Case-insensitive "is `inner` inside (or equal to) `outer`".
pub fn is_within(inner: &Path, outer: &Path) -> bool {
    let i = inner.to_string_lossy().replace('/', "\\").to_lowercase();
    let o = outer.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase();
    i == o || i.starts_with(&format!("{o}\\"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_tree(root: &Path) {
        fs::create_dir_all(root.join("bin/plugins")).unwrap();
        fs::write(root.join("app.exe"), vec![7u8; 300_000]).unwrap();
        fs::write(root.join("bin/core.dll"), b"core").unwrap();
        fs::write(root.join("bin/plugins/p.dat"), b"").unwrap();
        let ro = root.join("bin/readonly.txt");
        fs::write(&ro, b"ro").unwrap();
        let mut perm = fs::metadata(&ro).unwrap().permissions();
        perm.set_readonly(true);
        fs::set_permissions(&ro, perm).unwrap();
    }

    #[test]
    fn copy_verify_delete_roundtrip() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("src");
        make_tree(&src);
        let dst = t.path().join("dst");
        let mut seen = 0u64;
        copy_tree(&src, &dst, &mut |n| seen += n, &AtomicBool::new(false)).unwrap();
        verify_copy(&src, &dst).unwrap();
        let stats = tree_stats(&src).unwrap();
        assert_eq!(stats, TreeStats { bytes: 300_000 + 4 + 0 + 2, files: 4, links: 0 });
        assert!(seen >= stats.bytes);
        assert!(fs::metadata(dst.join("bin/readonly.txt")).unwrap().permissions().readonly());
        delete_tree(&dst).unwrap();
        assert!(!dst.exists());
    }

    #[test]
    fn verify_detects_difference() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        make_tree(&a);
        copy_tree(&a, &b, &mut |_| {}, &AtomicBool::new(false)).unwrap();
        fs::write(b.join("bin/core.dll"), b"changed!").unwrap();
        assert!(verify_copy(&a, &b).is_err());
        fs::remove_file(b.join("bin/core.dll")).unwrap();
        assert!(verify_copy(&a, &b).is_err());
    }

    #[test]
    fn links_are_refused_and_never_followed() {
        let t = tempfile::tempdir().unwrap();
        let outside = t.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("precious.txt"), b"keep me").unwrap();
        let src = t.path().join("src");
        make_tree(&src);
        junction::create(&outside, src.join("link")).unwrap();

        assert_eq!(tree_stats(&src).unwrap().links, 1);
        assert!(copy_tree(&src, &t.path().join("dst"), &mut |_| {}, &AtomicBool::new(false)).is_err());
        // delete_tree on a tree containing a junction must not touch the junction's target
        delete_tree(&src).unwrap();
        assert_eq!(fs::read(outside.join("precious.txt")).unwrap(), b"keep me");
        // and refuses a path that is itself a junction
        let j = t.path().join("j");
        junction::create(&outside, &j).unwrap();
        assert!(delete_tree(&j).is_err());
        assert!(outside.join("precious.txt").exists());
    }

    #[test]
    fn cancel_stops_copy() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("src");
        make_tree(&src);
        let r = copy_tree(&src, &t.path().join("dst"), &mut |_| {}, &AtomicBool::new(true));
        assert!(r.is_err());
    }

    #[test]
    fn within_is_case_insensitive_and_boundary_safe() {
        assert!(is_within(Path::new(r"C:\Program Files\Foo\a.exe"), Path::new(r"c:\program files\foo")));
        assert!(!is_within(Path::new(r"C:\Program Files\FooBar\a.exe"), Path::new(r"C:\Program Files\Foo")));
    }
}
