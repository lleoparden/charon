//! Startup page: programs that start with Windows, switched on/off like Task Manager.

use super::*;
use charon_core::startup::{self, Sources, StartupItem};
use gpui_kit::component::switch::Switch;

#[derive(Default)]
pub(super) struct Startup {
    items: Vec<StartupItem>,
    loaded: bool,
    error: Option<String>,
}

impl CharonApp {
    fn load_startup(&mut self) {
        let all = startup::list(&Sources::system());
        // In test mode only the dummy entries, so tests never touch real startup programs.
        self.startup.items = if test_root().is_some() { all.into_iter().filter(|i| i.name.starts_with("Charon Dummy")).collect() } else { all };
        self.startup.loaded = true;
    }

    fn toggle_startup(&mut self, item: StartupItem, on: bool, cx: &mut Context<Self>) {
        self.startup.error = startup::set_enabled(&item, on).err().map(|e| format!("{e:#}"));
        self.load_startup();
        cx.notify();
    }

    pub(super) fn startup_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if !self.startup.loaded {
            self.load_startup();
        }
        let theme = cx.theme().clone();
        let on = self.startup.items.iter().filter(|i| i.enabled).count();
        let rows: Vec<AnyElement> = self
            .startup
            .items
            .iter()
            .enumerate()
            .map(|(i, it)| {
                let locked = it.machine_wide && !self.admin;
                let item = it.clone();
                h_flex()
                    .w_full()
                    .gap_3()
                    .items_center()
                    .px_4()
                    .py_3()
                    .rounded(theme.radius_lg)
                    .border_1()
                    .border_color(theme.border)
                    .child(Icon::new(IconName::Rocket).text_color(theme.muted_foreground))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_sm().font_weight(FontWeight::MEDIUM).truncate().child(it.name.clone()))
                            .child(div().text_xs().text_color(theme.muted_foreground).truncate().child(format!("{}  ·  {}", it.source, it.command))),
                    )
                    .child(div().text_xs().text_color(theme.muted_foreground).child(if locked { "needs admin" } else if it.enabled { "On" } else { "Off" }))
                    .child(
                        Switch::new(SharedString::from(format!("su-{i}-{}", it.name)))
                            .checked(it.enabled)
                            .disabled(locked)
                            .on_change(cx.listener(move |this, v: &bool, _, cx| this.toggle_startup(item.clone(), *v, cx))),
                    )
                    .into_any_element()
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
                    .child(div().text_sm().text_color(theme.muted_foreground).child(format!("{on} of {} start with Windows. Turning one off doesn't uninstall it; you can turn it back on any time.", self.startup.items.len())))
                    .child(Button::new("su-refresh").small().ghost().icon(Icon::new(IconName::RefreshCw)).tooltip("Refresh").on_click(cx.listener(|this, _, _, cx| {
                        this.load_startup();
                        cx.notify();
                    }))),
            )
            .children(self.startup.error.clone().map(|e| div().text_sm().text_color(theme.danger).child(e)))
            .child(if rows.is_empty() {
                div().py_6().text_color(theme.muted_foreground).child("Nothing starts with Windows.").into_any_element()
            } else {
                div().id("startup-list").flex_1().min_h_0().overflow_y_scroll().child(v_flex().gap_2().pb_4().children(rows)).into_any_element()
            })
            .into_any_element()
    }
}
