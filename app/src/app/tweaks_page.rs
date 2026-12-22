//! Tweaks page: reversible Windows settings and the power plan.

use super::*;
use charon_core::tweaks::{self, PowerPlan, Tweak};
use gpui_kit::component::switch::Switch;

#[derive(Default)]
pub(super) struct Tweaks {
    list: Vec<(Tweak, bool)>,
    plans: Vec<PowerPlan>,
    loaded: bool,
    error: Option<String>,
    /// A changed tweak needs Explorer to restart.
    restart_hint: bool,
}

fn current() -> Vec<Tweak> {
    if test_root().is_some() { tweaks::test_tweaks(r"Software\CharonTestTweaks") } else { tweaks::all() }
}

impl CharonApp {
    fn load_tweaks(&mut self) {
        let t = &mut self.tweaks;
        t.list = current().into_iter().map(|x| {
            let on = x.is_on();
            (x, on)
        }).collect();
        t.plans = tweaks::power_plans();
        t.loaded = true;
    }

    fn flip_tweak(&mut self, i: usize, on: bool, cx: &mut Context<Self>) {
        if let Some((t, _)) = self.tweaks.list.get(i) {
            self.tweaks.error = t.set(on).err().map(|e| format!("{e:#}"));
            self.tweaks.restart_hint |= t.needs_explorer_restart;
        }
        self.load_tweaks();
        cx.notify();
    }

    pub(super) fn confirm_restart_explorer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.open_alert_dialog(cx, |a, _, _| {
            a.title("Restart Explorer?").description("The taskbar and desktop disappear for a moment, and open File Explorer windows close. Your programs keep running.").ok_text("Restart").show_cancel(true).on_ok(|_, _, _| {
                let _ = tweaks::restart_explorer();
                true
            })
        });
        self.tweaks.restart_hint = false;
        cx.notify();
    }

    pub(super) fn tweaks_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if !self.tweaks.loaded {
            self.load_tweaks();
        }
        let theme = cx.theme().clone();
        let testing = test_root().is_some();
        let mut groups: Vec<(&'static str, Vec<AnyElement>)> = Vec::new();
        for (i, (t, on)) in self.tweaks.list.iter().enumerate() {
            let row = h_flex()
                .w_full()
                .gap_3()
                .items_center()
                .py_2()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(t.name))
                        .child(div().text_xs().text_color(theme.muted_foreground).child(t.about)),
                )
                .child(Switch::new(SharedString::from(format!("tw-{}", t.id))).checked(*on).on_change(cx.listener(move |this, v: &bool, _, cx| this.flip_tweak(i, *v, cx))))
                .into_any_element();
            match groups.iter_mut().find(|g| g.0 == t.group) {
                Some(g) => g.1.push(row),
                None => groups.push((t.group, vec![row])),
            }
        }
        let mut cards: Vec<AnyElement> = groups
            .into_iter()
            .map(|(name, rows)| {
                v_flex()
                    .gap_1()
                    .p_4()
                    .rounded(theme.radius_lg)
                    .border_1()
                    .border_color(theme.border)
                    .child(div().text_xs().font_weight(FontWeight::MEDIUM).text_color(theme.muted_foreground).child(name.to_uppercase()))
                    .children(rows)
                    .into_any_element()
            })
            .collect();
        let plans: Vec<AnyElement> = self
            .tweaks
            .plans
            .iter()
            .map(|p| {
                let guid = p.guid.clone();
                let b = Button::new(SharedString::from(format!("plan-{}", p.guid))).small().label(p.name.clone()).disabled(testing);
                let b = if p.active { b.primary().icon(Icon::new(IconName::CircleCheck)) } else { b.outline() };
                b.on_click(cx.listener(move |this, _, _, cx| {
                    this.tweaks.error = tweaks::set_power_plan(&guid).err().map(|e| format!("{e:#}"));
                    this.load_tweaks();
                    cx.notify();
                }))
                .into_any_element()
            })
            .collect();
        cards.push(
            v_flex()
                .gap_2()
                .p_4()
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.border)
                .child(div().text_xs().font_weight(FontWeight::MEDIUM).text_color(theme.muted_foreground).child("POWER PLAN"))
                .child(div().text_xs().text_color(theme.muted_foreground).child("High performance keeps the processor at full speed: snappier, but uses more power. Balanced is best for most PCs."))
                .child(h_flex().gap_2().flex_wrap().children(plans))
                .into_any_element(),
        );
        v_flex()
            .flex_1()
            .min_h_0()
            .gap_3()
            .child({
                let on = self.tweaks.list.iter().filter(|(_, on)| *on).count();
                let debloat_left = self.tweaks.list.iter().filter(|(t, on)| !*on && is_debloat(t)).count();
                h_flex().gap_3().items_center().child(div().text_sm().text_color(theme.muted_foreground).child(format!("{on} of {} on", self.tweaks.list.len()))).child(Button::new("tweaks-debloat").small().primary().icon(Icon::new(IconName::Sparkles)).label("Debloat").tooltip("Turn on every ad, privacy and AI tweak").disabled(debloat_left == 0).on_click(cx.listener(|this, _, window, cx| this.confirm_debloat_tweaks(window, cx)))).child(Button::new("tweaks-reset").small().ghost().label("Turn all off").disabled(on == 0).on_click(cx.listener(|this, _, window, cx| this.confirm_reset_tweaks(window, cx))))
            })
            .child(div().id("tweaks").flex_1().min_h_0().overflow_y_scroll().child(v_flex().gap_3().pb_4().children(cards)))
            // Notices go below the list so switches never jump under the pointer.
            .children(self.tweaks.error.clone().map(|e| div().text_sm().text_color(theme.danger).child(e)))
            .when(self.tweaks.restart_hint, |d| {
                d.child(
                    h_flex()
                        .gap_3()
                        .items_center()
                        .pb_4()
                        .child(div().flex_1().text_sm().child("Some changes show after Explorer restarts."))
                        .child(Button::new("restart-explorer").small().outline().label("Restart Explorer").on_click(cx.listener(|this, _, window, cx| this.confirm_restart_explorer(window, cx)))),
                )
            })
            .into_any_element()
    }
}

impl CharonApp {
    fn confirm_debloat_tweaks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let names: Vec<&str> = self.tweaks.list.iter().filter(|(t, on)| !*on && is_debloat(t)).map(|(t, _)| t.name).collect();
        let desc: SharedString = format!("{}\n\nEach one can be switched back here, or all at once with Turn all off.", names.join("\n")).into();
        let entity = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |a, _, _| {
            let entity = entity.clone();
            a.title("Turn off ads, tracking and AI?").description(desc.clone()).ok_text("Debloat").show_cancel(true).on_ok(move |_, _, cx| {
                let _ = entity.update(cx, |this, cx| {
                    let picks: Vec<&Tweak> = this.tweaks.list.iter().filter(|(t, on)| !*on && is_debloat(t)).map(|(t, _)| t).collect();
                    let errors: Vec<String> = picks.iter().filter_map(|t| t.set(true).err().map(|e| format!("{}: {e:#}", t.name))).collect();
                    this.tweaks.restart_hint |= picks.iter().any(|t| t.needs_explorer_restart);
                    this.tweaks.error = (!errors.is_empty()).then(|| errors.join("\n"));
                    this.load_tweaks();
                    cx.notify();
                });
                true
            })
        });
    }

    fn confirm_reset_tweaks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let entity = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |a, _, _| {
            let entity = entity.clone();
            a.title("Turn all tweaks off?").description("Every tweak that's on goes back to Windows' normal setting. Game Mode stays on, as Windows has it.").ok_text("Turn all off").show_cancel(true).on_ok(move |_, _, cx| {
                let _ = entity.update(cx, |this, cx| {
                    let errors: Vec<String> = this.tweaks.list.iter().filter(|(t, on)| *on && !t.on_by_default()).filter_map(|(t, _)| t.set(false).err().map(|e| format!("{}: {e:#}", t.name))).collect();
                    this.tweaks.restart_hint |= this.tweaks.list.iter().any(|(t, on)| *on && t.needs_explorer_restart);
                    this.tweaks.error = (!errors.is_empty()).then(|| errors.join("\n"));
                    this.load_tweaks();
                    cx.notify();
                });
                true
            })
        });
    }
}

/// Ads and privacy tweaks (and, in test mode, the test ones).
fn is_debloat(t: &Tweak) -> bool {
    tweaks::DEBLOAT_GROUPS.contains(&t.group) || t.group == "Test"
}
