//! Which running programs would block a move.

use crate::fsutil::is_within;
use std::path::Path;
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

fn processes() -> System {
    let mut sys = System::new();
    sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing().with_exe(UpdateKind::Always));
    sys
}

/// Names of running processes whose program file is inside `folder`.
pub fn running_from(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = processes()
        .processes()
        .values()
        .filter(|p| p.exe().is_some_and(|e| is_within(e, folder)))
        .map(|p| p.name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names.dedup();
    names
}

/// Whether a process with this file name (e.g. `EpicGamesLauncher.exe`) is running.
pub fn is_running(exe_name: &str) -> bool {
    processes().processes().values().any(|p| p.name().to_string_lossy().eq_ignore_ascii_case(exe_name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_this_test_binary() {
        let me = std::env::current_exe().unwrap();
        let names = running_from(me.parent().unwrap());
        let my_name = me.file_name().unwrap().to_string_lossy().to_string();
        assert!(names.iter().any(|n| n.eq_ignore_ascii_case(&my_name)), "{names:?}");
        assert!(is_running(&my_name));
    }
}
