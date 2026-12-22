//! Updates page: outdated apps from winget, update one or all.

use super::*;
use charon_core::updates::{self, Update};

#[derive(Default)]
pub(super) struct Updates {
    /// None while winget is checking.
    list: Arc<Mutex<Option<Result<Vec<Update>, String>>>>,
    started: bool,
}

impl CharonApp {
    fn check_updates(&mut self) {
        self.updates.started = true;
        *self.updates.list.lock().unwrap() = None;
        let (list, shared) = (self.updates.list.clone(), self.shared.clone());
        std::thread::spawn(move || {
            let r = updates::list().map_err(|e| format!("{e:#}"));
            *list.lock().unwrap() = Some(r);
            shared.lock().unwrap().dirty = true;
        });
    }

    fn confirm_updates(&mut self, chosen: Vec<Update>, window: &mut Window, cx: &mut Context<Self>) {
        let title: SharedString = if chosen.len() == 1 { format!("Update {}?", chosen[0].name).into() } else { format!("Update {} apps?", chosen.len()).into() };
        let desc: SharedString = "Charon asks winget to download and install the new versions quietly. By continuing you accept each app's license terms. Close the apps first; some may restart.".into();
        let entity = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |a, _, _| {
            let (entity, chosen) = (entity.clone(), chosen.clone());
            a.title(title.clone()).description(desc.clone()).ok_text("Update").show_cancel(true).on_ok(move |_, _, cx| {
                let chosen = chosen.clone();
                let _ = entity.update(cx, |this, cx| this.start_updates(chosen, cx));
                true
            })
        });
    }

    fn start_updates(&mut self, chosen: Vec<Update>, cx: &mut Context<Self>) {
        let title = if chosen.len() == 1 { format!("Updating {}", chosen[0].name) } else { format!("Updating {} apps", chosen.len()) };
        self.start_job(title, "Couldn't update", cx, move |report, cancel| {
            let (mut ok, mut failed) = (0usize, Vec::new());
            for (i, u) in chosen.iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                report(i as f32 * 100. / chosen.len() as f32, format!("Updating {} ({} of {})…", u.name, i + 1, chosen.len()), true);
                match updates::update(&u.id) {
                    Ok(()) => ok += 1,
                    Err(e) => failed.push(format!("{e:#}")),
                }
            }
            let mut body = format!("{ok} updated.");
            if !failed.is_empty() {
                body.push_str(&format!("\n\n{} didn't update:\n{}", failed.len(), failed.join("\n")));
            }
            Ok(Done { title: "Updates done".into(), body })
        });
        self.updates.started = false; // check again after the job
    }

    pub(super) fn updates_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if !self.updates.started && !self.busy() {
            self.check_updates();
        }
        let theme = cx.theme().clone();
        let busy = self.busy();
        let testing = test_root().is_some();
        let state = self.updates.list.lock().unwrap().clone();
        let ignored = load_ignored();
        let body: AnyElement = match state {
            None => v_flex().gap_2().child(Progress::new("upd-check").loading(true)).child(div().text_size(ui::SM).text_color(theme.muted_foreground).child("Checking your apps for newer versions. This can take a minute…")).into_any_element(),
            Some(Err(e)) => div().text_size(ui::SM).text_color(theme.danger).child(e).into_any_element(),
            Some(Ok(list)) if list.iter().all(|u| ignored.contains(&u.id)) => v_flex()
                .gap_2()
                .child(empty_state(IconName::CircleCheck, if list.is_empty() { "Everything is up to date" } else { "Everything else is up to date" }, "No newer versions of your apps were found.", None, cx))
                .when(!ignored.is_empty(), |d| d.child(h_flex().child(reset_button(cx))))
                .into_any_element(),
            Some(Ok(list)) => {
                let hidden = list.iter().filter(|u| ignored.contains(&u.id)).count();
                let list: Vec<Update> = list.into_iter().filter(|u| !ignored.contains(&u.id)).collect();
                let all = list.clone();
                let rows: Vec<Div> = list
                    .iter()
                    .map(|u| {
                        let (one, id, name) = (u.clone(), u.id.clone(), u.name.clone());
                        let actions = h_flex()
                            .gap_2()
                            .child(Button::new(SharedString::from(format!("ign-{}", u.id))).small().ghost().label("Skip").tooltip("Stop showing updates for this app").on_click(cx.listener(move |_, _, window, cx| {
                                let mut ids = load_ignored();
                                ids.insert(id.clone());
                                save_ignored(&ids);
                                // Reversible, so no "are you sure": just offer Undo.
                                let (undo_id, app) = (id.clone(), cx.entity().downgrade());
                                window.push_notification(
                                    gpui_kit::component::notification::Notification::info(format!("{name} updates are hidden")).action(move |_, _, cx| {
                                        let (undo_id, app) = (undo_id.clone(), app.clone());
                                        Button::new("undo-ignore").small().label("Undo").on_click(cx.listener(move |note, _, window, cx| {
                                            let mut ids = load_ignored();
                                            ids.remove(&undo_id);
                                            save_ignored(&ids);
                                            let _ = app.update(cx, |_, cx| cx.notify());
                                            note.dismiss(window, cx);
                                        }))
                                    }),
                                    cx,
                                );
                                cx.notify();
                            })))
                            .child(
                                Button::new(SharedString::from(format!("upd-{}", u.id)))
                                    .small()
                                    .outline()
                                    .label("Update")
                                    .disabled(busy || testing)
                                    .on_click(cx.listener(move |this, _, window, cx| this.confirm_updates(vec![one.clone()], window, cx))),
                            );
                        self.row(IconName::Package, u.name.clone(), format!("You have {}", u.current), format!("New: {}", u.available), actions, cx)
                    })
                    .collect();
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .gap_3()
                    .child(
                        h_flex()
                            .gap_3()
                            .items_center()
                            .child(div().text_size(ui::SM).text_color(theme.muted_foreground).child(format!(
                                "{} apps have updates{}",
                                list.len(),
                                if hidden > 0 { format!(" · {hidden} skipped") } else { String::new() }
                            )))
                            .when(hidden > 0, |d| d.child(reset_button(cx)))
                            .child(
                                Button::new("upd-all")
                                    .small()
                                    .primary()
                                    .label("Update all")
                                    .disabled(busy || testing)
                                    .on_click(cx.listener(move |this, _, window, cx| this.confirm_updates(all.clone(), window, cx))),
                            )
                            .child(Button::new("upd-refresh").small().ghost().icon(Icon::new(IconName::RefreshCw)).tooltip("Check again").disabled(busy).on_click(cx.listener(|this, _, _, cx| {
                                this.check_updates();
                                cx.notify();
                            }))),
                    )
                    .child(div().id("upd-list").flex_1().min_h_0().overflow_y_scroll().child(v_flex().children(ui::list_panel(rows, cx))))
                    .into_any_element()
            }
        };
        v_flex().flex_1().min_h_0().gap_3().child(body).into_any_element()
    }
}

fn ignored_file() -> PathBuf {
    std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_default().join(r"Charon\ignored-updates.txt")
}

/// Package ids the user chose to stop seeing updates for.
fn load_ignored() -> std::collections::BTreeSet<String> {
    std::fs::read_to_string(ignored_file()).map(|s| s.lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect()).unwrap_or_default()
}

fn save_ignored(ids: &std::collections::BTreeSet<String>) {
    let f = ignored_file();
    if let Some(d) = f.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = std::fs::write(f, ids.iter().map(|i| format!("{i}\n")).collect::<String>());
}

fn reset_button(cx: &mut Context<CharonApp>) -> Button {
    Button::new("upd-unignore").small().ghost().label("Show skipped apps").on_click(cx.listener(|_, _, _, cx| {
        save_ignored(&Default::default());
        cx.notify();
    }))
}
