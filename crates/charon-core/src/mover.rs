//! Moving a folder to another drive behind a junction, moving it back, and
//! repairing a move that was cut off (crash, power loss).
//!
//! Data-safety rule: the original is only deleted after a copy that was compared byte
//! for byte exists, is written to disk,
//! and the junction is in place. Every failure before that point undoes itself.

use crate::fsutil::{copy_tree, create_parents, delete_tree, flush_drive, tree_stats, verify_copy, with_suffix};
use crate::store::{ItemKind, MoveRecord, Op, OpKind, Store, now_secs};
use crate::{busy, drives};
use anyhow::{Context, Result, anyhow, bail};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

pub const OLD: &str = ".charon-old";
pub const PARTIAL: &str = ".charon-partial";
/// Keep this much free on the target drive after the copy.
const MARGIN: u64 = 256 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Checking,
    Copying { done: u64, total: u64 },
    Verifying { done: u64, total: u64 },
    Switching,
    Cleaning,
}

#[derive(Debug)]
pub struct Outcome {
    pub record: MoveRecord,
    /// Set when the move worked but leftovers could not be deleted yet.
    pub warning: Option<String>,
}

fn exists(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok()
}

fn is_real_dir(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
}

fn norm(p: &Path) -> String {
    let s = p.to_string_lossy();
    let s = s.strip_prefix(r"\\?\").or_else(|| s.strip_prefix(r"\??\")).unwrap_or(&s);
    s.trim_end_matches('\\').to_lowercase()
}

/// Whether `link` is a junction that points at `target`.
pub fn is_link_to(link: &Path, target: &Path) -> bool {
    fs::symlink_metadata(link).is_ok_and(|m| m.file_type().is_symlink())
        && junction::get_target(link).is_ok_and(|t| norm(&t) == norm(target))
}

fn clear_journal(store: &Store) -> Result<()> {
    store.update(|s| s.in_progress = None).map(|_| ())
}

fn no_journal(store: &Store) -> Result<()> {
    if store.load()?.in_progress.is_some() {
        bail!("An earlier move was interrupted. Restart Charon so it can repair it first.");
    }
    Ok(())
}

fn check_not_busy(folders: &[&Path]) -> Result<()> {
    let mut names: Vec<String> = folders.iter().flat_map(|f| busy::running_from(f)).collect();
    names.sort();
    names.dedup();
    if !names.is_empty() {
        bail!("Close these programs first: {}", names.join(", "));
    }
    Ok(())
}

fn check_space(target: &Path, bytes: u64) -> Result<()> {
    let free = drives::free_bytes(target).ok_or_else(|| anyhow!("Cannot read free space for {}", target.display()))?;
    if free < bytes.saturating_add(MARGIN) {
        bail!("Not enough free space: needs {} MB, drive has {} MB free", (bytes + MARGIN) >> 20, free >> 20);
    }
    Ok(())
}

/// Removes our own half-made copy, if any.
fn drop_partial(partial: &Path) {
    if is_real_dir(partial) {
        let _ = delete_tree(partial);
    }
}

/// Compares the copy with the original byte for byte, then makes sure it's really on the disk.
fn check_copy(orig: &Path, copy: &Path, total: u64, progress: &mut dyn FnMut(Phase), cancel: &AtomicBool) -> Result<()> {
    let mut done = 0u64;
    progress(Phase::Verifying { done, total });
    verify_copy(orig, copy, &mut |n| {
        done += n;
        progress(Phase::Verifying { done, total });
    }, cancel)?;
    progress(Phase::Switching);
    flush_drive(copy);
    Ok(())
}

/// The same check during a repair, without progress.
fn same_files(a: &Path, b: &Path) -> bool {
    verify_copy(a, b, &mut |_| {}, &AtomicBool::new(false)).is_ok()
}

/// A repair may only delete one copy while it can see the other.
fn need_files(at: &Path, name: &str) -> Result<()> {
    if !is_real_dir(at) {
        bail!("{name} was being moved to {} when Charon stopped, and that place can't be reached. Connect the drive and restart Charon. Nothing was deleted.", at.display());
    }
    Ok(())
}

/// Moves `source` to `dest` and leaves a junction at `source`.
pub fn move_out(
    store: &Store,
    name: &str,
    kind: ItemKind,
    source: &Path,
    dest: &Path,
    progress: &mut dyn FnMut(Phase),
    cancel: &AtomicBool,
) -> Result<Outcome> {
    progress(Phase::Checking);
    no_journal(store)?;
    let m = fs::symlink_metadata(source).with_context(|| format!("Cannot open {}", source.display()))?;
    if m.file_type().is_symlink() {
        bail!("{} is already a link (moved before)", source.display());
    }
    if !m.is_dir() {
        bail!("{} is not a folder", source.display());
    }
    let partial = with_suffix(dest, PARTIAL);
    let old = with_suffix(source, OLD);
    for p in [dest, &partial, &old] {
        if exists(p) {
            bail!("{} already exists. Remove or rename it first.", p.display());
        }
    }
    let stats = tree_stats(source)?;
    if stats.links > 0 {
        bail!("This folder contains links to other places, which Charon doesn't move.");
    }
    check_space(dest, stats.bytes)?;
    check_not_busy(&[source])?;

    let record = MoveRecord {
        name: name.to_string(),
        kind,
        source: source.to_path_buf(),
        dest: dest.to_path_buf(),
        bytes: stats.bytes,
        moved_at: now_secs(),
    };
    store.update(|s| s.in_progress = Some(Op { kind: OpKind::MoveOut, record: record.clone(), new_dest: None }))?;

    // Phase 1: copy and verify. Original untouched; on failure drop the copy.
    let copied = (|| -> Result<()> {
        create_parents(dest)?;
        let mut done = 0u64;
        progress(Phase::Copying { done, total: stats.bytes });
        copy_tree(source, &partial, &mut |n| {
            done += n;
            progress(Phase::Copying { done, total: stats.bytes });
        }, cancel)?;
        check_copy(source, &partial, stats.bytes, progress, cancel)?;
        progress(Phase::Switching);
        fs::rename(&partial, dest).with_context(|| format!("Cannot rename copy to {}", dest.display()))
    })();
    if let Err(e) = copied {
        // Only our own half-copy is removed; `dest` cannot exist yet (rename is the last step).
        drop_partial(&partial);
        clear_journal(store)?;
        return Err(e);
    }

    // Phase 2: swap the original for a junction.
    if let Err(e) = fs::rename(source, &old) {
        let _ = delete_tree(dest);
        clear_journal(store)?;
        bail!("Windows would not release the folder; something is still using it. Close it and try again. ({e})");
    }
    if let Err(e) = junction::create(dest, source) {
        if let Err(e2) = fs::rename(&old, source) {
            // Journal stays: the next start repairs this. Files are safe in `old` and `dest`.
            bail!("Could not create the link ({e}) or restore the folder ({e2}). Your files are safe at {}. Restart Charon to repair.", old.display());
        }
        let _ = delete_tree(dest);
        clear_journal(store)?;
        bail!("Could not create the link: {e}");
    }

    // Phase 3: record it, then delete the original.
    store.update(|s| {
        s.in_progress = None;
        s.moves.retain(|r| norm(&r.source) != norm(source));
        s.moves.push(record.clone());
    })?;
    progress(Phase::Cleaning);
    let warning = delete_tree(&old).err().map(|e| format!("Moved, but the old copy at {} could not be deleted yet ({e:#}). Charon will retry on next start.", old.display()));
    Ok(Outcome { record, warning })
}

/// Brings a moved folder back to its original place and removes the junction.
pub fn move_back(store: &Store, record: &MoveRecord, progress: &mut dyn FnMut(Phase), cancel: &AtomicBool) -> Result<Outcome> {
    progress(Phase::Checking);
    no_journal(store)?;
    let (source, dest) = (record.source.as_path(), record.dest.as_path());
    if !is_link_to(source, dest) {
        bail!("{} is no longer a Charon link to {}. Nothing was changed.", source.display(), dest.display());
    }
    if !is_real_dir(dest) {
        bail!("The moved files are missing at {}. Is that drive connected?", dest.display());
    }
    let partial = with_suffix(source, PARTIAL);
    if exists(&partial) {
        bail!("{} already exists. Remove it first.", partial.display());
    }
    let stats = tree_stats(dest)?;
    if stats.links > 0 {
        bail!("The moved folder now contains links, which Charon doesn't move.");
    }
    check_space(source, stats.bytes)?;
    check_not_busy(&[dest, source])?;
    store.update(|s| s.in_progress = Some(Op { kind: OpKind::MoveBack, record: record.clone(), new_dest: None }))?;

    let copied = (|| -> Result<()> {
        let mut done = 0u64;
        progress(Phase::Copying { done, total: stats.bytes });
        copy_tree(dest, &partial, &mut |n| {
            done += n;
            progress(Phase::Copying { done, total: stats.bytes });
        }, cancel)?;
        check_copy(dest, &partial, stats.bytes, progress, cancel)
    })();
    if let Err(e) = copied {
        drop_partial(&partial);
        clear_journal(store)?;
        return Err(e);
    }

    progress(Phase::Switching);
    // remove_dir on a junction deletes only the link, never the files it points to.
    if let Err(e) = fs::remove_dir(source) {
        drop_partial(&partial);
        clear_journal(store)?;
        bail!("Could not remove the link: {e}");
    }
    if let Err(e) = fs::rename(&partial, source) {
        if let Err(e2) = junction::create(dest, source) {
            bail!("Could not put the folder back ({e}) or restore the link ({e2}). Your files are safe at {}. Restart Charon to repair.", dest.display());
        }
        drop_partial(&partial);
        clear_journal(store)?;
        bail!("Could not put the folder back: {e}");
    }

    store.update(|s| {
        s.in_progress = None;
        s.moves.retain(|r| norm(&r.source) != norm(source));
    })?;
    progress(Phase::Cleaning);
    let warning = delete_tree(dest).err().map(|e| format!("Moved back, but the copy at {} could not be deleted ({e:#}). You can delete it by hand.", dest.display()));
    remove_empty_parents(dest);
    Ok(Outcome { record: record.clone(), warning })
}

/// Moves an already-moved folder to another drive. The one junction at
/// `record.source` is re-pointed (never chained), and the old copy is deleted.
pub fn relocate(store: &Store, record: &MoveRecord, new_dest: &Path, progress: &mut dyn FnMut(Phase), cancel: &AtomicBool) -> Result<Outcome> {
    progress(Phase::Checking);
    no_journal(store)?;
    let (source, dest) = (record.source.as_path(), record.dest.as_path());
    if !is_link_to(source, dest) {
        bail!("{} is no longer a Charon link to {}. Nothing was changed.", source.display(), dest.display());
    }
    if !is_real_dir(dest) {
        bail!("The moved files are missing at {}. Is that drive connected?", dest.display());
    }
    // Which drives make sense (not the current one, not the original) is the UI's call.
    let partial = with_suffix(new_dest, PARTIAL);
    for p in [new_dest, &partial] {
        if exists(p) {
            bail!("{} already exists. Remove or rename it first.", p.display());
        }
    }
    let stats = tree_stats(dest)?;
    if stats.links > 0 {
        bail!("The moved folder now contains links, which Charon doesn't move.");
    }
    check_space(new_dest, stats.bytes)?;
    check_not_busy(&[dest, source])?;
    store.update(|s| s.in_progress = Some(Op { kind: OpKind::Relocate, record: record.clone(), new_dest: Some(new_dest.to_path_buf()) }))?;

    let copied = (|| -> Result<()> {
        create_parents(new_dest)?;
        let mut done = 0u64;
        progress(Phase::Copying { done, total: stats.bytes });
        copy_tree(dest, &partial, &mut |n| {
            done += n;
            progress(Phase::Copying { done, total: stats.bytes });
        }, cancel)?;
        check_copy(dest, &partial, stats.bytes, progress, cancel)?;
        progress(Phase::Switching);
        fs::rename(&partial, new_dest).with_context(|| format!("Cannot rename copy to {}", new_dest.display()))
    })();
    if let Err(e) = copied {
        drop_partial(&partial);
        clear_journal(store)?;
        return Err(e);
    }

    // Re-point the junction: remove the link (never the files), then link to the new copy.
    if let Err(e) = fs::remove_dir(source) {
        let _ = delete_tree(new_dest);
        clear_journal(store)?;
        bail!("Could not update the link: {e}");
    }
    if let Err(e) = junction::create(new_dest, source) {
        if let Err(e2) = junction::create(dest, source) {
            bail!("Could not create the new link ({e}) or restore the old one ({e2}). Your files are safe at {} and {}. Restart Charon to repair.", dest.display(), new_dest.display());
        }
        let _ = delete_tree(new_dest);
        clear_journal(store)?;
        bail!("Could not create the new link: {e}");
    }

    let mut moved = record.clone();
    moved.dest = new_dest.to_path_buf();
    store.update(|s| {
        s.in_progress = None;
        s.moves.retain(|r| norm(&r.source) != norm(source));
        s.moves.push(moved.clone());
    })?;
    progress(Phase::Cleaning);
    let warning = delete_tree(dest).err().map(|e| format!("Moved, but the old copy at {} could not be deleted ({e:#}). You can delete it by hand.", dest.display()));
    remove_empty_parents(dest);
    Ok(Outcome { record: moved, warning })
}

/// Deletes now-empty folders above `dest` up to and including `X:\Charon`.
fn remove_empty_parents(dest: &Path) {
    let mut p = dest.parent();
    while let Some(dir) = p {
        if fs::remove_dir(dir).is_err() || dir.file_name().is_some_and(|n| n.eq_ignore_ascii_case("Charon")) {
            break;
        }
        p = dir.parent();
    }
}

/// Repairs a move that was cut off. Returns what it did, if anything.
pub fn recover(store: &Store) -> Result<Option<String>> {
    let Some(op) = store.load()?.in_progress else { return Ok(None) };
    let r = &op.record;
    let (source, dest) = (r.source.as_path(), r.dest.as_path());
    let msg = match op.kind {
        OpKind::MoveOut => {
            drop_partial(&with_suffix(dest, PARTIAL));
            let old = with_suffix(source, OLD);
            if is_link_to(source, dest) {
                need_files(dest, &r.name)?;
                if is_real_dir(&old) {
                    let _ = delete_tree(&old);
                }
                store.update(|s| {
                    s.moves.retain(|m| norm(&m.source) != norm(source));
                    s.moves.push(r.clone());
                })?;
                format!("Finished the interrupted move of {}.", r.name)
            } else if !exists(source) && is_real_dir(&old) {
                fs::rename(&old, source).with_context(|| format!("Cannot restore {}", source.display()))?;
                if is_real_dir(dest) {
                    delete_tree(dest)?;
                }
                format!("Undid the interrupted move of {}. It is back where it was.", r.name)
            } else if is_real_dir(source) {
                // The swap never happened: anything at dest is our copy.
                if is_real_dir(dest) {
                    delete_tree(dest)?;
                }
                format!("Cancelled the interrupted move of {}. Nothing changed.", r.name)
            } else {
                bail!("Cannot repair the move of {} automatically. Check {} and {}.", r.name, source.display(), dest.display());
            }
        }
        OpKind::MoveBack => {
            let partial = with_suffix(source, PARTIAL);
            if !is_real_dir(source) {
                need_files(dest, &r.name)?;
            }
            if is_link_to(source, dest) {
                drop_partial(&partial);
                format!("Cancelled the interrupted move back of {}. It is still moved.", r.name)
            } else if !exists(source) {
                if is_real_dir(&partial) && is_real_dir(dest) && same_files(dest, &partial) {
                    fs::rename(&partial, source)?;
                    delete_tree(dest)?;
                    store.update(|s| s.moves.retain(|m| norm(&m.source) != norm(source)))?;
                    format!("Finished moving {} back.", r.name)
                } else {
                    drop_partial(&partial);
                    junction::create(dest, source)?;
                    format!("Cancelled the interrupted move back of {}. It is still moved.", r.name)
                }
            } else if is_real_dir(source) {
                if is_real_dir(dest) {
                    delete_tree(dest)?;
                }
                store.update(|s| s.moves.retain(|m| norm(&m.source) != norm(source)))?;
                format!("Finished moving {} back.", r.name)
            } else {
                bail!("Cannot repair the move back of {} automatically. Check {} and {}.", r.name, source.display(), dest.display());
            }
        }
        OpKind::Relocate => {
            let new_dest = op.new_dest.clone().ok_or_else(|| anyhow!("Damaged journal: relocate without a target"))?;
            drop_partial(&with_suffix(&new_dest, PARTIAL));
            let finish = |store: &Store| -> Result<()> {
                let mut moved = r.clone();
                moved.dest = new_dest.clone();
                store.update(|s| {
                    s.moves.retain(|m| norm(&m.source) != norm(source));
                    s.moves.push(moved);
                })?;
                if is_real_dir(dest) {
                    delete_tree(dest)?;
                }
                remove_empty_parents(dest);
                Ok(())
            };
            if is_link_to(source, &new_dest) {
                need_files(&new_dest, &r.name)?;
                finish(store)?;
                format!("Finished moving {} to {}.", r.name, new_dest.display())
            } else if is_link_to(source, dest) {
                need_files(dest, &r.name)?;
                // Not switched yet: anything at new_dest is our copy.
                if is_real_dir(&new_dest) {
                    delete_tree(&new_dest)?;
                }
                format!("Cancelled the interrupted move of {}. It is still at {}.", r.name, dest.display())
            } else if !exists(source) {
                if is_real_dir(&new_dest) && is_real_dir(dest) && same_files(dest, &new_dest) {
                    junction::create(&new_dest, source)?;
                    finish(store)?;
                    format!("Finished moving {} to {}.", r.name, new_dest.display())
                } else if is_real_dir(dest) {
                    junction::create(dest, source)?;
                    if is_real_dir(&new_dest) {
                        delete_tree(&new_dest)?;
                    }
                    format!("Cancelled the interrupted move of {}. It is still at {}.", r.name, dest.display())
                } else {
                    bail!("Cannot repair the move of {} automatically. Check {} and {}.", r.name, dest.display(), new_dest.display());
                }
            } else {
                bail!("Cannot repair the move of {} automatically. Check {}.", r.name, source.display());
            }
        }
    };
    clear_journal(store)?;
    Ok(Some(msg))
}

/// Deletes old copies left behind when a delete failed (e.g. a file was locked).
pub fn clean_leftovers(store: &Store) -> Vec<String> {
    let Ok(state) = store.load() else { return Vec::new() };
    let mut notes = Vec::new();
    for r in &state.moves {
        let old = with_suffix(&r.source, OLD);
        if is_real_dir(&old) && health(r) == Health::Ok {
            match delete_tree(&old) {
                Ok(()) => notes.push(format!("Deleted the old copy of {}.", r.name)),
                Err(e) => notes.push(format!("Still cannot delete {} ({e:#}).", old.display())),
            }
        }
    }
    notes
}

/// For a record whose link is gone but whose files are still at `dest`: puts the link back.
pub fn repair_link(store: &Store, r: &MoveRecord) -> Result<()> {
    no_journal(store)?;
    if exists(&r.source) {
        bail!("Something is already at {}. Charon won't replace it.", r.source.display());
    }
    if !is_real_dir(&r.dest) {
        bail!("The files aren't at {} any more, so there's nothing to link to.", r.dest.display());
    }
    junction::create(&r.dest, &r.source).with_context(|| format!("Could not create the link at {}", r.source.display()))
}

/// Whether a moved program can be changed by any program, though Program Files wouldn't allow it.
pub fn is_unprotected(r: &MoveRecord) -> bool {
    health(r) == Health::Ok && crate::fsutil::is_unprotected(&r.source, &r.dest)
}

/// Gives a moved program Program Files' protection back.
pub fn protect(r: &MoveRecord) -> Result<()> {
    if health(r) != Health::Ok {
        bail!("{} isn't where Charon moved it.", r.name);
    }
    crate::fsutil::protect(&r.source, &r.dest)
}

/// After a moved program was uninstalled: removes Charon's link and record, and returns the
/// folder on the other drive if the uninstaller left files in it. Deletes no files.
pub fn after_uninstall(store: &Store, location: &Path) -> Option<PathBuf> {
    let r = store.load().ok()?.moves.into_iter().find(|r| norm(&r.source) == norm(location))?;
    if is_link_to(&r.source, &r.dest) {
        fs::remove_dir(&r.source).ok()?; // removes only the link
    }
    forget(store, &r).ok()?;
    let _ = fs::remove_dir(&r.dest); // only if it's empty
    if is_real_dir(&r.dest) {
        return Some(r.dest);
    }
    remove_empty_parents(&r.dest);
    None
}

/// Stops tracking a move. No files or links are touched.
pub fn forget(store: &Store, r: &MoveRecord) -> Result<()> {
    store.update(|s| s.moves.retain(|m| norm(&m.source) != norm(&r.source))).map(|_| ())
}

/// Whether a broken record can be fixed by recreating its link.
pub fn link_fixable(r: &MoveRecord) -> bool {
    !exists(&r.source) && is_real_dir(&r.dest)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Health {
    Ok,
    /// The drive holding the files is not connected.
    DriveMissing,
    /// The link or the files are not where Charon left them.
    Broken,
}

pub fn health(r: &MoveRecord) -> Health {
    if is_link_to(&r.source, &r.dest) && is_real_dir(&r.dest) {
        Health::Ok
    } else if drives::letter_of(&r.dest).is_some_and(|l| !PathBuf::from(format!("{l}:\\")).exists()) {
        Health::DriveMissing
    } else {
        Health::Broken
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsutil::TreeStats;
    use std::os::windows::fs::OpenOptionsExt;

    struct Env {
        _t: tempfile::TempDir,
        store: Store,
        source: PathBuf,
        dest: PathBuf,
    }

    fn env() -> Env {
        let t = tempfile::tempdir().unwrap();
        let source = t.path().join("Program Files").join("Dummy App");
        fs::create_dir_all(source.join("data")).unwrap();
        fs::write(source.join("dummy.exe"), vec![1u8; 500_000]).unwrap();
        fs::write(source.join("data/a.txt"), b"hello").unwrap();
        let dest = t.path().join("Target").join("Charon").join("Program Files").join("Dummy App");
        let store = Store::new(t.path().join("state.json"));
        Env { _t: t, store, source, dest }
    }

    fn out(e: &Env) -> Result<Outcome> {
        move_out(&e.store, "Dummy App", ItemKind::Program, &e.source, &e.dest, &mut |_| {}, &AtomicBool::new(false))
    }

    #[test]
    fn move_out_and_back_roundtrip() {
        let e = env();
        let before = tree_stats(&e.source).unwrap();
        let o = out(&e).unwrap();
        assert!(o.warning.is_none());
        assert!(is_link_to(&e.source, &e.dest));
        assert!(!exists(&with_suffix(&e.source, OLD)));
        // the app is still reachable through its old path
        assert_eq!(fs::read(e.source.join("data/a.txt")).unwrap(), b"hello");
        assert_eq!(tree_stats(&e.dest).unwrap(), before);
        let st = e.store.load().unwrap();
        assert_eq!(st.moves.len(), 1);
        assert!(st.in_progress.is_none());
        assert_eq!(health(&st.moves[0]), Health::Ok);

        let rec = st.moves[0].clone();
        move_back(&e.store, &rec, &mut |_| {}, &AtomicBool::new(false)).unwrap();
        assert!(is_real_dir(&e.source));
        assert_eq!(tree_stats(&e.source).unwrap(), before);
        assert!(!exists(&e.dest));
        assert!(!exists(e.dest.parent().unwrap()), "empty Charon folders should be cleaned up");
        assert!(e.store.load().unwrap().moves.is_empty());
    }

    #[test]
    fn refuses_existing_dest_and_links() {
        let e = env();
        fs::create_dir_all(&e.dest).unwrap();
        assert!(out(&e).is_err());
        assert!(is_real_dir(&e.source));
        fs::remove_dir(&e.dest).unwrap();
        out(&e).unwrap();
        // moving it again: source is now a link
        let dest2 = e.dest.with_file_name("Other");
        let err = move_out(&e.store, "x", ItemKind::Program, &e.source, &dest2, &mut |_| {}, &AtomicBool::new(false));
        assert!(err.is_err());
    }

    #[test]
    fn locked_folder_rolls_back_cleanly() {
        let e = env();
        // Readable (so the copy works) but not deletable/renamable, like a running app.
        let _lock = fs::OpenOptions::new().read(true).share_mode(1 /* FILE_SHARE_READ */).open(e.source.join("dummy.exe")).unwrap();
        assert!(out(&e).is_err());
        assert!(is_real_dir(&e.source));
        assert!(!exists(&e.dest));
        assert!(!exists(&with_suffix(&e.dest, PARTIAL)));
        assert!(!exists(&with_suffix(&e.source, OLD)));
        let st = e.store.load().unwrap();
        assert!(st.in_progress.is_none() && st.moves.is_empty());
    }

    #[test]
    fn cancel_rolls_back_cleanly() {
        let e = env();
        let r = move_out(&e.store, "Dummy App", ItemKind::Program, &e.source, &e.dest, &mut |_| {}, &AtomicBool::new(true));
        assert!(r.is_err());
        assert_eq!(tree_stats(&e.source).unwrap(), TreeStats { bytes: 500_005, files: 2, links: 0 });
        assert!(!exists(&e.dest) && !exists(&with_suffix(&e.dest, PARTIAL)));
        assert!(e.store.load().unwrap().in_progress.is_none());
    }

    fn journal(e: &Env, kind: OpKind) -> MoveRecord {
        let record = MoveRecord {
            name: "Dummy App".into(),
            kind: ItemKind::Program,
            source: e.source.clone(),
            dest: e.dest.clone(),
            bytes: 500_005,
            moved_at: 0,
        };
        e.store.update(|s| s.in_progress = Some(Op { kind, record: record.clone(), new_dest: None })).unwrap();
        record
    }

    fn copy_to(src: &Path, dst: &Path) {
        fs::create_dir_all(dst.parent().unwrap()).unwrap();
        copy_tree(src, dst, &mut |_| {}, &AtomicBool::new(false)).unwrap();
    }

    #[test]
    fn recover_crash_after_rename_before_link() {
        let e = env();
        copy_to(&e.source, &e.dest);
        fs::rename(&e.source, with_suffix(&e.source, OLD)).unwrap();
        journal(&e, OpKind::MoveOut);
        let msg = recover(&e.store).unwrap().unwrap();
        assert!(msg.contains("Undid"), "{msg}");
        assert!(is_real_dir(&e.source) && !exists(&e.dest));
        assert_eq!(fs::read(e.source.join("data/a.txt")).unwrap(), b"hello");
        assert!(e.store.load().unwrap().in_progress.is_none());
    }

    fn other_dest(e: &Env) -> PathBuf {
        e.dest.parent().unwrap().parent().unwrap().parent().unwrap().join("Target2").join("Dummy App")
    }

    #[test]
    fn relocate_repoints_the_same_link_then_back_works() {
        let e = env();
        out(&e).unwrap();
        let rec = e.store.load().unwrap().moves[0].clone();
        let d2 = other_dest(&e);
        let o = relocate(&e.store, &rec, &d2, &mut |_| {}, &AtomicBool::new(false)).unwrap();
        assert!(o.warning.is_none());
        assert!(is_link_to(&e.source, &d2), "the one link now points at the new place");
        assert!(!exists(&e.dest), "old copy deleted");
        assert_eq!(fs::read(e.source.join("data/a.txt")).unwrap(), b"hello");
        let st = e.store.load().unwrap();
        assert_eq!(st.moves.len(), 1);
        assert_eq!(st.moves[0].dest, d2);
        // and back home from the new place
        move_back(&e.store, &st.moves[0], &mut |_| {}, &AtomicBool::new(false)).unwrap();
        assert!(is_real_dir(&e.source) && !exists(&d2));
    }

    #[test]
    fn relocate_cancel_keeps_old_place() {
        let e = env();
        out(&e).unwrap();
        let rec = e.store.load().unwrap().moves[0].clone();
        let d2 = other_dest(&e);
        assert!(relocate(&e.store, &rec, &d2, &mut |_| {}, &AtomicBool::new(true)).is_err());
        assert!(is_link_to(&e.source, &e.dest));
        assert!(!exists(&d2) && !exists(&with_suffix(&d2, PARTIAL)));
        assert!(e.store.load().unwrap().in_progress.is_none());
    }

    fn relocate_journal(e: &Env, d2: &Path) {
        let record = e.store.load().unwrap().moves[0].clone();
        e.store.update(|s| s.in_progress = Some(Op { kind: OpKind::Relocate, record, new_dest: Some(d2.to_path_buf()) })).unwrap();
    }

    #[test]
    fn recover_relocate_before_switch() {
        let e = env();
        out(&e).unwrap();
        let d2 = other_dest(&e);
        copy_to(&e.dest, &d2);
        relocate_journal(&e, &d2);
        recover(&e.store).unwrap().unwrap();
        assert!(is_link_to(&e.source, &e.dest) && !exists(&d2));
    }

    #[test]
    fn recover_relocate_link_removed_copy_complete() {
        let e = env();
        out(&e).unwrap();
        let d2 = other_dest(&e);
        copy_to(&e.dest, &d2);
        relocate_journal(&e, &d2);
        fs::remove_dir(&e.source).unwrap();
        let msg = recover(&e.store).unwrap().unwrap();
        assert!(msg.contains("Finished"), "{msg}");
        assert!(is_link_to(&e.source, &d2) && !exists(&e.dest));
        assert_eq!(e.store.load().unwrap().moves[0].dest, d2);
    }

    #[test]
    fn recover_relocate_after_switch() {
        let e = env();
        out(&e).unwrap();
        let d2 = other_dest(&e);
        copy_to(&e.dest, &d2);
        relocate_journal(&e, &d2);
        fs::remove_dir(&e.source).unwrap();
        junction::create(&d2, &e.source).unwrap();
        recover(&e.store).unwrap().unwrap();
        assert!(is_link_to(&e.source, &d2) && !exists(&e.dest));
        assert_eq!(e.store.load().unwrap().moves.len(), 1);
    }

    #[test]
    fn recover_crash_mid_copy() {
        let e = env();
        fs::create_dir_all(with_suffix(&e.dest, PARTIAL)).unwrap();
        journal(&e, OpKind::MoveOut);
        recover(&e.store).unwrap().unwrap();
        assert!(is_real_dir(&e.source));
        assert!(!exists(&with_suffix(&e.dest, PARTIAL)));
    }

    #[test]
    fn recover_crash_after_link_before_delete() {
        let e = env();
        copy_to(&e.source, &e.dest);
        fs::rename(&e.source, with_suffix(&e.source, OLD)).unwrap();
        junction::create(&e.dest, &e.source).unwrap();
        journal(&e, OpKind::MoveOut);
        let msg = recover(&e.store).unwrap().unwrap();
        assert!(msg.contains("Finished"), "{msg}");
        assert!(is_link_to(&e.source, &e.dest));
        assert!(!exists(&with_suffix(&e.source, OLD)));
        assert_eq!(e.store.load().unwrap().moves.len(), 1);
    }

    #[test]
    fn recover_move_back_after_link_removed() {
        let e = env();
        out(&e).unwrap();
        let rec = journal(&e, OpKind::MoveBack);
        let partial = with_suffix(&rec.source, PARTIAL);
        copy_to(&rec.dest, &partial);
        fs::remove_dir(&rec.source).unwrap(); // link gone, rename not done
        let msg = recover(&e.store).unwrap().unwrap();
        assert!(msg.contains("Finished moving"), "{msg}");
        assert!(is_real_dir(&e.source) && !exists(&e.dest));
        assert!(e.store.load().unwrap().moves.is_empty());
    }

    #[test]
    fn recover_move_back_with_bad_partial_keeps_files_moved() {
        let e = env();
        out(&e).unwrap();
        let rec = journal(&e, OpKind::MoveBack);
        let partial = with_suffix(&rec.source, PARTIAL);
        fs::create_dir_all(&partial).unwrap(); // incomplete copy
        fs::remove_dir(&rec.source).unwrap();
        recover(&e.store).unwrap().unwrap();
        assert!(is_link_to(&e.source, &e.dest));
        assert!(!exists(&partial));
        assert_eq!(fs::read(e.source.join("data/a.txt")).unwrap(), b"hello");
    }

    #[test]
    fn fix_and_forget_broken_records() {
        let e = env();
        out(&e).unwrap();
        let rec = e.store.load().unwrap().moves[0].clone();
        fs::remove_dir(&e.source).unwrap(); // the link got deleted by hand
        assert_eq!(health(&rec), Health::Broken);
        assert!(link_fixable(&rec));
        repair_link(&e.store, &rec).unwrap();
        assert_eq!(health(&rec), Health::Ok);
        assert!(repair_link(&e.store, &rec).is_err(), "never replaces something that's there");
        forget(&e.store, &rec).unwrap();
        assert!(e.store.load().unwrap().moves.is_empty());
        assert!(is_link_to(&e.source, &e.dest), "forget touches no files");
    }

    #[test]
    fn clean_leftovers_deletes_old_copy_only_when_link_is_good() {
        let e = env();
        out(&e).unwrap();
        let old = with_suffix(&e.source, OLD);
        fs::create_dir_all(old.join("x")).unwrap();
        let notes = clean_leftovers(&e.store);
        assert_eq!(notes.len(), 1);
        assert!(!exists(&old));
    }

    fn icacls(args: &[&str]) {
        assert!(crate::tool("icacls").args(args).output().unwrap().status.success(), "icacls {args:?}");
    }

    fn sddl(p: &Path) -> String {
        let o = crate::tool("powershell").args(["-NoProfile", "-Command", &format!("(Get-Acl -LiteralPath {}).Sddl", crate::ps_quote(&p.to_string_lossy()))]).output().unwrap();
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    }

    /// Program Files is read-only to normal programs. A moved app must stay that way, or any
    /// program could swap files that later run as admin.
    #[test]
    fn a_moved_app_keeps_its_protection() {
        let e = env();
        let me = std::env::var("USERNAME").unwrap();
        let target = e._t.path().join("Target");
        fs::create_dir_all(&target).unwrap();
        // The target drive lets Users change everything, as a second drive usually does.
        icacls(&[&target.to_string_lossy(), "/grant", "*S-1-5-32-545:(OI)(CI)M"]);
        icacls(&[&e.source.to_string_lossy(), "/inheritance:r", "/grant", &format!("{me}:(OI)(CI)F"), "*S-1-5-32-545:(OI)(CI)RX"]);
        // One file the app's installer opened up on purpose.
        icacls(&[&e.source.join("data/a.txt").to_string_lossy(), "/grant", "*S-1-5-32-545:M"]);
        out(&e).unwrap();
        const MODIFY: &str = "0x1301bf;;;BU";
        for p in [e.dest.clone(), e.dest.join("dummy.exe"), e.dest.join("data")] {
            let s = sddl(&p);
            assert!(s.contains(";BU)") && !s.contains(MODIFY), "Users can change {}: {s}", p.display());
        }
        assert!(sddl(&e.dest.join("data/a.txt")).contains(MODIFY), "special permissions come along too");
        let rec = e.store.load().unwrap().moves[0].clone();
        move_back(&e.store, &rec, &mut |_| {}, &AtomicBool::new(false)).unwrap();
        assert!(!sddl(&e.source.join("dummy.exe")).contains(MODIFY));
    }

    #[test]
    fn long_paths_move() {
        let e = env();
        let deep = (0..12).fold(e.source.clone(), |p, i| p.join(format!("a-rather-long-folder-name-{i}")));
        fs::create_dir_all(&deep).unwrap();
        fs::write(deep.join("file.txt"), b"deep").unwrap();
        assert!(deep.as_os_str().len() > 300);
        let o = out(&e).unwrap();
        assert!(o.warning.is_none(), "{:?}", o.warning);
        assert!(is_link_to(&e.source, &e.dest));
    }

    /// The link exists but the drive behind it is unplugged: the original is the only copy in reach.
    #[test]
    fn repair_never_deletes_the_only_copy_in_reach() {
        let e = env();
        copy_to(&e.source, &e.dest);
        let old = with_suffix(&e.source, OLD);
        fs::rename(&e.source, &old).unwrap();
        junction::create(&e.dest, &e.source).unwrap();
        delete_tree(&e.dest).unwrap(); // "unplugged"
        let rec = journal(&e, OpKind::MoveOut);
        assert!(recover(&e.store).is_err());
        assert!(old.join("dummy.exe").exists(), "recover deleted the last copy");
        e.store.update(|s| { s.in_progress = None; s.moves.push(rec) }).unwrap();
        clean_leftovers(&e.store);
        assert!(old.join("dummy.exe").exists(), "clean_leftovers deleted the last copy");
    }

    #[test]
    fn relocate_repair_never_deletes_the_only_copy_in_reach() {
        let e = env();
        out(&e).unwrap();
        let new_dest = e._t.path().join("Third").join("Dummy App");
        copy_to(&e.dest, &new_dest);
        journal(&e, OpKind::Relocate);
        e.store.update(|s| s.in_progress.as_mut().unwrap().new_dest = Some(new_dest.clone())).unwrap();
        delete_tree(&e.dest).unwrap(); // the old drive is unplugged
        assert!(recover(&e.store).is_err());
        assert!(new_dest.join("dummy.exe").exists());
    }

    #[test]
    fn uninstalling_a_moved_app_finds_its_files_on_the_other_drive() {
        let e = env();
        out(&e).unwrap();
        fs::remove_file(e.dest.join("dummy.exe")).unwrap(); // the uninstaller left data/a.txt
        assert_eq!(after_uninstall(&e.store, &e.source).as_deref(), Some(e.dest.as_path()));
        assert!(!exists(&e.source) && e.store.load().unwrap().moves.is_empty());
        assert!(e.dest.join("data/a.txt").exists(), "nothing is deleted without asking");
        assert!(after_uninstall(&e.store, &e.source).is_none());
    }

    #[test]
    fn an_older_move_can_be_protected_again() {
        let e = env();
        out(&e).unwrap();
        let me = std::env::var("USERNAME").unwrap();
        icacls(&[&e.dest.to_string_lossy(), "/reset", "/T"]);
        icacls(&[&e.dest.to_string_lossy(), "/grant", "*S-1-5-32-545:(OI)(CI)M"]);
        assert!(sddl(&e.dest.join("dummy.exe")).contains("0x1301bf;;;BU"));
        icacls(&[&e.source.parent().unwrap().to_string_lossy(), "/inheritance:r", "/grant", &format!("{me}:(OI)(CI)F"), "*S-1-5-32-545:(OI)(CI)RX"]);
        protect(&e.store.load().unwrap().moves[0]).unwrap();
        for p in [e.dest.clone(), e.dest.join("dummy.exe"), e.dest.join("data/a.txt")] {
            let s = sddl(&p);
            assert!(s.contains(";BU)") && !s.contains("0x1301bf;;;BU"), "{}: {s}", p.display());
        }
        assert_eq!(fs::read(e.source.join("data/a.txt")).unwrap(), b"hello");
    }
}
