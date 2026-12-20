//! Install apps page: ready-made sets (Developer, Student…) and a checklist, installed by winget.

use super::*;
use charon_core::install::{self, APPS, TEMPLATES};
use gpui_kit::component::checkbox::Checkbox;
use charon_core::install::Found;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use std::collections::BTreeSet;

pub(super) struct Installer {
    /// None while winget is checking what's already installed.
    installed: Arc<Mutex<Option<Result<Vec<&'static str>, String>>>>,
    started: bool,
    picked: BTreeSet<&'static str>,
    pub(super) search: Entity<InputState>,
    /// Search results for any winget app; Some(None) while searching.
    found: Arc<Mutex<Option<Option<Result<Vec<Found>, String>>>>>,
    _sub: Subscription,
}

impl Installer {
    pub(super) fn new(window: &mut Window, cx: &mut Context<CharonApp>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search all winget apps, then press Enter"));
        let sub = cx.subscribe_in(&search, window, |this: &mut CharonApp, state, event, _, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                let q = state.read(cx).value().to_string();
                this.search_winget(q, cx);
            }
        });
        Self { installed: Default::default(), started: false, picked: BTreeSet::new(), search, found: Default::default(), _sub: sub }
    }
}

impl CharonApp {
    fn check_installed(&mut self) {
        self.installer.started = true;
        *self.installer.installed.lock().unwrap() = None;
        let (slot, shared) = (self.installer.installed.clone(), self.shared.clone());
        std::thread::spawn(move || {
            *slot.lock().unwrap() = Some(install::installed().map_err(|e| format!("{e:#}")));
            shared.lock().unwrap().dirty = true;
        });
    }

    fn search_winget(&mut self, q: String, cx: &mut Context<Self>) {
        if q.trim().is_empty() {
            *self.installer.found.lock().unwrap() = None;
            cx.notify();
            return;
        }
        *self.installer.found.lock().unwrap() = Some(None);
        let (slot, shared) = (self.installer.found.clone(), self.shared.clone());
        std::thread::spawn(move || {
            *slot.lock().unwrap() = Some(Some(install::search(&q).map_err(|e| format!("{e:#}"))));
            shared.lock().unwrap().dirty = true;
        });
        cx.notify();
    }

    fn confirm_install_found(&mut self, f: Found, window: &mut Window, cx: &mut Context<Self>) {
        let title: SharedString = format!("Install {}?", f.name).into();
        let desc: SharedString = format!("{} {}\n\nwinget downloads it from its maker and installs it quietly. By continuing you accept its license terms.", f.id, f.version).into();
        let entity = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |a, _, _| {
            let (entity, f) = (entity.clone(), f.clone());
            a.title(title.clone()).description(desc.clone()).ok_text("Install").show_cancel(true).on_ok(move |_, _, cx| {
                let f = f.clone();
                let _ = entity.update(cx, |this, cx| {
                    this.start_job(format!("Installing {}", f.name), "Couldn't install", cx, move |report, _| {
                        report(-1., format!("Installing {}…", f.name), true);
                        install::install_found(&f.id)?;
                        Ok(Done { title: "Installed".into(), body: format!("{} is installed.", f.name) })
                    });
                    this.installer.started = false;
                });
                true
            })
        });
    }

    fn save_app_list(&mut self, cx: &mut Context<Self>) {
        let home = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default().join("Documents");
        let target = cx.prompt_for_new_path(&home, Some("my-apps.json"));
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(p))) = target.await {
                let _ = this.update(cx, |this, cx| {
                    this.start_job("Saving your app list".into(), "Couldn't save the list", cx, move |report, _| {
                        report(-1., "Asking winget which apps are installed…".into(), true);
                        let n = install::save_list(&p)?;
                        Ok(Done { title: "App list saved".into(), body: format!("{n} apps saved to {}.\n\nOn the new PC, open Install apps and press Install from a list.", p.display()) })
                    });
                });
            }
        })
        .detach();
    }

    fn pick_app_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Open".into()) });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(p))) = paths.await {
                if let Some(p) = p.into_iter().next() {
                    let _ = this.update_in(cx, |app, window, cx| match install::read_list(&p) {
                        Ok(ids) if !ids.is_empty() => app.confirm_install_list(ids, window, cx),
                        Ok(_) => alert(window, cx, "No apps in that list", "It has no apps winget can install."),
                        Err(e) => alert(window, cx, "Can't use that file", format!("{e:#}")),
                    });
                }
            }
        })
        .detach();
    }

    fn confirm_install_list(&mut self, ids: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let title: SharedString = format!("Install {} apps from the list?", ids.len()).into();
        let desc: SharedString = format!("{}\n\nwinget installs each one quietly; apps you already have are skipped by winget. By continuing you accept each app's license terms.", ids.join(", ")).into();
        let entity = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |a, _, _| {
            let (entity, ids) = (entity.clone(), ids.clone());
            a.title(title.clone()).description(desc.clone()).ok_text("Install all").show_cancel(true).on_ok(move |_, _, cx| {
                let ids = ids.clone();
                let _ = entity.update(cx, |this, cx| {
                    this.start_job(format!("Installing {} apps", ids.len()), "Couldn't install", cx, move |report, cancel| {
                        let (mut ok, mut failed) = (0, Vec::new());
                        for (i, id) in ids.iter().enumerate() {
                            if cancel.load(Ordering::Relaxed) {
                                break;
                            }
                            report(i as f32 * 100. / ids.len() as f32, format!("Installing {id} ({} of {})…", i + 1, ids.len()), true);
                            match install::install_found(id) {
                                Ok(()) => ok += 1,
                                Err(e) => failed.push(format!("{e:#}")),
                            }
                        }
                        let mut body = format!("{ok} installed.");
                        if !failed.is_empty() {
                            body.push_str(&format!("\n\n{} didn't install (some may already be installed):\n{}", failed.len(), failed.join("\n")));
                        }
                        Ok(Done { title: "Apps installed".into(), body })
                    });
                    this.installer.started = false;
                });
                true
            })
        });
    }

    fn confirm_install(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ids: Vec<&'static str> = self.installer.picked.iter().copied().collect();
        let names = ids.iter().filter_map(|id| APPS.iter().find(|a| a.0 == *id)).map(|a| a.1).collect::<Vec<_>>().join(", ");
        let title: SharedString = format!("Install {} apps?", ids.len()).into();
        let desc: SharedString = format!("{names}\n\nwinget downloads each one from its maker and installs it quietly, one after another. By continuing you accept each app's license terms.").into();
        let entity = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |a, _, _| {
            let (entity, ids) = (entity.clone(), ids.clone());
            a.title(title.clone()).description(desc.clone()).ok_text("Install").show_cancel(true).on_ok(move |_, _, cx| {
                let ids = ids.clone();
                let _ = entity.update(cx, |this, cx| {
                    this.start_job(format!("Installing {} apps", ids.len()), "Couldn't install", cx, move |report, cancel| {
                        let (mut ok, mut failed) = (0, Vec::new());
                        for (i, id) in ids.iter().enumerate() {
                            if cancel.load(Ordering::Relaxed) {
                                break;
                            }
                            let name = APPS.iter().find(|a| a.0 == *id).map_or(*id, |a| a.1);
                            report(i as f32 * 100. / ids.len() as f32, format!("Installing {name} ({} of {})…", i + 1, ids.len()), true);
                            match install::install(id) {
                                Ok(()) => ok += 1,
                                Err(e) => failed.push(format!("{e:#}")),
                            }
                        }
                        let mut body = format!("{ok} installed.");
                        if !failed.is_empty() {
                            body.push_str(&format!("\n\n{} didn't install:\n{}", failed.len(), failed.join("\n")));
                        }
                        Ok(Done { title: "Apps installed".into(), body })
                    });
                    this.installer.picked.clear();
                    this.installer.started = false; // check again after the job
                });
                true
            })
        });
    }

    pub(super) fn install_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if !self.installer.started && !self.busy() {
            self.check_installed();
        }
        let theme = cx.theme().clone();
        let (busy, testing) = (self.busy(), test_root().is_some());
        let installed: Vec<&str> = match self.installer.installed.lock().unwrap().clone() {
            Some(Ok(v)) => v,
            Some(Err(e)) => return div().text_sm().text_color(theme.danger).child(e).into_any_element(),
            None => Vec::new(),
        };
        let checking = self.installer.installed.lock().unwrap().is_none();

        let templates = h_flex().gap_2().flex_wrap().children(TEMPLATES.iter().enumerate().map(|(i, (name, about, ids))| {
            let missing: Vec<&'static str> = ids.iter().copied().filter(|id| !installed.contains(id)).collect();
            let all_picked = !missing.is_empty() && missing.iter().all(|id| self.installer.picked.contains(id));
            Button::new(SharedString::from(format!("tpl-{i}")))
                .small()
                .outline()
                .selected(all_picked)
                .label(*name)
                .tooltip(format!("{about}. Ticks {} apps you don't have yet.", missing.len()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    // Clicking a set again unticks it.
                    if all_picked {
                        missing.iter().for_each(|id| { this.installer.picked.remove(id); });
                    } else {
                        this.installer.picked.extend(missing.iter().copied());
                    }
                    cx.notify();
                }))
        }));

        let mut groups: Vec<&str> = Vec::new();
        APPS.iter().for_each(|a| if !groups.contains(&a.2) { groups.push(a.2) });
        let cards = groups.into_iter().map(|g| {
            let rows = APPS.iter().enumerate().filter(|(_, a)| a.2 == g).map(|(i, &(id, name, _))| {
                let have = installed.contains(&id);
                h_flex()
                    .gap_3()
                    .items_center()
                    .h(px(28.))
                    .child(
                        Checkbox::new(SharedString::from(format!("app-{i}")))
                            .checked(have || self.installer.picked.contains(id))
                            .disabled(have)
                            .on_click(cx.listener(move |this, on: &bool, _, cx| {
                                if *on { this.installer.picked.insert(id); } else { this.installer.picked.remove(id); }
                                cx.notify();
                            })),
                    )
                    .child(div().flex_1().text_sm().child(name))
                    .when(have, |d| d.child(div().text_xs().text_color(theme.muted_foreground).child("Installed")))
            });
            v_flex()
                .gap_1()
                .p_4()
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.border)
                .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(theme.muted_foreground).child(g.to_uppercase()))
                .children(rows)
        });

        let found = self.installer.found.lock().unwrap().clone();
        let results: Option<AnyElement> = found.map(|f| match f {
            None => v_flex().gap_2().child(Progress::new("search-wait").loading(true)).child(div().text_sm().text_color(theme.muted_foreground).child("Searching winget…")).into_any_element(),
            Some(Err(e)) => div().text_sm().text_color(theme.danger).child(e).into_any_element(),
            Some(Ok(list)) if list.is_empty() => empty_state(IconName::Search, "No apps found", "winget has nothing by that name. Try a shorter or different name.", None, cx),
            Some(Ok(list)) => v_flex()
                .gap_1()
                .p_4()
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.border)
                .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(theme.muted_foreground).child(format!("{} FOUND", list.len())))
                .children(list.into_iter().take(30).enumerate().map(|(i, f)| {
                    let one = f.clone();
                    h_flex()
                        .gap_3()
                        .items_center()
                        .py_1()
                        .child(v_flex().flex_1().min_w_0().child(div().text_sm().truncate().child(f.name.clone())).child(div().text_xs().text_color(theme.muted_foreground).child(format!("{}  ·  {}", f.id, f.version))))
                        .child(Button::new(SharedString::from(format!("found-{i}"))).small().outline().label("Install").disabled(busy || testing).on_click(cx.listener(move |this, _, window, cx| this.confirm_install_found(one.clone(), window, cx))))
                }))
                .into_any_element(),
        });

        let n = self.installer.picked.len();
        v_flex()
            .flex_1()
            .min_h_0()
            .gap_3()
            .child(div().text_sm().text_color(theme.muted_foreground).child("Start with a set, or tick apps one by one. Each comes straight from its maker through winget."))
            .child(div().w(px(420.)).child(Input::new(&self.installer.search).prefix(Icon::new(IconName::Search).small()).cleanable(true)))
            .child(templates)
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(Button::new("install-go").small().primary().icon(Icon::new(IconName::Download)).label(if n == 0 { "Install".to_string() } else { format!("Install {n} apps") }).disabled(n == 0 || busy || testing).on_click(cx.listener(|this, _, window, cx| this.confirm_install(window, cx))))
                    .when(n > 0, |d| d.child(Button::new("install-clear").small().ghost().label("Clear").on_click(cx.listener(|this, _, _, cx| {
                        this.installer.picked.clear();
                        cx.notify();
                    }))))
                    .child(Button::new("list-save").small().ghost().icon(Icon::new(IconName::Save)).label("Save my app list").tooltip("Save every installed app to a file, for a new PC").disabled(busy).on_click(cx.listener(|this, _, _, cx| this.save_app_list(cx))))
                    .child(Button::new("list-load").small().ghost().icon(Icon::new(IconName::FolderOpen)).label("Install from a list").disabled(busy || testing).on_click(cx.listener(|this, _, window, cx| this.pick_app_list(window, cx))))
                    .when(checking, |d| d.child(div().text_xs().text_color(theme.muted_foreground).child("Checking what's already installed…")))
                    .when(testing, |d| d.child(div().text_xs().text_color(theme.muted_foreground).child("Installing is off in test mode."))),
            )
            .child(div().id("install-list").flex_1().min_h_0().overflow_y_scroll().child(v_flex().gap_3().pb_4().children(results).children(cards)))
            .into_any_element()
    }
}
