//! The Charon window: sidebar, lists, drive picker, progress and dialogs.
//! All moving happens on a worker thread; a short ticker repaints progress.

use charon_core::drives::{self, Drive};
use charon_core::fsutil::tree_stats_lossy;
use charon_core::mover::{self, Health, Outcome, Phase};
use charon_core::store::{ItemKind, MoveRecord, Store};
use charon_core::{busy, epic, scan};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::sidebar::{Sidebar, SidebarFooter, SidebarGroup, SidebarMenu, SidebarMenuItem};
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Selectable, Sizable, WindowExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub mod ui;
mod home_page;
mod analyzer_page;
mod uninstall_page;
mod cleanup_page;
mod health_page;
mod startup_page;
mod updates_page;
mod tweaks_page;
mod dupes_page;
mod install_page;
mod selfupdate_page;
mod hash_page;
mod ctxmenu_page;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Home,
    Programs,
    Games,
    Moved,
    Analyzer,
    Uninstaller,
    Cleanup,
    Health,
    Startup,
    Updates,
    Install,
    Tweaks,
    Dupes,
    Hash,
    CtxMenu,
    About,
}

#[derive(Clone)]
struct Item {
    name: String,
    path: PathBuf,
    kind: ItemKind,
    pending_update: bool,
}

/// What a finished job shows the user.
pub(crate) struct Done {
    pub title: String,
    pub body: String,
}

/// Progress callback for jobs: percent (0-100, or below 0 for "working, no estimate"), status text, whether Cancel still works.
pub(crate) type Report<'a> = &'a mut dyn FnMut(f32, String, bool);

struct Job {
    title: String,
    fail_title: String,
    pct: f32,
    text: String,
    can_cancel: bool,
    cancel: Arc<AtomicBool>,
    result: Option<Result<Done, String>>,
    started: std::time::Instant,
}

/// "12 s", "3 min", "1 h 5 min".
fn fmt_secs(s: u64) -> String {
    match s {
        0..60 => format!("{s} s"),
        60..3600 => format!("{} min", (s + 30) / 60),
        _ => format!("{} h {} min", s / 3600, s % 3600 / 60),
    }
}

/// "45% · about 2 min left", once there's enough progress to guess.
fn progress_line(pct: f32, elapsed: u64) -> String {
    if pct < 0. {
        return format!("{} so far", fmt_secs(elapsed));
    }
    let mut t = format!("{pct:.0}%");
    if pct >= 3. && pct < 100. && elapsed >= 3 {
        let left = (elapsed as f32 * (100. - pct) / pct) as u64;
        t.push_str(&format!(" · about {} left", fmt_secs(left.max(1))));
    }
    t
}

fn share(done: u64, total: u64) -> f32 {
    if total == 0 { 100. } else { (done.min(total) as f64 * 100. / total as f64) as f32 }
}

fn phase_report(p: Phase) -> (f32, String, bool) {
    match p {
        Phase::Checking => (0., "Checking…".into(), true),
        // Copying and comparing share one bar, so it never jumps back and the time left stays sane.
        Phase::Copying { done, total } => (
            share(done, total) * 0.6,
            format!("Copying {} of {}", fmt_size(done.min(total)), fmt_size(total)),
            true,
        ),
        Phase::Verifying { done, total } => (60. + share(done, total) * 0.4, format!("Comparing the copy with the original, byte for byte: {} of {}", fmt_size(done.min(total)), fmt_size(total)), true),
        Phase::Switching => (100., "Switching to the new place…".into(), false),
        Phase::Cleaning => (100., "Deleting the old copy…".into(), false),
    }
}

fn with_warning(mut body: String, o: &Outcome) -> String {
    if let Some(w) = &o.warning {
        body.push_str("\n\n");
        body.push_str(w);
    }
    body
}

#[derive(Default)]
struct Shared {
    /// None while the size is being measured.
    sizes: HashMap<PathBuf, Option<u64>>,
    job: Option<Job>,
    notes: Vec<String>,
    dirty: bool,
}

/// Pages that share one menu entry, as tabs.
const MOVE_TABS: &[Page] = &[Page::Programs, Page::Games, Page::Moved];
const WINDOWS_TABS: &[Page] = &[Page::Tweaks, Page::CtxMenu];

pub struct CharonApp {
    page: Page,
    programs: Vec<Item>,
    games: Vec<Item>,
    moves: Vec<MoveRecord>,
    drives: Vec<Drive>,
    target: Option<char>,
    /// Programs and Epic Games show only what is on this drive (None: all).
    from: Option<char>,
    /// Also list programs too small to be worth moving.
    show_small: bool,
    admin: bool,
    epic_running: bool,
    shared: Arc<Mutex<Shared>>,
    store: Arc<Store>,
    auto_clean: Arc<Mutex<Option<bool>>>,
    auto_clean_checking: Arc<AtomicBool>,
    analyzer: analyzer_page::Analyzer,
    uninstaller: uninstall_page::Uninstaller,
    /// Filter box for the analyzer's Largest files tab.
    file_filter: Entity<gpui_kit::component::input::InputState>,
    file_query: Arc<Mutex<String>>,
    _filter_sub: Subscription,
    cleanup: cleanup_page::Cleanup,
    health: health_page::Health,
    startup: startup_page::Startup,
    updates: updates_page::Updates,
    installer: install_page::Installer,
    selfupdate: selfupdate_page::SelfUpdate,
    hasher: hash_page::Hasher,
    ctxmenu: ctxmenu_page::CtxMenu,
    /// Title bar colour last given to Windows.
    caption: Option<Hsla>,
    /// The window is too narrow for two columns side by side.
    narrow: bool,
    /// Window place last written to window.txt.
    saved_bounds: String,
    tweaks: tweaks_page::Tweaks,
    dupes: dupes_page::Dupes,
    _ticker: Task<()>,
    /// The "still working" warning is open; it's pointless once the job is done.
    close_asked: bool,
    /// Holds keyboard focus when no text box has it, so shortcuts always work.
    keys: FocusHandle,
}

pub fn fmt_size(b: u64) -> String {
    const K: f64 = 1024.0;
    let f = b as f64;
    if f >= 1000.0 * K * K * K {
        format!("{:.1} TB", f / (K * K * K * K))
    } else if f >= K * K * K {
        format!("{:.1} GB", f / (K * K * K))
    } else if f >= K * K {
        format!("{:.0} MB", f / (K * K))
    } else {
        format!("{:.0} KB", f / K)
    }
}

fn alert(window: &mut Window, cx: &mut App, title: impl Into<SharedString>, desc: impl Into<SharedString>) {
    let (t, d): (SharedString, SharedString) = (title.into(), desc.into());
    // Later, not now: called from a dialog's OK button, that dialog would close this one instead of itself.
    window.defer(cx, move |window, cx| {
        window.open_alert_dialog(cx, move |a, _, _| a.title(t.clone()).description(d.clone()));
    });
}

fn theme_file() -> PathBuf {
    std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_default().join(r"Charon\theme.txt")
}

/// The mode ("system", "light" or "dark"), then the colours: "dark Moss".
pub fn saved_theme() -> String {
    std::fs::read_to_string(theme_file()).map(|s| s.trim().to_string()).unwrap_or_else(|_| "dark".into())
}

fn split_theme(choice: &str) -> (&str, &str) {
    choice.split_once(' ').unwrap_or((choice, ui::THEMES[0].0))
}

pub fn apply_theme(choice: &str, cx: &mut App) {
    use gpui_kit::component::{Theme, ThemeMode};
    let (mode, colors) = split_theme(choice);
    ui::use_colors(colors, cx);
    match mode {
        "light" => Theme::change(ThemeMode::Light, None, cx),
        "dark" => Theme::change(ThemeMode::Dark, None, cx),
        _ => Theme::sync_system_appearance(None, cx),
    }
}

fn save_theme(choice: &str, cx: &mut App) {
    let f = theme_file();
    if let Some(d) = f.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = std::fs::write(f, choice);
    apply_theme(choice, cx);
}

/// Testing switch: `CHARON_TEST_ROOT=<folder>` lists only that folder instead of
/// Program Files, keeps state there, and skips the admin check (dummy apps need none).
fn test_root() -> Option<PathBuf> {
    std::env::var_os("CHARON_TEST_ROOT").map(PathBuf::from).filter(|p| p.is_dir())
}

fn is_link(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink())
}

impl CharonApp {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let store = Arc::new(match test_root() {
            Some(root) => Store::new(root.join("charon-state.json")),
            None => Store::default_location(),
        });
        let shared = Arc::new(Mutex::new(Shared::default()));
        {
            // Repair anything a crash left half-done before the user can start a new move.
            let (store, shared) = (store.clone(), shared.clone());
            std::thread::spawn(move || {
                let mut notes = Vec::new();
                match mover::recover(&store) {
                    Ok(Some(m)) => notes.push(m),
                    Ok(None) => {}
                    Err(e) => notes.push(format!("{e:#}")),
                }
                notes.extend(mover::clean_leftovers(&store));
                let mut s = shared.lock().unwrap();
                s.notes.extend(notes);
                s.dirty = true;
            });
        }
        let ticker = cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(120)).await;
                if this.update_in(cx, |app, window, cx| app.tick(window, cx)).is_err() {
                    break;
                }
            }
        });
        let file_filter = cx.new(|cx| gpui_kit::component::input::InputState::new(window, cx).placeholder("Filter by name"));
        let file_query: Arc<Mutex<String>> = Default::default();
        let filter_sub = {
            let q = file_query.clone();
            cx.subscribe_in(&file_filter, window, move |_, state, event, _, cx| {
                if matches!(event, gpui_kit::component::input::InputEvent::Change) {
                    *q.lock().unwrap() = state.read(cx).value().to_lowercase();
                    cx.notify();
                }
            })
        };
        let mut app = Self {
            file_filter,
            file_query,
            _filter_sub: filter_sub,
            page: start_page(),
            programs: Vec::new(),
            games: Vec::new(),
            moves: Vec::new(),
            drives: Vec::new(),
            target: None,
            from: None,
            show_small: false,
            admin: false,
            epic_running: false,
            shared,
            store,
            auto_clean: Default::default(),
            auto_clean_checking: Default::default(),
            analyzer: Default::default(),
            uninstaller: uninstall_page::Uninstaller::new(window, cx),
            cleanup: Default::default(),
            health: Default::default(),
            startup: Default::default(),
            updates: Default::default(),
            installer: install_page::Installer::new(window, cx),
            selfupdate: Default::default(),
            hasher: hash_page::Hasher::new(window, cx),
            ctxmenu: Default::default(),
            caption: None,
            narrow: false,
            saved_bounds: String::new(),
            tweaks: Default::default(),
            dupes: Default::default(),
            _ticker: ticker,
            close_asked: false,
            keys: {
                let h = cx.focus_handle();
                window.focus(&h, cx);
                h
            },
        };
        app.refresh();
        let me = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            if !me.upgrade().is_some_and(|a| a.read(cx).busy()) {
                return true;
            }
            let _ = me.update(cx, |a, _| a.close_asked = true);
            window.open_alert_dialog(cx, |a, _, _| {
                a.title("Charon is still working")
                    .description("Closing now stops it halfway. An unfinished move is undone the next time Charon starts, and no files are lost. An uninstaller or installer that's running keeps going by itself.")
                    .ok_text("Close anyway")
                    .show_cancel(true)
                    .on_ok(|_, _, cx| {
                        cx.quit();
                        true
                    })
            });
            false
        });
        app
    }

    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((kind, path)) = take_request() {
            match kind.as_str() {
                "hash" => {
                    self.page = Page::Hash;
                    self.hash_file(path, cx);
                }
                "move" if !self.busy() => {
                    self.page = Page::Programs;
                    self.offer_folder_move(path, window, cx);
                }
                _ => {}
            }
            cx.notify();
        }
        // The title bar belongs to Windows; tint it so the window reads as one surface.
        let shell = cx.theme().sidebar;
        if self.caption != Some(shell) {
            let c = Rgba::from(shell);
            charon_core::set_caption_color([c.r, c.g, c.b].map(|v| (v * 255.).round() as u8), cx.theme().is_dark());
            self.caption = Some(shell);
        }
        if let Some(t) = bounds_text(window.window_bounds()).filter(|t| *t != self.saved_bounds) {
            let _ = std::fs::create_dir_all(window_file().parent().unwrap());
            let _ = std::fs::write(window_file(), &t);
            self.saved_bounds = t;
        }
        let mut s = self.shared.lock().unwrap();
        let finished = s.job.as_ref().is_some_and(|j| j.result.is_some());
        let job = if finished { s.job.take() } else { None };
        let notes = std::mem::take(&mut s.notes);
        let dirty = std::mem::take(&mut s.dirty);
        drop(s);
        if let Some(job) = job {
            self.refresh();
            self.after_clean();
            self.after_analyzer_move();
            if self.uninstaller_loaded() {
                self.load_apps();
            }
            self.show_result(job, window, cx);
        }
        if !notes.is_empty() {
            self.refresh();
            alert(window, cx, "About an earlier move", notes.join("\n"));
        }
        let scanning = self.poll_scan() | self.poll_review() | self.poll_health() | self.poll_dupes();
        if dirty || finished || scanning || !notes.is_empty() {
            cx.notify();
        }
    }

    fn refresh(&mut self) {
        self.drives = drives::list();
        let test = test_root();
        self.admin = test.is_some() || charon_core::is_admin();
        let roots = test.clone().map(|r| vec![r]).unwrap_or_else(scan::program_roots);
        self.programs = scan::list_programs(&roots)
            .into_iter()
            .map(|p| Item { name: p.name, path: p.path, kind: ItemKind::Program, pending_update: false })
            .collect();
        // In test mode, Epic games come from a fake manifest folder inside the test root.
        let manifests = test.map(|r| r.with_file_name("EpicManifests")).unwrap_or_else(epic::manifests_dir);
        self.games = epic::list_games(&manifests)
            .into_iter()
            .filter(|g| !is_link(&g.path))
            .map(|g| Item { name: g.name, path: g.path, kind: ItemKind::EpicGame, pending_update: g.incomplete })
            .collect();
        self.moves = self.store.load().map(|s| s.moves).unwrap_or_default();
        self.epic_running = busy::is_running("EpicGamesLauncher.exe");
        if !self.target.is_some_and(|t| self.drives.iter().any(|d| d.letter == t)) {
            self.target = self.drives.iter().filter(|d| d.letter != 'C' && !d.removable).max_by_key(|d| d.free).map(|d| d.letter);
        }
        self.measure_sizes();
    }

    /// Measures folder sizes on a worker thread, biggest work last.
    fn measure_sizes(&mut self) {
        let todo: Vec<PathBuf> = {
            let mut s = self.shared.lock().unwrap();
            let todo: Vec<PathBuf> =
                self.programs.iter().chain(&self.games).map(|i| i.path.clone()).filter(|p| !s.sizes.contains_key(p)).collect();
            for p in &todo {
                s.sizes.insert(p.clone(), None);
            }
            todo
        };
        if todo.is_empty() {
            return;
        }
        let shared = self.shared.clone();
        std::thread::spawn(move || {
            for p in todo {
                let bytes = tree_stats_lossy(&p).bytes;
                let mut s = shared.lock().unwrap();
                s.sizes.insert(p, Some(bytes));
                s.dirty = true;
            }
        });
    }

    fn size_of(&self, p: &Path) -> Option<u64> {
        self.shared.lock().unwrap().sizes.get(p).copied().flatten()
    }

    fn busy(&self) -> bool {
        self.shared.lock().unwrap().job.is_some()
    }

    fn confirm_move(&mut self, item: Item, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.target else { return };
        let Some(dest) = scan::dest_for(&item.path, target) else {
            alert(window, cx, "Can't move this", format!("{} can't be moved.", item.path.display()));
            return;
        };
        if item.kind == ItemKind::EpicGame && busy::is_running("EpicGamesLauncher.exe") {
            alert(window, cx, "Close the Epic Games Launcher first", "Quit it from the tray icon too, then try again, so it doesn't update the game while Charon copies it.");
            return;
        }
        let size = self.size_of(&item.path).map(fmt_size).unwrap_or_else(|| "the files".into());
        let mut desc = format!(
            "Charon will copy {size} to {}, check every file, then leave a link at the old place so {} keeps working.\n\nClose {} (and any program using it) before you continue.",
            dest.display(),
            item.name,
            item.name
        );
        if self.drives.iter().any(|d| Some(d.letter) == self.target && d.removable) {
            desc.push_str("\n\nThis is a removable drive: while it's unplugged, this program won't start.");
        }
        if scan::needs_caution(&item.name) {
            desc.push_str("\n\nThis folder may hold drivers or background services. If something stops working after the move, move it back under Move programs, Already moved.");
        }
        let desc: SharedString = desc.into();
        let title: SharedString = format!("Move {} to {target}:?", item.name).into();
        let entity = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |a, _, _| {
            let (entity, item, dest) = (entity.clone(), item.clone(), dest.clone());
            a.title(title.clone()).description(desc.clone()).ok_text("Move").show_cancel(true).on_ok(move |_, _, cx| {
                let (item, dest) = (item.clone(), dest.clone());
                let _ = entity.update(cx, |app, cx| app.start_move(item, dest, cx));
                true
            })
        });
    }

    fn confirm_back(&mut self, record: MoveRecord, window: &mut Window, cx: &mut Context<Self>) {
        let desc: SharedString = format!(
            "Charon will copy {} back to {}, check every file, then delete the copy on {}.\n\nClose {} before you continue.",
            fmt_size(record.bytes),
            record.source.display(),
            record.dest.display(),
            record.name
        )
        .into();
        let title: SharedString = format!("Move {} back?", record.name).into();
        let entity = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |a, _, _| {
            let (entity, record) = (entity.clone(), record.clone());
            a.title(title.clone()).description(desc.clone()).ok_text("Move back").show_cancel(true).on_ok(move |_, _, cx| {
                let record = record.clone();
                let _ = entity.update(cx, |app, cx| app.start_back(record, cx));
                true
            })
        });
    }

    /// Runs `work` on a worker thread with a progress card; shows its result in a dialog.
    pub(crate) fn start_job(
        &mut self,
        title: String,
        fail_title: &str,
        cx: &mut Context<Self>,
        work: impl FnOnce(Report, &AtomicBool) -> anyhow::Result<Done> + Send + 'static,
    ) {
        if self.busy() {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.shared.lock().unwrap().job = Some(Job {
            title,
            fail_title: fail_title.to_string(),
            pct: 0.,
            text: "Starting…".into(),
            can_cancel: true,
            cancel: cancel.clone(),
            result: None,
            started: std::time::Instant::now(),
        });
        let shared = self.shared.clone();
        std::thread::spawn(move || {
            let progress_shared = shared.clone();
            let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                work(
                    &mut |pct, text, can_cancel| {
                        let mut s = progress_shared.lock().unwrap();
                        if let Some(j) = s.job.as_mut() {
                            (j.pct, j.text, j.can_cancel) = (pct, text, can_cancel);
                        }
                        s.dirty = true;
                    },
                    &cancel,
                )
            }));
            let result = match run {
                Ok(r) => r.map_err(|e| format!("{e:#}")),
                Err(_) => Err("Charon hit an internal error. Restart it; it will check the folder on start.".into()),
            };
            let mut s = shared.lock().unwrap();
            if let Some(j) = s.job.as_mut() {
                j.result = Some(result);
            }
            s.dirty = true;
        });
        cx.notify();
    }

    fn start_move(&mut self, item: Item, dest: PathBuf, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let title = format!("Moving {} to {}", item.name, dest.display());
        self.start_job(title, "Couldn't move it", cx, move |report, cancel| {
            let o = mover::move_out(&store, &item.name, item.kind, &item.path, &dest, &mut |p| {
                let (a, b, c) = phase_report(p);
                report(a, b, c)
            }, cancel)?;
            let r = &o.record;
            let body = format!(
                "{} now lives in {} and still opens from its old place. Freed {} on {}:.",
                r.name,
                r.dest.display(),
                fmt_size(r.bytes),
                drives::letter_of(&r.source).unwrap_or('C')
            );
            Ok(Done { title: "Moved".into(), body: with_warning(body, &o) })
        });
    }

    fn start_back(&mut self, record: MoveRecord, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let title = format!("Moving {} back to {}", record.name, record.source.display());
        self.start_job(title, "Couldn't move it back", cx, move |report, cancel| {
            let o = mover::move_back(&store, &record, &mut |p| {
                let (a, b, c) = phase_report(p);
                report(a, b, c)
            }, cancel)?;
            let body = format!("{} is back in {}.", o.record.name, o.record.source.display());
            Ok(Done { title: "Moved back".into(), body: with_warning(body, &o) })
        });
    }

    fn start_relocate(&mut self, record: MoveRecord, new_dest: PathBuf, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let title = format!("Moving {} to {}", record.name, new_dest.display());
        self.start_job(title, "Couldn't move it", cx, move |report, cancel| {
            let o = mover::relocate(&store, &record, &new_dest, &mut |p| {
                let (a, b, c) = phase_report(p);
                report(a, b, c)
            }, cancel)?;
            let body = format!("{} now lives in {}. Its link was updated, so it still opens from {}.", o.record.name, o.record.dest.display(), o.record.source.display());
            Ok(Done { title: "Moved".into(), body: with_warning(body, &o) })
        });
    }

    fn confirm_relocate(&mut self, record: MoveRecord, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.target else { return };
        let Some(new_dest) = scan::dest_for(&record.source, target) else { return };
        let desc: SharedString = format!(
            "Charon will copy {} from {} to {}, check every file, point the link at the new place, then delete the old copy.\n\nClose {} before you continue.",
            fmt_size(record.bytes),
            record.dest.display(),
            new_dest.display(),
            record.name
        )
        .into();
        let title: SharedString = format!("Move {} to {target}:?", record.name).into();
        let entity = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |a, _, _| {
            let (entity, record, new_dest) = (entity.clone(), record.clone(), new_dest.clone());
            a.title(title.clone()).description(desc.clone()).ok_text("Move").show_cancel(true).on_ok(move |_, _, cx| {
                let (record, new_dest) = (record.clone(), new_dest.clone());
                let _ = entity.update(cx, |app, cx| app.start_relocate(record, new_dest, cx));
                true
            })
        });
    }

    /// Ctrl+F: the page's search box. Ctrl+1…9: the first nine pages, in sidebar order. Ctrl+, : Settings.
    fn on_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &e.keystroke;
        if !k.modifiers.control || k.modifiers.alt || k.modifiers.shift {
            return;
        }
        const ORDER: [Page; 9] = [Page::Home, Page::Programs, Page::Cleanup, Page::Analyzer, Page::Dupes, Page::Uninstaller, Page::Updates, Page::Install, Page::Startup];
        match k.key.as_str() {
            "f" => {
                let input = match self.page {
                    Page::Programs | Page::Games | Page::Analyzer | Page::Startup => Some(self.file_filter.clone()),
                    Page::Uninstaller => Some(self.uninstaller.search.clone()),
                    Page::Install => Some(self.installer.search.clone()),
                    _ => None,
                };
                if let Some(i) = input {
                    i.update(cx, |s, cx| s.focus(window, cx));
                    cx.stop_propagation();
                }
            }
            "," => self.page = Page::About,
            d if d.len() == 1 && ("1"..="9").contains(&d) => self.page = ORDER[d.parse::<usize>().unwrap() - 1],
            _ => return,
        }
        cx.notify();
    }

    fn show_result(&mut self, job: Job, window: &mut Window, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.close_asked) {
            window.close_all_dialogs(cx);
        }
        match job.result {
            // A one-line result doesn't need a dialog to click away; details and errors do.
            Some(Ok(done)) if !done.body.contains('\n') && done.body.len() <= 90 => {
                window.push_notification(gpui_kit::component::notification::Notification::success(done.body).title(done.title), cx)
            }
            Some(Ok(done)) => alert(window, cx, done.title, done.body),
            Some(Err(e)) => alert(window, cx, job.fail_title, e),
            None => {}
        }
    }

    // ---------- rendering ----------

    /// A menu entry; `pages` are its tabs, and the first one opens.
    fn nav_item(&self, label: &'static str, icon: IconName, pages: &[Page], cx: &mut Context<Self>) -> SidebarMenuItem {
        let (on, page) = (pages.contains(&self.page), pages[0]);
        let icon = Icon::new(icon).small().when(on, |i| i.text_color(cx.theme().link));
        SidebarMenuItem::new(label).id(label).icon(icon).active(on).on_click(cx.listener(move |this, _, _, cx| {
            this.page = page;
            this.refresh();
            cx.notify();
        }))
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let system = self.drives.iter().find(|d| d.letter == 'C');
        Sidebar::new("nav")
            .w(px(224.))
            .header(
                div().w_full().p_2().child(v_flex().w_full().gap_3().child(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .flex_none()
                                .size(px(34.))
                                .rounded(theme.radius)
                                .bg(theme.primary)
                                .text_color(theme.primary_foreground)
                                .child(Icon::new(IconName::Sailboat)),
                        )
                        .child(div().flex_1().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child("Charon"))
                        .child({
                            let dark = theme.is_dark();
                            Button::new("light-dark")
                                .small()
                                .ghost()
                                .icon(Icon::new(if dark { IconName::Sun } else { IconName::Moon }))
                                .tooltip(if dark { "Light theme" } else { "Dark theme" })
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    let saved = saved_theme();
                                    save_theme(&format!("{} {}", if dark { "light" } else { "dark" }, split_theme(&saved).1), cx);
                                    cx.notify();
                                }))
                        }),
                ).child({
                    let on = self.page == Page::Home;
                    h_flex()
                        .id("nav-home")
                        .mx(px(-8.))
                        .h(px(30.))
                        .px_2()
                        .gap_2()
                        .items_center()
                        .rounded(theme.radius)
                        .text_size(ui::SM)
                        .cursor_pointer()
                        .when(on, |d| d.bg(theme.sidebar_accent).font_weight(FontWeight::MEDIUM))
                        .hover(|d| d.bg(theme.sidebar_accent))
                        .child(Icon::new(IconName::House).small().when(on, |i| i.text_color(theme.link)))
                        .child("Home")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.page = Page::Home;
                            this.refresh();
                            cx.notify();
                        }))
                })),
            )
            .child(SidebarGroup::new("Make room").child(SidebarMenu::new().gap(px(2.)).children([
                self.nav_item("Move programs", IconName::ArrowLeftRight, MOVE_TABS, cx),
                self.nav_item("Clean up junk", IconName::Sparkles, &[Page::Cleanup], cx),
                self.nav_item("What's taking space", IconName::ChartPie, &[Page::Analyzer], cx),
                self.nav_item("Duplicate files", IconName::Copy, &[Page::Dupes], cx),
            ])))
            .child(SidebarGroup::new("Apps").child(SidebarMenu::new().gap(px(2.)).children([
                self.nav_item("Uninstall", IconName::PackageX, &[Page::Uninstaller], cx),
                self.nav_item("Update", IconName::CircleArrowUp, &[Page::Updates], cx),
                self.nav_item("Install", IconName::Download, &[Page::Install], cx),
                self.nav_item("Startup apps", IconName::Rocket, &[Page::Startup], cx),
            ])))
            .child(SidebarGroup::new("This PC").child(SidebarMenu::new().gap(px(2.)).children([
                self.nav_item("PC checkup", IconName::Activity, &[Page::Health], cx),
                self.nav_item("Windows options", IconName::SlidersHorizontal, WINDOWS_TABS, cx),
                self.nav_item("Check a download", IconName::ShieldCheck, &[Page::Hash], cx),
                self.nav_item("Charon settings", IconName::Settings, &[Page::About], cx),
            ])))
            .footer(SidebarFooter::new().when_some(system, |this, c| {
                let used = c.total.saturating_sub(c.free);
                this.child(
                    v_flex()
                        .w_full()
                        .gap_1()
                        .child(h_flex().gap_2().items_center().child(Icon::new(IconName::HardDrive).small()).child(div().text_size(ui::SM).child("Drive C:")))
                        .child({
                            let share = used as f32 / c.total.max(1) as f32;
                            let theme = cx.theme();
                            ui::meter(share, if share > 0.9 { theme.warning } else { theme.primary }, cx)
                        })
                        .child(div().text_size(ui::XS).text_color(cx.theme().muted_foreground).child(format!("{} free of {}", fmt_size(c.free), fmt_size(c.total)))),
                )
            }))
    }

    fn header(&self, title: &str, subtitle: &str, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        v_flex()
            .flex_none()
            .px_5()
            .pt_4()
            .pb_1()
            .gap_1()
            .child(div().text_size(px(22.)).font_weight(FontWeight::SEMIBOLD).child(title.to_string()))
            .child(div().max_w(px(680.)).text_size(ui::SM).text_color(cx.theme().muted_foreground).child(subtitle.to_string()))
    }

    fn banner(&self, icon: IconName, text: &'static str, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        h_flex()
            .gap_3()
            .items_center()
            .px_3()
            .py_2()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.warning.opacity(0.5))
            .bg(theme.warning.opacity(0.08))
            .child(Icon::new(icon).text_color(theme.warning))
            .child(div().flex_1().min_w_0().text_size(ui::SM).child(text))
    }

    fn drive_picker(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let ask = if self.page == Page::Moved { "Send something to a different drive instead? Pick it here" } else { "1.  Where should they go?" };
        h_flex()
            .gap_2()
            .items_center()
            .flex_wrap()
            .child(div().w_full().text_size(ui::SM).font_weight(FontWeight::MEDIUM).child(ask))
            .children(self.drives.iter().map(|d| {
                let letter = d.letter;
                let label = format!("{letter}:  {} free", fmt_size(d.free));
                let name = if d.label.is_empty() { format!("Drive {letter}:") } else { format!("{} ({letter}:)", d.label) };
                let chosen = self.target == Some(letter);
                let button = Button::new(SharedString::from(format!("drive-{letter}")));
                let button = if chosen { button.primary() } else { button.outline() };
                button
                    .small()
                    .icon(Icon::new(if chosen { IconName::CircleCheck } else { IconName::HardDrive }))
                    .label(label)
                    .tooltip(name)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.target = Some(letter);
                        cx.notify();
                    }))
            }))
    }

    fn confirm_forget(&mut self, rec: MoveRecord, window: &mut Window, cx: &mut Context<Self>) {
        let title: SharedString = format!("Forget {}?", rec.name).into();
        let desc: SharedString = format!("Charon stops tracking it. No files or links are touched; anything still at {} stays there.", rec.dest.display()).into();
        let entity = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |a, _, _| {
            let (entity, rec) = (entity.clone(), rec.clone());
            a.title(title.clone()).description(desc.clone()).ok_text("Forget").show_cancel(true).on_ok(move |_, _, cx| {
                let rec = rec.clone();
                let _ = entity.update(cx, |this, cx| {
                    let _ = mover::forget(&this.store, &rec);
                    this.refresh();
                    cx.notify();
                });
                true
            })
        });
    }

    fn pick_folder_to_move(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Move".into()) });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(p))) = paths.await {
                if let Some(p) = p.into_iter().next() {
                    let _ = this.update_in(cx, |app, window, cx| app.offer_folder_move(p, window, cx));
                }
            }
        })
        .detach();
    }

    /// Asks to move a folder the user picked (from the folder picker or the analyzer).
    pub(crate) fn offer_folder_move(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(why) = scan::can_move(&path) {
            alert(window, cx, "Charon won't move this folder", why);
            return;
        }
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string());
        // Measured off the UI thread: a folder with a million files takes a while.
        cx.spawn_in(window, async move |this, cx| {
            let p = path.clone();
            let bytes = cx.background_executor().spawn(async move { tree_stats_lossy(&p).bytes }).await;
            let _ = this.update_in(cx, |app, window, cx| {
                app.shared.lock().unwrap().sizes.insert(path.clone(), Some(bytes));
                app.confirm_move(Item { name, path, kind: ItemKind::Program, pending_update: false }, window, cx);
            });
        })
        .detach();
    }

    /// Recycles off the UI thread (big folders take a while), then runs `done` if it worked.
    pub(crate) fn recycle_then(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>, done: impl FnOnce(&mut Self, &mut Context<Self>) + 'static) {
        window.push_notification(gpui_kit::component::notification::Notification::info("Moving to the Recycle Bin…"), cx);
        cx.spawn_in(window, async move |this, cx| {
            let r = cx.background_executor().spawn(async move { charon_core::uninstall::recycle(&paths) }).await;
            let _ = this.update_in(cx, |app, window, cx| match r {
                Ok(()) => {
                    done(app, cx);
                    toast(window, cx, "Moved to the Recycle Bin");
                    cx.notify();
                }
                Err(e) => alert(window, cx, "Not deleted", format!("{e:#}")),
            });
        })
        .detach();
    }

    fn row(&self, icon: IconName, title: String, subtitle: String, right: String, action: impl IntoElement, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        h_flex()
            .gap_3()
            .items_center()
            .px_4()
            .py(px(10.))
            .child(Icon::new(icon).text_color(theme.muted_foreground))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().text_size(ui::SM).font_weight(FontWeight::MEDIUM).child(title))
                    .child(div().truncate().text_size(ui::XS).text_color(theme.muted_foreground).child(subtitle)),
            )
            .child(div().text_size(ui::SM).text_color(theme.muted_foreground).child(right))
            .child(action)
    }

    fn item_list(&self, items: &[Item], icon: IconName, empty: &str, cx: &mut Context<Self>) -> AnyElement {
        if items.is_empty() {
            return empty_state(icon, empty.to_string(), "Charon looks in Program Files on every drive and in the Epic Games Launcher's list. To move any other folder, use Move another folder.", None, cx);
        }
        let q = self.file_query.lock().unwrap().clone();
        let mut on: Vec<char> = items.iter().filter_map(|i| drives::letter_of(&i.path)).collect();
        on.sort_unstable();
        on.dedup();
        let from = self.from.filter(|d| on.contains(d)); // a drive that no longer has any counts as "all"
        let drive_tabs = (on.len() > 1).then(|| {
            let tabs = std::iter::once(None).chain(on.iter().copied().map(Some)).map(|d| {
                let label = d.map(|d| format!("{d}:")).unwrap_or_else(|| "All".into());
                let b = Button::new(SharedString::from(format!("from-{label}"))).label(label).tooltip(if d.is_some() { "Show only what is on this drive" } else { "Show every drive" }).on_click(cx.listener(move |this, _, _, cx| {
                    this.from = d;
                    cx.notify();
                }));
                (b, from == d)
            }).collect::<Vec<_>>();
            ui::tab_strip(tabs, cx)
        });
        let mut sorted: Vec<(Item, Option<u64>)> = items.iter().filter(|i| from.is_none() || drives::letter_of(&i.path) == from).filter(|i| q.is_empty() || i.name.to_lowercase().contains(&q) || i.path.to_string_lossy().to_lowercase().contains(&q)).map(|i| (i.clone(), self.size_of(&i.path))).collect();
        sorted.sort_by(|a, b| b.1.unwrap_or(0).cmp(&a.1.unwrap_or(0)).then_with(|| a.0.name.to_lowercase().cmp(&b.0.name.to_lowercase())));
        // Moving something tiny gains nothing: keep the list to what matters unless asked.
        const WORTH_IT: u64 = 100 << 20;
        let before = sorted.len();
        if q.is_empty() && from.is_none() && !self.show_small && sorted.iter().any(|(_, s)| s.is_some_and(|s| s >= WORTH_IT)) {
            sorted.retain(|(_, s)| s.is_none_or(|s| s >= WORTH_IT));
        }
        let small = before - sorted.len();
        let busy = self.busy();
        let target = self.target;
        let needs_admin = !self.admin;
        let rows: Vec<AnyElement> = sorted
            .into_iter()
            .map(|(item, size)| {
                let same_drive = target.is_some() && drives::letter_of(&item.path) == target;
                let size_text = size.map(fmt_size).unwrap_or_else(|| "measuring…".into());
                let mut subtitle = item.path.display().to_string();
                if scan::needs_caution(&item.name) {
                    subtitle.push_str("  ·  may include drivers, best left here");
                }
                if item.pending_update {
                    subtitle.push_str("  ·  Epic shows an update waiting for this game");
                }
                let tooltip: SharedString = if same_drive {
                    "Already on this drive. Pick another drive above.".into()
                } else if needs_admin {
                    "Run Charon as administrator to move programs.".into()
                } else {
                    format!("Move to {}:", target.unwrap_or('?')).into()
                };
                let it = item.clone();
                let button = Button::new(SharedString::from(format!("move-{}", item.path.display())))
                    .small()
                    .outline()
                    .map(|b| match target.filter(|_| same_drive) {
                        Some(t) => b.label(format!("Already on {t}:")),
                        None => b.label(match target { Some(t) => format!("Move to {t}:"), None => "Move".into() }).icon(Icon::new(IconName::ArrowRight)),
                    })
                    .tooltip(tooltip)
                    .disabled(busy || target.is_none() || same_drive || needs_admin)
                    .on_click(cx.listener(move |this, _, window, cx| this.confirm_move(it.clone(), window, cx)));
                path_menu(self.row(icon.clone(), item.name.clone(), subtitle, size_text, button, cx), item.path.clone())
            })
            .collect();
        let shown = rows.len();
        let no_match = (shown == 0).then(|| empty_state(IconName::Search, "No matches", format!("Nothing here has \"{q}\" in its name or folder."), None, cx));
        v_flex()
            .flex_1()
            .min_h_0()
            .gap_3()
            .child(div().pt_1().text_size(ui::SM).font_weight(FontWeight::MEDIUM).child(if self.page == Page::Games { "2.  Pick a game to move" } else { "2.  Pick a program to move" }))
            .child(h_flex().gap_3().items_center().flex_wrap().child(ui::search_box(&self.file_filter)).children(drive_tabs).child(div().text_size(ui::SM).text_color(cx.theme().muted_foreground).child(format!("{shown} of {}", items.len())))
            .child(div().flex_1())
            .when(self.page == Page::Programs, |d| {
                d.child(
                    Button::new("move-folder")
                        .small()
                        .ghost()
                        .icon(Icon::new(IconName::FolderOpen))
                        .label("Move another folder…")
                        .tooltip("Pick any big folder, for example a games or AI models folder, and move it the same safe way")
                        .disabled(self.busy() || !self.admin)
                        .on_click(cx.listener(|this, _, window, cx| this.pick_folder_to_move(window, cx))),
                )
            })
            .child(
                Button::new("refresh").small().ghost().icon(Icon::new(IconName::RefreshCw)).tooltip("Refresh").on_click(cx.listener(|this, _, _, cx| {
                    this.shared.lock().unwrap().sizes.clear();
                    this.refresh();
                    cx.notify();
                })),
            ))
            .child(div().id("item-list").flex_1().min_h_0().overflow_y_scroll().child(v_flex().children(ui::list_panel(rows, cx)).children(no_match).when(small > 0, |d| {
                d.child(h_flex().pb_4().child(Button::new("show-small").small().ghost().label(format!("Show {small} more, each under 100 MB")).on_click(cx.listener(|this, _, _, cx| {
                    this.show_small = true;
                    cx.notify();
                }))))
            })))
            .into_any_element()
    }

    fn moved_list(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.moves.is_empty() {
            let go = Button::new("go-programs").small().primary().icon(Icon::new(IconName::Package)).label("See programs").on_click(cx.listener(|this, _, _, cx| {
                this.page = Page::Programs;
                cx.notify();
            }));
            return empty_state(IconName::ArrowLeftRight, "Nothing moved yet", "Pick a program or game, choose a drive and press Move. Everything you move shows up here, ready to move back.", Some(go.into_any_element()), cx);
        }
        let freed: u64 = self.moves.iter().filter(|r| drives::letter_of(&r.source) != drives::letter_of(&r.dest)).map(|r| r.bytes).sum();
        let summary = div().text_size(ui::SM).text_color(cx.theme().muted_foreground).child(format!(
            "{} moved, {} freed",
            if self.moves.len() == 1 { "1 thing".to_string() } else { format!("{} things", self.moves.len()) },
            fmt_size(freed)
        ));
        let busy = self.busy();
        let needs_admin = !self.admin;
        let rows: Vec<AnyElement> = self
            .moves
            .iter()
            .map(|r| {
                let health = mover::health(r);
                let status = match health {
                    Health::Ok => fmt_size(r.bytes),
                    Health::DriveMissing => "Drive not connected".into(),
                    Health::Broken => "Needs fixing".into(),
                };
                let rec = r.clone();
                let back = Button::new(SharedString::from(format!("back-{}", r.source.display())))
                    .small()
                    .outline()
                    .label("Move back")
                    .icon(Icon::new(IconName::Undo2))
                    .disabled(busy || health != Health::Ok || needs_admin)
                    .on_click(cx.listener(move |this, _, window, cx| this.confirm_back(rec.clone(), window, cx)));
                // "Move to X:" re-points the same link; hidden when X is where it is now or where it came from.
                let here = drives::letter_of(&r.dest);
                let home = drives::letter_of(&r.source);
                let relocate = self.target.filter(|t| Some(*t) != here && Some(*t) != home).map(|t| {
                    let rec = r.clone();
                    Button::new(SharedString::from(format!("reloc-{}", r.source.display())))
                        .small()
                        .outline()
                        .label(format!("Move to {t}:"))
                        .icon(Icon::new(IconName::ArrowLeftRight))
                        .disabled(busy || health != Health::Ok || needs_admin)
                        .on_click(cx.listener(move |this, _, window, cx| this.confirm_relocate(rec.clone(), window, cx)))
                });
                let icon = if r.kind == ItemKind::EpicGame { IconName::Gamepad2 } else { IconName::Package };
                let broken = health != Health::Ok;
                let fix = (broken && mover::link_fixable(r)).then(|| {
                    let rec = r.clone();
                    Button::new(SharedString::from(format!("fix-{}", r.source.display()))).small().primary().label("Fix").tooltip("Makes it open from its old place again").on_click(cx.listener(move |this, _, window, cx| {
                        match mover::repair_link(&this.store, &rec) {
                            Ok(()) => alert(window, cx, "Fixed", format!("{} works from its old place again.", rec.name)),
                            Err(e) => alert(window, cx, "Couldn't fix it", format!("{e:#}")),
                        }
                        this.refresh();
                        cx.notify();
                    }))
                });
                let forget = broken.then(|| {
                    let rec = r.clone();
                    Button::new(SharedString::from(format!("forget-{}", r.source.display()))).small().ghost().label("Remove from list").on_click(cx.listener(move |this, _, window, cx| this.confirm_forget(rec.clone(), window, cx)))
                });
                let protect = (!needs_admin && mover::is_unprotected(r)).then(|| {
                    let rec = r.clone();
                    Button::new(SharedString::from(format!("protect-{}", r.source.display())))
                        .small()
                        .primary()
                        .label("Protect")
                        .icon(Icon::new(IconName::ShieldAlert))
                        .tooltip("Any program can change these files. Give them the same protection as Program Files.")
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let rec = rec.clone();
                            this.start_job(format!("Protecting {}", rec.name), "Couldn't protect it", cx, move |report, _| {
                                report(-1., "Locking the files so only administrators can change them…".into(), false);
                                mover::protect(&rec)?;
                                Ok(Done { title: "Protected".into(), body: format!("Only admins can change {} now.", rec.name) })
                            });
                        }))
                });
                let actions = h_flex().gap_2().children(protect).children(fix).children(forget).when(!broken, |d| d.children(relocate).child(back));
                // The real files are at the destination.
                path_menu(self.row(icon, r.name.clone(), format!("Now in {}", r.dest.display()), status, actions, cx), r.dest.clone())
            })
            .collect();
        v_flex().flex_1().min_h_0().gap_3().child(summary).child(div().id("moved-list").flex_1().min_h_0().overflow_y_scroll().child(v_flex().children(ui::list_panel(rows, cx)))).into_any_element()
    }

    fn job_card(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let s = self.shared.lock().unwrap();
        let job = s.job.as_ref()?;
        let (pct, text, can_cancel) = (job.pct, job.text.clone(), job.can_cancel);
        let cancel = job.cancel.clone();
        let stopping = cancel.load(Ordering::Relaxed);
        let title = job.title.clone();
        let elapsed = job.started.elapsed().as_secs();
        drop(s);
        let theme = cx.theme();
        Some(
            v_flex()
                .gap_2()
                .p_3()
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.primary)
                .bg(theme.group_box)
                .child(
                    h_flex()
                        .gap_3()
                        .items_center()
                        .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(title))
                        .child(div().text_size(ui::XS).text_color(theme.muted_foreground).child(progress_line(pct, elapsed)))
                        .child(
                            Button::new("cancel-job")
                                .small()
                                .ghost()
                                .label(if stopping { "Stopping…" } else { "Cancel" })
                                .tooltip(if can_cancel { "Stop safely: anything half-done is put back" } else { "This step can't be stopped halfway" })
                                .disabled(!can_cancel || stopping)
                                .on_click(move |_, _, _| cancel.store(true, Ordering::Relaxed)),
                        ),
                )
                .child(if pct < 0. { Progress::new("job-progress").loading(true) } else { Progress::new("job-progress").value(pct) })
                .child(div().text_size(ui::XS).text_color(theme.muted_foreground).truncate().child(text)),
        )
    }

    fn about(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let muted = cx.theme().muted_foreground;
        let p = |t: &str| div().text_size(ui::SM).child(t.to_string());
        let saved = saved_theme();
        let (current, colors) = split_theme(&saved);
        let colors = ui::THEMES.iter().find(|(n, _)| *n == colors).unwrap_or(&ui::THEMES[0]).0;
        let (foreground, border, dark) = (cx.theme().foreground, cx.theme().border, cx.theme().is_dark());
        let mode = current.to_string();
        let swatches: Vec<_> = ui::THEMES.iter().map(|&(name, c)| {
            let (on, mode) = (name == colors, mode.clone());
            Button::new(SharedString::from(format!("colors-{name}")))
                .outline()
                .selected(on)
                .when(on, |b| b.border_color(foreground))
                .when(!on, |b| b.border_color(border))
                .child(div().size(px(14.)).rounded_full().bg(rgb(u32::from_str_radix(&c[if dark { 0 } else { 3 }][1..], 16).unwrap_or(0))))
                .child(name)
                .on_click(cx.listener(move |_, _, _, cx| {
                    save_theme(&format!("{mode} {name}"), cx);
                    cx.notify();
                }))
        }).collect();
        let theme_buttons = ["system", "light", "dark"].map(|choice| {
            let label = match choice {
                "light" => "Light",
                "dark" => "Dark",
                _ => "Same as Windows",
            };
            let b = Button::new(SharedString::from(format!("theme-{choice}"))).label(label).on_click(cx.listener(move |_, _, _, cx| {
                save_theme(&format!("{choice} {colors}"), cx);
                cx.notify();
            }));
            (b, current == choice)
        });
        let auto = *self.auto_clean.lock().unwrap();
        if auto.is_none() && !self.auto_clean_checking.swap(true, Ordering::Relaxed) {
            let (slot, shared) = (self.auto_clean.clone(), self.shared.clone());
            std::thread::spawn(move || {
                *slot.lock().unwrap() = Some(charon_core::cleanup::auto_clean_scheduled());
                shared.lock().unwrap().dirty = true;
            });
        }
        let auto_switch = gpui_kit::component::switch::Switch::new("auto-clean").checked(auto == Some(true)).disabled(auto.is_none()).on_change(cx.listener(|this, v: &bool, window, cx| {
            let exe = std::env::current_exe().unwrap_or_default();
            match charon_core::cleanup::schedule_auto_clean(*v, &exe) {
                Ok(()) => *this.auto_clean.lock().unwrap() = Some(*v),
                Err(e) => alert(window, cx, "Couldn't change the schedule", format!("{e:#}")),
            }
            cx.notify();
        }));
        v_flex()
            .gap_3()
            .max_w(px(640.))
            .child(settings_card("Appearance", v_flex().gap_3().child(ui::tab_strip(theme_buttons, cx)).child(h_flex().gap_2().flex_wrap().children(swatches)), cx))
            .child(settings_card("Automatic cleanup", v_flex().gap_2().child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(v_flex().flex_1().min_w_0().child(div().text_size(ui::SM).child("Clean up junk every Sunday")).child(div().text_size(ui::XS).text_color(muted).child(format!(
                        "Only what's ticked by default on the Clean up junk page. Never the Recycle Bin or system settings. Log: {}",
                        charon_core::cleanup::auto_log().display()
                    ))))
                    .child(auto_switch),
            )
            .children(last_auto_clean().map(|t| div().text_size(ui::XS).text_color(muted).child(t))), cx))
            .child(settings_card("Shortcuts", v_flex().gap_2().children([("Start menu", charon_core::shortcut::start_menu()), ("Desktop", charon_core::shortcut::desktop())].into_iter().map(|(name, lnk)| {
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(div().flex_1().text_size(ui::SM).child(if name == "Desktop" { "Shortcut on the desktop" } else { "Show Charon in the Start menu" }))
                    .child(gpui_kit::component::switch::Switch::new(SharedString::from(format!("lnk-{name}"))).checked(lnk.exists()).on_change(cx.listener(move |_, v: &bool, window, cx| {
                        let r = match std::env::current_exe() {
                            Ok(exe) if *v => charon_core::shortcut::create(&lnk, &exe),
                            Ok(_) => charon_core::shortcut::remove(&lnk),
                            Err(e) => Err(e.into()),
                        };
                        match r {
                            Err(e) => alert(window, cx, "Couldn't change the shortcut", format!("{e:#}")),
                            Ok(()) if *v => toast(window, cx, if name == "Desktop" { "Shortcut added to the desktop" } else { "Charon added to the Start menu" }),
                            Ok(()) => toast(window, cx, "Shortcut removed"),
                        }
                        cx.notify();
                    })))
            }))
            .child({
                // Test mode writes the entries to a scratch branch, never the real Explorer menu.
                let base = if test_root().is_some() { r"Software\CharonTestClasses" } else { charon_core::shellmenu::CLASSES };
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(v_flex().flex_1().min_w_0().child(div().text_size(ui::SM).child("Charon in Explorer's right-click menu")).child(div().text_size(ui::XS).text_color(muted).child("\"Check this download with Charon\" on files and \"Move to another drive with Charon\" on folders. On Windows 11 they're under Show more options.")))
                    .child(gpui_kit::component::switch::Switch::new("shellmenu").checked(charon_core::shellmenu::installed(base)).on_change(cx.listener(move |_, v: &bool, window, cx| {
                        let r = match std::env::current_exe() {
                            Ok(exe) if *v => charon_core::shellmenu::install(base, &exe),
                            Ok(_) => charon_core::shellmenu::remove(base),
                            Err(e) => Err(e.into()),
                        };
                        match r {
                            Err(e) => alert(window, cx, "Couldn't change the right-click menu", format!("{e:#}")),
                            Ok(()) => toast(window, cx, if *v { "Added to Explorer's right-click menu" } else { "Removed from Explorer's right-click menu" }),
                        }
                        cx.notify();
                    })))
            }), cx))
            .child(settings_card("Updates", self.self_update_settings(cx), cx))
            .child(settings_card(
                "Keyboard",
                v_flex().gap_1().children(
                    [("Ctrl+F", "Search the page"), ("Ctrl+1 … Ctrl+9", "Home, then the first eight pages in the menu"), ("Ctrl+,", "Settings"), ("Shift+F10", "Right-click menu of the focused row")]
                        .map(|(k, what)| h_flex().gap_3().items_start().child(div().w(px(120.)).flex_none().text_size(ui::SM).font_weight(FontWeight::MEDIUM).child(k)).child(div().flex_1().min_w_0().text_size(ui::SM).text_color(muted).child(what))),
                ),
                cx,
            ))
            .child(div().h(px(4.)))
            .child(div().text_size(ui::SM).font_weight(FontWeight::MEDIUM).child("How Charon works"))
            .child(p("Charon moves a program's folder to another drive, then leaves a link (a Windows junction) at the old place. Windows, shortcuts, updaters and uninstallers keep using the old path, and the link sends them to the new drive. The space is freed on C:."))
            .child(p("Every move copies the files first, checks each one, and only then deletes the original. If anything fails, Charon puts everything back. If your PC turns off mid-move, Charon finishes or undoes it the next time it starts."))
            .child(p("Close a program before moving it. Keep the target drive connected: a program on a removed drive won't start until the drive is back."))
            .child(p("Charon never moves Windows' own folders or Microsoft Store apps (use Settings › Apps for those)."))
            .child(p("Anything Charon deletes for you (uninstall leftovers, duplicates, files you pick in What's taking space) goes to the Recycle Bin, and registry keys are saved to a .reg backup first. Clean up junk is the exception: caches and temp files are deleted for good, which is what frees the space."))
            .child(p("Windows options and startup apps are switches: flip them back any time."))
            .child(div().text_size(ui::XS).text_color(muted).child(format!("Version {} · Saved moves: {} · Registry backups: {}", env!("CARGO_PKG_VERSION"), self.store.path().display(), charon_core::uninstall::backup_dir().display())))
            .child(h_flex().gap_2().child({
                let dir = self.store.path().parent().map(|p| p.to_path_buf()).unwrap_or_default();
                Button::new("open-records").small().outline().icon(Icon::new(IconName::FolderOpen)).label("Open Charon's records").on_click(move |_, _, _| {
                    let _ = std::fs::create_dir_all(&dir);
                    let _ = charon_core::tool("explorer.exe").arg(&dir).spawn();
                })
            }).child(Button::new("open-backups").small().outline().icon(Icon::new(IconName::FolderOpen)).label("Open registry backups").on_click(|_, _, _| {
                let dir = charon_core::uninstall::backup_dir();
                let _ = std::fs::create_dir_all(&dir);
                let _ = charon_core::tool("explorer.exe").arg(&dir).spawn();
            })))
    }
}

impl Render for CharonApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.narrow = window.viewport_size().width < px(960.);
        let (title, subtitle) = match self.page {
            Page::Home => ("What do you want to do?", "Pick a task. Nothing changes until you say so."),
            Page::Programs | Page::Games => ("Move programs", "Put big programs on a drive with more room. They open exactly as before, and you can move them back any time."),
            Page::Moved => ("Move programs", "These live on another drive now and still open as usual. Move one back whenever you like."),
            Page::Analyzer => ("What's taking space", "Pick a drive to see its biggest folders and files. Looking changes nothing."),
            Page::Uninstaller => ("Uninstall apps", "Removes an app, then shows the files it left behind so you can delete those too."),
            Page::Cleanup => ("Clean up junk", "Files that Windows and your apps no longer need. What's already ticked is safe to delete."),
            Page::Health => ("PC checkup", "What needs your attention, and how busy your PC is right now."),
            Page::Startup => ("Startup apps", "These open by themselves when you turn on your PC. Switch off the ones you don't need and Windows starts faster. They stay installed."),
            Page::Updates => ("Update apps", "Newer versions of the apps you have. Update one, or all of them at once."),
            Page::Install => ("Install apps", "Tick the apps you want, or start from a ready-made set, then press Install."),
            Page::Tweaks => ("Windows options", "Switch off ads, pop-ups and other small annoyances. You can switch each one back any time."),
            Page::CtxMenu => ("Windows options", "What you see when you right-click a file or folder. Hide what you never use; the programs stay installed."),
            Page::Hash => ("Check a download", "Makes sure a file you downloaded is the real one and arrived undamaged."),
            Page::Dupes => ("Duplicate files", "Finds files you have more than once, even under other names. Keep one; the rest go to the Recycle Bin."),
            Page::About => ("Charon settings", "How Charon looks, updates and keeps your files safe."),
        };
        let content: AnyElement = match self.page {
            Page::Home => self.home_page(cx),
            Page::Programs => self.item_list(&self.programs, IconName::Package, "No programs found.", cx),
            Page::Games => self.item_list(&self.games, IconName::Gamepad2, "No Epic Games games found.", cx),
            Page::Moved => self.moved_list(cx),
            Page::Analyzer => self.analyzer_page(cx),
            Page::Uninstaller => self.uninstall_page(cx),
            Page::Cleanup => self.cleanup_page(cx),
            Page::Health => self.health_page(cx),
            Page::Startup => self.startup_page(cx),
            Page::Updates => self.updates_page(cx),
            Page::Install => self.install_page(cx),
            Page::Tweaks => self.tweaks_page(cx),
            Page::Hash => self.hash_page(cx),
            Page::CtxMenu => self.ctxmenu_page(cx),
            Page::Dupes => self.dupes_page(cx),
            Page::About => self.about(cx).into_any_element(),
        };
        self.maybe_check_self_update();
        let update_banner = self.self_update_banner(cx);
        let show_picker = matches!(self.page, Page::Programs | Page::Games) || (self.page == Page::Moved && !self.moves.is_empty());
        let job = self.job_card(cx);
        let tabs = [MOVE_TABS, WINDOWS_TABS].into_iter().find(|t| t.contains(&self.page)).map(|pages| {
            let tabs = pages.iter().map(|&p| {
                let label = match p {
                    Page::Games => "Epic games".to_string(),
                    Page::Moved if !self.moves.is_empty() => format!("Already moved ({})", self.moves.len()),
                    Page::Moved => "Already moved".into(),
                    Page::Tweaks => "Annoyances".into(),
                    Page::CtxMenu => "Right-click menu".into(),
                    _ => "Programs".into(),
                };
                let b = Button::new(SharedString::from(format!("tab-{label}"))).label(label).on_click(cx.listener(move |this, _, _, cx| {
                    this.page = p;
                    this.refresh();
                    cx.notify();
                }));
                (b, p == self.page)
            }).collect::<Vec<_>>();
            ui::tab_strip(tabs, cx)
        });
        h_flex()
            .track_focus(&self.keys)
            .on_key_down(cx.listener(Self::on_key))
            .size_full()
            .text_size(ui::MD)
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.sidebar(cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(self.header(title, subtitle, cx))
                    .child(v_flex().flex_1().min_h_0().px_5().pt_4().gap_3()
                    .children(tabs)
                    .children(update_banner)
                    .when(!self.admin && self.page != Page::About, |this| {
                        this.child(self.banner(IconName::ShieldAlert, "Charon is not running as administrator, so it can't change Program Files. Right-click Charon and choose Run as administrator.", cx))
                    })
                    .when(self.page == Page::Games && self.epic_running, |this| {
                        this.child(self.banner(IconName::TriangleAlert, "The Epic Games Launcher is running. Quit it (tray icon too) before moving a game.", cx))
                    })
                    .when_some(job, |this, card| this.child(card))
                    .when(show_picker, |this| this.child(self.drive_picker(cx)))
                    .child(content)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{fmt_secs, fmt_size, progress_line};

    #[test]
    fn sizes_read_well() {
        assert_eq!(fmt_size(500), "0 KB");
        assert_eq!(fmt_size(5 * 1024 * 1024), "5 MB");
        assert_eq!(fmt_size(3 * 1024 * 1024 * 1024 / 2), "1.5 GB");
        assert_eq!(fmt_size(12 << 40), "12.0 TB");
        assert_eq!(progress_line(50., 60), "50% · about 1 min left");
        assert_eq!(progress_line(1., 60), "1%");
        assert_eq!(progress_line(-1., 75), "1 min so far");
        assert_eq!(fmt_secs(3700), "1 h 1 min");
    }
}

/// "Last run 2 days ago: freed 1.2 GB" from the weekly cleanup's log, if it ever ran.
fn last_auto_clean() -> Option<String> {
    let log = std::fs::read_to_string(charon_core::cleanup::auto_log()).ok()?;
    let mut parts = log.lines().last()?.split_whitespace();
    let when: u64 = parts.next()?.parse().ok()?;
    let freed: u64 = parts.nth(1)?.parse().ok()?;
    let days = charon_core::store::now_secs().saturating_sub(when) / 86400;
    let ago = match days {
        0 => "today".to_string(),
        1 => "yesterday".to_string(),
        d => format!("{d} days ago"),
    };
    Some(format!("Last run {ago}: freed {}", fmt_size(freed)))
}

/// Right-click menu for anything that shows a file or folder: open its location or copy its path.
pub(crate) fn path_menu<E>(el: E, path: PathBuf) -> AnyElement
where
    E: gpui_kit::component::menu::ContextMenuExt + IntoElement + 'static,
{
    use gpui_kit::component::menu::PopupMenuItem;
    el.context_menu(move |m, _, _| {
        let (open, copy) = (path.clone(), path.clone());
        m.item(PopupMenuItem::new("Open file location").icon(IconName::FolderOpen).on_click(move |_, _, _| analyzer_page::show_in_explorer(&open)))
            .item(PopupMenuItem::new("Copy path").icon(IconName::Copy).on_click(move |_, window, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(copy.display().to_string()));
                toast(window, cx, "Path copied");
            }))
    })
    .into_any_element()
}

fn window_file() -> PathBuf {
    std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_default().join(r"Charon\window.txt")
}

/// "x y width height maximized", as last left by the user.
fn bounds_text(b: WindowBounds) -> Option<String> {
    let (r, max) = match b {
        WindowBounds::Windowed(r) => (r, 0),
        WindowBounds::Maximized(r) => (r, 1),
        WindowBounds::Fullscreen(_) => return None,
    };
    let f = |p: Pixels| f32::from(p).round() as i32;
    // Minimized windows report tiny sizes: not worth keeping.
    (f(r.size.width) >= 400 && f(r.size.height) >= 300).then(|| format!("{} {} {} {} {max}", f(r.origin.x), f(r.origin.y), f(r.size.width), f(r.size.height)))
}

/// The size and place Charon had when it was last used, if it's still on a screen.
pub fn saved_window_bounds(cx: &App) -> Option<WindowBounds> {
    let text = std::fs::read_to_string(window_file()).ok()?;
    let n: Vec<f32> = text.split_whitespace().filter_map(|v| v.parse().ok()).collect();
    let [x, y, w, h, max] = n[..] else { return None };
    let r = Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
    // A monitor may have been unplugged since: only reuse a place that's still visible.
    let visible = cx.displays().iter().any(|d| d.bounds().contains(&point(px(x + 40.), px(y + 20.))));
    visible.then(|| if max == 1.0 { WindowBounds::Maximized(r) } else { WindowBounds::Windowed(r) })
}

/// Test mode only: CHARON_PAGE=health (etc.) opens that page, so pages can be screenshotted without clicking.
fn start_page() -> Page {
    let want = test_root().and_then(|_| std::env::var("CHARON_PAGE").ok()).unwrap_or_default();
    match want.as_str() {
        "programs" => Page::Programs,
        "games" => Page::Games,
        "moved" => Page::Moved,
        "analyzer" => Page::Analyzer,
        "uninstaller" => Page::Uninstaller,
        "cleanup" => Page::Cleanup,
        "health" => Page::Health,
        "startup" => Page::Startup,
        "updates" => Page::Updates,
        "install" => Page::Install,
        "tweaks" => Page::Tweaks,
        "dupes" => Page::Dupes,
        "hash" => Page::Hash,
        "ctxmenu" => Page::CtxMenu,
        "settings" => Page::About,
        _ => Page::Home,
    }
}

/// A friendly empty page: an icon, what's going on, and what to do next.
pub(crate) fn empty_state(icon: IconName, title: impl Into<SharedString>, hint: impl Into<SharedString>, action: Option<AnyElement>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    v_flex()
        .w_full()
        .py_16()
        .gap_2()
        .items_center()
        .child(div().flex().items_center().justify_center().size(px(52.)).mb_2().rounded(theme.radius_lg).border_1().border_color(theme.border).bg(theme.group_box).child(Icon::new(icon).text_color(theme.muted_foreground)))
        .child(div().text_size(ui::MD).font_weight(FontWeight::MEDIUM).child(title.into()))
        .child(div().max_w(px(440.)).text_size(ui::SM).text_center().text_color(theme.muted_foreground).child(hint.into()))
        .children(action.map(|a| div().mt_2().child(a)))
        .into_any_element()
}

/// A titled, bordered group on the Settings page (same look as the Tweaks cards).
fn settings_card(title: &str, body: impl IntoElement, cx: &App) -> Div {
    ui::panel(title, cx)
        .child(body)
}

/// A short success message in the corner: feedback for quick actions that change nothing else on screen.
pub(crate) fn toast(window: &mut Window, cx: &mut App, text: impl Into<SharedString>) {
    window.push_notification(gpui_kit::component::notification::Notification::success(text.into()), cx);
}

fn request_file() -> PathBuf {
    std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_default().join(r"Charon\request.txt")
}

/// Leaves "hash" or "move" and a path for the Charon window to pick up.
pub fn post_request(kind: &str, path: &str) {
    let f = request_file();
    let _ = std::fs::create_dir_all(f.parent().unwrap());
    let _ = std::fs::write(f, format!("{kind}\n{path}"));
}

/// The pending request, if any; only ones a few seconds old, so a stale file never acts later.
fn take_request() -> Option<(String, PathBuf)> {
    let f = request_file();
    let age = std::fs::metadata(&f).ok()?.modified().ok()?.elapsed().ok()?;
    let text = std::fs::read_to_string(&f).ok();
    let _ = std::fs::remove_file(&f);
    if age > Duration::from_secs(60) {
        return None;
    }
    let (kind, path) = text?.split_once('\n').map(|(k, p)| (k.to_string(), PathBuf::from(p.trim())))?;
    path.exists().then_some((kind, path))
}
