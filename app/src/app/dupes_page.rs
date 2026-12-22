//! Duplicates page: find identical files, pick which copies go to the Recycle Bin.

use super::*;
use charon_core::dupes::{self, DupProgress, Group};
use gpui_kit::component::checkbox::Checkbox;
use std::time::Instant;

pub(super) struct Running {
    root: PathBuf,
    progress: Arc<DupProgress>,
    cancel: Arc<AtomicBool>,
    slot: Arc<Mutex<Option<Vec<Group>>>>,
    started: Instant,
}

#[derive(Default)]
pub(super) struct Dupes {
    running: Option<Running>,
    root: Option<PathBuf>,
    groups: Vec<(Group, Vec<bool>)>,
    /// Smallest file size to compare, in MB (0 means the default, 1 MB).
    min_mb: u64,
}



impl CharonApp {
    fn start_dupes(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        if self.dupes.running.is_some() {
            return;
        }
        let min = self.dupes.min_mb.max(1) * 1024 * 1024;
        let (progress, cancel, slot) = (Arc::new(DupProgress::default()), Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(None)));
        {
            let (root, progress, cancel, slot) = (root.clone(), progress.clone(), cancel.clone(), slot.clone());
            std::thread::spawn(move || {
                let g = dupes::find(&root, min, &progress, &cancel);
                *slot.lock().unwrap() = Some(g);
            });
        }
        self.dupes.running = Some(Running { root, progress, cancel, slot, started: Instant::now() });
        cx.notify();
    }

    /// Ticker hook: picks up finished results. Returns true while work is going on.
    pub(super) fn poll_dupes(&mut self) -> bool {
        let Some(run) = &self.dupes.running else { return false };
        let done = run.slot.lock().unwrap().take();
        let root = run.root.clone();
        if let Some(groups) = done {
            self.dupes.root = Some(root);
            self.dupes.groups = groups.into_iter().map(|g| {
                let n = g.files.len();
                (g, vec![false; n])
            }).collect();
            self.dupes.running = None;
        }
        true
    }

    fn pick_dupes_folder(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Search".into()) });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(p))) = paths.await {
                if let Some(p) = p.into_iter().next() {
                    let _ = this.update(cx, |app, cx| app.start_dupes(p, cx));
                }
            }
        })
        .detach();
    }

    fn chosen_dupes(&self) -> Vec<(PathBuf, u64)> {
        self.dupes.groups.iter().flat_map(|(g, on)| g.files.iter().zip(on).filter(|(_, o)| **o).map(|(f, _)| (f.clone(), g.size))).collect()
    }

    fn confirm_recycle_dupes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((g, _)) = self.dupes.groups.iter().find(|(_, on)| on.iter().all(|o| *o)) {
            let name = g.files[0].file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            alert(window, cx, "Keep at least one copy", format!("Every copy of {name} is ticked. Untick the one you want to keep."));
            return;
        }
        let chosen = self.chosen_dupes();
        if chosen.is_empty() {
            return;
        }
        let bytes: u64 = chosen.iter().map(|c| c.1).sum();
        let title: SharedString = if chosen.len() == 1 { "Move 1 copy to the Recycle Bin?".into() } else { format!("Move {} copies to the Recycle Bin?", chosen.len()).into() };
        let desc: SharedString = format!("{} of duplicate files go to the Recycle Bin, so you can restore them. One copy of each file stays where it is.", fmt_size(bytes)).into();
        let entity = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |a, _, _| {
            let (entity, chosen) = (entity.clone(), chosen.clone());
            a.title(title.clone()).description(desc.clone()).ok_text("Move to Recycle Bin").show_cancel(true).on_ok(move |_, window, cx| {
                let paths: Vec<PathBuf> = chosen.iter().map(|c| c.0.clone()).collect();
                let _ = entity.update(cx, |this, cx| {
                    if let Err(e) = charon_core::dupes::check_kept(&this.dupes.groups) {
                        alert(window, cx, "Not deleted", format!("{e:#}"));
                        return;
                    }
                    this.recycle_then(paths.clone(), window, cx, move |this, _| {
                        for (g, on) in &mut this.dupes.groups {
                            g.files.retain(|f| !paths.contains(f));
                            *on = vec![false; g.files.len()];
                        }
                        this.dupes.groups.retain(|(g, _)| g.files.len() > 1);
                    });
                });
                true
            })
        });
    }

    pub(super) fn dupes_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let running = self.dupes.running.is_some();
        let mut top = h_flex().gap_2().items_center().flex_wrap().child(div().text_size(ui::SM).text_color(theme.muted_foreground).child("Look in"));
        let mut places: Vec<(String, PathBuf)> = Vec::new();
        if let Some(t) = test_root() {
            places.push(("Test folder".into(), t.parent().unwrap_or(&t).to_path_buf()));
        } else if let Some(home) = std::env::var_os("USERPROFILE") {
            places.push(("Your files".into(), PathBuf::from(home)));
        }
        places.extend(self.drives.iter().map(|d| (format!("{}:", d.letter), PathBuf::from(format!("{}:\\", d.letter)))));
        for (i, (label, path)) in places.into_iter().enumerate() {
            top = top.child(
                Button::new(SharedString::from(format!("dup-place-{i}")))
                    .small()
                    .outline()
                    .icon(Icon::new(if i == 0 { IconName::User } else { IconName::HardDrive }))
                    .label(label)
                    .disabled(running)
                    .on_click(cx.listener(move |this, _, _, cx| this.start_dupes(path.clone(), cx))),
            );
        }
        top = top.child(Button::new("dup-folder").small().ghost().icon(Icon::new(IconName::FolderOpen)).label("Folder…").disabled(running).on_click(cx.listener(|this, _, _, cx| this.pick_dupes_folder(cx))));
        let current = self.dupes.min_mb.max(1);
        let mut sizes = h_flex().gap_2().items_center().child(div().text_size(ui::SM).text_color(theme.muted_foreground).child("Only files bigger than"));
        for mb in [1u64, 10, 100] {
            let b = Button::new(SharedString::from(format!("dup-min-{mb}"))).small().label(format!("{mb} MB")).disabled(running);
            let b = if current == mb { b.outline().selected(true) } else { b.ghost() };
            sizes = sizes.child(b.on_click(cx.listener(move |this, _, _, cx| {
                this.dupes.min_mb = mb;
                cx.notify();
            })));
        }
        let top = v_flex().gap_2().child(top).child(sizes);

        let body: AnyElement = if let Some(run) = &self.dupes.running {
            let (listed, done, total) = (run.progress.listed.load(Ordering::Relaxed), run.progress.compared.load(Ordering::Relaxed), run.progress.to_compare.load(Ordering::Relaxed));
            let cancel = run.cancel.clone();
            let text = if total == 0 { format!("Listing files… {listed} so far") } else { format!("Comparing {done} of {total}") };
            v_flex()
                .gap_2()
                .p_3()
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.primary)
                .child(h_flex().gap_3().child(div().flex_1().font_weight(FontWeight::MEDIUM).child(format!("Looking for duplicates in {}", run.root.display()))).child(Button::new("dup-stop").small().ghost().label("Stop").on_click(move |_, _, _| cancel.store(true, Ordering::Relaxed))))
                .child(if total == 0 { Progress::new("dup-p").loading(true) } else { Progress::new("dup-p").value(done as f32 * 100. / total as f32) })
                .child(div().text_size(ui::XS).text_color(theme.muted_foreground).child(format!("{text} · {:.0} s", run.started.elapsed().as_secs_f32())))
                .into_any_element()
        } else if self.dupes.root.is_none() {
            empty_state(IconName::Copy, "Pick where to look", "Charon compares files of the size you pick by their contents, not their names. Windows, program folders and AppData are skipped.", None, cx)
        } else if self.dupes.groups.is_empty() {
            empty_state(IconName::CircleCheck, "No duplicates found", "Every file of that size or bigger is unique. Try a smaller minimum size or another folder.", None, cx)
        } else {
            let wasted: u64 = self.dupes.groups.iter().map(|(g, _)| g.wasted()).sum();
            let cards: Vec<AnyElement> = self
                .dupes
                .groups
                .iter()
                .enumerate()
                .take(300)
                .map(|(gi, (g, on))| {
                    let rows: Vec<AnyElement> = g
                        .files
                        .iter()
                        .enumerate()
                        .map(|(fi, f)| {
                            let path = f.clone();
                            path_menu(h_flex()
                                .gap_3()
                                .items_center()
                                .child(Checkbox::new(SharedString::from(format!("dup-{gi}-{fi}"))).checked(on[fi]).on_change(cx.listener(move |this, v: &bool, _, cx| {
                                    this.dupes.groups[gi].1[fi] = *v;
                                    cx.notify();
                                })))
                                .child(div().flex_1().min_w_0().truncate().text_size(ui::SM).child(f.display().to_string()))
                                .child(Button::new(SharedString::from(format!("dup-open-{gi}-{fi}"))).small().ghost().icon(Icon::new(IconName::ExternalLink)).tooltip("Show in Explorer").on_click(move |_, _, _| analyzer_page::show_in_explorer(&path)))
                                , f.clone())
                        })
                        .collect();
                    v_flex()
                        .gap_1()
                        .p_3()
                        .rounded(theme.radius_lg)
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.group_box)
                        .child(
                            h_flex()
                                .gap_3()
                                .items_center()
                                .child(div().flex_1().text_size(ui::SM).font_weight(FontWeight::MEDIUM).child(format!("{} copies, {} each: {} wasted", g.files.len(), fmt_size(g.size), fmt_size(g.wasted()))))
                                .child(Button::new(SharedString::from(format!("dup-keep-{gi}"))).small().ghost().label("Keep the first one").on_click(cx.listener(move |this, _, _, cx| {
                                    let on = &mut this.dupes.groups[gi].1;
                                    for (i, o) in on.iter_mut().enumerate() {
                                        *o = i > 0;
                                    }
                                    cx.notify();
                                })))
                                .child(Button::new(SharedString::from(format!("dup-new-{gi}"))).small().ghost().label("Keep the newest").on_click(cx.listener(move |this, _, _, cx| {
                                    let (g, on) = &mut this.dupes.groups[gi];
                                    let modified = |p: &PathBuf| std::fs::metadata(p).and_then(|m| m.modified()).ok();
                                    let newest = (0..g.files.len()).max_by_key(|&i| modified(&g.files[i])).unwrap_or(0);
                                    for (i, o) in on.iter_mut().enumerate() {
                                        *o = i != newest;
                                    }
                                    cx.notify();
                                }))),
                        )
                        .children(rows)
                        .into_any_element()
                })
                .collect();
            let chosen = self.chosen_dupes();
            let chosen_bytes: u64 = chosen.iter().map(|c| c.1).sum();
            v_flex()
                .flex_1()
                .min_h_0()
                .gap_3()
                .child(div().text_size(ui::SM).text_color(theme.muted_foreground).child(format!(
                    "{} · {} could be freed",
                    if self.dupes.groups.len() == 1 { "1 file has copies".to_string() } else { format!("{} files have copies", self.dupes.groups.len()) },
                    fmt_size(wasted)
                )))
                .child(div().id("dup-list").flex_1().min_h_0().overflow_y_scroll().child(v_flex().gap_2().children(cards)))
                .child(
                    h_flex().pb_4().child(
                        Button::new("dup-recycle")
                            .primary()
                            .icon(Icon::new(IconName::Trash))
                            .label(if chosen.is_empty() { "Tick the copies you don't need".to_string() } else { format!("Move {} to Recycle Bin ({})", chosen.len(), fmt_size(chosen_bytes)) })
                            .disabled(chosen.is_empty() || self.busy())
                            .on_click(cx.listener(|this, _, window, cx| this.confirm_recycle_dupes(window, cx))),
                    ),
                )
                .into_any_element()
        };
        v_flex().flex_1().min_h_0().gap_4().child(top).child(body).into_any_element()
    }
}
