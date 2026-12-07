//! Inkora's visual language, shared by every screen: one accent color for
//! "selected" and "the main action", cards that group what belongs
//! together, labeled fields, segmented choices, underlined tabs, status
//! tags and time chips that read as links to the video.

use gpui_kit::component::{Icon, IconName, Sizable, Theme, ThemeMode, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, ClickEvent, Div, ElementId, FontWeight, Hsla, IntoElement, SharedString, Stateful, Window,
    div, px, rgb,
};
use inkora_core::MediaTime;

pub type Handler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

fn c(hex: u32) -> Hsla {
    rgb(hex).into()
}

/// The accent: selection, the main action, links to the video.
pub fn accent() -> Hsla {
    c(0x2563eb)
}
pub fn accent_soft() -> Hsla {
    c(0xeff6ff)
}
pub fn accent_line() -> Hsla {
    c(0xbfdbfe)
}
pub fn accent_strong() -> Hsla {
    c(0x1d4ed8)
}
/// Background of pages that hold cards.
pub fn canvas() -> Hsla {
    c(0xf7f7f8)
}
pub fn surface() -> Hsla {
    c(0xffffff)
}
pub fn line() -> Hsla {
    c(0xe4e4e7)
}
pub fn text() -> Hsla {
    c(0x18181b)
}
pub fn text_soft() -> Hsla {
    c(0x52525b)
}
pub fn text_faint() -> Hsla {
    c(0x71717a)
}
pub fn sunken() -> Hsla {
    c(0xf4f4f5)
}

/// Light theme with Inkora's accent in place of the default black.
pub fn apply_theme(cx: &mut App) {
    Theme::change(ThemeMode::Light, None, cx);
    Theme::update(cx, |theme| {
        let t = &mut theme.colors;
        let (a, a_hover, a_active) = (accent(), c(0x1d4ed8), c(0x1e40af));
        t.primary = a;
        t.primary_hover = a_hover;
        t.primary_active = a_active;
        t.primary_foreground = c(0xffffff);
        t.button_primary = a;
        t.button_primary_hover = a_hover;
        t.button_primary_active = a_active;
        t.button_primary_foreground = c(0xffffff);
        t.progress_bar = a;
        t.ring = c(0x93c5fd);
        t.link = a;
        t.link_hover = a_hover;
        t.link_active = a_active;
        t.accent = accent_soft();
        t.accent_foreground = accent_strong();
        t.sidebar = c(0xfafafa);
        t.sidebar_accent = accent_soft();
        t.sidebar_accent_foreground = accent_strong();
        t.border = line();
        t.input = c(0xd4d4d8);
        t.muted_foreground = text_faint();
        t.foreground = text();
        t.list_active = accent_soft();
        t.list_active_border = accent();
        t.success = c(0x16a34a);
        t.warning = c(0xd97706);
        t.danger = c(0xdc2626);
        t.drop_target = c(0x2563eb22);
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Neutral,
    Accent,
    Success,
    Warning,
    Danger,
}

impl Tone {
    /// (text, background, border)
    pub fn colors(self) -> (Hsla, Hsla, Hsla) {
        match self {
            Tone::Neutral => (text_soft(), sunken(), line()),
            Tone::Accent => (accent_strong(), accent_soft(), accent_line()),
            Tone::Success => (c(0x15803d), c(0xf0fdf4), c(0xbbf7d0)),
            Tone::Warning => (c(0xb45309), c(0xfffbeb), c(0xfde68a)),
            Tone::Danger => (c(0xb91c1c), c(0xfef2f2), c(0xfecaca)),
        }
    }

    pub fn icon(self) -> IconName {
        match self {
            Tone::Neutral | Tone::Accent => IconName::Info,
            Tone::Success => IconName::CircleCheck,
            Tone::Warning => IconName::TriangleAlert,
            Tone::Danger => IconName::CircleAlert,
        }
    }
}

pub fn icon(name: IconName, color: Hsla) -> Icon {
    Icon::new(name).small().text_color(color)
}

/// A small rounded label: a state, a role, a count.
pub fn tag(label: impl Into<SharedString>, tone: Tone) -> Div {
    let (fg, bg, border) = tone.colors();
    h_flex()
        .flex_none()
        .gap_1()
        .items_center()
        .px_2()
        .h(px(20.))
        .rounded_full()
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_color(fg)
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .child(label.into())
}

/// A message box with an icon: what happened, or what to do.
pub fn callout(tone: Tone, body: impl IntoElement) -> Div {
    let (fg, bg, border) = tone.colors();
    h_flex()
        .w_full()
        .gap_2()
        .items_start()
        .px_3()
        .py_2()
        .rounded_lg()
        .border_1()
        .border_color(border)
        .bg(bg)
        .child(div().pt(px(2.)).child(icon(tone.icon(), fg)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_sm()
                .text_color(text())
                .child(body),
        )
}

/// A white box that groups one thing: everything inside belongs to it.
pub fn card() -> Div {
    v_flex()
        .w_full()
        .gap_3()
        .p_4()
        .rounded_xl()
        .border_1()
        .border_color(line())
        .bg(surface())
}

/// Title (and optional one-line description) at the top of a card.
pub fn card_title(title: impl Into<SharedString>, description: Option<&str>) -> Div {
    v_flex()
        .flex_1()
        .min_w_0()
        .gap_0p5()
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(text())
                .child(title.into()),
        )
        .children(description.map(|d| help(d.to_string())))
}

/// Heading for a group of cards.
pub fn section(title: impl Into<SharedString>, description: Option<&str>) -> Div {
    v_flex()
        .gap_1()
        .child(
            div()
                .text_base()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(text())
                .child(title.into()),
        )
        .children(description.map(|d| div().text_sm().text_color(text_soft()).child(d.to_string())))
}

pub fn label(text: impl Into<SharedString>) -> Div {
    div()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(text_soft())
        .child(text.into())
}

pub fn help(text: impl Into<SharedString>) -> Div {
    div().text_xs().text_color(text_faint()).child(text.into())
}

/// A labeled control, with an optional explanation under it.
pub fn field(
    name: impl Into<SharedString>,
    control: impl IntoElement,
    hint: Option<String>,
) -> Div {
    v_flex()
        .gap_1()
        .min_w_0()
        .child(label(name))
        .child(control)
        .children(hint.map(help))
}

pub struct Segment {
    pub label: SharedString,
    pub selected: bool,
    pub on_click: Handler,
}

impl Segment {
    pub fn new(
        label: impl Into<SharedString>,
        selected: bool,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            label: label.into(),
            selected,
            on_click: Box::new(on_click),
        }
    }
}

/// One choice among a few, all visible: the chosen one is filled with the
/// accent, so it reads at a glance.
pub fn segmented(id: impl Into<SharedString>, items: Vec<Segment>) -> Div {
    let id: SharedString = id.into();
    // The outer row keeps the control as wide as its options, not its parent.
    let control = h_flex()
        .flex_wrap()
        .p(px(2.))
        .gap(px(2.))
        .rounded_lg()
        .bg(sunken())
        .border_1()
        .border_color(line())
        .children(items.into_iter().enumerate().map(|(i, s)| {
            let selected = s.selected;
            let on_click = s.on_click;
            div()
                .id(ElementId::NamedInteger(id.clone(), i as u64))
                .px_3()
                .h(px(26.))
                .flex()
                .items_center()
                .rounded_md()
                .text_sm()
                .cursor_pointer()
                .when(selected, |d| {
                    d.bg(accent())
                        .text_color(surface())
                        .font_weight(FontWeight::MEDIUM)
                        .shadow_xs()
                })
                .when(!selected, |d| {
                    d.text_color(text_soft())
                        .hover(|s| s.bg(surface()).text_color(text()))
                })
                .on_click(move |e, w, cx| on_click(e, w, cx))
                .child(s.label)
        }));
    h_flex().child(control)
}

pub struct TabItem {
    pub label: SharedString,
    pub icon: Option<IconName>,
    pub badge: Option<(SharedString, Tone)>,
    pub selected: bool,
    pub on_click: Handler,
}

impl TabItem {
    pub fn new(
        label: impl Into<SharedString>,
        selected: bool,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            label: label.into(),
            icon: None,
            badge: None,
            selected,
            on_click: Box::new(on_click),
        }
    }

    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn badge(mut self, badge: Option<(String, Tone)>) -> Self {
        self.badge = badge.map(|(s, t)| (s.into(), t));
        self
    }
}

/// Underlined tabs: the current one is accent-colored and underlined.
pub fn tabs(id: impl Into<SharedString>, items: Vec<TabItem>) -> Div {
    let id: SharedString = id.into();
    h_flex()
        .w_full()
        .gap_4()
        .px_4()
        .border_b_1()
        .border_color(line())
        .children(items.into_iter().enumerate().map(|(i, t)| {
            let selected = t.selected;
            let on_click = t.on_click;
            let color = if selected { accent() } else { text_soft() };
            h_flex()
                .id(ElementId::NamedInteger(id.clone(), i as u64))
                .gap_1p5()
                .items_center()
                .h(px(40.))
                .px_1()
                .border_b_2()
                .border_color(if selected {
                    accent()
                } else {
                    gpui_kit::transparent_black()
                })
                .text_sm()
                .text_color(color)
                .when(selected, |d| d.font_weight(FontWeight::SEMIBOLD))
                .when(!selected, |d| d.hover(|s| s.text_color(text())))
                .cursor_pointer()
                .on_click(move |e, w, cx| on_click(e, w, cx))
                .children(t.icon.map(|n| icon(n, color)))
                .child(t.label)
                .children(t.badge.map(|(b, tone)| tag(b, tone)))
        }))
}

/// A link to an instant of the video: "▶ 00:07".
pub fn time_chip(
    id: impl Into<ElementId>,
    t: MediaTime,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    h_flex()
        .id(id)
        .flex_none()
        .gap_1()
        .items_center()
        .px_1p5()
        .h(px(20.))
        .rounded_md()
        .bg(accent_soft())
        .text_color(accent_strong())
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .hover(|s| s.bg(accent_line()))
        .child(Icon::new(IconName::Play).xsmall().text_color(accent()))
        .child(t.to_string())
        .on_click(on_click)
}

/// A pickable value among many (a model): filled with the accent when chosen.
pub fn choice_chip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    h_flex()
        .id(id)
        .flex_none()
        .gap_1()
        .items_center()
        .px_2p5()
        .h(px(26.))
        .rounded_md()
        .border_1()
        .text_sm()
        .cursor_pointer()
        .when(selected, |d| {
            d.bg(accent())
                .border_color(accent())
                .text_color(surface())
                .font_weight(FontWeight::MEDIUM)
                .child(Icon::new(IconName::Check).xsmall().text_color(surface()))
        })
        .when(!selected, |d| {
            d.bg(surface())
                .border_color(line())
                .text_color(text())
                .hover(|s| s.border_color(accent()).text_color(accent_strong()))
        })
        .child(label.into())
        .on_click(on_click)
}

/// A round step number, as in a guide.
pub fn step_number(n: usize) -> Div {
    div()
        .flex_none()
        .size(px(22.))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(accent())
        .text_color(surface())
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .child(n.to_string())
}

/// What an empty area is for and how to fill it.
pub fn empty(icon_name: IconName, title: &str, body: &str) -> Div {
    v_flex()
        .w_full()
        .items_center()
        .gap_2()
        .py_8()
        .px_4()
        .child(
            div()
                .size(px(40.))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(sunken())
                .child(Icon::new(icon_name).text_color(text_faint())),
        )
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(text())
                .child(title.to_string()),
        )
        .child(
            div()
                .max_w(px(300.))
                .text_center()
                .text_sm()
                .text_color(text_faint())
                .child(body.to_string()),
        )
}
