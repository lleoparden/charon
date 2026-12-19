//! Charon engine: finds program folders, moves them to another drive behind a
//! junction, and moves them back. No UI code lives here.

pub mod busy;
pub mod drives;
pub mod epic;
pub mod fsutil;
pub mod mover;
pub mod scan;
pub mod store;

/// Whether this process runs as administrator (needed to change Program Files).
pub fn is_admin() -> bool {
    // SAFETY: no arguments, returns a BOOL.
    unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() != 0 }
}
