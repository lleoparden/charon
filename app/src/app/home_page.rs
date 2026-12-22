//! Home: how full C: is, and every task in plain words. The first page a new user sees.

use super::*;

/// (heading, [(page, icon, what you'd say, what it does)]), two cards per row.
const TASKS: [(&str, &[(Page, IconName, &str, &str)]); 3] = [
    (
        "Make room on your drives",
        &[
            (Page::Programs, IconName::ArrowLeftRight, "Move programs to another drive", "They free up space here and open exactly as before."),
            (Page::Cleanup, IconName::Sparkles, "Clean up junk", "Delete temporary files that Windows and your apps left behind."),
            (Page::Analyzer, IconName::ChartPie, "See what's taking space", "Find the biggest folders and files on a drive."),
            (Page::Dupes, IconName::Copy, "Find duplicate files", "The same photo or video saved twice? Keep just one."),
        ],
    ),
    (
        "Your apps",
        &[
            (Page::Uninstaller, IconName::PackageX, "Uninstall an app", "Remove it together with the files it leaves behind."),
            (Page::Updates, IconName::CircleArrowUp, "Update your apps", "Get the newest versions, one by one or all at once."),
            (Page::Install, IconName::Download, "Install apps", "Tick what you want and get it all in one go. Great for a new PC."),
            (Page::Startup, IconName::Rocket, "Make Windows start faster", "Choose which apps open by themselves when you turn on the PC."),
        ],
    ),
    (
        "This PC",
        &[
            (Page::Health, IconName::Activity, "Check my PC", "See if your disks, memory and battery need attention."),
            (Page::Tweaks, IconName::SlidersHorizontal, "Remove Windows annoyances", "Turn off ads, pop-ups and AI features you don't want."),
        ],
    ),
];

impl CharonApp {
    fn go(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        self.refresh();
        cx.notify();
    }

    fn drive_summary(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme().clone();
        let c = self.drives.iter().find(|d| d.letter == 'C')?;
        let free = c.free as f32 / c.total.max(1) as f32;
        let state = if free < 0.1 { "Your C: drive is almost full" } else if free < 0.25 { "Your C: drive is getting full" } else { "Your C: drive has plenty of room" };
        let roomy = self.target.and_then(|t| self.drives.iter().find(|d| d.letter == t && t != 'C' && d.free > c.free));
        let advice = match roomy {
            _ if free >= 0.25 => "Nothing you need to do right now.".to_string(),
            Some(d) => format!("Drive {}: has {} free. Moving your biggest programs there is the quickest way to make room.", d.letter, fmt_size(d.free)),
            None => "Start by cleaning up junk, then uninstall what you no longer use.".to_string(),
        };
        let go = |id: &'static str, label: String, page: Page, cx: &mut Context<Self>| Button::new(id).label(label).on_click(cx.listener(move |this, _, _, cx| this.go(page, cx)));
        Some(
            v_flex()
                .gap_3()
                .p_5()
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.border)
                .bg(theme.group_box)
                .child(
                    h_flex()
                        .gap_3()
                        .items_center()
                        .child(div().flex_1().min_w_0().text_size(px(17.)).font_weight(FontWeight::SEMIBOLD).child(state))
                        .child(div().flex_none().text_size(ui::SM).text_color(theme.muted_foreground).child(format!("{} free of {}", fmt_size(c.free), fmt_size(c.total)))),
                )
                .child(ui::meter(1. - free, if free < 0.1 { theme.warning } else { theme.primary }, cx))
                .child(div().text_size(ui::SM).text_color(theme.muted_foreground).child(advice))
                .when(free < 0.25, |d| {
                    d.child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .children(roomy.map(|r| go("home-move", format!("Move programs to {}:", r.letter), Page::Programs, cx).primary()))
                            .child(go("home-clean", "Clean up junk".into(), Page::Cleanup, cx).outline()),
                    )
                })
                .into_any_element(),
        )
    }

    fn task_card(&self, (page, icon, title, about): &(Page, IconName, &'static str, &'static str), cx: &mut Context<Self>) -> Stateful<Div> {
        let theme = cx.theme().clone();
        let page = *page;
        h_flex()
            .id(*title)
            .flex_1()
            .min_w_0()
            .gap_3()
            .items_start()
            .p_4()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.group_box)
            .cursor_pointer()
            .hover(|d| d.border_color(theme.primary).bg(theme.list_hover))
            .on_click(cx.listener(move |this, _, _, cx| this.go(page, cx)))
            .child(div().flex().flex_none().items_center().justify_center().size(px(36.)).rounded(theme.radius).bg(theme.accent).text_color(theme.link).child(Icon::new(icon.clone())))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(div().text_size(ui::MD).font_weight(FontWeight::MEDIUM).child(*title))
                    .child(div().text_size(ui::XS).text_color(theme.muted_foreground).child(*about)),
            )
    }

    pub(super) fn home_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut page = v_flex().gap_3().pb_5().children(self.drive_summary(cx));
        for (heading, tasks) in &TASKS {
            page = page.child(div().pt_2().text_size(ui::SM).font_weight(FontWeight::MEDIUM).child(*heading));
            for pair in tasks.chunks(2) {
                page = page.child(h_flex().gap_3().items_stretch().children(pair.iter().map(|t| self.task_card(t, cx)).collect::<Vec<_>>()));
            }
        }
        div().id("home").flex_1().min_h_0().overflow_y_scroll().child(page).into_any_element()
    }
}
