#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;

use gpui_kit::*;

fn main() {
    // Moving Program Files needs admin. GPUI already embeds an "asInvoker" manifest,
    // so ask for elevation by relaunching; if the user declines, run with a warning.
    if !charon_core::is_admin() && std::env::var_os("CHARON_TEST_ROOT").is_none() && charon_core::relaunch_as_admin() {
        return;
    }
    gpui_kit::application().with_assets(gpui_kit::assets::AllAssets).run(|cx| {
        gpui_kit::init(cx);
        gpui_kit::component::Theme::sync_system_appearance(None, cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(None, size(px(1060.), px(720.)), cx)),
            window_min_size: Some(size(px(780.), px(520.))),
            window_background: WindowBackgroundAppearance::MicaBackdrop,
            titlebar: Some(TitlebarOptions { title: Some("Charon".into()), ..Default::default() }),
            ..Default::default()
        };
        gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| app::CharonApp::new(window, cx)))
            .detach_and_log_err(cx);
    });
}
