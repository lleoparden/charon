#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;

use gpui_kit::*;

fn main() {
    // Weekly cleanup from Task Scheduler: no window, no admin prompt.
    if std::env::args().any(|a| a == "--auto-clean") {
        use charon_core::cleanup;
        let all = match std::env::var_os("CHARON_TEST_ROOT") {
            Some(r) => cleanup::test_targets(&std::path::PathBuf::from(r).with_file_name("Caches")),
            None => cleanup::targets(),
        };
        cleanup::run_auto(&cleanup::auto_targets(all, charon_core::is_admin()), &cleanup::auto_log());
        return;
    }
    // Run by the installer (installer/charon.iss), already as admin.
    if let Some(step) = std::env::args().nth(1).filter(|a| a == "--installed" || a == "--uninstalling") {
        use charon_core::{cleanup, shellmenu, shortcut};
        if step == "--uninstalling" {
            // What Charon added outside its own folder. Its record of moved programs stays: their links still need it.
            let _ = shellmenu::remove(shellmenu::CLASSES);
            let _ = cleanup::schedule_auto_clean(false, std::path::Path::new(""));
            let _ = shortcut::remove(&shortcut::desktop());
        } else if let Ok(exe) = std::env::current_exe() {
            // They may point at a charon.exe used before the setup.
            if shellmenu::installed(shellmenu::CLASSES) {
                let _ = shellmenu::install(shellmenu::CLASSES, &exe);
            }
            if cleanup::auto_clean_scheduled() {
                let _ = cleanup::schedule_auto_clean(true, &exe);
            }
        }
        return;
    }
    let testing = std::env::var_os("CHARON_TEST_ROOT").is_some();
    // Opening Charon twice shows the open window instead (checked before the admin prompt).
    let after_update = std::env::args().any(|a| a == "--after-update");
    // From Explorer's right-click menu: hand the file or folder to whichever Charon window opens (or is open).
    let args: Vec<String> = std::env::args().collect();
    if let [_, flag, path, ..] = &args[..] {
        if flag == "--hash" || flag == "--move" {
            app::post_request(&flag[2..], path);
        }
    }
    if !testing && !after_update && charon_core::focus_running_instance() {
        return;
    }
    if let Ok(exe) = std::env::current_exe() {
        charon_core::selfupdate::clean_old(&exe); // the previous version, after an update
    }
    // Moving Program Files needs admin. GPUI already embeds an "asInvoker" manifest,
    // so ask for elevation by relaunching; if the user declines, run with a warning.
    if !charon_core::is_admin() && std::env::var_os("CHARON_TEST_ROOT").is_none() && charon_core::relaunch_as_admin() {
        return;
    }
    if !testing {
        if let Ok(exe) = std::env::current_exe() {
            charon_core::selfupdate::note_installed_version(&exe, env!("CARGO_PKG_VERSION"));
        }
        charon_core::claim_single_instance();
    }
    gpui_kit::application().with_assets(gpui_kit::assets::AllAssets).run(|cx| {
        gpui_kit::init(cx);
        app::ui::init(cx);
        app::apply_theme(&app::saved_theme(), cx);
        let options = WindowOptions {
            window_bounds: Some(app::saved_window_bounds(cx).unwrap_or_else(|| WindowBounds::centered(None, size(px(1060.), px(720.)), cx))),
            window_min_size: Some(size(px(780.), px(520.))),
            window_background: WindowBackgroundAppearance::MicaBackdrop,
            titlebar: Some(TitlebarOptions { title: Some("Charon".into()), ..Default::default() }),
            ..Default::default()
        };
        gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| app::CharonApp::new(window, cx)))
            .detach_and_log_err(cx);
    });
}
