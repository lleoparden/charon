//! Startup page: programs that start with Windows, switched on/off like Task Manager.

use super::*;
use charon_core::startup::{self, Sources, StartupItem};
use gpui_kit::component::switch::Switch;

#[derive(Default)]
pub(super) struct Startup {
    items: Vec<StartupItem>,
    loaded: bool,
    error: Option<String>,
    /// Task Scheduler logon tasks; None while PowerShell lists them.
    tasks: Arc<Mutex<Option<Result<Vec<startup::LogonTask>, String>>>>,
}

fn task_list() -> Result<Vec<startup::LogonTask>, String> {
    let all = startup::logon_tasks().map_err(|e| format!("{e:#}"))?;
    Ok(if test_root().is_some() { all.into_iter().filter(|t| t.name.starts_with("Charon Dummy")).collect() } else { all })
}

impl CharonApp {
    fn load_startup(&mut self) {
        let all = startup::list(&Sources::system());
        // In test mode only the dummy entries, so tests never touch real startup programs.
        self.startup.items = if test_root().is_some() { all.into_iter().filter(|i| i.name.starts_with("Charon Dummy")).collect() } else { all };
        self.startup.loaded = true;
        self.reload_tasks(None);
    }

    /// Lists logon tasks on a worker thread, optionally switching one first.
    fn reload_tasks(&mut self, change: Option<(startup::LogonTask, bool)>) {
        let (slot, shared) = (self.startup.tasks.clone(), self.shared.clone());
        if change.is_none() {
            *slot.lock().unwrap() = None;
        }
        std::thread::spawn(move || {
            let err = change.and_then(|(t, on)| startup::set_task_enabled(&t, on).err().map(|e| format!("{e:#}")));
            let list = match (task_list(), err) {
                (_, Some(e)) => Err(e),
                (l, None) => l,
            };
            *slot.lock().unwrap() = Some(list);
            shared.lock().unwrap().dirty = true;
        });
    }

    fn tasks_section(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let q = self.file_query.lock().unwrap().clone();
        let theme = cx.theme().clone();
        let state = self.startup.tasks.lock().unwrap().clone();
        let body: Vec<AnyElement> = match state {
            None => vec![div().text_xs().text_color(theme.muted_foreground).child("Reading Task Scheduler…").into_any_element()],
            Some(Err(e)) => vec![div().text_sm().text_color(theme.danger).child(e).into_any_element()],
            Some(Ok(tasks)) if tasks.is_empty() => vec![div().text_xs().text_color(theme.muted_foreground).child("None.").into_any_element()],
            Some(Ok(tasks)) => tasks
                .into_iter()
                .filter(|t| q.is_empty() || t.name.to_lowercase().contains(&q) || t.command.to_lowercase().contains(&q))
                .enumerate()
                .map(|(i, t)| {
                    let task = t.clone();
                    h_flex()
                        .w_full()
                        .gap_3()
                        .items_center()
                        .px_4()
                        .py_3()
                        .rounded(theme.radius_lg)
                        .border_1()
                        .border_color(theme.border)
                        .child(Icon::new(IconName::Clock).text_color(theme.muted_foreground))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(div().text_sm().font_weight(FontWeight::MEDIUM).truncate().child(t.name.clone()))
                                .child(div().text_xs().text_color(theme.muted_foreground).truncate().child(format!("Task Scheduler {}  ·  {}", t.path, t.command))),
                        )
                        .child(div().text_xs().text_color(theme.muted_foreground).child(if t.enabled { "On" } else { "Off" }))
                        .child(Switch::new(SharedString::from(format!("task-{i}-{}", t.name))).checked(t.enabled).on_change(cx.listener(move |this, v: &bool, _, cx| {
                            this.reload_tasks(Some((task.clone(), *v)));
                            cx.notify();
                        })))
                        .into_any_element()
                })
                .collect(),
        };
        v_flex()
            .gap_2()
            .child(div().pt_2().text_xs().font_weight(FontWeight::MEDIUM).text_color(theme.muted_foreground).child("ALSO STARTS WITH WINDOWS (TASK SCHEDULER)"))
            .children(body)
            .into_any_element()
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
        let tasks = self.tasks_section(cx);
        let q = self.file_query.lock().unwrap().clone();
        let on = self.startup.items.iter().filter(|i| i.enabled).count();
        let rows: Vec<AnyElement> = self
            .startup
            .items
            .iter()
            .filter(|it| q.is_empty() || it.name.to_lowercase().contains(&q) || it.command.to_lowercase().contains(&q))
            .enumerate()
            .map(|(i, it)| {
                let locked = it.machine_wide && !self.admin;
                let item = it.clone();
                let menu_exe = charon_core::uninstall::split_command(&it.command).map(|(exe, _)| PathBuf::from(exe)).filter(|p| p.exists());
                let row = h_flex()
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
                    .children(
                        charon_core::uninstall::split_command(&it.command).map(|(exe, _)| PathBuf::from(exe)).filter(|p| p.exists()).map(|exe| {
                            Button::new(SharedString::from(format!("su-open-{i}"))).small().ghost().icon(Icon::new(IconName::FolderOpen)).tooltip("Show in Explorer").on_click(move |_, _, _| analyzer_page::show_in_explorer(&exe))
                        }),
                    )
                    .child(div().text_xs().text_color(theme.muted_foreground).child(if locked { "needs admin" } else if it.enabled { "On" } else { "Off" }))
                    .child(
                        Switch::new(SharedString::from(format!("su-{i}-{}", it.name)))
                            .checked(it.enabled)
                            .disabled(locked)
                            .on_change(cx.listener(move |this, v: &bool, _, cx| this.toggle_startup(item.clone(), *v, cx))),
                    )
                    ;
                match menu_exe {
                    Some(p) => path_menu(row, p),
                    None => row.into_any_element(),
                }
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
            .child(div().w(px(320.)).child(gpui_kit::component::input::Input::new(&self.file_filter).prefix(Icon::new(IconName::Search).small()).cleanable(true)))
            .child(
                div().id("startup-list").flex_1().min_h_0().overflow_y_scroll().child(
                    v_flex()
                        .gap_2()
                        .pb_4()
                        .when(rows.is_empty(), |d| {
                            d.child(if q.is_empty() {
                                empty_state(IconName::Rocket, "Nothing starts with Windows", "No programs are in the Run list or the Startup folders. Windows starts as fast as it can.", None, cx)
                            } else {
                                empty_state(IconName::Search, "No matches", format!("Nothing that starts with Windows has \"{q}\" in its name or command."), None, cx)
                            })
                        })
                        .children(rows)
                        .child(tasks),
                ),
            )
            .into_any_element()
    }
}
