//! Charon engine: finds program folders, moves them to another drive behind a
//! junction, and moves them back. No UI code lives here.

pub mod analyzer;
pub mod appx;
pub mod busy;
pub mod cleanup;
pub mod drives;
pub mod dupes;
pub mod epic;
pub mod fsutil;
pub mod health;
pub mod install;
pub mod mover;
pub mod scan;
pub mod repair;
pub mod startup;
pub mod store;
pub mod tweaks;
pub mod uninstall;
pub mod updates;

/// Whether this process runs as administrator (needed to change Program Files).
pub fn is_admin() -> bool {
    // SAFETY: no arguments, returns a BOOL.
    unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() != 0 }
}

/// Starts this program again as administrator (Windows shows its admin prompt).
/// Returns true if the elevated copy started; false if the user said no.
pub fn relaunch_as_admin() -> bool {
    use std::os::windows::ffi::OsStrExt;
    let Ok(exe) = std::env::current_exe() else { return false };
    let wide = |s: &std::ffi::OsStr| s.encode_wide().chain(Some(0)).collect::<Vec<u16>>();
    let (verb, file) = (wide("runas".as_ref()), wide(exe.as_os_str()));
    // SAFETY: both strings are NUL-terminated and outlive the call; other pointers may be null.
    let r = unsafe {
        windows_sys::Win32::UI::Shell::ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1, // SW_SHOWNORMAL
        )
    };
    r as isize > 32
}
