//! Charon's look: Catppuccin's colours on soft shapes. Colours, radii and the font come from
//! assets/theme.json; pages use these shared pieces and never write a colour themselves.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme, Icon, Sizable, Theme, ThemeMode, ThemeRegistry, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// Text steps: details, body, titles inside a page.
pub(crate) const XS: Pixels = px(12.);
pub(crate) const SM: Pixels = px(13.);
pub(crate) const MD: Pixels = px(14.);

/// The colour themes: Catppuccin accents over its dark (Mocha) and light (Latte) sets.
/// Accent, hover and tint on dark, then the same on light, where accents are darkened until text on them reads.
pub(crate) const THEMES: [(&str, [&str; 6]); 6] = [
    ("Teal", ["#94e2d5", "#81c3ba", "#33414c", "#127277", "#0f6165", "#ccdde1"]),
    ("Blue", ["#89b4fa", "#789cd9", "#313953", "#1c5ee1", "#1850bf", "#cdd9f2"]),
    ("Mauve", ["#cba6f7", "#af90d7", "#3d3652", "#8538ea", "#7130c7", "#ded3f3"]),
    ("Pink", ["#f5c2e7", "#d3a8c9", "#453c4f", "#984d84", "#814170", "#e1d7e3"]),
    ("Peach", ["#fab387", "#d79b79", "#46393e", "#af4508", "#953b07", "#e5d5cf"]),
    ("Green", ["#a6e3a1", "#90c38f", "#364143", "#2f7620", "#28641b", "#d0ddd3"]),
];

/// Colours for treemap blocks and file types; text on them is `primary_foreground`.
pub(crate) fn block_color(i: usize, cx: &App) -> Hsla {
    const DARK: [u32; 8] = [0x94e2d5, 0x89b4fa, 0xcba6f7, 0xfab387, 0xf5c2e7, 0xa6e3a1, 0xf9e2af, 0xb4befe];
    const LIGHT: [u32; 8] = [0x127277, 0x1c5ee1, 0x8538ea, 0xaf4508, 0x984d84, 0x2f7620, 0x915c13, 0x5261b6];
    rgb(if cx.theme().is_dark() { DARK } else { LIGHT }[i % 8]).into()
}

/// Loads the bundled font and every theme. Call once, before a theme is picked.
pub fn init(cx: &mut App) {
    let font = std::borrow::Cow::Borrowed(include_bytes!("../../assets/Inter-Variable.ttf").as_slice());
    let _ = cx.text_system().add_fonts(vec![font]);
    let registry = ThemeRegistry::global_mut(cx);
    for (name, colors) in THEMES {
        let json = THEMES[0].1.iter().zip(colors).fold(include_str!("../../assets/theme.json").replace(THEMES[0].0, name), |j, (from, to)| j.replace(from, to));
        registry.load_themes_from_str(&json).expect("the built-in theme is valid");
    }
    Theme::change(ThemeMode::Dark, None, cx); // makes sure the theme exists before it's edited
}

/// Makes `name` the theme that light and dark mode use; an unknown name means the first one.
pub(crate) fn use_colors(name: &str, cx: &mut App) {
    let name = THEMES.iter().find(|(n, _)| *n == name).unwrap_or(&THEMES[0]).0;
    let themes = ThemeRegistry::global(cx).themes();
    let pick = |mode: &str| themes.get(format!("{name} {mode}").as_str()).cloned().expect("every theme has both modes");
    let (dark, light) = (pick("Dark"), pick("Light"));
    let theme = Theme::global_mut(cx);
    (theme.dark_theme, theme.light_theme) = (dark, light);
}

/// A titled panel: one hairline box, never nested.
pub(crate) fn panel(title: impl Into<SharedString>, cx: &App) -> Div {
    let theme = cx.theme();
    let title: SharedString = title.into();
    v_flex().gap_3().p_4().rounded(theme.radius_lg).border_1().border_color(theme.border).bg(theme.group_box).child(section_title(title, cx))
}

pub(crate) fn section_title(title: impl Into<SharedString>, cx: &App) -> Div {
    div().text_size(XS).font_weight(FontWeight::MEDIUM).text_color(cx.theme().muted_foreground).child(title.into())
}

/// Rows in one panel, split by hairlines. Nothing at all when there are no rows.
pub(crate) fn list_panel(rows: impl IntoIterator<Item = impl IntoElement>, cx: &App) -> Option<Div> {
    let theme = cx.theme();
    let rows: Vec<_> = rows.into_iter().collect();
    let (last, inner) = (rows.len().saturating_sub(1), theme.radius_lg - px(1.));
    let rows: Vec<Div> = rows
        .into_iter()
        .enumerate()
        .map(|(i, r)| div().w_full().when(i > 0, |d| d.border_t_1().border_color(theme.border)).when(i == 0, |d| d.rounded_t(inner)).when(i == last, |d| d.rounded_b(inner)).hover(|d| d.bg(theme.list_hover)).child(r))
        .collect();
    (!rows.is_empty()).then(|| div().w_full().pb_4().child(v_flex().w_full().rounded(theme.radius_lg).border_1().border_color(theme.border).bg(theme.group_box).overflow_hidden().children(rows)))
}

/// One switch with a few choices: the open one is raised.
pub(crate) fn tab_strip(tabs: impl IntoIterator<Item = (Button, bool)>, cx: &App) -> Div {
    let theme = cx.theme();
    h_flex().flex_none().child(h_flex().gap(px(2.)).p(px(3.)).rounded(theme.radius + px(3.)).bg(theme.muted).children(tabs.into_iter().map(|(b, on)| {
        div().rounded(theme.radius).when(on, |d| d.bg(theme.accent).shadow_sm()).child(b.ghost().small().px_3().text_color(if on { theme.foreground } else { theme.muted_foreground }))
    })))
}

pub(crate) fn search_box(state: &Entity<InputState>) -> Div {
    div().w(px(320.)).child(Input::new(state).small().prefix(Icon::new(IconName::Search).small()).cleanable(true))
}

/// A thin usage bar, 0 to 1.
pub(crate) fn meter(share: f32, color: Hsla, cx: &App) -> Div {
    div().h(px(6.)).rounded_full().bg(cx.theme().muted).child(div().h_full().rounded_full().bg(color).w(relative(share.clamp(0.0, 1.0))))
}
