//! The index rail: wordmark, search, the note list and the selection bar.

use std::ops::Range;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, HighlightStyle, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, StyledText, Window, div, px,
};
use gpui_component::input::Input;
use seton_core::HighlightedText;
use seton_core::logic::format::format_history_timestamp;

use super::SetonShell;
use super::calendar::day_caption;
use super::widgets::{check_box, eyebrow, ghost_button, kbd, meta, shortcut};
use crate::actions::{ToggleCalendar, ToggleGraph, ToggleSettings};
use crate::state::workspace::ActivePane;
use crate::theme::SetonTheme;

/// What a list row needs, regardless of whether it came from recents, a tag
/// filter or a full-text search.
struct Row {
    id: String,
    preview: HighlightedText,
    date: String,
    tags: Vec<HighlightedText>,
}

fn highlighted(t: &SetonTheme, text: &HighlightedText) -> StyledText {
    let style = HighlightStyle {
        background_color: Some(t.mark),
        color: Some(t.mark_fg),
        ..Default::default()
    };
    let runs: Vec<(Range<usize>, HighlightStyle)> = text
        .highlights
        .iter()
        .cloned()
        .map(|r| (r, style))
        .collect();
    StyledText::new(SharedString::from(text.text.clone())).with_highlights(runs)
}

impl SetonShell {
    pub(super) fn render_sidebar(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = SetonTheme::get(cx).clone();
        let ws = self.workspace.read(cx);
        let pane = ws.active_pane;
        let library = ws.library.read(cx);
        let selection = ws.selection.read(cx);
        let editing = ws.draft.read(cx).editing_note_id().map(str::to_string);

        let query = library.query().trim().to_string();
        let filter = library.active_filter_labels().to_vec();
        let day = library.day_filter();
        let searching = !query.is_empty();

        let rows: Vec<Row> = if searching {
            library
                .search_results()
                .iter()
                .map(|hit| Row {
                    id: hit.id.clone(),
                    preview: hit.preview.clone(),
                    date: format_history_timestamp(&hit.updated_at),
                    tags: if hit.matched_tags.is_empty() {
                        hit.text_context_labels
                            .iter()
                            .map(HighlightedText::plain)
                            .collect()
                    } else {
                        hit.matched_tags.iter().map(|m| m.text.clone()).collect()
                    },
                })
                .collect()
        } else if day.is_some() {
            // Day view: show when each note was written, so the rail's dates
            // agree with the selected calendar day.
            library
                .day_notes()
                .iter()
                .map(|n| Row {
                    id: n.id.clone(),
                    preview: HighlightedText::plain(n.preview.clone()),
                    date: format_history_timestamp(&n.created_at),
                    tags: n
                        .text_context_labels
                        .iter()
                        .map(HighlightedText::plain)
                        .collect(),
                })
                .collect()
        } else {
            let source = if filter.is_empty() {
                library.recent()
            } else {
                library.filtered_notes()
            };
            source
                .iter()
                .map(|n| Row {
                    id: n.id.clone(),
                    preview: HighlightedText::plain(n.preview.clone()),
                    date: format_history_timestamp(&n.updated_at),
                    tags: n
                        .text_context_labels
                        .iter()
                        .map(HighlightedText::plain)
                        .collect(),
                })
                .collect()
        };

        let keyboard_index = searching.then(|| library.active_search_index());
        let any_selected = !selection.is_empty();
        let selected_count = selection.selected_note_count();
        let selected: Vec<bool> = rows
            .iter()
            .map(|r| selection.is_note_selected(&r.id))
            .collect();
        let filter_loading = library.is_filter_loading();

        // ── list caption ────────────────────────────────────────────────
        let caption: AnyElement =
            if searching {
                eyebrow(
                    &t,
                    match rows.len() {
                        0 => format!("Nothing matches “{query}”"),
                        1 => "1 match".to_string(),
                        n => format!("{n} matches"),
                    },
                )
                .into_any_element()
            } else if let Some(day) = day {
                let day_loading = library.is_day_loading();
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .gap(px(4.0))
                            .items_center()
                            .child(meta(&t).text_color(t.accent).child(day_caption(
                                day,
                                rows.len(),
                                library.day_total(),
                            )))
                            .when(day_loading, |el| el.child(eyebrow(&t, "…")))
                            .when(!day_loading && rows.is_empty(), |el| {
                                el.child(eyebrow(&t, "· nothing"))
                            }),
                    )
                    .child(
                        ghost_button(&t, "clear-day", "Clear")
                            .text_size(t.meta_size)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.calendar(cx).update(cx, |c, cx| c.select(None, cx));
                            })),
                    )
                    .into_any_element()
            } else if !filter.is_empty() {
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(4.0))
                            .items_center()
                            .child(eyebrow(&t, "Tagged"))
                            .children(filter.iter().map(|label| {
                                meta(&t).text_color(t.accent).child(format!("#{label}"))
                            }))
                            .when(filter_loading, |el| el.child(eyebrow(&t, "…"))),
                    )
                    .child(
                        ghost_button(&t, "clear-filter", "Clear")
                            .text_size(t.meta_size)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.graph(cx).update(cx, |g, cx| g.clear_filter(cx));
                            })),
                    )
                    .into_any_element()
            } else {
                eyebrow(
                    &t,
                    if rows.is_empty() {
                        "No notes yet".to_string()
                    } else {
                        "Recent".to_string()
                    },
                )
                .into_any_element()
            };

        // ── rows ────────────────────────────────────────────────────────
        let mut list = div()
            .id("note-list")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(8.0))
            .pb(px(12.0))
            .gap(px(1.0));

        for (ix, row) in rows.into_iter().enumerate() {
            let is_active = editing.as_deref() == Some(row.id.as_str());
            let is_keyboard = keyboard_index == Some(ix);
            let is_selected = selected[ix];
            let armed = self.pending_delete.as_deref() == Some(row.id.as_str());
            list = list.child(self.render_row(
                &t,
                row,
                is_active,
                is_keyboard,
                is_selected,
                any_selected,
                armed,
                cx,
            ));
        }

        if searching && selected.is_empty() {
            list = list.child(
                div()
                    .px(px(10.0))
                    .py(px(14.0))
                    .text_size(t.small_size)
                    .text_color(t.muted)
                    .child("Try fewer words, or a tag name."),
            );
        }

        // ── footer ──────────────────────────────────────────────────────
        let footer = if any_selected {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .px(px(14.0))
                .py(px(10.0))
                .border_t_1()
                .border_color(t.hairline)
                .bg(t.accent_soft)
                .child(
                    meta(&t)
                        .text_color(t.fg)
                        .child(format!("{selected_count} selected")),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(4.0))
                        .child(
                            ghost_button(&t, "selection-clear", "Clear").on_click(cx.listener(
                                |this, _, _, cx| {
                                    this.selection(cx).update(cx, |s, cx| s.clear(cx));
                                },
                            )),
                        )
                        .child(
                            ghost_button(&t, "selection-export", "Export .md")
                                .text_color(t.accent)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.selection(cx).update(cx, |s, cx| s.export_selected(cx));
                                })),
                        ),
                )
        } else {
            div()
                .flex()
                .items_center()
                .justify_between()
                .px(px(14.0))
                .py(px(10.0))
                .border_t_1()
                .border_color(t.hairline)
                .child(
                    ghost_button(&t, "hide-rail", "Hide notes")
                        .ml(px(-8.0))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.on_toggle_sidebar(&crate::actions::ToggleSidebar, window, cx);
                        })),
                )
                .child(kbd(&t, shortcut("B")))
        };

        let map_active = pane == ActivePane::Graph;
        let calendar_active = pane == ActivePane::Calendar;

        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(t.sidebar_width)
            .h_full()
            .bg(t.sidebar)
            .border_r_1()
            .border_color(t.hairline)
            // Wordmark + view switches.
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(18.0))
                    .pt(px(18.0))
                    .pb(px(12.0))
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .font_family(t.prose_font.clone())
                            .text_size(px(21.0))
                            .text_color(t.fg)
                            .child("seton")
                            .child(div().text_color(t.accent).child(".")),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(2.0))
                            .child(
                                ghost_button(&t, "nav-map", "Map")
                                    .when(map_active, |el| {
                                        el.bg(t.accent_soft).text_color(t.accent)
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.on_toggle_graph(&ToggleGraph, window, cx);
                                    })),
                            )
                            .child(
                                ghost_button(&t, "nav-calendar", "Calendar")
                                    .when(calendar_active, |el| {
                                        el.bg(t.accent_soft).text_color(t.accent)
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.on_toggle_calendar(&ToggleCalendar, window, cx);
                                    })),
                            )
                            .child(
                                ghost_button(&t, "nav-settings", "Settings")
                                    .when(self.settings_open, |el| {
                                        el.bg(t.accent_soft).text_color(t.accent)
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.on_toggle_settings(&ToggleSettings, window, cx);
                                    })),
                            ),
                    ),
            )
            // Search.
            .child(
                div().key_context("Search").px(px(14.0)).pb(px(14.0)).child(
                    Input::new(&self.search_input)
                        .cleanable(true)
                        .prefix(meta(&t).text_color(t.faint).child("⌕"))
                        .when(!searching, |el| el.suffix(kbd(&t, shortcut("K"))))
                        .bg(t.bg)
                        .text_size(t.small_size),
                ),
            )
            .child(div().px(px(18.0)).pb(px(6.0)).child(caption))
            .child(list)
            .child(footer)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_row(
        &self,
        t: &SetonTheme,
        row: Row,
        is_active: bool,
        is_keyboard: bool,
        is_selected: bool,
        any_selected: bool,
        armed: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let group: SharedString = format!("row-{}", row.id).into();
        let open_id = row.id.clone();
        let sel_id = row.id.clone();
        let del_id = row.id.clone();
        let hover_id = row.id.clone();
        let hover_bg = t.hover;

        let preview_text = if row.preview.text.trim().is_empty() {
            HighlightedText::plain("(empty note)")
        } else {
            row.preview.clone()
        };

        let tags_line = row
            .tags
            .iter()
            .take(4)
            .map(|tag| {
                let mut text = tag.clone();
                text.text = format!("#{}", text.text);
                text.highlights = text
                    .highlights
                    .iter()
                    .map(|r| r.start + 1..r.end + 1)
                    .collect();
                div()
                    .flex_none()
                    .child(highlighted(t, &text))
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        let more_tags = row.tags.len().saturating_sub(4);

        div()
            .id(SharedString::from(format!("note-{}", row.id)))
            .group(group.clone())
            .relative()
            .flex()
            .items_start()
            .gap(px(10.0))
            .px(px(10.0))
            .py(px(9.0))
            .rounded(t.radius)
            .cursor_pointer()
            .when(is_active, |el| el.bg(t.accent_soft))
            .when(is_keyboard && !is_active, |el| el.bg(t.hover))
            .when(!is_active, |el| el.hover(move |s| s.bg(hover_bg)))
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if !*hovered && this.pending_delete.as_deref() == Some(hover_id.as_str()) {
                    this.pending_delete = None;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_note(open_id.clone(), window, cx);
            }))
            // Active marker.
            .when(is_active, |el| {
                el.child(
                    div()
                        .absolute()
                        .left(px(0.0))
                        .top(px(10.0))
                        .bottom(px(10.0))
                        .w(px(2.0))
                        .rounded(px(2.0))
                        .bg(t.accent),
                )
            })
            // Selection box.
            .child(
                div()
                    .id(SharedString::from(format!("sel-{}", row.id)))
                    .pt(px(2.0))
                    .when(!(is_selected || any_selected), |el| {
                        el.opacity(0.0)
                            .group_hover(group.clone(), |s| s.opacity(1.0))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.selection(cx)
                            .update(cx, |s, cx| s.toggle_note(sel_id.clone(), cx));
                    }))
                    .child(check_box(t, is_selected)),
            )
            // Text.
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(t.small_size)
                            .line_height(px(19.0))
                            .text_color(if is_active { t.fg } else { t.ink_soft })
                            .line_clamp(2)
                            .text_ellipsis()
                            .child(highlighted(t, &preview_text)),
                    )
                    .child(
                        meta(t)
                            .flex()
                            .gap(px(8.0))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(div().flex_none().child(row.date.clone()))
                            .children(tags_line)
                            .when(more_tags > 0, |el| {
                                el.child(div().flex_none().child(format!("+{more_tags}")))
                            }),
                    ),
            )
            // Delete (two-step).
            .child(
                div()
                    .id(SharedString::from(format!("del-{}", row.id)))
                    .flex_none()
                    .px(px(5.0))
                    .rounded(t.radius_sm)
                    .font_family(t.mono_font.clone())
                    .text_size(t.meta_size)
                    .map(|el| {
                        if armed {
                            el.bg(t.danger).text_color(t.accent_fg).child("Delete?")
                        } else {
                            el.text_color(t.muted)
                                .opacity(0.0)
                                .group_hover(group.clone(), |s| s.opacity(1.0))
                                .hover(|s| s.text_color(t.danger))
                                .child("×")
                        }
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.arm_or_delete(del_id.clone(), cx);
                    })),
            )
    }
}
