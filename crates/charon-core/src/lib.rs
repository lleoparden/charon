//! Charon engine: finds program folders, moves them to another drive behind a
//! junction, and moves them back. No UI code lives here.

pub mod analyzer;
pub mod appx;
pub mod busy;
pub mod cleanup;
pub mod ctxmenu;
pub mod drives;
pub mod dupes;
pub mod epic;
pub mod fsutil;
pub mod hash;
pub mod health;
pub mod install;
pub mod mover;
pub mod scan;
pub mod selfupdate;
pub mod shellmenu;
pub mod shortcut;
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

const INSTANCE_MUTEX: &str = "Local\\CharonSingleInstance";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// If Charon is already open, brings its window to the front and returns true.
/// Only looks: the running copy keeps the lock (see `claim_single_instance`).
pub fn focus_running_instance() -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, GetLastError};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, SW_RESTORE, SetForegroundWindow, ShowWindow};
    let name = wide(INSTANCE_MUTEX);
    let h = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    let err = unsafe { GetLastError() };
    if !h.is_null() {
        unsafe { CloseHandle(h) };
    }
    // An admin copy's mutex can't be opened from a normal one: "access denied" also means it's there.
    if err != ERROR_ALREADY_EXISTS && err != ERROR_ACCESS_DENIED {
        return false;
    }
    let title = wide("Charon");
    let w = unsafe { FindWindowW(std::ptr::null(), title.as_ptr()) };
    if !w.is_null() {
        unsafe {
            ShowWindow(w, SW_RESTORE);
            SetForegroundWindow(w);
        }
    }
    true
}

/// Marks this process as the open Charon for as long as it runs.
pub fn claim_single_instance() {
    let name = wide(INSTANCE_MUTEX);
    // Never closed: Windows releases it when Charon exits.
    let _ = unsafe { windows_sys::Win32::System::Threading::CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
}

#[cfg(test)]
mod tests {
    #[test]
    fn sees_a_claimed_instance() {
        // Not claimed by this test process yet (unless a real Charon is open).
        super::claim_single_instance();
        assert!(super::focus_running_instance());
    }
}
