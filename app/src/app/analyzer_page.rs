//! Disk Analyzer page: folder tree by size, treemap, largest files, file types.

use super::*;
use charon_core::analyzer::{self, Scan, ScanProgress};
use std::collections::HashSet;
use std::ops::Range;
use std::time::Instant;
use gpui_kit::component::checkbox::Checkbox;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Tab {
    #[default]
    Folders,
    Files,
    Types,
    Suggestions,
}

pub(super) struct Running {
    root: PathBuf,
    progress: Arc<ScanProgress>,
    cancel: Arc<AtomicBool>,
    slot: Arc<Mutex<Option<Scan>>>,
    started: Instant,
}

#[derive(Default)]
pub(super) struct Analyzer {
    scan: Option<Arc<Scan>>,
    took: f32,
    running: Option<Running>,
    expanded: HashSet<u32>,
    /// Folder tree rows currently shown: (node, depth).
    visible: Vec<(u32, u16)>,
    /// Folder shown in the treemap.
    focus: u32,
    tab: Tab,
    /// Sizes from the previous scan of the same place (for "grew by").
    prev: Option<analyzer::History>,
    /// A folder being moved to another drive from the tree; forgotten once it's a link.
    pending_move: Option<(u32, PathBuf)>,
    /// Largest-files rows ticked for recycling (by path).
    picked: HashSet<PathBuf>,
}

const TREEMAP_ITEMS: usize = 60;

/// Colors for treemap blocks: calm, distinct hues.
fn block_color(i: usize) -> Hsla {
    const HUES: [f32; 8] = [0.58, 0.47, 0.75, 0.08, 0.36, 0.95, 0.13, 0.66];
    hsla(HUES[i % HUES.len()], 0.55, 0.42, 1.0)
}

pub(crate) fn show_in_explorer(path: &Path) {
    let _ = std::process::Command::new("explorer.exe").arg(format!("/select,{}", path.display())).spawn();
}

fn short_count(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1e6)
    } else if n >= 1_000 {
        format!("{:.0}K", n as f64 / 1e3)
    } else {
        n.to_string()
    }
}

impl CharonApp {
    fn start_scan(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        if self.analyzer.running.is_some() {
            return;
        }
        let progress = Arc::new(ScanProgress::default());
        let cancel = Arc::new(AtomicBool::new(false));
        let slot = Arc::new(Mutex::new(None));
        {
            let (root, progress, cancel, slot) = (root.clone(), progress.clone(), cancel.clone(), slot.clone());
            std::thread::spawn(move || {
                let s = analyzer::scan(&root, &progress, &cancel);
                *slot.lock().unwrap() = Some(s);
            });
        }
        self.analyzer.running = Some(Running { root, progress, cancel, slot, started: Instant::now() });
        cx.notify();
    }

    /// Called by the ticker: picks up a finished scan. Returns true if a repaint is needed.
    pub(super) fn poll_scan(&mut self) -> bool {
        let Some(run) = &self.analyzer.running else { return false };
        let done = run.slot.lock().unwrap().take();
        let took = run.started.elapsed().as_secs_f32();
        if let Some(scan) = done {
            let a = &mut self.analyzer;
            a.took = took;
            a.running = None;
            a.expanded = HashSet::from([0]);
            a.focus = 0;
            a.tab = if analyzer::suggestions(&scan).is_empty() { Tab::Folders } else { Tab::Suggestions };
            a.prev = analyzer::History::load(&analyzer::history_dir(), &scan.root);
            if !scan.cancelled {
                let _ = analyzer::History::of(&scan, 4).save(&analyzer::history_dir(), &scan.root);
            }
            a.picked.clear();
            a.scan = Some(Arc::new(scan));
            self.rebuild_visible();
        }
        true
    }

    fn rebuild_visible(&mut self) {
        let a = &mut self.analyzer;
        a.visible.clear();
        let Some(scan) = &a.scan else { return };
        let mut stack = vec![(0u32, 0u16)];
        while let Some((id, depth)) = stack.pop() {
            a.visible.push((id, depth));
            if a.expanded.contains(&id) {
                for &c in scan.nodes[id as usize].children.iter().rev() {
                    stack.push((c, depth + 1));
                }
            }
        }
    }

    fn toggle(&mut self, id: u32, cx: &mut Context<Self>) {
        if !self.analyzer.expanded.remove(&id) {
            self.analyzer.expanded.insert(id);
        }
        self.analyzer.focus = id;
        self.rebuild_visible();
        cx.notify();
    }

    /// Focus a folder in the treemap and open its parents in the tree.
    fn focus(&mut self, id: u32, cx: &mut Context<Self>) {
        if let Some(scan) = self.analyzer.scan.clone() {
            let mut cur = Some(id);
            while let Some(i) = cur {
                self.analyzer.expanded.insert(i);
                cur = scan.nodes[i as usize].parent;
            }
        }
        self.analyzer.focus = id;
        self.rebuild_visible();
        cx.notify();
    }

    /// Asks, then moves a folder (`node`) or a file to the Recycle Bin and updates the totals.
    fn confirm_recycle(&mut self, path: PathBuf, size: u64, node: Option<u32>, window: &mut Window, cx: &mut Context<Self>) {
        if !charon_core::analyzer::can_delete(&path) {
            alert(window, cx, "Charon won't delete this", format!("{} is part of Windows or holds other programs' data.", path.display()));
            return;
        }
        let title: SharedString = format!("Move {} to the Recycle Bin?", path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()).into();
        let desc: SharedString = format!("{}\n\n{} goes to the Recycle Bin, so you can restore it. Empty the Recycle Bin to get the space back.", path.display(), fmt_size(size)).into();
        let entity = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |a, _, _| {
            let (entity, path) = (entity.clone(), path.clone());
            a.title(title.clone()).description(desc.clone()).ok_text("Move to Recycle Bin").show_cancel(true).on_ok(move |_, window, cx| {
                match charon_core::uninstall::recycle(std::slice::from_ref(&path)) {
                    Ok(()) => {
                        let _ = entity.update(cx, |this, cx| {
                            if let Some(scan) = this.analyzer.scan.as_mut() {
                                let scan = Arc::make_mut(scan);
                                match node {
                                    Some(id) => scan.forget_dir(id),
                                    None => scan.forget_file(&path, size),
                                }
                            }
                            this.rebuild_visible();
                            cx.notify();
                        });
                    }
                    Err(e) => alert(window, cx, "Couldn't delete it", format!("{e:#}")),
                }
                true
            })
        });
    }

    /// After a job: a folder moved from the tree no longer takes space on the scanned drive.
    pub(super) fn after_analyzer_move(&mut self) {
        if let Some((id, path)) = self.analyzer.pending_move.take() {
            if is_link(&path) {
                if let Some(scan) = self.analyzer.scan.as_mut() {
                    Arc::make_mut(scan).forget_dir(id);
                }
                self.rebuild_visible();
            }
        }
    }

    /// Recycles all ticked largest files at once and updates the totals.
    fn confirm_recycle_picked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(scan) = self.analyzer.scan.clone() else { return };
        let files: Vec<(PathBuf, u64)> = scan.largest.iter().filter(|f| self.analyzer.picked.contains(&f.path) && analyzer::can_delete(&f.path)).map(|f| (f.path.clone(), f.size)).collect();
        if files.is_empty() {
            return;
        }
        let total: u64 = files.iter().map(|f| f.1).sum();
        let title: SharedString = format!("Move {} files to the Recycle Bin?", files.len()).into();
        let desc: SharedString = format!("{} goes to the Recycle Bin, so you can restore it. Empty the Recycle Bin to get the space back.", fmt_size(total)).into();
        let entity = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |a, _, _| {
            let (entity, files) = (entity.clone(), files.clone());
            a.title(title.clone()).description(desc.clone()).ok_text("Move to Recycle Bin").show_cancel(true).on_ok(move |_, window, cx| {
                let paths: Vec<PathBuf> = files.iter().map(|f| f.0.clone()).collect();
                match charon_core::uninstall::recycle(&paths) {
                    Ok(()) => {
                        let _ = entity.update(cx, |this, cx| {
                            if let Some(scan) = this.analyzer.scan.as_mut() {
                                let scan = Arc::make_mut(scan);
                                for (p, size) in &files {
                                    scan.forget_file(p, *size);
                                }
                            }
                            this.analyzer.picked.clear();
                            cx.notify();
                        });
                    }
                    Err(e) => alert(window, cx, "Couldn't delete them", format!("{e:#}")),
                }
                true
            })
        });
    }

    fn pick_folder_and_scan(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Scan".into()) });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await {
                if let Some(p) = paths.into_iter().next() {
                    let _ = this.update(cx, |app, cx| app.start_scan(p, cx));
                }
            }
        })
        .detach();
    }

    pub(super) fn analyzer_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let scanning = self.analyzer.running.is_some();
        let mut top = h_flex().gap_2().items_center().flex_wrap().child(div().text_sm().text_color(theme.muted_foreground).child("Scan"));
        for d in &self.drives {
            let letter = d.letter;
            top = top.child(
                Button::new(SharedString::from(format!("scan-{letter}")))
                    .small()
                    .outline()
                    .icon(Icon::new(IconName::HardDrive))
                    .label(format!("{letter}:  {} used", fmt_size(d.total.saturating_sub(d.free))))
                    .disabled(scanning)
                    .on_click(cx.listener(move |this, _, _, cx| this.start_scan(PathBuf::from(format!("{letter}:\\")), cx))),
            );
        }
        top = top.child(
            Button::new("scan-folder").small().ghost().icon(Icon::new(IconName::FolderOpen)).label("Folder…").disabled(scanning).on_click(cx.listener(|this, _, _, cx| this.pick_folder_and_scan(cx))),
        );

        let body: AnyElement = if let Some(run) = &self.analyzer.running {
            let files = run.progress.files.load(Ordering::Relaxed);
            let bytes = run.progress.bytes.load(Ordering::Relaxed);
            let cancel = run.cancel.clone();
            v_flex()
                .gap_2()
                .p_4()
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.primary)
                .child(
                    h_flex()
                        .gap_3()
                        .items_center()
                        .child(div().flex_1().font_weight(FontWeight::MEDIUM).child(format!("Scanning {}", run.root.display())))
                        .child(Button::new("cancel-scan").small().ghost().label("Stop").on_click(move |_, _, _| cancel.store(true, Ordering::Relaxed))),
                )
                .child(Progress::new("scan-progress").loading(true))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("{} files · {} · {:.0} s", short_count(files), fmt_size(bytes), run.started.elapsed().as_secs_f32())),
                )
                .into_any_element()
        } else if let Some(scan) = self.analyzer.scan.clone() {
            self.results(scan, cx)
        } else {
            div()
                .py_8()
                .text_color(theme.muted_foreground)
                .child("Pick a drive to see what's using its space. Nothing is changed. Charon only reads.")
                .into_any_element()
        };
        v_flex().flex_1().min_h_0().gap_4().child(top).child(body).into_any_element()
    }

    fn results(&mut self, scan: Arc<Scan>, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let root = &scan.nodes[0];
        let mut summary = format!(
            "{} · {} in {} files and {} folders · {:.1} s",
            scan.root.display(),
            fmt_size(root.size),
            short_count(root.files),
            short_count(scan.nodes.len() as u64),
            self.analyzer.took
        );
        if scan.unreadable > 0 {
            summary.push_str(&format!(" · {} folders couldn't be read", scan.unreadable));
        }
        if scan.cancelled {
            summary.push_str(" · stopped early, totals are partial");
        }
        if let Some(h) = &self.analyzer.prev {
            let days = charon_core::store::now_secs().saturating_sub(h.when) / 86400;
            let when = match days {
                0 => "earlier today".to_string(),
                1 => "yesterday".to_string(),
                d => format!("{d} days ago"),
            };
            if let Some(c) = h.change(&scan.root, root.size) {
                let sign = if c >= 0 { "+" } else { "−" };
                summary.push_str(&format!(" · {sign}{} since the scan {when}", fmt_size(c.unsigned_abs())));
            }
        }
        let tab = self.analyzer.tab;
        let tab_button = |id: &'static str, label: &'static str, t: Tab, cx: &mut Context<Self>| {
            let b = Button::new(id).small().label(label);
            let b = if tab == t { b.primary() } else { b.ghost() };
            b.on_click(cx.listener(move |this, _, _, cx| {
                this.analyzer.tab = t;
                cx.notify();
            }))
        };
        let tabs = h_flex()
            .gap_1()
            .child(tab_button("tab-sugg", "Suggestions", Tab::Suggestions, cx))
            .child(tab_button("tab-folders", "Folders", Tab::Folders, cx))
            .child(tab_button("tab-files", "Largest files", Tab::Files, cx))
            .child(tab_button("tab-types", "File types", Tab::Types, cx));
        let summary_line = div().text_xs().text_color(theme.muted_foreground).child(summary);
        let content = match tab {
            Tab::Folders => h_flex()
                .flex_1()
                .min_h_0()
                .gap_4()
                .child(self.folder_tree(cx))
                .child(self.treemap(scan.clone(), cx))
                .into_any_element(),
            Tab::Files => self.largest_files(scan.clone(), cx),
            Tab::Types => self.file_types(scan.clone(), cx),
            Tab::Suggestions => self.suggestions_view(scan.clone(), cx),
        };
        v_flex().flex_1().min_h_0().gap_3().child(tabs).child(summary_line).child(content).into_any_element()
    }

    fn folder_tree(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let count = self.analyzer.visible.len();
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(
                uniform_list("folder-tree", count, cx.processor(|this, range: Range<usize>, _window, cx| this.tree_rows(range, cx)))
                    .size_full(),
            )
            .into_any_element()
    }

    fn tree_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(scan) = self.analyzer.scan.clone() else { return Vec::new() };
        let theme = cx.theme().clone();
        range
            .filter_map(|i| self.analyzer.visible.get(i).copied())
            .map(|(id, depth)| {
                let n = &scan.nodes[id as usize];
                let parent_size = n.parent.map(|p| scan.nodes[p as usize].size).unwrap_or(n.size).max(1);
                let share = n.size as f32 / parent_size as f32;
                let open = self.analyzer.expanded.contains(&id);
                let focused = self.analyzer.focus == id;
                let has_kids = !n.children.is_empty();
                let path = scan.path_of(id);
                let menu_path = path.clone();
                path_menu(h_flex()
                    .id(SharedString::from(format!("node-{id}")))
                    .w_full()
                    .h(px(30.))
                    .px_2()
                    .gap_2()
                    .items_center()
                    .rounded(theme.radius)
                    .when(focused, |d| d.bg(theme.secondary))
                    .hover(|d| d.bg(theme.secondary.opacity(0.6)))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle(id, cx)))
                    .child(div().w(px(depth as f32 * 14.)))
                    .child(
                        Icon::new(if !has_kids { IconName::Dot } else if open { IconName::ChevronDown } else { IconName::ChevronRight })
                            .small()
                            .text_color(theme.muted_foreground),
                    )
                    .child(div().flex_1().min_w_0().truncate().text_sm().child(n.name.clone()))
                    .child(
                        div()
                            .w(px(48.))
                            .h(px(6.))
                            .rounded_full()
                            .bg(theme.secondary)
                            .child(div().h_full().rounded_full().bg(theme.primary).w(relative(share.clamp(0.0, 1.0)))),
                    )
                    .child(div().w(px(72.)).text_sm().text_right().child(fmt_size(n.size)))
                    .child({
                        // Grew or shrank by 100 MB or more since the last scan.
                        let change = self.analyzer.prev.as_ref().and_then(|h| h.change(&path, n.size)).filter(|c| c.unsigned_abs() >= 100 * 1024 * 1024);
                        div().w(px(64.)).text_xs().text_right().children(change.map(|c| {
                            let text = if c > 0 { format!("+{}", fmt_size(c as u64)) } else { format!("−{}", fmt_size(c.unsigned_abs())) };
                            div().text_color(if c > 0 { theme.warning } else { theme.success }).child(text)
                        }))
                    })
                    .child({
                        // Move to the drive picked on the Programs page, if it's another drive.
                        let target = self.target.filter(|t| charon_core::drives::letter_of(&path) != Some(*t));
                        let movable = n.parent.is_some() && target.is_some() && self.admin && scan::can_move(&path).is_ok() && n.size >= 50 * 1024 * 1024;
                        let path = path.clone();
                        div().w(px(22.)).when(movable, |d| {
                            d.child(
                                Button::new(SharedString::from(format!("mv-{id}")))
                                    .xsmall()
                                    .ghost()
                                    .icon(Icon::new(IconName::ArrowLeftRight))
                                    .tooltip(format!("Move to {}: (keeps working through a link)", target.unwrap_or('?')))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.analyzer.pending_move = Some((id, path.clone()));
                                        this.offer_folder_move(path.clone(), window, cx)
                                    })),
                            )
                        })
                    })
                    .child({
                        let path = path.clone();
                        Button::new(SharedString::from(format!("open-{id}")))
                            .xsmall()
                            .ghost()
                            .icon(Icon::new(IconName::ExternalLink))
                            .tooltip("Show in Explorer")
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation(); // don't also open/close the row
                                show_in_explorer(&path)
                            })
                    })
                    // Same width with or without the trash button, so the columns line up.
                    .when(n.parent.is_none() || !charon_core::analyzer::can_delete(&path), |d| d.child(div().w(px(22.))))
                    .when(n.parent.is_some() && charon_core::analyzer::can_delete(&path), |d| {
                        let size = n.size;
                        d.child(
                            Button::new(SharedString::from(format!("del-{id}")))
                                .xsmall()
                                .ghost()
                                .icon(Icon::new(IconName::Trash))
                                .tooltip("Move to Recycle Bin")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.confirm_recycle(path.clone(), size, Some(id), window, cx)
                                })),
                        )
                    })
                    , menu_path)
            })
            .collect()
    }

    fn treemap(&mut self, scan: Arc<Scan>, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let focus = self.analyzer.focus;
        let node = &scan.nodes[focus as usize];
        // Blocks: biggest sub-folders, then "files here", then everything else lumped together.
        let mut items: Vec<(Option<u32>, String, u64)> =
            node.children.iter().take(TREEMAP_ITEMS).map(|&c| (Some(c), scan.nodes[c as usize].name.clone(), scan.nodes[c as usize].size)).collect();
        let rest: u64 = node.children.iter().skip(TREEMAP_ITEMS).map(|&c| scan.nodes[c as usize].size).sum();
        if node.own_bytes > 0 {
            items.push((None, "Files in this folder".into(), node.own_bytes));
        }
        if rest > 0 {
            items.push((None, "Other folders".into(), rest));
        }
        items.sort_by(|a, b| b.2.cmp(&a.2));
        const W: f32 = 1000.0;
        const H: f32 = 700.0;
        let rects = analyzer::treemap(&items.iter().map(|i| i.2).collect::<Vec<_>>(), W, H);
        let blocks: Vec<AnyElement> = items
            .iter()
            .zip(rects)
            .enumerate()
            .filter(|(_, (_, r))| r.2 > 0.0 && r.3 > 0.0)
            .map(|(i, ((id, name, size), r))| {
                let label = r.2 > 90.0 && r.3 > 40.0;
                let target = *id;
                div()
                    .id(SharedString::from(format!("tm-{i}")))
                    .absolute()
                    .left(relative(r.0 / W))
                    .top(relative(r.1 / H))
                    .w(relative(r.2 / W))
                    .h(relative(r.3 / H))
                    .p(px(1.))
                    .child(
                        div()
                            .size_full()
                            .rounded(px(4.))
                            .overflow_hidden()
                            .p_1()
                            .bg(if target.is_some() { block_color(i) } else { theme.muted })
                            .hover(|d| d.opacity(0.85))
                            .text_color(gpui_kit::white())
                            .when(label, |d| {
                                d.child(div().text_xs().font_weight(FontWeight::MEDIUM).truncate().child(name.clone()))
                                    .child(div().text_xs().opacity(0.8).child(fmt_size(*size)))
                            }),
                    )
                    .tooltip({
                        let text: SharedString = format!("{name}\n{}", fmt_size(*size)).into();
                        move |window, cx| gpui_kit::component::tooltip::Tooltip::new(text.clone()).build(window, cx)
                    })
                    .when_some(target, |d, t| d.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| this.focus(t, cx))))
                    .into_any_element()
            })
            .collect();
        let up = node.parent;
        let path = scan.path_of(focus);
        v_flex()
            .w(relative(0.40))
            .h_full()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        Button::new("tm-up")
                            .xsmall()
                            .ghost()
                            .icon(Icon::new(IconName::ArrowUp))
                            .tooltip("Up one folder")
                            .disabled(up.is_none())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(p) = up {
                                    this.focus(p, cx)
                                }
                            })),
                    )
                    .child(div().flex_1().min_w_0().truncate().text_sm().child(path.display().to_string()))
                    .child(div().text_sm().text_color(theme.muted_foreground).child(fmt_size(node.size))),
            )
            .child(div().relative().flex_1().min_h_0().rounded(theme.radius_lg).overflow_hidden().children(blocks))
            .into_any_element()
    }

    fn largest_files(&mut self, scan: Arc<Scan>, cx: &mut Context<Self>) -> AnyElement {
        if scan.largest.is_empty() {
            return div().py_8().text_color(cx.theme().muted_foreground).child("No files over 10 MB here.").into_any_element();
        }
        let q = self.file_query.lock().unwrap().clone();
        let matches: Arc<Vec<usize>> = Arc::new((0..scan.largest.len()).filter(|&i| q.is_empty() || scan.largest[i].path.to_string_lossy().to_lowercase().contains(&q)).collect());
        let count = matches.len();
        let shown: u64 = matches.iter().map(|&i| scan.largest[i].size).sum();
        let header = h_flex()
            .gap_3()
            .items_center()
            .child(div().w(px(320.)).child(gpui_kit::component::input::Input::new(&self.file_filter).prefix(Icon::new(IconName::Search).small()).cleanable(true)))
            .child(div().text_sm().text_color(cx.theme().muted_foreground).child(format!("{count} files · {}", fmt_size(shown))))
            .when(!self.analyzer.picked.is_empty(), |d| {
                let n = self.analyzer.picked.len();
                d.child(Button::new("recycle-picked").small().primary().icon(Icon::new(IconName::Trash)).label(format!("Move {n} to Recycle Bin")).on_click(cx.listener(|this, _, window, cx| this.confirm_recycle_picked(window, cx))))
            })
            .child(Button::new("export-largest").small().ghost().icon(Icon::new(IconName::Download)).label("Export CSV").on_click(cx.listener({
                let matches = matches.clone();
                move |this, _, _, cx| {
                    let Some(scan) = this.analyzer.scan.clone() else { return };
                    // Path, size in bytes; quotes doubled so names with commas stay in one cell.
                    let mut csv = String::from("Path,Bytes\n");
                    for &i in matches.iter() {
                        let f = &scan.largest[i];
                        csv.push_str(&format!("\"{}\",{}\n", f.path.display().to_string().replace('"', "\"\""), f.size));
                    }
                    let home = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default().join("Documents");
                    let target = cx.prompt_for_new_path(&home, Some("largest-files.csv"));
                    cx.spawn(async move |_, _| {
                        if let Ok(Ok(Some(p))) = target.await {
                            let _ = std::fs::write(p, csv);
                        }
                    })
                    .detach();
                }
            })));
        let list = uniform_list(
            "largest-files",
            count,
            cx.processor(move |this, range: Range<usize>, _window, cx| {
                let theme = cx.theme().clone();
                let Some(scan) = this.analyzer.scan.clone() else { return Vec::new() };
                range
                    .filter_map(|i| matches.get(i).copied())
                    .filter_map(|i| scan.largest.get(i).map(|f| (i, f.clone())))
                    .map(|(i, f)| {
                        let name = f.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        let folder = f.path.parent().map(|p| p.display().to_string()).unwrap_or_default();
                        let path = f.path.clone();
                        let menu_path = path.clone();
                        path_menu(h_flex()
                            .w_full()
                            .h(px(44.))
                            .px_2()
                            .gap_3()
                            .items_center()
                            .child(div().w(px(20.)).when(charon_core::analyzer::can_delete(&f.path), |d| {
                                let p = f.path.clone();
                                d.child(Checkbox::new(SharedString::from(format!("lfpick-{i}"))).checked(this.analyzer.picked.contains(&f.path)).on_change(cx.listener(move |this, v: &bool, _, cx| {
                                    if *v {
                                        this.analyzer.picked.insert(p.clone());
                                    } else {
                                        this.analyzer.picked.remove(&p);
                                    }
                                    cx.notify();
                                })))
                            }))
                            .child(Icon::new(IconName::File).text_color(theme.muted_foreground))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(div().truncate().text_sm().child(name))
                                    .child(div().truncate().text_xs().text_color(theme.muted_foreground).child(folder)),
                            )
                            .child(div().w(px(80.)).text_sm().text_right().child(fmt_size(f.size)))
                            .child({
                                let path = path.clone();
                                Button::new(SharedString::from(format!("lf-{i}")))
                                    .xsmall()
                                    .ghost()
                                    .icon(Icon::new(IconName::ExternalLink))
                                    .tooltip("Show in Explorer")
                                    .on_click(move |_, _, _| show_in_explorer(&path))
                            })
                            .child(div().w(px(22.)).when(charon_core::analyzer::can_delete(&path), |d| {
                                d.child(
                                    Button::new(SharedString::from(format!("lfdel-{i}")))
                                        .xsmall()
                                        .ghost()
                                        .icon(Icon::new(IconName::Trash))
                                        .tooltip("Move to Recycle Bin")
                                        .on_click(cx.listener(move |this, _, window, cx| this.confirm_recycle(path.clone(), f.size, None, window, cx))),
                                )
                            }))
                            , menu_path)
                    })
                    .collect()
            }),
        )
        .flex_1();
        v_flex().flex_1().min_h_0().gap_3().child(header).child(list).into_any_element()
    }

    fn file_types(&mut self, scan: Arc<Scan>, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let total = scan.nodes[0].size.max(1);
        let rows: Vec<AnyElement> = scan
            .types
            .iter()
            .take(200)
            .enumerate()
            .map(|(i, t)| {
                let share = t.bytes as f32 / total as f32;
                let ext = if t.ext.is_empty() { "(no extension)".to_string() } else { format!(".{}", t.ext) };
                let query = if t.ext.is_empty() { String::new() } else { format!(".{}", t.ext) };
                h_flex()
                    .id(SharedString::from(format!("type-{i}")))
                    .cursor_pointer()
                    .hover(|d| d.bg(theme.secondary.opacity(0.6)))
                    .rounded(theme.radius)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        // Show just this type in Largest files.
                        *this.file_query.lock().unwrap() = query.to_lowercase();
                        let q = query.clone();
                        this.file_filter.update(cx, |s, cx| s.set_value(q, window, cx));
                        this.analyzer.tab = Tab::Files;
                        cx.notify();
                    }))
                    .h(px(30.))
                    .px_2()
                    .gap_3()
                    .items_center()
                    .child(div().w(px(10.)).h(px(10.)).rounded_full().bg(block_color(i)))
                    .child(div().w(px(160.)).truncate().text_sm().child(ext))
                    .child(div().flex_1().h(px(6.)).rounded_full().bg(theme.secondary).child(div().h_full().rounded_full().bg(block_color(i)).w(relative(share.clamp(0.0, 1.0)))))
                    .child(div().w(px(90.)).text_xs().text_color(theme.muted_foreground).text_right().child(format!("{} files", short_count(t.count))))
                    .child(div().w(px(80.)).text_sm().text_right().child(fmt_size(t.bytes)))
                    .into_any_element()
            })
            .collect();
        div().id("file-types").flex_1().min_h_0().overflow_y_scroll().child(v_flex().children(rows)).into_any_element()
    }
}

impl CharonApp {
    fn suggestions_view(&mut self, scan: Arc<Scan>, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let list = analyzer::suggestions(&scan);
        if list.is_empty() {
            return div().py_8().text_color(theme.muted_foreground).child("Nothing stands out here. Look through Folders and Largest files for anything you don't need.").into_any_element();
        }
        let total: u64 = list.iter().map(|s| s.size).sum();
        let rows: Vec<Div> = list
            .into_iter()
            .enumerate()
            .map(|(i, s)| {
                let (icon, action): (IconName, AnyElement) = match s.advice {
                    analyzer::Advice::Move => {
                        let (id, path) = (s.node, s.path.clone());
                        let target = self.target.filter(|t| charon_core::drives::letter_of(&path) != Some(*t));
                        (
                            IconName::ArrowLeftRight,
                            Button::new(SharedString::from(format!("sg-{i}")))
                                .small()
                                .primary()
                                .label(match target { Some(t) => format!("Move to {t}:"), None => "Move".into() })
                                .disabled(target.is_none() || !self.admin || self.busy())
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.analyzer.pending_move = Some((id, path.clone()));
                                    this.offer_folder_move(path.clone(), window, cx)
                                }))
                                .into_any_element(),
                        )
                    }
                    analyzer::Advice::Clean => (
                        IconName::Sparkles,
                        Button::new(SharedString::from(format!("sg-{i}"))).small().outline().label("Open Cleanup").on_click(cx.listener(|this, _, _, cx| {
                            this.page = Page::Cleanup;
                            cx.notify();
                        })).into_any_element(),
                    ),
                    analyzer::Advice::Tip => (IconName::Info, div().into_any_element()),
                };
                // Like `row`, but the advice wraps: for tips it's the whole point.
                h_flex()
                    .gap_3()
                    .items_center()
                    .px_4()
                    .py_3()
                    .rounded(theme.radius_lg)
                    .border_1()
                    .border_color(theme.border)
                    .child(Icon::new(icon).text_color(theme.muted_foreground))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().font_weight(FontWeight::MEDIUM).child(s.title.clone()))
                            .child(div().truncate().text_xs().text_color(theme.muted_foreground).child(s.path.display().to_string()))
                            .child(div().text_xs().child(s.text.clone())),
                    )
                    .child(div().text_sm().text_color(theme.muted_foreground).child(fmt_size(s.size)))
                    .child(action)
            })
            .collect();
        v_flex()
            .flex_1()
            .min_h_0()
            .gap_3()
            .child(div().text_sm().text_color(theme.muted_foreground).child(format!("{} could be freed here. Moves keep everything working through a link.", fmt_size(total))))
            .child(div().id("suggestions").flex_1().min_h_0().overflow_y_scroll().child(v_flex().gap_2().pb_4().children(rows)))
            .into_any_element()
    }
}
