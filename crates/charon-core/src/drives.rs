//! Drives you can move to.

use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW};

const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drive {
    pub letter: char,
    pub label: String,
    pub free: u64,
    pub total: u64,
    /// USB sticks and SD cards: the app won't start while it's unplugged.
    pub removable: bool,
}

fn wide(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

/// Fixed and removable drives that report their free space.
pub fn list() -> Vec<Drive> {
    // SAFETY: plain Win32 call with no arguments.
    let mask = unsafe { GetLogicalDrives() };
    (0..26u32)
        .filter(|i| mask & (1 << i) != 0)
        .filter_map(|i| {
            let letter = (b'A' + i as u8) as char;
            let root = wide(&format!("{letter}:\\"));
            // SAFETY: root is NUL-terminated.
            let kind = unsafe { GetDriveTypeW(root.as_ptr()) };
            if kind != DRIVE_FIXED && kind != DRIVE_REMOVABLE {
                return None;
            }
            let (free, total) = space_w(&root)?;
            let mut label = [0u16; 261];
            // SAFETY: buffer length matches; other outputs are optional (null).
            let ok = unsafe {
                GetVolumeInformationW(
                    root.as_ptr(),
                    label.as_mut_ptr(),
                    label.len() as u32,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    0,
                )
            };
            let label = if ok != 0 {
                String::from_utf16_lossy(&label[..label.iter().position(|&c| c == 0).unwrap_or(0)])
            } else {
                String::new()
            };
            Some(Drive { letter, label, free, total, removable: kind == DRIVE_REMOVABLE })
        })
        .collect()
}

fn space_w(path: &[u16]) -> Option<(u64, u64)> {
    let (mut free, mut total) = (0u64, 0u64);
    // SAFETY: path is NUL-terminated, outputs are valid u64s.
    let ok = unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut free, &mut total, std::ptr::null_mut()) };
    (ok != 0).then_some((free, total))
}

/// Free bytes available on the drive holding `path` (path need not exist yet).
pub fn free_bytes(path: &Path) -> Option<u64> {
    let root = format!("{}:\\", letter_of(path)?);
    space_w(&wide(&root)).map(|(f, _)| f)
}

/// Upper-case drive letter of an absolute path like `E:\x`.
pub fn letter_of(path: &Path) -> Option<char> {
    let s = path.to_str()?;
    let mut c = s.chars();
    let l = c.next()?.to_ascii_uppercase();
    (l.is_ascii_alphabetic() && c.next() == Some(':')).then_some(l)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_c_and_reads_letters() {
        assert!(list().iter().any(|d| d.letter == 'C' && d.total > 0));
        assert_eq!(letter_of(Path::new(r"e:\Charon")), Some('E'));
        assert_eq!(letter_of(Path::new(r"\\server\share")), None);
        assert!(free_bytes(Path::new(r"C:\does\not\exist")).is_some());
    }
}
