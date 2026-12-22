//! PC Health page: live CPU/memory, disks, graphics, battery and plain-language findings.

use super::*;
use charon_core::health::{self, Battery, DiskHealth, Finding, Gpu, Monitor, Severity, Snapshot};
use std::collections::VecDeque;
use std::time::Instant;

const HISTORY: usize = 60;

#[derive(Default)]
struct Slow {
    disks: Vec<DiskHealth>,
    gpus: Vec<Gpu>,
    battery: Option<Battery>,
    done: bool,
    extra: Vec<health::Finding>,
}

pub(super) struct Health {
    /// Show every number the disks report.
    details: bool,
    monitor: Monitor,
    latest: Snapshot,
    cpu: VecDeque<f32>,
    mem: VecDeque<f32>,
    last: Option<Instant>,
    /// WMI data, read once on a worker thread.
    slow: Arc<Mutex<Slow>>,
    started: bool,
    /// Rank the top programs by CPU instead of memory.
    by_cpu: bool,
}

impl Default for Health {
    fn default() -> Self {
        Self { details: false, monitor: Monitor::new(), latest: Snapshot::default(), cpu: VecDeque::new(), mem: VecDeque::new(), last: None, slow: Default::default(), started: false, by_cpu: false }
    }
}

fn uptime(secs: u64) -> String {
    let (d, h, m) = (secs / 86400, secs / 3600 % 24, secs / 60 % 60);
    if d > 0 { format!("{d} d {h} h") } else if h > 0 { format!("{h} h {m} min") } else { format!("{m} min") }
}

impl CharonApp {
    /// Called by the ticker while the Health page is open: one sample per second.
    pub(super) fn poll_health(&mut self) -> bool {
        if self.page != Page::Health {
            return false;
        }
        let h = &mut self.health;
        if !h.started {
            h.started = true;
            let slow = h.slow.clone();
            std::thread::spawn(move || {
                let (disks, gpus, battery) = (health::disk_health(), health::gpus(), health::battery());
                let on = charon_core::startup::list(&charon_core::startup::Sources::system()).iter().filter(|i| i.enabled).count();
                let extra = health::extra_findings(on, charon_core::cleanup::recycle_bin_size(), health::reboot_pending());
                *slow.lock().unwrap() = Slow { disks, gpus, battery, done: true, extra };
            });
        }
        if h.last.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) {
            return false;
        }
        h.last = Some(Instant::now());
        h.latest = h.monitor.sample();
        let mem_pct = h.latest.mem_used as f32 * 100. / h.latest.mem_total.max(1) as f32;
        for (q, v) in [(&mut h.cpu, h.latest.cpu_usage), (&mut h.mem, mem_pct)] {
            q.push_back(v);
            if q.len() > HISTORY {
                q.pop_front();
            }
        }
        true
    }

    fn card(&self, title: &str, cx: &mut Context<Self>) -> Div {
        ui::panel(title, cx)
    }

    fn sparkline(values: &VecDeque<f32>, color: Hsla, track: Hsla) -> Div {
        let mut bars: Vec<Div> = (0..HISTORY.saturating_sub(values.len())).map(|_| div().flex_1().h(px(1.)).bg(track)).collect();
        bars.extend(values.iter().map(|v| div().flex_1().h(relative((v / 100.).clamp(0.02, 1.0))).rounded_t(px(1.)).bg(color)));
        h_flex().h(px(44.)).w_full().items_end().gap(px(1.)).children(bars)
    }

    fn finding_row(&self, f: &Finding, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let (icon, color) = match f.severity {
            Severity::Good => (IconName::CircleCheck, theme.success),
            Severity::Tip => (IconName::Lightbulb, theme.info),
            Severity::Warning => (IconName::TriangleAlert, theme.warning),
        };
        let target = match f.action {
            "cleanup" => Some((Page::Cleanup, "Clean up junk")),
            "programs" => Some((Page::Programs, "Move programs")),
            "analyzer" => Some((Page::Analyzer, "See what's taking space")),
            "startup" => Some((Page::Startup, "Choose startup apps")),
            _ => None,
        };
        h_flex()
            .gap_3()
            .items_center()
            .child(Icon::new(icon).text_color(color))
            .child(div().flex_1().min_w_0().text_size(ui::SM).child(f.text.clone()))
            .children(target.map(|(page, label)| {
                Button::new(SharedString::from(format!("finding-{i}"))).small().outline().label(label).on_click(cx.listener(move |this, _, _, cx| {
                    this.page = page;
                    this.refresh();
                    cx.notify();
                }))
            }))
            .into_any_element()
    }

    pub(super) fn health_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let s = self.health.latest.clone();
        let slow = self.health.slow.lock().unwrap();
        let (disks, gpus, battery, slow_done) = (slow.disks.clone(), slow.gpus.clone(), slow.battery.clone(), slow.done);
        let extra = slow.extra.clone();
        drop(slow);
        let mem_pct = s.mem_used as f32 * 100. / s.mem_total.max(1) as f32;
        let big = |t: String| div().text_2xl().font_weight(FontWeight::SEMIBOLD).child(t);
        let small = |t: String| div().text_size(ui::XS).text_color(theme.muted_foreground).truncate().child(t);

        let cpu = self
            .card("Processor", cx)
            .min_w_0()
            .flex_1()
            .child(big(format!("{:.0}%", s.cpu_usage)))
            .child(small(s.cpu_name.clone()))
            .child(Self::sparkline(&self.health.cpu, theme.primary, theme.secondary));
        let mem = self
            .card("Memory", cx)
            .min_w_0()
            .flex_1()
            .child(big(format!("{:.0}%", mem_pct)))
            .child(small(format!("{} of {} in use", fmt_size(s.mem_used), fmt_size(s.mem_total))))
            .child(Self::sparkline(&self.health.mem, theme.info, theme.secondary));
        let sys = self
            .card("Turned on for", cx)
            .min_w_0()
            .flex_1()
            .child(big(uptime(s.uptime_secs)))
            .child(small(s.os.clone()));

        let drives = self.drives.clone();
        let mut findings = health::findings(&s, &drives, &disks, battery.as_ref());
        if !extra.is_empty() {
            findings.retain(|f| f.severity != Severity::Good);
            findings.extend(extra);
        }
        let mut check = self.card("What needs attention", cx);
        for (i, f) in findings.iter().enumerate() {
            check = check.child(self.finding_row(f, i, cx));
        }
        if !slow_done {
            check = check.child(small("Reading disk health…".into()));
        }

        let mut disk_card = self.card("Disks", cx);
        for d in &disks {
            let color = match d.health.as_str() {
                "Healthy" => theme.success,
                "Unknown" => theme.muted_foreground,
                _ => theme.warning,
            };
            let mut extra = vec![];
            if let Some(t) = d.temp_c {
                extra.push(format!("{t} °C"));
            }
            if let Some(w) = d.wear {
                extra.push(format!("{w}% worn"));
            }
            if let Some(h) = d.power_on_hours {
                extra.push(format!("{} h powered on", h));
            }
            // CrystalDiskInfo-style details, on their own line.
            let mut more = vec![];
            if let Some(r) = d.rpm {
                more.push(format!("{r} RPM"));
            }
            if let Some(t) = d.temp_max_c {
                more.push(format!("hottest {t} °C"));
            }
            if let Some(w) = d.written {
                more.push(format!("{} written", fmt_size(w)));
            }
            if let Some(r) = d.read {
                more.push(format!("{} read", fmt_size(r)));
            }
            if let Some(c) = d.power_cycles {
                more.push(format!("{c} power cycles"));
            }
            if let Some(e) = d.uncorrected_errors {
                more.push(if e == 0 { "no uncorrected errors".to_string() } else { format!("{e} uncorrected errors") });
            }
            if let Some(u) = d.unsafe_shutdowns {
                more.push(format!("{u} unsafe shutdowns"));
            }
            if !d.firmware.is_empty() {
                more.push(format!("firmware {}", d.firmware));
            }
            if extra.is_empty() && !self.admin {
                extra.push("run as admin for temperature and wear".into());
            }
            disk_card = disk_card.child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(Icon::new(IconName::HardDrive).text_color(theme.muted_foreground))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_size(ui::SM).truncate().child(d.name.clone()))
                            .child(small([format!("{} {}", d.media, d.bus).trim().to_string(), fmt_size(d.size)].into_iter().chain(extra.clone()).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" · ")))
                            .when(self.health.details && !more.is_empty(), |c| c.child(div().text_size(ui::XS).text_color(theme.muted_foreground).child(more.join(" · ")))),
                    )
                    .child(div().text_size(ui::SM).text_color(color).child(d.health.clone())),
            );
        }
        if !disks.is_empty() {
            let label = if self.health.details { "Hide details" } else { "Show details" };
            disk_card = disk_card.child(h_flex().child(Button::new("disk-details").small().ghost().label(label).on_click(cx.listener(|this, _, _, cx| {
                this.health.details = !this.health.details;
                cx.notify();
            }))));
        }
        for dr in &drives {
            let used = dr.total.saturating_sub(dr.free);
            let pct = used as f32 / dr.total.max(1) as f32;
            disk_card = disk_card.child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(div().w(px(140.)).text_size(ui::SM).truncate().child(if dr.label.is_empty() { format!("{}:", dr.letter) } else { format!("{}: {}", dr.letter, dr.label) }))
                    .child(div().flex_1().child(ui::meter(pct, if pct > 0.9 { theme.warning } else { theme.primary }, cx)))
                    .child(div().w(px(170.)).text_size(ui::XS).text_right().text_color(theme.muted_foreground).child(format!("{} free of {}", fmt_size(dr.free), fmt_size(dr.total)))),
            );
        }

        let mut gfx = self.card("Graphics", cx).flex_1();
        for g in &gpus {
            gfx = gfx.child(v_flex().child(div().text_size(ui::SM).child(g.name.clone())).child(small(format!("driver {}", g.driver))));
        }
        let power = battery.map(|b| {
            let mut c = self.card("Battery", cx).flex_1().child(big(format!("{}%", b.charge)));
            if let Some(cap) = b.capacity_pct {
                c = c.child(small(format!("holds {cap}% of its original charge")));
            }
            c
        });

        let by_cpu = self.health.by_cpu;
        let mut ranked = s.top.clone();
        if by_cpu {
            ranked.sort_by(|a, b| b.cpu.total_cmp(&a.cpu));
        }
        ranked.truncate(8);
        let toggle = |id: &'static str, label: &'static str, cpu: bool, cx: &mut Context<Self>| {
            let b = Button::new(id).small().label(label);
            let b = if by_cpu == cpu { b.outline().selected(true) } else { b.ghost() };
            b.on_click(cx.listener(move |this, _, _, cx| {
                this.health.by_cpu = cpu;
                cx.notify();
            }))
        };
        let mut top = self.card(if by_cpu { "Programs using the most processor" } else { "Programs using the most memory" }, cx)
            .child(h_flex().gap_1().child(toggle("top-mem", "Memory", false, cx)).child(toggle("top-cpu", "Processor", true, cx)));
        for (i, g) in ranked.iter().enumerate() {
            let group = g.clone();
            top = top.child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(div().flex_1().min_w_0().truncate().text_size(ui::SM).child(if g.pids.len() > 1 { g.name.trim_end_matches(".exe").to_string() } else { g.name.trim_end_matches(".exe").to_string() }))
                    .child(div().w(px(70.)).text_size(ui::XS).text_right().text_color(theme.muted_foreground).child(format!("{:.1}%", g.cpu)))
                    .child(div().w(px(80.)).text_size(ui::SM).text_right().child(fmt_size(g.memory)))
                    .child(div().w(px(84.)).flex().justify_end().when(!g.protected && test_root().is_none(), |d| {
                        d.child(Button::new(SharedString::from(format!("end-{i}-{}", g.name))).small().ghost().label("Close").on_click(cx.listener(move |this, _, window, cx| this.confirm_end(group.clone(), window, cx))))
                    })),
            );
        }

        let specs = health::specs_text(&s, &disks, &gpus, &drives);
        let mut repair = self.card("Fix problems with Windows", cx);
        for t in charon_core::repair::tools() {
            let locked = (t.admin && !self.admin) || test_root().is_some();
            let tool = t.clone();
            repair = repair.child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(v_flex().flex_1().min_w_0().child(div().text_size(ui::SM).child(t.name)).child(div().text_size(ui::XS).text_color(theme.muted_foreground).child(format!("{} Takes {}.", t.about, t.takes))))
                    .child(Button::new(SharedString::from(format!("repair-{}", t.id))).small().outline().label(if t.admin && !self.admin { "Needs admin" } else { "Run" }).disabled(locked || self.busy()).on_click(cx.listener(move |this, _, window, cx| this.confirm_repair(tool.clone(), window, cx)))),
            );
        }

        div()
            .id("health")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(
                v_flex()
                    .gap_3()
                    .pb_4()
                    .child(check)
                    .child(h_flex().gap_3().items_stretch().child(cpu).child(mem).child(sys))
                    .child(top)
                    .child(disk_card)
                    .child(h_flex().gap_3().child(gfx).children(power))
                    .child(repair)
                    .child(h_flex().child(Button::new("copy-specs").small().outline().icon(Icon::new(IconName::Copy)).label("Copy PC specs").tooltip("Copies a summary of this PC, handy for support requests").on_click(cx.listener(move |_, _, window, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(specs.clone()));
                        alert(window, cx, "Copied", "Your PC's specs are on the clipboard. Paste them anywhere with Ctrl+V.");
                    })))),
            )
            .into_any_element()
    }

    fn confirm_end(&mut self, g: health::ProcGroup, window: &mut Window, cx: &mut Context<Self>) {
        let title: SharedString = format!("Close {}?", g.name).into();
        let desc: SharedString = "The program closes right away. Anything you haven't saved in it is lost.".into();
        let entity = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |a, _, _| {
            let (entity, g) = (entity.clone(), g.clone());
            a.title(title.clone()).description(desc.clone()).ok_text("Close it").show_cancel(true).on_ok(move |_, _, cx| {
                let g = g.clone();
                let _ = entity.update(cx, |this, cx| {
                    this.health.monitor.end(&g);
                    this.health.last = None; // refresh the list now
                    cx.notify();
                });
                true
            })
        });
    }

    fn confirm_repair(&mut self, t: charon_core::repair::Tool, window: &mut Window, cx: &mut Context<Self>) {
        let title: SharedString = format!("{}?", t.name).into();
        let desc: SharedString = format!("{}\n\nThis takes {}. You can keep using your PC meanwhile.", t.about, t.takes).into();
        let entity = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |a, _, _| {
            let (entity, t) = (entity.clone(), t.clone());
            a.title(title.clone()).description(desc.clone()).ok_text("Run").show_cancel(true).on_ok(move |_, _, cx| {
                let t = t.clone();
                let _ = entity.update(cx, |this, cx| {
                    this.start_job(t.name.to_string(), "Repair didn't finish", cx, move |report, _| {
                        report(-1., format!("Running… this takes {}", t.takes), false);
                        let (ok, text) = charon_core::repair::run(&t)?;
                        Ok(Done { title: if ok { format!("{}: done", t.name) } else { format!("{}: finished with problems", t.name) }, body: if text.is_empty() { "Done.".into() } else { text } })
                    })
                });
                true
            })
        });
    }
}
