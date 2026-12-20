//! Install apps page: ready-made sets (Developer, Student…) and a checklist, installed by winget.

use super::*;
use charon_core::install::{self, APPS, TEMPLATES};
use gpui_kit::component::checkbox::Checkbox;
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct Installer {
    /// None while winget is checking what's already installed.
    installed: Arc<Mutex<Option<Result<Vec<&'static str>, String>>>>,
    started: bool,
    picked: BTreeSet<&'static str>,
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

        let n = self.installer.picked.len();
        v_flex()
            .flex_1()
            .min_h_0()
            .gap_3()
            .child(div().text_sm().text_color(theme.muted_foreground).child("Start with a set, or tick apps one by one. Each comes straight from its maker through winget."))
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
                    .when(checking, |d| d.child(div().text_xs().text_color(theme.muted_foreground).child("Checking what's already installed…")))
                    .when(testing, |d| d.child(div().text_xs().text_color(theme.muted_foreground).child("Installing is off in test mode."))),
            )
            .child(div().id("install-list").flex_1().min_h_0().overflow_y_scroll().child(v_flex().gap_3().pb_4().children(cards)))
            .into_any_element()
    }
}
