//! The `Ctrl+T` tag palette: a small paper card over a light scrim that lets
//! you tick several tags in a row without the list closing under you.

use gpui::prelude::FluentBuilder;
use gpui::{
    Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use gpui_component::input::Input;

use super::widgets::{check_box, kbd, meta};
use super::{PaletteItem, SetonShell};
use crate::theme::SetonTheme;

impl SetonShell {
    pub(super) fn render_tag_palette(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = SetonTheme::get(cx).clone();
        let items = self.tag_palette_items(cx);
        let cursor = self.tag_palette_cursor.min(items.len().saturating_sub(1));
        let attached = items.iter().filter(|i| i.attached).count();
        let query_empty = self.tag_palette_input.read(cx).value().trim().is_empty();

        let mut list = div()
            .id("tag-palette-list")
            .track_scroll(&self.tag_palette_scroll)
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(6.0))
            .py(px(6.0))
            .gap(px(1.0));

        if items.is_empty() {
            list = list.child(
                div()
                    .px(px(12.0))
                    .py(px(18.0))
                    .font_family(t.prose_font.clone())
                    .italic()
                    .text_size(t.small_size)
                    .text_color(t.muted)
                    .child(if query_empty {
                        "No tags yet — type one to begin."
                    } else {
                        "Nothing matches."
                    }),
            );
        }

        for (ix, item) in items.into_iter().enumerate() {
            list = list.child(palette_row(&t, ix, ix == cursor, item, cx));
        }

        let footer = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .px(px(14.0))
            .py(px(8.0))
            .border_t_1()
            .border_color(t.hairline)
            .child(
                meta(&t)
                    .text_color(t.faint)
                    .child("↑↓ move · ↵ toggle · Esc done"),
            )
            .child(meta(&t).map(|el| match attached {
                0 => el.text_color(t.faint).child("none on this note"),
                n => el.text_color(t.accent).child(format!("{n} on this note")),
            }));

        let card = div()
            .id("tag-palette")
            .key_context("TagPalette")
            .occlude()
            .flex()
            .flex_col()
            .w(px(380.0))
            .max_h(px(420.0))
            .bg(t.bg)
            .border_1()
            .border_color(t.rule)
            .rounded(px(8.0))
            .shadow_lg()
            .overflow_hidden()
            // Clicks inside the card never reach the scrim.
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(12.0))
                    .py(px(8.0))
                    .border_b_1()
                    .border_color(t.hairline)
                    .child(
                        div()
                            .flex_none()
                            .font_family(t.prose_font.clone())
                            .text_size(px(17.0))
                            .text_color(t.accent)
                            .child("#"),
                    )
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.tag_palette_input)
                                .appearance(false)
                                .text_size(t.ui_size),
                        ),
                    )
                    .child(kbd(&t, "Esc")),
            )
            .child(list)
            .child(footer);

        div()
            .absolute()
            .inset_0()
            .flex()
            .justify_center()
            .pt(px(120.0))
            .child(
                div()
                    .id("tag-palette-scrim")
                    .absolute()
                    .inset_0()
                    .bg(t.scrim)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_tag_palette(window, cx);
                    })),
            )
            .child(card)
    }
}

fn palette_row(
    t: &SetonTheme,
    ix: usize,
    is_cursor: bool,
    item: PaletteItem,
    cx: &mut Context<SetonShell>,
) -> impl IntoElement {
    let hover = t.hover;
    let row = div()
        .id(("tag-palette-row", ix))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(10.0))
        .h(px(30.0))
        .px(px(10.0))
        .rounded(t.radius_sm)
        .text_size(t.small_size)
        .cursor_pointer()
        .map(|el| {
            if is_cursor {
                el.bg(if item.is_create {
                    t.accent_soft
                } else {
                    t.hover
                })
            } else {
                el.hover(move |s| s.bg(hover))
            }
        });

    let label = item.label.clone();
    let row = if item.is_create {
        row.child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(14.0))
                .text_color(t.accent)
                .child("+"),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(t.fg)
                .child(SharedString::from(format!("Create “{label}”"))),
        )
        .child(kbd(t, "↵").when(is_cursor, |k| k.text_color(t.accent)))
    } else {
        row.child(check_box(t, item.attached))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_baseline()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex()
                            .min_w_0()
                            .truncate()
                            .text_color(if item.attached { t.fg } else { t.ink_soft })
                            .child(div().text_color(t.accent).opacity(0.75).child("#"))
                            .child(label),
                    )
                    .when(item.is_related && !item.attached, |el| {
                        el.child(
                            div()
                                .flex_none()
                                .font_family(t.prose_font.clone())
                                .italic()
                                .text_size(t.meta_size)
                                .text_color(t.muted)
                                .child("related"),
                        )
                    }),
            )
            .when(item.use_count > 0, |el| {
                el.child(
                    meta(t)
                        .text_color(t.faint)
                        .child(item.use_count.to_string()),
                )
            })
    };

    row.on_click(cx.listener(move |this, _, window, cx| {
        this.tag_palette_cursor = ix;
        this.toggle_palette_item(&item, window, cx);
    }))
}
