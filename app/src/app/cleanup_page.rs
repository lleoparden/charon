//! Cleanup page: junk categories with sizes, tick and clean.

use super::*;
use charon_core::cleanup::{self, Target};
use gpui_kit::component::checkbox::Checkbox;

#[derive(Default)]
pub(super) struct Cleanup {
    targets: Vec<Target>,
    chosen: Vec<bool>,
    /// Filled in by a worker thread; None while measuring.
    sizes: Arc<Mutex<Vec<Option<u64>>>>,
    loaded: bool,
    /// Category whose folder list is shown.
    open: Option<usize>,
}

fn current_targets() -> Vec<Target> {
    match test_root() {
        Some(r) => cleanup::test_targets(&r.with_file_name("Caches")),
        None => cleanup::targets(),
    }
}

impl CharonApp {
    fn measure_junk(&mut self) {
        let targets = current_targets();
        let c = &mut self.cleanup;
        c.chosen = targets.iter().map(|t| t.default_on && (!t.admin || self.admin)).collect();
        *c.sizes.lock().unwrap() = vec![None; targets.len()];
        c.targets = targets.clone();
        c.loaded = true;
        let (sizes, shared) = (c.sizes.clone(), self.shared.clone());
        std::thread::spawn(move || {
            for (i, t) in targets.iter().enumerate() {
                let b = cleanup::measure(t);
                sizes.lock().unwrap()[i] = Some(b);
                shared.lock().unwrap().dirty = true;
            }
        });
    }

    fn chosen_bytes(&self) -> u64 {
        let sizes = self.cleanup.sizes.lock().unwrap();
        let t = &self.cleanup.targets;
        self.cleanup.chosen.iter().zip(sizes.iter()).enumerate().filter(|(i, (on, _))| **on && t.get(*i).is_some_and(bytes_target)).filter_map(|(_, (_, s))| *s).sum()
    }

    fn confirm_clean(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen: Vec<Target> = self.cleanup.targets.iter().zip(&self.cleanup.chosen).filter(|(_, on)| **on).map(|(t, _)| t.clone()).collect();
        if chosen.is_empty() {
            return;
        }
        let names = chosen.iter().map(|t| t.name).collect::<Vec<_>>().join(", ");
        let title: SharedString = format!("Clean {}?", fmt_size(self.chosen_bytes())).into();
        let recycles = chosen.iter().any(|t| matches!(t.kind, cleanup::Kind::OldFiles(_)));
        let how = if recycles { "Caches and temp files are deleted for good; old downloads go to the Recycle Bin." } else { "These are deleted for good, which is what frees the space." };
        let desc: SharedString = format!("Charon will clean: {names}.\n\n{how} Files that are in use are skipped. Close your browsers first if browser caches are ticked.").into();
        let entity = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |a, _, _| {
            let (entity, chosen) = (entity.clone(), chosen.clone());
            a.title(title.clone()).description(desc.clone()).ok_text("Clean").show_cancel(true).on_ok(move |_, _, cx| {
                let chosen = chosen.clone();
                let _ = entity.update(cx, |this, cx| this.start_clean(chosen, cx));
                true
            })
        });
    }

    fn start_clean(&mut self, chosen: Vec<Target>, cx: &mut Context<Self>) {
        self.start_job("Cleaning up".into(), "Couldn't clean", cx, move |report, cancel| {
            let (mut freed, mut files, mut skipped) = (0u64, 0u64, 0u64);
            for (i, t) in chosen.iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                report(i as f32 * 100. / chosen.len() as f32, format!("Cleaning {}…", t.name), true);
                let r = cleanup::clean(t, cancel);
                freed += r.freed;
                files += r.files;
                skipped += r.skipped;
            }
            let plural = |n: u64, one: &str, many: &str| if n == 1 { format!("1 {one}") } else { format!("{n} {many}") };
            let mut body = format!("Freed {} ({}).", fmt_size(freed), plural(files, "file", "files"));
            if skipped > 0 {
                body.push_str(&format!(" {} in use, too new or too big for the Recycle Bin, so kept.", plural(skipped, "file was", "files were")));
            }
            Ok(Done { title: "Cleanup done".into(), body })
        });
    }

    pub(super) fn cleanup_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if !self.cleanup.loaded {
            self.measure_junk();
        }
        let theme = cx.theme().clone();
        let busy = self.busy();
        let sizes = self.cleanup.sizes.lock().unwrap().clone();
        let measuring = sizes.iter().any(|s| s.is_none());
        let total: u64 = sizes.iter().zip(&self.cleanup.targets).filter(|(_, t)| bytes_target(t)).filter_map(|(s, _)| *s).sum();
        let rows: Vec<AnyElement> = self
            .cleanup
            .targets
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let locked = t.admin && !self.admin;
                let on = self.cleanup.chosen.get(i).copied().unwrap_or(false);
                let size = match sizes.get(i).copied().flatten() {
                    _ if locked => "needs admin".to_string(),
                    _ if t.kind == cleanup::Kind::ComponentStore => "size varies".to_string(),
                    Some(n) if matches!(t.kind, cleanup::Kind::EmptyFolders(_)) => if n == 1 { "1 folder".into() } else { format!("{n} folders") },
                    Some(b) => fmt_size(b),
                    None => "measuring…".into(),
                };
                h_flex()
                    .w_full()
                    .gap_3()
                    .items_center()
                    .px_4()
                    .py_3()
                    .rounded(theme.radius_lg)
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        Checkbox::new(SharedString::from(format!("junk-{}", t.id))).checked(on && !locked).disabled(locked || busy).on_change(cx.listener(move |this, v: &bool, _, cx| {
                            if let Some(c) = this.cleanup.chosen.get_mut(i) {
                                *c = *v;
                            }
                            cx.notify();
                        })),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(t.name))
                            .child(div().text_xs().text_color(theme.muted_foreground).child(t.about))
                            .child(div().id(SharedString::from(format!("junk-more-{i}"))).text_xs().text_color(theme.primary).cursor_pointer().child(if self.cleanup.open == Some(i) { "Hide folders" } else { "Show folders" }).on_click(cx.listener(move |this, _, _, cx| {
                                this.cleanup.open = if this.cleanup.open == Some(i) { None } else { Some(i) };
                                cx.notify();
                            })))
                            .when(self.cleanup.open == Some(i), |d| {
                                let dirs: Vec<String> = match &t.kind {
                                    cleanup::Kind::Folders(v) => v.iter().filter(|p| p.exists()).map(|p| p.display().to_string()).collect(),
                                    cleanup::Kind::OldFiles(p) | cleanup::Kind::EmptyFolders(p) => vec![p.display().to_string()],
                                    cleanup::Kind::RecycleBin => vec!["The Recycle Bin on every drive".into()],
                                    cleanup::Kind::Hibernation => vec!["C:\\hiberfil.sys (via powercfg)".into()],
                                    cleanup::Kind::ComponentStore => vec!["C:\\Windows\\WinSxS (via DISM)".into()],
                                };
                                d.children(if dirs.is_empty() { vec!["None of its folders exist on this PC.".to_string()] } else { dirs }.into_iter().map(|p| div().text_xs().text_color(theme.muted_foreground).child(p)))
                            }),
                    )
                    .child(div().w(px(100.)).text_sm().text_right().text_color(if locked { theme.muted_foreground } else { theme.foreground }).child(size))
                    .into_any_element()
            })
            .collect();
        let chosen = self.chosen_bytes();
        v_flex()
            .flex_1()
            .min_h_0()
            .gap_3()
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(div().text_sm().text_color(theme.muted_foreground).child(if measuring { "Measuring…".to_string() } else { format!("{} can be cleaned", fmt_size(total)) }))
                    .child(Button::new("junk-refresh").small().ghost().icon(Icon::new(IconName::RefreshCw)).tooltip("Measure again").disabled(busy).on_click(cx.listener(|this, _, _, cx| {
                        this.measure_junk();
                        cx.notify();
                    })))
                    .child(div().flex_1())
                    .child(Button::new("junk-all").small().ghost().label("Select all").disabled(busy).on_click(cx.listener(|this, _, _, cx| {
                        let admin = this.admin;
                        // Everything this account can clean, except the Recycle Bin and system changes, which stay a deliberate choice.
                        let picks: Vec<bool> = this.cleanup.targets.iter().map(|t| (!t.admin || admin) && matches!(t.kind, cleanup::Kind::Folders(_))).collect();
                        this.cleanup.chosen = picks;
                        cx.notify();
                    })))
                    .child(Button::new("junk-none").small().ghost().label("Select none").disabled(busy).on_click(cx.listener(|this, _, _, cx| {
                        this.cleanup.chosen.iter_mut().for_each(|c| *c = false);
                        cx.notify();
                    }))),
            )
            .child(div().id("junk-list").flex_1().min_h_0().overflow_y_scroll().child(v_flex().gap_2().children(rows)))
            .child(
                h_flex().pb_4().child(
                    Button::new("clean-now")
                        .primary()
                        .icon(Icon::new(IconName::Sparkles))
                        .label(if chosen == 0 { "Clean".to_string() } else { format!("Clean {}", fmt_size(chosen)) })
                        .disabled(busy || !self.cleanup.chosen.iter().any(|c| *c))
                        .on_click(cx.listener(|this, _, window, cx| this.confirm_clean(window, cx))),
                ),
            )
            .into_any_element()
    }

    /// After a cleanup job, sizes are stale: measure again.
    pub(super) fn after_clean(&mut self) {
        if self.cleanup.loaded {
            self.measure_junk();
        }
    }
}

/// Targets whose measure is bytes (Empty folders counts folders instead).
fn bytes_target(t: &Target) -> bool {
    !matches!(t.kind, cleanup::Kind::EmptyFolders(_))
}
