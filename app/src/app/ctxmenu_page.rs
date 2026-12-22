//! Right-click menu page: switch off what programs added to Explorer's menu, and back on.

use super::*;
use charon_core::ctxmenu::{self, Entry, Kind, Roots};
use gpui_kit::component::switch::Switch;

#[derive(Default)]
pub(super) struct CtxMenu {
    entries: Vec<Entry>,
    loaded: bool,
    /// An extension changed: Explorer only rereads them when it restarts.
    restart_hint: bool,
    error: Option<String>,
}

/// Test mode uses scratch keys (the ones Settings' test-mode menu switch writes), never the real menu.
fn roots() -> Roots {
    if test_root().is_some() {
        Roots { classes: vec![(charon_core::uninstall::Hive::Hkcu, r"Software\CharonTestClasses".into())], blocked: (charon_core::uninstall::Hive::Hkcu, r"Software\CharonTestBlocked".into()) }
    } else {
        Roots::real()
    }
}

/// The program behind an entry, for a readable second line: "7-Zip" from C:\Program Files\7-Zip\7-zip.dll.
/// The file behind an entry: an extension's DLL path as is, a menu item's program from its command line.
fn target(e: &Entry) -> PathBuf {
    match e.kind {
        Kind::Handler { .. } => PathBuf::from(&e.command),
        Kind::Verb { .. } => charon_core::uninstall::split_command(&e.command).map(|(x, _)| PathBuf::from(x)).unwrap_or_else(|| PathBuf::from(&e.command)),
    }
}

fn owner(e: &Entry) -> String {
    let exe = target(e);
    let p = exe.as_path();
    let parent = p.parent().and_then(|d| d.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    if parent.starts_with("Program Files") {
        return String::new();
    }
    // Versioned folders (OneDrive\26.218...) say less than the one above them.
    if parent == "WinUI3Apps" || parent.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return p.parent().and_then(|d| d.parent()).and_then(|d| d.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or(parent);
    }
    parent
}

impl CharonApp {
    fn load_ctxmenu(&mut self) {
        self.ctxmenu.entries = ctxmenu::list(&roots());
        self.ctxmenu.loaded = true;
    }

    fn toggle_ctx(&mut self, group: Vec<Entry>, on: bool, cx: &mut Context<Self>) {
        let r = roots();
        let errors: Vec<String> = group.iter().filter_map(|e| ctxmenu::set_enabled(&r, e, on).err().map(|x| format!("{x:#}"))).collect();
        self.ctxmenu.restart_hint |= group.iter().any(|e| matches!(e.kind, Kind::Handler { .. }));
        self.ctxmenu.error = errors.first().cloned();
        self.load_ctxmenu();
        cx.notify();
    }

    pub(super) fn ctxmenu_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if !self.ctxmenu.loaded {
            self.load_ctxmenu();
        }
        let theme = cx.theme().clone();
        // One row per program and name, covering every place it shows up.
        let mut groups: Vec<(String, String, Vec<Entry>)> = Vec::new();
        for e in &self.ctxmenu.entries {
            let who = owner(e);
            match groups.iter_mut().find(|(n, o, _)| *n == e.name && *o == who) {
                Some(g) => g.2.push(e.clone()),
                None => groups.push((e.name.clone(), who, vec![e.clone()])),
            }
        }
        let on = groups.iter().filter(|g| g.2.iter().all(|e| e.enabled)).count();
        let rows: Vec<AnyElement> = groups
            .into_iter()
            .enumerate()
            .map(|(i, (name, who, group))| {
                // An extension's own name is often a code word ("EPP"); the program it belongs to says more.
                let (name, who) = if matches!(group[0].kind, Kind::Handler { .. }) && !who.is_empty() { (who, name) } else { (name, who) };
                let enabled = group.iter().all(|e| e.enabled);
                let places = group.iter().map(|e| e.place).collect::<Vec<_>>().join(", ");
                let ext = matches!(group[0].kind, Kind::Handler { .. });
                let path = target(&group[0]);
                let row = h_flex()
                    .gap_3()
                    .items_center()
                    .px_3()
                    .py_2()
                    .child(Icon::new(if ext { IconName::Puzzle } else { IconName::SquareMousePointer }).text_color(theme.muted_foreground))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_size(ui::SM).font_weight(FontWeight::MEDIUM).truncate().child(name))
                            .child(div().text_size(ui::XS).text_color(theme.muted_foreground).truncate().child(if who.is_empty() { format!("Shows on: {places}") } else { format!("{who}  ·  shows on: {places}") })),
                    )
                    .child(div().text_size(ui::XS).text_color(theme.muted_foreground).child(if enabled { "Shown" } else { "Hidden" }))
                    .child(Switch::new(SharedString::from(format!("ctx-{i}"))).checked(enabled).on_change(cx.listener(move |this, v: &bool, _, cx| this.toggle_ctx(group.clone(), *v, cx))));
                if path.exists() { path_menu(row, path) } else { row.into_any_element() }
            })
            .collect();
        let total = rows.len();
        v_flex()
            .flex_1()
            .min_h_0()
            .gap_3()
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(div().text_size(ui::SM).text_color(theme.muted_foreground).child(format!("{on} of {total} shown")))
                    .child(Button::new("ctx-refresh").small().ghost().icon(Icon::new(IconName::RefreshCw)).tooltip("Look again").on_click(cx.listener(|this, _, _, cx| {
                        this.load_ctxmenu();
                        cx.notify();
                    }))),
            )
            .when(self.ctxmenu.restart_hint, |d| {
                d.child(
                    h_flex()
                        .gap_3()
                        .items_center()
                        .child(div().text_size(ui::SM).child("Some changes show after the taskbar restarts."))
                        .child(Button::new("ctx-restart").small().outline().label("Restart taskbar").disabled(test_root().is_some()).on_click(cx.listener(|this, _, window, cx| this.confirm_restart_explorer(window, cx)))),
                )
            })
            .children(self.ctxmenu.error.clone().map(|e| div().text_size(ui::SM).text_color(theme.danger).child(e)))
            .child(div().id("ctx-list").flex_1().min_h_0().overflow_y_scroll().child(v_flex().when(total == 0, |d| d.child(empty_state(IconName::SquareMousePointer, "Nothing added", "No program has added entries to Explorer's right-click menu. Windows' own entries aren't listed, so they can't be hidden by mistake.", None, cx))).children(ui::list_panel(rows, cx))))
            .into_any_element()
    }
}
