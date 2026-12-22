//! Tree walking, copying and verifying. Nothing here ever follows a link.

use anyhow::{Context, Result, bail};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::io::Read;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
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
/// Refuses trees that contain links. `on_bytes` gets byte deltas. Permissions come along.
pub fn copy_tree(src: &Path, dst: &Path, on_bytes: &mut dyn FnMut(u64), cancel: &AtomicBool) -> Result<()> {
    fs::create_dir(dst).with_context(|| format!("cannot create {}", dst.display()))?;
    let permissions = has_permissions(src) && has_permissions(dst);
    if permissions {
        copy_permissions(src, dst, true)?;
    }
    let mut dirs = Vec::new();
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
                dirs.push((sp.clone(), dp.clone()));
                stack.push((sp, dp));
            } else {
                copy_file(&sp, &dp, on_bytes, cancel)?;
                if permissions {
                    copy_permissions(&sp, &dp, false)?;
                }
            }
        }
    }
    // Folders last, deepest first: their rules may not let anyone add files.
    if permissions {
        for (s, d) in dirs.iter().rev() {
            copy_permissions(s, d, false)?;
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

/// NUL-terminated for the Windows API, in the `\\?\` form that allows paths over 260 characters.
fn wide(p: &Path) -> Vec<u16> {
    let b = p.as_os_str().as_encoded_bytes();
    let prefix = if b.get(1..3) == Some(br":\") && b.len() > 3 { r"\\?\" } else { "" };
    prefix.encode_utf16().chain(p.as_os_str().encode_wide()).chain(Some(0)).collect()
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

/// Checks that `copy` has exactly the same files as `orig`, byte for byte.
/// `on_bytes` gets how much was compared.
pub fn verify_copy(orig: &Path, copy: &Path, on_bytes: &mut dyn FnMut(u64), cancel: &AtomicBool) -> Result<()> {
    let a = listing(orig)?;
    let b = listing(copy)?;
    if a.len() != b.len() {
        bail!("copy check failed: {} entries in original, {} in copy", a.len(), b.len());
    }
    let (mut x, mut y) = (vec![0u8; 1 << 20], vec![0u8; 1 << 20]);
    for (k, v) in &a {
        if b.get(k) != Some(v) {
            bail!("copy check failed at {}", k.display());
        }
        let Some(mut left) = *v else { continue };
        let open = |root: &Path| fs::File::open(root.join(k)).with_context(|| format!("cannot read {}", root.join(k).display()));
        let (mut f, mut g) = (open(orig)?, open(copy)?);
        while left > 0 {
            if cancel.load(Ordering::Relaxed) {
                bail!("cancelled");
            }
            let n = left.min(1 << 20) as usize;
            f.read_exact(&mut x[..n]).with_context(|| format!("cannot read {}", orig.join(k).display()))?;
            g.read_exact(&mut y[..n]).with_context(|| format!("cannot read {}", copy.join(k).display()))?;
            if x[..n] != y[..n] {
                bail!("copy check failed: {} is not the same in the copy", k.display());
            }
            left -= n as u64;
            on_bytes(n as u64);
        }
    }
    Ok(())
}

/// Makes Windows write everything it still holds in memory for `path`'s drive, so the copy
/// survives a power cut before the original is deleted. Needs admin; without it Windows
/// writes in its own time, as after any copy.
pub fn flush_drive(path: &Path) {
    if let Some(l) = crate::drives::letter_of(path) {
        if let Ok(f) = fs::OpenOptions::new().read(true).write(true).open(format!(r"\\.\{l}:")) {
            let _ = f.sync_all();
        }
    }
}

// ---------- permissions ----------

/// Whether the drive holding `path` stores Windows permissions (NTFS does, exFAT doesn't).
fn has_permissions(path: &Path) -> bool {
    use windows_sys::Win32::Storage::FileSystem::GetVolumeInformationW;
    const FILE_PERSISTENT_ACLS: u32 = 8;
    let Some(l) = crate::drives::letter_of(path) else { return false };
    let root = wide(Path::new(&format!("{l}:\\")));
    let mut flags = 0u32;
    // SAFETY: `root` is NUL-terminated; every out-pointer not needed is null with length 0.
    let ok = unsafe { GetVolumeInformationW(root.as_ptr(), std::ptr::null_mut(), 0, std::ptr::null_mut(), std::ptr::null_mut(), &mut flags, std::ptr::null_mut(), 0) };
    ok != 0 && flags & FILE_PERSISTENT_ACLS != 0
}

/// Copies who may do what (the DACL) from `src` to `dst`. With `root`, `dst` stops inheriting
/// from its new parent and keeps `src`'s rules instead. Otherwise only rules set on `src`
/// itself are copied: inherited ones already come from `dst`'s own parent.
fn copy_permissions(src: &Path, dst: &Path, root: bool) -> Result<()> {
    use windows_sys::Win32::Security::*;
    const INHERITED: u8 = 0x10;
    let (s, d) = (wide(src), wide(dst));
    let fail = |what: &str, p: &Path| Err(io::Error::last_os_error()).with_context(|| format!("cannot {what} the permissions of {}", p.display()));
    let mut need = 0u32;
    // SAFETY: asks only for the size.
    unsafe { GetFileSecurityW(s.as_ptr(), DACL_SECURITY_INFORMATION, std::ptr::null_mut(), 0, &mut need) };
    let mut buf = vec![0u64; (need as usize).div_ceil(8)]; // u64: descriptors must be aligned
    let sd: PSECURITY_DESCRIPTOR = buf.as_mut_ptr().cast();
    // SAFETY: `sd` points at `need` writable bytes that outlive every call below; all other
    // pointers are locals, and the ACE pointers come from the descriptor in `buf` itself.
    unsafe {
        if need == 0 || GetFileSecurityW(s.as_ptr(), DACL_SECURITY_INFORMATION, sd, need, &mut need) == 0 {
            return fail("read", src);
        }
        let (mut present, mut defaulted, mut acl) = (0, 0, std::ptr::null_mut::<ACL>());
        let (mut control, mut rev) = (0u16, 0u32);
        if GetSecurityDescriptorDacl(sd, &mut present, &mut acl, &mut defaulted) == 0 || GetSecurityDescriptorControl(sd, &mut control, &mut rev) == 0 {
            return fail("read", src);
        }
        if present == 0 || acl.is_null() {
            return Ok(());
        }
        let mut own = control & SE_DACL_PROTECTED != 0;
        for i in 0..(*acl).AceCount as u32 {
            let mut ace = std::ptr::null_mut();
            if GetAce(acl, i, &mut ace) == 0 {
                return fail("read", src);
            }
            let flags = &mut (*ace.cast::<ACE_HEADER>()).AceFlags;
            own |= *flags & INHERITED == 0;
            if root {
                *flags &= !INHERITED;
            }
        }
        if root {
            SetSecurityDescriptorControl(sd, SE_DACL_PROTECTED, SE_DACL_PROTECTED);
        } else if !own {
            return Ok(());
        }
        if SetFileSecurityW(d.as_ptr(), DACL_SECURITY_INFORMATION, sd) == 0 {
            return fail("set", dst);
        }
    }
    Ok(())
}

/// The folders above a moved program (`X:\Charon\...`), made one by one. As admin they get
/// Program Files' own rules, so nobody can swap a protected program by renaming a parent.
pub fn create_parents(dest: &Path) -> Result<()> {
    let Some(parent) = dest.parent() else { return Ok(()) };
    let in_charon = dest.components().nth(2).is_some_and(|c| c.as_os_str().eq_ignore_ascii_case("Charon"));
    if in_charon && crate::is_admin() && has_permissions(dest) {
        let model = std::env::var_os("ProgramFiles").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
        for dir in parent.ancestors().collect::<Vec<_>>().into_iter().rev().filter(|d| d.components().count() >= 3) {
            if !dir.exists() {
                fs::create_dir(dir).with_context(|| format!("Cannot create {}", dir.display()))?;
            }
            copy_permissions(&model, dir, true)?;
        }
    }
    fs::create_dir_all(parent).with_context(|| format!("Cannot create {}", parent.display()))
}

/// Whether a program moved out of Program Files lost its protection (moves before 0.18 did).
pub fn is_unprotected(source: &Path, dest: &Path) -> bool {
    use windows_sys::Win32::Security::*;
    let from_pf = ["ProgramFiles", "ProgramFiles(x86)"].iter().filter_map(std::env::var_os).any(|p| is_within(source, Path::new(&p)));
    if !from_pf || !has_permissions(dest) {
        return false;
    }
    let d = wide(dest);
    let mut buf = [0u64; 1024];
    let (mut need, mut control, mut rev) = (0u32, 0u16, 0u32);
    // SAFETY: the buffer is aligned, its true size is passed, and it outlives both calls.
    unsafe {
        GetFileSecurityW(d.as_ptr(), DACL_SECURITY_INFORMATION, buf.as_mut_ptr().cast(), 8192, &mut need) != 0
            && GetSecurityDescriptorControl(buf.as_mut_ptr().cast(), &mut control, &mut rev) != 0
            && control & SE_DACL_PROTECTED == 0
    }
}

/// Gives an already moved program the rules of the folder its link sits in (Program Files),
/// for the whole tree. Changes permissions only, never files.
pub fn protect(source: &Path, dest: &Path) -> Result<()> {
    create_parents(dest)?;
    copy_permissions(source.parent().context("no parent folder")?, dest, true)?;
    // Everything inside goes back to inheriting from `dest`.
    let inside = dest.join("*");
    if fs::read_dir(dest)?.next().is_some() {
        let out = crate::tool("icacls").arg(&inside).args(["/reset", "/T", "/C", "/L", "/Q"]).creation_flags(0x0800_0000).output()?;
        if !out.status.success() {
            bail!("Some files kept their old permissions: {}", String::from_utf8_lossy(&out.stderr).lines().next().unwrap_or("").trim());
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

/// A cloud file (OneDrive...) that isn't on this PC: it takes no space, and reading it downloads it.
pub fn is_online_only(m: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    // OFFLINE, RECALL_ON_OPEN, RECALL_ON_DATA_ACCESS
    m.file_attributes() & (0x1000 | 0x4_0000 | 0x40_0000) != 0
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
        verify_copy(&src, &dst, &mut |_| {}, &AtomicBool::new(false)).unwrap();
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
        assert!(verify_copy(&a, &b, &mut |_| {}, &AtomicBool::new(false)).is_err());
        fs::remove_file(b.join("bin/core.dll")).unwrap();
        assert!(verify_copy(&a, &b, &mut |_| {}, &AtomicBool::new(false)).is_err());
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

    /// Same name, same size, different bytes: a damaged copy must not pass as good.
    #[test]
    fn verify_compares_contents_not_just_sizes() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        make_tree(&a);
        copy_tree(&a, &b, &mut |_| {}, &AtomicBool::new(false)).unwrap();
        fs::write(b.join("bin/core.dll"), b"c0re").unwrap();
        assert!(verify_copy(&a, &b, &mut |_| {}, &AtomicBool::new(false)).is_err());
    }
}
