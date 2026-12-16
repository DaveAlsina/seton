//! Small presentational building blocks shared by the shell views.

use gpui::prelude::FluentBuilder;
use gpui::{
    Div, ElementId, InteractiveElement, IntoElement, ParentElement, SharedString, Stateful, Styled,
    div, px,
};

use crate::theme::SetonTheme;

/// The platform's primary modifier, as printed in hints.
pub fn mod_key() -> &'static str {
    if cfg!(target_os = "macos") {
        "⌘"
    } else {
        "Ctrl"
    }
}

/// `Ctrl+K` / `⌘K` style shortcut label.
pub fn shortcut(key: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("⌘{key}")
    } else {
        format!("Ctrl+{key}")
    }
}

/// Bare host of a URL (`https://www.a.com/x` → `a.com`) for compact chips.
pub fn url_host(url: &str) -> String {
    let rest = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    host.trim_start_matches("www.").to_string()
}

/// Monospaced metadata text (dates, counts, hints).
pub fn meta(t: &SetonTheme) -> Div {
    div()
        .font_family(t.mono_font.clone())
        .text_size(t.meta_size)
        .text_color(t.muted)
}

/// Small section label: mono, muted, sentence case.
pub fn eyebrow(t: &SetonTheme, text: impl Into<SharedString>) -> Div {
    meta(t).text_color(t.muted).child(text.into())
}

/// A key-cap style hint.
pub fn kbd(t: &SetonTheme, text: impl Into<SharedString>) -> Div {
    div()
        .flex_none()
        .px(px(5.0))
        .py(px(1.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(t.hairline)
        .font_family(t.mono_font.clone())
        .text_size(px(10.5))
        .text_color(t.muted)
        .child(text.into())
}

/// Quiet text button: no chrome until hovered.
pub fn ghost_button(
    t: &SetonTheme,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
) -> Stateful<Div> {
    let hover = t.hover;
    let fg = t.fg;
    div()
        .id(id.into())
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.0))
        .px(px(8.0))
        .py(px(4.0))
        .rounded(t.radius_sm)
        .text_size(t.small_size)
        .text_color(t.ink_soft)
        .cursor_pointer()
        .hover(move |s| s.bg(hover).text_color(fg))
        .child(label.into())
}

/// Solid primary button (used once per view, at most).
pub fn primary_button(
    t: &SetonTheme,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
) -> Stateful<Div> {
    let accent = t.accent;
    div()
        .id(id.into())
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.0))
        .px(px(12.0))
        .py(px(5.0))
        .rounded(t.radius_sm)
        .bg(t.fg)
        .text_color(t.bg)
        .text_size(t.small_size)
        .cursor_pointer()
        .hover(move |s| s.bg(accent))
        .child(label.into())
}

/// Outline pill used for tags and suggestions.
pub fn pill(t: &SetonTheme, id: impl Into<ElementId>) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex()
        .flex_none()
        .items_center()
        .gap(px(5.0))
        .h(px(24.0))
        .px(px(9.0))
        .rounded(px(999.0))
        .border_1()
        .border_color(t.rule)
        .text_size(t.small_size)
        .text_color(t.ink_soft)
}

/// A square checkbox drawn with plain boxes.
pub fn check_box(t: &SetonTheme, checked: bool) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(14.0))
        .rounded(px(3.5))
        .border_1()
        .border_color(if checked { t.accent } else { t.rule })
        .when(checked, |el| {
            el.bg(t.accent)
                .text_color(t.accent_fg)
                .text_size(px(10.0))
                .child("✓")
        })
}

/// A pill-shaped on/off switch.
pub fn switch(t: &SetonTheme, on: bool) -> impl IntoElement {
    div()
        .flex()
        .flex_none()
        .items_center()
        .w(px(30.0))
        .h(px(18.0))
        .px(px(2.0))
        .rounded(px(999.0))
        .bg(if on { t.accent } else { t.rule })
        .map(|el| {
            if on {
                el.justify_end()
            } else {
                el.justify_start()
            }
        })
        .child(
            div()
                .size(px(14.0))
                .rounded(px(999.0))
                .bg(t.raised)
                .shadow_sm(),
        )
}

/// Thin horizontal rule.
pub fn rule(t: &SetonTheme) -> Div {
    div().h(px(1.0)).w_full().bg(t.hairline)
}
