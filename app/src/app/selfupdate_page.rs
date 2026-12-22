//! Charon updating itself: a daily check that installs what it finds (or a banner, if the user
//! turned that off), and the Settings section.

use super::*;
use charon_core::selfupdate::{self, Release};

#[derive(Clone, Default)]
pub(super) enum UpdState {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(Release),
    Downloading(String),
    /// The new exe is in place; it runs from the next start.
    Ready(String),
    Failed(String),
}

#[derive(Default)]
pub(super) struct SelfUpdate {
    state: Arc<Mutex<UpdState>>,
    auto_tried: bool,
    dismissed: bool,
}

fn data_file(name: &str) -> PathBuf {
    std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_default().join("Charon").join(name)
}

/// Automatic updates: on unless the user turned them off in Settings.
fn auto_on() -> bool {
    !data_file("no-update-check").exists()
}

fn set_auto(on: bool) {
    let f = data_file("no-update-check");
    if on {
        let _ = std::fs::remove_file(f);
    } else {
        let _ = std::fs::create_dir_all(f.parent().unwrap());
        let _ = std::fs::write(f, "");
    }
}

fn checked_recently() -> bool {
    let last: u64 = std::fs::read_to_string(data_file("update-check.txt")).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0);
    charon_core::store::now_secs().saturating_sub(last) < 24 * 3600
}

/// Starts the new exe an update put in place, and leaves.
fn restart() -> std::io::Result<std::convert::Infallible> {
    std::process::Command::new(std::env::current_exe()?).arg("--after-update").spawn()?;
    std::process::exit(0)
}

impl CharonApp {
    pub(super) fn check_self_update(&mut self) {
        *self.selfupdate.state.lock().unwrap() = UpdState::Checking;
        self.selfupdate.dismissed = false;
        let (slot, shared) = (self.selfupdate.state.clone(), self.shared.clone());
        std::thread::spawn(move || {
            let f = data_file("update-check.txt");
            let _ = std::fs::create_dir_all(f.parent().unwrap());
            let _ = std::fs::write(f, charon_core::store::now_secs().to_string());
            let found = match selfupdate::latest() {
                Ok(r) if selfupdate::is_newer(&r.version, env!("CARGO_PKG_VERSION")) => {
                    if auto_on() {
                        *slot.lock().unwrap() = UpdState::Downloading(r.version.clone());
                        shared.lock().unwrap().dirty = true;
                        // If it can't, offer the update instead: pressing Update shows the reason.
                        match std::env::current_exe().map_err(Into::into).and_then(|exe| selfupdate::install(&r, &exe)) {
                            Ok(()) => UpdState::Ready(r.version),
                            Err(_) => UpdState::Available(r),
                        }
                    } else {
                        UpdState::Available(r)
                    }
                }
                Ok(_) => UpdState::UpToDate,
                Err(e) => UpdState::Failed(format!("{e:#}")),
            };
            *slot.lock().unwrap() = found;
            shared.lock().unwrap().dirty = true;
        });
    }

    /// Once per start, at most once a day, never in test mode.
    pub(super) fn maybe_check_self_update(&mut self) {
        if !self.selfupdate.auto_tried && test_root().is_none() {
            self.selfupdate.auto_tried = true;
            if auto_on() && !checked_recently() {
                self.check_self_update();
            }
        }
    }

    fn confirm_self_update(&mut self, r: Release, window: &mut Window, cx: &mut Context<Self>) {
        let title: SharedString = format!("Update Charon to {}?", r.version).into();
        let desc: SharedString = format!("{}\n\nCharon downloads the new version, checks it against the release's SHA-256, and restarts.", r.notes).into();
        let entity = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |a, _, _| {
            let (entity, r) = (entity.clone(), r.clone());
            a.title(title.clone()).description(desc.clone()).ok_text("Update and restart").show_cancel(true).on_ok(move |_, _, cx| {
                let r = r.clone();
                let _ = entity.update(cx, |this, cx| {
                    this.start_job(format!("Updating Charon to {}", r.version), "Couldn't update Charon", cx, move |report, _| {
                        report(-1., "Downloading and checking the new version…".into(), true);
                        let exe = std::env::current_exe()?;
                        selfupdate::install(&r, &exe)?;
                        match restart()? {}
                    });
                });
                true
            })
        });
    }

    /// The "new version" banner at the top of every page.
    pub(super) fn self_update_banner(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.selfupdate.dismissed {
            return None;
        }
        let state = self.selfupdate.state.lock().unwrap().clone();
        let (text, button) = match state {
            UpdState::Available(r) => (
                format!("Charon {} is out. You have {}.", r.version, env!("CARGO_PKG_VERSION")),
                Button::new("self-update").label("Update").on_click(cx.listener(move |this, _, window, cx| this.confirm_self_update(r.clone(), window, cx))),
            ),
            UpdState::Ready(v) => (format!("Charon updated itself to {v}. It takes over the next time you open it."), Button::new("self-update").label("Restart now").on_click(|_, window, cx| {
                let Err(e) = restart();
                alert(window, cx, "Couldn't restart Charon", format!("Close it and open it again. ({e})"));
            })),
            _ => return None,
        };
        let theme = cx.theme().clone();
        Some(
            h_flex()
                .gap_3()
                .items_center()
                .px_4()
                .py_2()
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.primary.opacity(0.5))
                .bg(theme.primary.opacity(0.06))
                .child(Icon::new(IconName::CircleArrowUp).text_color(theme.primary))
                .child(div().flex_1().min_w_0().text_size(ui::SM).child(text))
                .child(button.small().primary().disabled(self.busy()))
                .child(Button::new("self-update-later").small().ghost().label("Later").on_click(cx.listener(|this, _, _, cx| {
                    this.selfupdate.dismissed = true;
                    cx.notify();
                })))
                .into_any_element(),
        )
    }

    /// The Updates section of Settings.
    pub(super) fn self_update_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let state = self.selfupdate.state.lock().unwrap().clone();
        let status = match &state {
            UpdState::Idle => String::new(),
            UpdState::Checking => "Checking…".into(),
            UpdState::UpToDate => "You have the latest version.".into(),
            UpdState::Available(r) => format!("Version {} is available.", r.version),
            UpdState::Downloading(v) => format!("Downloading version {v}…"),
            UpdState::Ready(v) => format!("Version {v} is installed. It takes over the next time you open Charon."),
            UpdState::Failed(e) => format!("Couldn't check: {e}"),
        };
        let testing = test_root().is_some();
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(v_flex().flex_1().min_w_0().child(div().text_size(ui::SM).child("Update Charon automatically")).child(div().text_size(ui::XS).text_color(theme.muted_foreground).child("Looks once a day when Charon starts. A new version is checked, then used from the next start.")))
                    .child(gpui_kit::component::switch::Switch::new("self-update-auto").checked(auto_on()).on_change(cx.listener(|_, v: &bool, _, cx| {
                        set_auto(*v);
                        cx.notify();
                    }))),
            )
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(div().text_size(ui::SM).child(format!("Version {}", env!("CARGO_PKG_VERSION"))))
                    .child(Button::new("self-update-check").small().outline().icon(Icon::new(IconName::RefreshCw)).label("Check now").disabled(matches!(state, UpdState::Checking | UpdState::Downloading(_) | UpdState::Ready(_)) || testing).on_click(cx.listener(|this, _, _, cx| {
                        this.check_self_update();
                        cx.notify();
                    })))
                    .when(matches!(state, UpdState::Available(_)), |d| {
                        let UpdState::Available(r) = state.clone() else { unreachable!() };
                        d.child(Button::new("self-update-now").small().primary().label("Update").disabled(self.busy()).on_click(cx.listener(move |this, _, window, cx| this.confirm_self_update(r.clone(), window, cx))))
                    })
                    .child(div().text_size(ui::XS).text_color(if matches!(state, UpdState::Failed(_)) { theme.danger } else { theme.muted_foreground }).child(status)),
            )
            .into_any_element()
    }
}
