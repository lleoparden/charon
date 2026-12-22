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

/// A Windows tool by its full path. Charon runs as admin, often from Downloads, and a bare
/// name would run a file planted next to charon.exe before the real tool.
pub fn tool(exe: &str) -> std::process::Command {
    let mut c = std::process::Command::new(tool_path(exe));
    // Started from PowerShell 7, this points Windows PowerShell at modules it can't load.
    c.env_remove("PSModulePath");
    c
}

pub fn tool_path(exe: &str) -> std::path::PathBuf {
    use std::path::PathBuf;
    let mut buf = [0u16; 260];
    // SAFETY: the buffer and its length match; the call only writes into it.
    let n = unsafe { windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    let system = if n > 0 && n < buf.len() { PathBuf::from(String::from_utf16_lossy(&buf[..n])) } else { PathBuf::from(r"C:\Windows\System32") };
    match exe.to_ascii_lowercase().trim_end_matches(".exe") {
        "explorer" => system.with_file_name("explorer.exe"),
        "powershell" => system.join(r"WindowsPowerShell\v1.0\powershell.exe"),
        "winget" => std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_default().join(r"Microsoft\WindowsApps\winget.exe"),
        name => system.join(format!("{name}.exe")),
    }
}

/// A PowerShell single-quoted string. PowerShell also ends one at typographic quotes, so those are doubled too.
pub fn ps_quote(s: &str) -> String {
    let mut out = String::from("'");
    for c in s.chars() {
        out.push(c);
        if matches!(c, '\'' | '\u{2018}'..='\u{201B}') {
            out.push(c);
        }
    }
    out + "'"
}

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

/// Tints this process' own title bars (Windows 11; older versions ignore it).
pub fn set_caption_color([r, g, b]: [u8; 3], dark: bool) {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_CAPTION_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::WindowsAndMessaging::EnumThreadWindows;
    unsafe extern "system" fn tint(hwnd: HWND, colors: LPARAM) -> i32 {
        let [color, dark] = unsafe { *(colors as *const [u32; 2]) };
        unsafe {
            DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR as u32, (&raw const color).cast(), 4);
            DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE as u32, (&raw const dark).cast(), 4);
        }
        1
    }
    let colors = [u32::from_le_bytes([r, g, b, 0]), dark as u32];
    unsafe { EnumThreadWindows(GetCurrentThreadId(), Some(tint), (&raw const colors) as LPARAM) };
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
    fn tools_are_found_by_full_path() {
        for t in ["certutil", "powershell.exe", "curl.exe", "reg.exe", "explorer.exe", "taskkill", "powercfg", "msiexec.exe", "sfc.exe", "Dism.exe"] {
            let p = super::tool_path(t);
            assert!(p.is_absolute() && p.is_file(), "{t} -> {}", p.display());
        }
    }

    /// No code may start a program by bare name: Windows would look next to charon.exe first.
    #[test]
    fn nothing_is_started_by_bare_name() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2).unwrap();
        for dir in ["crates/charon-core/src", "app/src", "app/src/app"] {
            for f in std::fs::read_dir(root.join(dir)).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "rs")) {
                let text = std::fs::read_to_string(&f).unwrap();
                assert!(!text.contains(concat!("Command::new", "(\"")), "{} starts a program by bare name; use charon_core::tool", f.display());
            }
        }
    }

    #[test]
    fn powershell_quoting_survives_every_quote() {
        let nasty = "a'b\u{2019}; Write-Output INJECTED; \u{2018}c";
        let out = super::tool("powershell").args(["-NoProfile", "-Command", &format!("[Console]::OutputEncoding=[Text.Encoding]::UTF8; Write-Output {}", super::ps_quote(nasty))]).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), nasty);
    }

    #[test]
    fn sees_a_claimed_instance() {
        // Not claimed by this test process yet (unless a real Charon is open).
        super::claim_single_instance();
        assert!(super::focus_running_instance());
    }
}
