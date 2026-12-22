//! Uninstaller page: installed apps, run their uninstaller, review and remove leftovers.

use super::*;
use charon_core::appx::{self, StoreApp};
use charon_core::uninstall::{self, InstalledApp, Leftover, LeftoverKind, Roots};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};

pub(super) struct Review {
    title: String,
    items: Vec<(Leftover, bool)>,
    /// Leftovers of a program that is still installed (no uninstall ran or it was cancelled).
    still_installed: bool,
}

pub(super) struct Uninstaller {
    apps: Vec<InstalledApp>,
    loaded: bool,
    pub(super) search: Entity<InputState>,
    query: String,
    review: Option<Review>,
    /// A worker thread drops its finished review here; the ticker picks it up.
    incoming: Arc<Mutex<Option<Review>>>,
    _sub: Subscription,
    tab: UTab,
    sort: Sort,
    /// Store apps; None while PowerShell lists them.
    store: Arc<Mutex<Option<Result<Vec<StoreApp>, String>>>>,
    store_started: bool,
    /// Programs ticked for a batch uninstall (by registry key).
    selected: std::collections::HashSet<String>,
    /// Install-folder sizes measured for programs that don't report one (by registry key).
    measured: Arc<Mutex<HashMap<String, u64>>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum UTab {
    Programs,
    Store,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Sort {
    Name,
    Size,
    Newest,
}

impl Uninstaller {
    pub(super) fn new(window: &mut Window, cx: &mut Context<CharonApp>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search installed apps"));
        let sub = cx.subscribe_in(&search, window, |this: &mut CharonApp, state, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                this.uninstaller.query = state.read(cx).value().to_string();
                cx.notify();
            }
        });
        Self {
            apps: Vec::new(),
            loaded: false,
            search,
            query: String::new(),
            review: None,
            incoming: Default::default(),
            _sub: sub,
            tab: UTab::Programs,
            sort: Sort::Name,
            store: Default::default(),
            store_started: false,
            selected: Default::default(),
            measured: Default::default(),
        }
    }
}

fn nice_date(d: &str) -> String {
    if d.len() == 8 && d.chars().all(|c| c.is_ascii_digit()) { format!("{}-{}-{}", &d[..4], &d[4..6], &d[6..]) } else { d.to_string() }
}

/// Installed apps; in test mode only the dummy ones, so tests can never uninstall real programs.
fn installed() -> Vec<InstalledApp> {
    let all = uninstall::list_installed(&uninstall::uninstall_roots());
    if test_root().is_some() { all.into_iter().filter(|a| a.name.starts_with("Charon Dummy")).collect() } else { all }
}

fn scan_review(app: InstalledApp, include_entry: bool) -> Review {
    let others = installed();
    let still_installed = app.key.exists();
    let items = uninstall::find_leftovers(&app, &Roots::system(), include_entry, &others).into_iter().map(|l| (l, !still_installed)).collect();
    Review { title: app.name.clone(), items, still_installed }
}

impl CharonApp {
    pub(super) fn load_apps(&mut self) {
        self.uninstaller.apps = installed();
        self.uninstaller.loaded = true;
        // Many programs don't report a size: measure their install folder instead.
        let todo: Vec<(String, PathBuf)> = {
            let m = self.uninstaller.measured.lock().unwrap();
            self.uninstaller.apps.iter().filter(|a| a.size == 0 && !m.contains_key(&a.key.display())).filter_map(|a| a.location.clone().filter(|l| l.is_dir()).map(|l| (a.key.display(), l))).collect()
        };
        if !todo.is_empty() {
            let (m, shared) = (self.uninstaller.measured.clone(), self.shared.clone());
            std::thread::spawn(move || {
                for (key, dir) in todo {
                    let b = tree_stats_lossy(&dir).bytes;
                    m.lock().unwrap().insert(key, b);
                    shared.lock().unwrap().dirty = true;
                }
            });
        }
    }

    /// Called by the ticker. Returns true if a repaint is needed.
    pub(super) fn poll_review(&mut self) -> bool {
        let r = self.uninstaller.incoming.lock().unwrap().take();
        if let Some(r) = r {
            self.uninstaller.review = Some(r);
            self.load_apps();
            return true;
        }
        false
    }

    fn confirm_uninstall(&mut self, app: InstalledApp, window: &mut Window, cx: &mut Context<Self>) {
        let title: SharedString = format!("Uninstall {}?", app.name).into();
        let desc: SharedString = format!(
            "Charon will start {}'s own uninstaller. Follow its steps. When it's done, Charon looks for leftover files, folders and registry entries, and shows them to you before removing anything.",
            app.name
        )
        .into();
        let entity = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |a, _, _| {
            let (entity, app) = (entity.clone(), app.clone());
            a.title(title.clone()).description(desc.clone()).ok_text("Uninstall").show_cancel(true).on_ok(move |_, _, cx| {
                let app = app.clone();
                let _ = entity.update(cx, |this, cx| this.start_uninstall(vec![app], cx));
                true
            })
        });
    }

    /// Runs each program's uninstaller in turn, then shows all leftovers in one review.
    /// Cancel stops waiting for the current one and starts no more.
    fn start_uninstall(&mut self, apps: Vec<InstalledApp>, cx: &mut Context<Self>) {
        let (incoming, store) = (self.uninstaller.incoming.clone(), self.store.clone());
        let title = if apps.len() == 1 { format!("Uninstalling {}", apps[0].name) } else { format!("Uninstalling {} programs", apps.len()) };
        self.start_job(title, "Couldn't uninstall it", cx, move |report, cancel| {
            let mut done: Vec<InstalledApp> = Vec::new();
            for (i, app) in apps.iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                let step = if apps.len() > 1 { format!(" ({} of {})", i + 1, apps.len()) } else { String::new() };
                report(-1., format!("Waiting for {}'s uninstaller…{step}", app.name), true);
                let mut child = match uninstall::run_uninstaller(app) {
                    Ok(c) => c,
                    Err(e) if apps.len() > 1 => {
                        report(-1., format!("{e:#}"), true);
                        continue;
                    }
                    Err(e) => return Err(e),
                };
                // Many uninstallers relaunch themselves and exit at once, so also wait
                // (up to 30 minutes) for the program's entry to disappear.
                let start = std::time::Instant::now();
                let mut exited = false;
                while start.elapsed().as_secs() < 1800 && !cancel.load(Ordering::Relaxed) {
                    if !exited {
                        exited = child.try_wait().ok().flatten().is_some();
                    }
                    if exited && !app.key.exists() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(500));
                    let text = if exited { format!("Waiting for {} to finish uninstalling…{step} (press Cancel if you closed it)", app.name) } else { format!("Waiting for {}'s uninstaller…{step}", app.name) };
                    report(-1., text, true);
                }
                done.push(app.clone());
            }
            report(100., "Looking for leftovers…".into(), false);
            let mut items = Vec::new();
            let mut still: Vec<String> = Vec::new();
            for app in &done {
                let r = scan_review(app.clone(), true);
                if r.still_installed {
                    still.push(app.name.clone());
                }
                items.extend(r.items);
                // A program Charon had moved: its files are on the other drive.
                if let Some(dir) = app.location.as_deref().filter(|_| !r.still_installed).and_then(|l| charon_core::mover::after_uninstall(&store, l)) {
                    items.push((Leftover { kind: LeftoverKind::Folder, bytes: tree_stats_lossy(&dir).bytes, path: dir.display().to_string(), reg: None, reason: "Where Charon had moved it".into() }, true));
                }
            }
            let n = items.len();
            let names = done.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ");
            let title = if done.len() == 1 { done[0].name.clone() } else { format!("{} programs", done.len()) };
            *incoming.lock().unwrap() = Some(Review { title, items, still_installed: !still.is_empty() });
            let body = match (still.is_empty(), n) {
                (false, _) => format!("{} still seem to be installed (an uninstaller may have been cancelled). Review what Charon found before removing anything.", still.join(", ")),
                (true, 0) => format!("{names}: gone, and nothing left behind."),
                (true, n) => format!("{names}: gone. Charon found {n} leftovers. Review them, then press Remove selected."),
            };
            Ok(Done { title: "Uninstall finished".into(), body })
        });
    }

    fn confirm_uninstall_many(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let apps: Vec<InstalledApp> = self.uninstaller.apps.iter().filter(|a| self.uninstaller.selected.contains(&a.key.display())).cloned().collect();
        if apps.is_empty() {
            return;
        }
        let title: SharedString = format!("Uninstall {} programs?", apps.len()).into();
        let desc: SharedString = format!(
            "{}\n\nCharon starts each program's own uninstaller, one after another. Follow their steps. Then it shows everything they left behind in one list.",
            apps.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ")
        )
        .into();
        let entity = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |a, _, _| {
            let (entity, apps) = (entity.clone(), apps.clone());
            a.title(title.clone()).description(desc.clone()).ok_text("Uninstall all").show_cancel(true).on_ok(move |_, _, cx| {
                let apps = apps.clone();
                let _ = entity.update(cx, |this, cx| {
                    this.uninstaller.selected.clear();
                    this.start_uninstall(apps, cx)
                });
                true
            })
        });
    }

    fn start_leftover_scan(&mut self, app: InstalledApp, cx: &mut Context<Self>) {
        let incoming = self.uninstaller.incoming.clone();
        let title = format!("Looking for {}'s files", app.name);
        self.start_job(title, "Couldn't scan", cx, move |report, _| {
            report(50., "Looking in Program Files, AppData, the Start menu and the registry…".into(), false);
            let review = scan_review(app.clone(), true);
            let n = review.items.len();
            *incoming.lock().unwrap() = Some(review);
            Ok(Done {
                title: format!("Found {n} items"),
                body: format!("These belong to {}, which is still installed. Removing them is for programs whose uninstaller is broken or missing: it will stop {} from working.", app.name, app.name),
            })
        });
    }

    fn confirm_remove(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = &self.uninstaller.review else { return };
        let chosen: Vec<Leftover> = r.items.iter().filter(|(_, on)| *on).map(|(l, _)| l.clone()).collect();
        if chosen.is_empty() {
            return;
        }
        let bytes: u64 = chosen.iter().map(|l| l.bytes).sum();
        let keys = chosen.iter().filter(|l| l.kind == LeftoverKind::RegistryKey).count();
        let title: SharedString = format!("Remove {} items?", chosen.len()).into();
        let desc: SharedString = format!(
            "Files and folders ({}) go to the Recycle Bin, so you can restore them. {} registry keys are saved to a .reg backup first (double-click it to restore).",
            fmt_size(bytes),
            keys
        )
        .into();
        let entity = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |a, _, _| {
            let (entity, chosen) = (entity.clone(), chosen.clone());
            a.title(title.clone()).description(desc.clone()).ok_text("Remove").show_cancel(true).on_ok(move |_, _, cx| {
                let chosen = chosen.clone();
                let _ = entity.update(cx, |this, cx| this.start_remove(chosen, cx));
                true
            })
        });
    }

    fn start_remove(&mut self, chosen: Vec<Leftover>, cx: &mut Context<Self>) {
        self.uninstaller.review = None;
        self.start_job(format!("Removing {} leftovers", chosen.len()), "Couldn't remove them", cx, move |report, _| {
            report(50., "Moving to the Recycle Bin and backing up registry keys…".into(), false);
            let rep = uninstall::remove_leftovers(&chosen, &uninstall::backup_dir());
            let mut body = format!("Removed {} items. {} went to the Recycle Bin: empty it to get the space back.", rep.removed, fmt_size(rep.freed));
            if !rep.backups.is_empty() {
                body.push_str(&format!("\n\nRegistry backups are in {}.", uninstall::backup_dir().display()));
            }
            if !rep.errors.is_empty() {
                body.push_str("\n\nSome items were skipped:\n");
                body.push_str(&rep.errors.join("\n"));
            }
            Ok(Done { title: "Leftovers removed".into(), body })
        });
    }

    pub(super) fn uninstall_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if !self.uninstaller.loaded {
            self.load_apps();
        }
        if self.uninstaller.review.is_some() {
            return self.review_view(cx);
        }
        let theme = cx.theme().clone();
        let busy = self.busy();
        let needs_admin = !self.admin;
        let tab = self.uninstaller.tab;
        let tab_button = |id: &'static str, label: &'static str, t: UTab, cx: &mut Context<Self>| {
            let b = Button::new(id).small().label(label);
            let b = if tab == t { b.primary() } else { b.ghost() };
            b.on_click(cx.listener(move |this, _, _, cx| {
                this.uninstaller.tab = t;
                cx.notify();
            }))
        };
        let tabs = h_flex().gap_1().child(tab_button("ut-programs", "Programs", UTab::Programs, cx)).child(tab_button("ut-store", "Store apps", UTab::Store, cx));
        if tab == UTab::Store {
            let search = div().w(px(320.)).child(Input::new(&self.uninstaller.search).prefix(Icon::new(IconName::Search).small()).cleanable(true));
            return v_flex().flex_1().min_h_0().gap_3().child(tabs).child(search).child(self.store_view(cx)).into_any_element();
        }
        let q = self.uninstaller.query.to_lowercase();
        let mut apps: Vec<InstalledApp> =
            self.uninstaller.apps.iter().filter(|a| q.is_empty() || a.name.to_lowercase().contains(&q) || a.publisher.to_lowercase().contains(&q)).cloned().collect();
        {
            let m = self.uninstaller.measured.lock().unwrap();
            for a in apps.iter_mut().filter(|a| a.size == 0) {
                a.size = m.get(&a.key.display()).copied().unwrap_or(0);
            }
        }
        match self.uninstaller.sort {
            Sort::Name => {}
            Sort::Size => apps.sort_by(|a, b| b.size.cmp(&a.size)),
            Sort::Newest => apps.sort_by(|a, b| b.install_date.cmp(&a.install_date)),
        }
        let sort = self.uninstaller.sort;
        let sort_button = |id: &'static str, label: &'static str, s: Sort, cx: &mut Context<Self>| {
            let b = Button::new(id).xsmall().label(label);
            let b = if sort == s { b.outline().selected(true) } else { b.ghost() };
            b.on_click(cx.listener(move |this, _, _, cx| {
                this.uninstaller.sort = s;
                cx.notify();
            }))
        };
        let sorts = h_flex()
            .gap_1()
            .items_center()
            .child(div().text_xs().text_color(theme.muted_foreground).child("Sort"))
            .child(sort_button("us-name", "Name", Sort::Name, cx))
            .child(sort_button("us-size", "Size", Sort::Size, cx))
            .child(sort_button("us-new", "Newest", Sort::Newest, cx));
        let count = apps.len();
        let rows: Vec<Div> = apps
            .into_iter()
            .map(|app| {
                let mut sub = vec![];
                if !app.publisher.is_empty() {
                    sub.push(app.publisher.clone());
                }
                if !app.version.is_empty() {
                    sub.push(format!("v{}", app.version));
                }
                if !app.install_date.is_empty() {
                    sub.push(format!("installed {}", nice_date(&app.install_date)));
                }
                let size = if app.size > 0 { fmt_size(app.size) } else { String::new() };
                let id = app.key.display();
                let (a1, a2) = (app.clone(), app.clone());
                let folder = app.location.clone().filter(|l| l.is_dir());
                let actions = h_flex()
                    .gap_2()
                    .children(folder.map(|f| {
                        Button::new(SharedString::from(format!("open-{id}"))).small().ghost().icon(Icon::new(IconName::FolderOpen)).tooltip("Open the install folder").on_click(move |_, _, _| {
                            let _ = charon_core::tool("explorer.exe").arg(&f).spawn();
                        })
                    }))
                    .child(
                        Button::new(SharedString::from(format!("left-{id}")))
                            .small()
                            .ghost()
                            .label("Leftovers")
                            .tooltip("Find this program's files without uninstalling it (for broken uninstallers)")
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| this.start_leftover_scan(a1.clone(), cx))),
                    )
                    .child(
                        Button::new(SharedString::from(format!("un-{id}")))
                            .small()
                            .primary()
                            .label("Uninstall")
                            .icon(Icon::new(IconName::Trash))
                            .disabled(busy || needs_admin)
                            .on_click(cx.listener(move |this, _, window, cx| this.confirm_uninstall(a2.clone(), window, cx))),
                    );
                let ticked = self.uninstaller.selected.contains(&id);
                let key = id.clone();
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(Checkbox::new(SharedString::from(format!("sel-{id}"))).checked(ticked).disabled(busy).on_change(cx.listener(move |this, v: &bool, _, cx| {
                        if *v {
                            this.uninstaller.selected.insert(key.clone());
                        } else {
                            this.uninstaller.selected.remove(&key);
                        }
                        cx.notify();
                    })))
                    .child({
                        let row = self.row(IconName::Package, app.name.clone(), sub.join("  ·  "), size, actions, cx).flex_1().min_w_0();
                        match app.location.clone().filter(|l| l.is_dir()) {
                            Some(p) => div().flex_1().min_w_0().child(path_menu(row, p)).into_any_element(),
                            None => row.into_any_element(),
                        }
                    })
            })
            .collect();
        let picked = self.uninstaller.selected.len();
        v_flex()
            .flex_1()
            .min_h_0()
            .gap_3()
            .child(tabs)
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(div().w(px(320.)).child(Input::new(&self.uninstaller.search).prefix(Icon::new(IconName::Search).small()).cleanable(true)))
                    .child(div().text_sm().text_color(theme.muted_foreground).child(if count == 1 { "1 app".to_string() } else { format!("{count} apps") }))
                    .when(picked > 0, |d| {
                        d.child(
                            Button::new("un-many")
                                .small()
                                .primary()
                                .icon(Icon::new(IconName::Trash))
                                .label(format!("Uninstall {picked} selected"))
                                .disabled(busy || needs_admin)
                                .on_click(cx.listener(|this, _, window, cx| this.confirm_uninstall_many(window, cx))),
                        )
                    })
                    .child(div().flex_1())
                    .child(sorts),
            )
            .child(div().id("app-list").flex_1().min_h_0().overflow_y_scroll().child(v_flex().gap_2().pb_4().when(rows.is_empty() && self.uninstaller.loaded, |d| {
                d.child(if self.uninstaller.query.is_empty() {
                    empty_state(IconName::PackageX, "No programs found", "Windows lists no installed programs here.", None, cx)
                } else {
                    empty_state(IconName::Search, "No matches", format!("No installed app has \"{}\" in its name or publisher.", self.uninstaller.query), None, cx)
                })
            }).children(rows)))
            .into_any_element()
    }

    fn load_store(&mut self) {
        self.uninstaller.store_started = true;
        *self.uninstaller.store.lock().unwrap() = None;
        let (slot, shared) = (self.uninstaller.store.clone(), self.shared.clone());
        std::thread::spawn(move || {
            *slot.lock().unwrap() = Some(appx::list().map_err(|e| format!("{e:#}")));
            shared.lock().unwrap().dirty = true;
        });
    }

    fn confirm_remove_store(&mut self, app: StoreApp, window: &mut Window, cx: &mut Context<Self>) {
        let title: SharedString = format!("Remove {}?", app.name).into();
        let desc: SharedString = "It's removed for your Windows account. You can install it again from the Microsoft Store any time.".into();
        let entity = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |a, _, _| {
            let (entity, app) = (entity.clone(), app.clone());
            a.title(title.clone()).description(desc.clone()).ok_text("Remove").show_cancel(true).on_ok(move |_, _, cx| {
                let app = app.clone();
                let _ = entity.update(cx, |this, cx| {
                    this.start_job(format!("Removing {}", app.name), "Couldn't remove it", cx, move |report, _| {
                        report(-1., "Windows is removing the app…".into(), false);
                        appx::remove(&app)?;
                        Ok(Done { title: "Removed".into(), body: format!("{} is gone. Get it back from the Microsoft Store if you need it.", app.name) })
                    });
                    this.uninstaller.store_started = false; // list again afterwards
                });
                true
            })
        });
    }

    fn store_view(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if !self.uninstaller.store_started && !self.busy() {
            self.load_store();
        }
        let theme = cx.theme().clone();
        let busy = self.busy();
        let testing = test_root().is_some();
        let state = self.uninstaller.store.lock().unwrap().clone();
        match state {
            None => v_flex().gap_2().child(Progress::new("store-load").loading(true)).child(div().text_sm().text_color(theme.muted_foreground).child("Listing Store apps…")).into_any_element(),
            Some(Err(e)) => div().text_sm().text_color(theme.danger).child(e).into_any_element(),
            Some(Ok(apps)) => {
                let q = self.uninstaller.query.to_lowercase();
                let apps: Vec<StoreApp> = apps.into_iter().filter(|a| q.is_empty() || a.name.to_lowercase().contains(&q) || a.package.to_lowercase().contains(&q)).collect();
                let unused = apps.iter().filter(|a| a.often_unused).count();
                let rows: Vec<Div> = apps
                    .iter()
                    .map(|a| {
                        let app = a.clone();
                        let button = Button::new(SharedString::from(format!("sa-{}", a.package)))
                            .small()
                            .outline()
                            .label("Remove")
                            .disabled(busy || testing)
                            .on_click(cx.listener(move |this, _, window, cx| this.confirm_remove_store(app.clone(), window, cx)));
                        let sub = if a.often_unused { format!("Often unused  ·  {}  ·  v{}", a.package, a.version) } else { format!("{}  ·  v{}", a.package, a.version) };
                        self.row(if a.often_unused { IconName::Ghost } else { IconName::LayoutGrid }, a.name.clone(), sub, String::new(), button, cx)
                    })
                    .collect();
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .gap_3()
                    .child(div().text_sm().text_color(theme.muted_foreground).child(format!(
                        "{} Store apps · {unused} that most people never use are listed first. Windows' own parts aren't shown, so they can't be removed by mistake.",
                        apps.len()
                    )))
                    .when(unused > 0, |d| {
                        let picks: Vec<StoreApp> = apps.iter().filter(|a| a.often_unused).cloned().collect();
                        d.child(h_flex().child(Button::new("store-debloat").small().primary().icon(Icon::new(IconName::Trash)).label(format!("Remove the {unused} often-unused apps")).disabled(busy || testing).on_click(cx.listener(move |this, _, window, cx| this.confirm_debloat(picks.clone(), window, cx)))))
                    })
                    .child(div().id("store-list").flex_1().min_h_0().overflow_y_scroll().child(v_flex().gap_2().pb_4().children(rows)))
                    .into_any_element()
            }
        }
    }

    fn review_view(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let r = self.uninstaller.review.as_ref().unwrap();
        let chosen = r.items.iter().filter(|(_, on)| *on).count();
        let bytes: u64 = r.items.iter().filter(|(_, on)| *on).map(|(l, _)| l.bytes).sum();
        let mut head = v_flex().gap_1().child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(format!("Leftovers of {}", r.title)));
        if r.still_installed {
            head = head.child(self.banner(IconName::TriangleAlert, "This program still seems to be installed. Removing its files will stop it from working.", cx));
        }
        let rows: Vec<AnyElement> = r
            .items
            .iter()
            .enumerate()
            .map(|(i, (l, on))| {
                let icon = match l.kind {
                    LeftoverKind::Folder => IconName::Folder,
                    LeftoverKind::File => IconName::File,
                    LeftoverKind::RegistryKey => IconName::Database,
                };
                let size = if l.kind == LeftoverKind::RegistryKey { String::new() } else { fmt_size(l.bytes) };
                h_flex()
                    .w_full()
                    .gap_3()
                    .items_center()
                    .px_4()
                    .py_2()
                    .rounded(theme.radius_lg)
                    .border_1()
                    .border_color(theme.border)
                    .child(Checkbox::new(SharedString::from(format!("lo-{i}"))).checked(*on).on_change(cx.listener(move |this, v: &bool, _, cx| {
                        if let Some(r) = this.uninstaller.review.as_mut() {
                            r.items[i].1 = *v;
                        }
                        cx.notify();
                    })))
                    .child(Icon::new(icon).text_color(theme.muted_foreground))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().text_sm().child(l.path.clone()))
                            .child(div().text_xs().text_color(theme.muted_foreground).child(l.reason.clone())),
                    )
                    .child(div().text_sm().text_color(theme.muted_foreground).child(size))
                    .into_any_element()
            })
            .collect();
        let empty = rows.is_empty();
        v_flex()
            .flex_1()
            .min_h_0()
            .gap_3()
            .child(head)
            .child(if empty {
                div().py_6().text_color(theme.muted_foreground).child("Nothing left behind.").into_any_element()
            } else {
                div().id("leftovers").flex_1().min_h_0().overflow_y_scroll().child(v_flex().gap_2().children(rows)).into_any_element()
            })
            .child(
                h_flex()
                    .gap_2()
                    .pb_4()
                    .child(
                        Button::new("remove-leftovers")
                            .primary()
                            .icon(Icon::new(IconName::Trash))
                            .label(format!("Remove selected ({chosen}, {})", fmt_size(bytes)))
                            .disabled(chosen == 0 || self.busy())
                            .on_click(cx.listener(|this, _, window, cx| this.confirm_remove(window, cx))),
                    )
                    .child(Button::new("close-review").ghost().label("Done").on_click(cx.listener(|this, _, _, cx| {
                        this.uninstaller.review = None;
                        this.load_apps();
                        cx.notify();
                    }))),
            )
            .into_any_element()
    }
}

impl CharonApp {
    pub(super) fn uninstaller_loaded(&self) -> bool {
        self.uninstaller.loaded
    }
}

impl CharonApp {
    fn confirm_debloat(&mut self, apps: Vec<StoreApp>, window: &mut Window, cx: &mut Context<Self>) {
        let title: SharedString = format!("Remove {} Store apps?", apps.len()).into();
        let desc: SharedString = format!(
            "{}\n\nThey're removed for your Windows account. Any of them can be installed again from the Microsoft Store.",
            apps.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ")
        )
        .into();
        let entity = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |a, _, _| {
            let (entity, apps) = (entity.clone(), apps.clone());
            a.title(title.clone()).description(desc.clone()).ok_text("Remove all").show_cancel(true).on_ok(move |_, _, cx| {
                let apps = apps.clone();
                let _ = entity.update(cx, |this, cx| {
                    this.start_job(format!("Removing {} Store apps", apps.len()), "Couldn't remove them", cx, move |report, cancel| {
                        let (mut ok, mut failed) = (0, Vec::new());
                        for (i, app) in apps.iter().enumerate() {
                            if cancel.load(Ordering::Relaxed) {
                                break;
                            }
                            report(i as f32 * 100. / apps.len() as f32, format!("Removing {}…", app.name), true);
                            match appx::remove(app) {
                                Ok(()) => ok += 1,
                                Err(e) => failed.push(format!("{e:#}")),
                            }
                        }
                        let mut body = format!("Removed {ok} apps.");
                        if !failed.is_empty() {
                            body.push_str(&format!("\n\n{}", failed.join("\n")));
                        }
                        Ok(Done { title: "Store apps removed".into(), body })
                    });
                    this.uninstaller.store_started = false;
                });
                true
            })
        });
    }
}
