//! The index rail: wordmark, search, the note list and the selection bar.

use std::ops::Range;
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::{
    Animation, AnimationExt, AnyElement, Context, Div, HighlightStyle, InteractiveElement,
    IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, StyledText,
    Window, div, ease_out_quint, px,
};
use gpui_component::input::Input;
use seton_core::logic::format::format_history_timestamp;
use seton_core::{HighlightedText, RailSource, RecentNote, slot_label};

use super::calendar::day_caption;
use super::widgets::{check_box, eyebrow, ghost_button, kbd, meta, mod_key, shortcut};
use super::{SetonShell, SidebarTab};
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

/// Rows for a plain note list; `by_created` dates rows by creation so they agree
/// with the selected calendar day, otherwise by last edit.
fn note_rows(notes: &[RecentNote], by_created: bool) -> Vec<Row> {
    notes
        .iter()
        .map(|n| Row {
            id: n.id.clone(),
            preview: HighlightedText::plain(n.preview.clone()),
            date: format_history_timestamp(if by_created {
                &n.created_at
            } else {
                &n.updated_at
            }),
            tags: n
                .text_context_labels
                .iter()
                .map(HighlightedText::plain)
                .collect(),
        })
        .collect()
}

/// Quick-open keycap shown on the first ten rows while the primary modifier
/// is held: a small mono digit with a heavier bottom edge, like a real key.
fn slot_badge(t: &SetonTheme, label: char, ix: usize, is_active: bool) -> impl IntoElement {
    let (fg, edge, fill) = if is_active {
        (t.accent, t.accent, t.raised)
    } else {
        (t.ink_soft, t.rule, t.raised)
    };
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(16.0))
        .mt(px(-1.0))
        .rounded(px(4.0))
        .border_1()
        .border_b_2()
        .border_color(edge)
        .bg(fill)
        .font_family(t.mono_font.clone())
        .text_size(px(10.0))
        .line_height(px(12.0))
        .text_color(fg)
        .child(label.to_string())
        .with_animation(
            SharedString::from(format!("slot-badge-{ix}")),
            Animation::new(Duration::from_millis(90 + 12 * ix as u64))
                .with_easing(ease_out_quint()),
            |el, delta| el.opacity(delta).mt(px(-1.0 + 2.0 * (1.0 - delta))),
        )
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
        let source = library.rail_source();
        let searching = source == RailSource::Search;

        // Same source and order as `Library::rail_note_ids`, so the badges
        // and `Ctrl+1..0` always point at the row they sit on.
        let rows: Vec<Row> = match source {
            RailSource::Search => library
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
                .collect(),
            RailSource::Day => note_rows(library.day_notes(), true),
            RailSource::Tag => note_rows(library.filtered_notes(), false),
            RailSource::Recent => note_rows(library.recent(), false),
        };

        let keyboard_index = library.rail_highlight();
        let slot_hints = self.slot_hints;
        let any_selected = !selection.is_empty();
        let selected_count = selection.selected_note_count();
        let selected: Vec<bool> = rows
            .iter()
            .map(|r| selection.is_note_selected(&r.id))
            .collect();
        let filter_loading = library.is_filter_loading();
        let tag_total = library.editable_text_contexts().len();
        let tags_tab = self.sidebar_tab == SidebarTab::Tags;
        let tags: Vec<(String, String, i64)> = if tags_tab {
            let q = query.to_lowercase();
            library
                .editable_text_contexts()
                .iter()
                .filter(|c| q.is_empty() || c.normalized_label.contains(&q))
                .map(|c| (c.id.clone(), c.label.clone(), c.use_count))
                .collect()
        } else {
            Vec::new()
        };
        let matching = library.filtered_notes().len();

        // ── list caption ────────────────────────────────────────────────
        let caption: AnyElement = match (source, day) {
            (RailSource::Search, _) => eyebrow(
                &t,
                match rows.len() {
                    0 => format!("Nothing matches “{query}”"),
                    1 => "1 match".to_string(),
                    n => format!("{n} matches"),
                },
            )
            .into_any_element(),
            (RailSource::Day, Some(day)) => {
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
            }
            // The active tags themselves sit in the pill strip above.
            (RailSource::Tag, _) => eyebrow(
                &t,
                if filter_loading {
                    "…".to_string()
                } else {
                    match rows.len() {
                        0 => "No note carries all of these".to_string(),
                        1 => "1 note".to_string(),
                        n => format!("{n} notes"),
                    }
                },
            )
            .into_any_element(),
            _ => eyebrow(
                &t,
                if rows.is_empty() {
                    "No notes yet"
                } else {
                    "Recent"
                },
            )
            .into_any_element(),
        };

        // ── rows ────────────────────────────────────────────────────────
        let mut list = div()
            .id("note-list")
            .track_scroll(&self.rail_scroll)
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
            let slot = slot_hints.then(|| slot_label(ix)).flatten();
            list = list.child(self.render_row(
                &t,
                row,
                ix,
                slot,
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
        let footer = if slot_hints && !selected.is_empty() && !any_selected {
            // Holding the modifier: say what the badges do.
            div()
                .flex()
                .items_center()
                .justify_between()
                .px(px(14.0))
                .py(px(10.0))
                .border_t_1()
                .border_color(t.hairline)
                .child(
                    div()
                        .py(px(4.0))
                        .text_size(t.small_size)
                        .text_color(t.fg)
                        .child("Open note"),
                )
                .child(kbd(&t, format!("{} 1 … 0", mod_key())).text_color(t.accent))
        } else if any_selected {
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
                .child(kbd(&t, shortcut("\\")))
        };

        let filter_strip = if filter.is_empty() {
            None
        } else {
            Some(self.render_filter_strip(&t, &filter, cx))
        };
        let tags_view = if tags_tab {
            Some(self.render_sidebar_tags(&t, tags, &filter, matching, filter_loading, &query, cx))
        } else {
            None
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
            .child(self.render_sidebar_tab_switch(&t, tag_total, cx))
            .children(filter_strip)
            .map(|el| match tags_view {
                Some(view) => el.child(view),
                None => el
                    .child(div().px(px(18.0)).pb(px(6.0)).child(caption))
                    .child(list),
            })
            .child(footer)
    }

    /// `Notes | Tags (N)`: a hairline-framed segmented switch under search.
    fn render_sidebar_tab_switch(
        &self,
        t: &SetonTheme,
        tag_total: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let current = self.sidebar_tab;
        let segment =
            |id: &'static str, tab: SidebarTab, label: &'static str, count: Option<usize>| {
                let active = current == tab;
                let fg = t.fg;
                div()
                    .id(id)
                    .flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap(px(6.0))
                    .h(px(24.0))
                    .rounded(px(5.0))
                    .text_size(t.small_size)
                    .cursor_pointer()
                    .map(|el| {
                        if active {
                            el.bg(t.bg)
                                .border_1()
                                .border_color(t.rule)
                                .text_color(t.fg)
                                .shadow_sm()
                        } else {
                            el.text_color(t.muted).hover(move |s| s.text_color(fg))
                        }
                    })
                    .child(label)
                    .when_some(count, |el, n| {
                        el.child(
                            meta(t)
                                .text_color(if active { t.accent } else { t.faint })
                                .child(n.to_string()),
                        )
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.sidebar_tab = tab;
                        this.sidebar_tag_renaming = None;
                        this.sidebar_tag_pending_delete = None;
                        cx.notify();
                    }))
            };
        div()
            .px(px(14.0))
            .pb(px(10.0))
            .child(
                div()
                    .flex()
                    .gap(px(2.0))
                    .p(px(2.0))
                    .rounded(px(7.0))
                    .bg(t.hover)
                    .child(segment("rail-tab-notes", SidebarTab::Notes, "Notes", None))
                    .child(segment(
                        "rail-tab-tags",
                        SidebarTab::Tags,
                        "Tags",
                        Some(tag_total),
                    )),
            )
            .into_any_element()
    }

    /// Active AND-filter tags as removable pills, plus `Clear`.
    fn render_filter_strip(
        &self,
        t: &SetonTheme,
        filter: &[String],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (accent, danger) = (t.accent, t.danger);
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(4.0))
            .px(px(14.0))
            .pb(px(10.0))
            .children(filter.iter().enumerate().map(|(ix, label)| {
                let remove = label.clone();
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .h(px(22.0))
                    .pl(px(8.0))
                    .rounded(px(999.0))
                    .bg(t.accent_soft)
                    .text_size(t.small_size)
                    .text_color(accent)
                    .child(format!("#{label}"))
                    .child(
                        div()
                            .id(("filter-pill-x", ix))
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(20.0))
                            .rounded(px(999.0))
                            .text_size(px(11.5))
                            .cursor_pointer()
                            .opacity(0.6)
                            .hover(move |s| s.opacity(1.0).text_color(danger))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.toggle_filter_tag(remove.clone(), window, cx);
                            }))
                            .child("×"),
                    )
            }))
            .child(
                ghost_button(t, "clear-filter", "Clear")
                    .text_size(t.meta_size)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.graph(cx).update(cx, |g, cx| g.clear_filter(cx));
                    })),
            )
            .into_any_element()
    }

    /// The Tags tab: every tag in the vault, one click to filter by it,
    /// hover to rename/merge or delete.
    #[allow(clippy::too_many_arguments)]
    fn render_sidebar_tags(
        &self,
        t: &SetonTheme,
        tags: Vec<(String, String, i64)>,
        filter: &[String],
        matching: usize,
        loading: bool,
        query: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let banner = (!filter.is_empty()).then(|| {
            let (accent, accent_fg) = (t.accent, t.accent_fg);
            div()
                .id("tags-view-matching")
                .flex()
                .items_center()
                .justify_between()
                .mx(px(14.0))
                .mb(px(8.0))
                .px(px(10.0))
                .h(px(28.0))
                .rounded(t.radius_sm)
                .border_1()
                .border_color(t.accent_soft)
                .text_size(t.small_size)
                .text_color(accent)
                .cursor_pointer()
                .hover(move |s| s.bg(accent).text_color(accent_fg))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.sidebar_tab = SidebarTab::Notes;
                    cx.notify();
                }))
                .child(if loading {
                    "Finding notes…".to_string()
                } else {
                    match matching {
                        1 => "View 1 matching note".to_string(),
                        n => format!("View {n} matching notes"),
                    }
                })
                .child("→")
        });

        let mut list = div()
            .id("sidebar-tags")
            .track_scroll(&self.sidebar_tags_scroll)
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(8.0))
            .pb(px(12.0))
            .gap(px(1.0));

        if tags.is_empty() {
            list = list.child(
                div()
                    .px(px(10.0))
                    .py(px(14.0))
                    .font_family(t.prose_font.clone())
                    .italic()
                    .text_size(t.small_size)
                    .text_color(t.muted)
                    .child(if query.is_empty() {
                        "No tags yet. Press Ctrl+T in a note to add some.".to_string()
                    } else {
                        format!("No tag matches “{query}”.")
                    }),
            );
        }

        for (ix, (id, label, count)) in tags.into_iter().enumerate() {
            let active = filter.iter().any(|f| f.eq_ignore_ascii_case(&label));
            if self.sidebar_tag_renaming.as_deref() == Some(id.as_str()) {
                list = list.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(t.radius)
                        .bg(t.bg)
                        .border_1()
                        .border_color(t.accent)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(div().text_color(t.accent).child("#"))
                                .child(
                                    div().flex_1().min_w_0().child(
                                        Input::new(&self.sidebar_tag_rename_input)
                                            .appearance(false)
                                            .px_0()
                                            .text_size(t.small_size),
                                    ),
                                ),
                        )
                        .child(
                            meta(t)
                                .text_color(t.faint)
                                .child("↵ save · type an existing name to merge"),
                        ),
                );
                continue;
            }
            list = list.child(self.render_sidebar_tag_row(t, ix, id, label, count, active, cx));
        }

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .children(banner)
            .child(list)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_sidebar_tag_row(
        &self,
        t: &SetonTheme,
        ix: usize,
        id: String,
        label: String,
        count: i64,
        active: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let group: SharedString = format!("tag-row-{id}").into();
        let armed = self.sidebar_tag_pending_delete.as_deref() == Some(id.as_str());
        let (hover_bg, fg, danger) = (t.hover, t.fg, t.danger);
        let (toggle_label, rename_id, rename_label, del_id, hover_id) =
            (label.clone(), id.clone(), label.clone(), id.clone(), id);

        div()
            .id(("sidebar-tag", ix))
            .group(group.clone())
            .relative()
            .flex()
            .items_center()
            .gap(px(10.0))
            .h(px(30.0))
            .px(px(10.0))
            .rounded(t.radius)
            .cursor_pointer()
            .text_size(t.small_size)
            .map(|el| {
                if active {
                    el.bg(t.accent_soft)
                } else {
                    el.hover(move |s| s.bg(hover_bg))
                }
            })
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if !*hovered
                    && this.sidebar_tag_pending_delete.as_deref() == Some(hover_id.as_str())
                {
                    this.sidebar_tag_pending_delete = None;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.toggle_filter_tag(toggle_label.clone(), window, cx);
            }))
            .child(check_box(t, active))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(if active { t.fg } else { t.ink_soft })
                    .child(div().text_color(t.accent).opacity(0.75).child("#"))
                    .child(label),
            )
            // Count gives way to the actions on hover.
            .child(
                meta(t)
                    .flex_none()
                    .text_color(if active { t.accent } else { t.faint })
                    .when(!armed, |el| {
                        el.group_hover(group.clone(), |s| s.opacity(0.0))
                    })
                    .when(armed, |el| el.opacity(0.0))
                    .child(count.to_string()),
            )
            .child(
                div()
                    .absolute()
                    .right(px(6.0))
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .when(!armed, |el| {
                        el.opacity(0.0)
                            .group_hover(group.clone(), |s| s.opacity(1.0))
                    })
                    .child(
                        div()
                            .id(("sidebar-tag-rename", ix))
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(t.radius_sm)
                            .font_family(t.mono_font.clone())
                            .text_size(t.meta_size)
                            .text_color(t.muted)
                            .hover(move |s| s.text_color(fg).bg(hover_bg))
                            .when(armed, |el| el.invisible())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.start_sidebar_tag_rename(
                                    rename_id.clone(),
                                    rename_label.clone(),
                                    window,
                                    cx,
                                );
                            }))
                            .child("Rename"),
                    )
                    .child(
                        div()
                            .id(("sidebar-tag-del", ix))
                            .px(px(5.0))
                            .py(px(2.0))
                            .rounded(t.radius_sm)
                            .font_family(t.mono_font.clone())
                            .text_size(t.meta_size)
                            .map(|el| {
                                if armed {
                                    el.bg(danger).text_color(t.accent_fg).child("Delete?")
                                } else {
                                    el.text_color(t.muted)
                                        .hover(move |s| s.text_color(danger))
                                        .child("×")
                                }
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.arm_or_delete_sidebar_tag(del_id.clone(), cx);
                            })),
                    ),
            )
            .into_any_element()
    }

    /// Fixed-width leading column shared by the checkbox and the keycap.
    fn slot_column(&self, id: &str) -> gpui::Stateful<Div> {
        div()
            .id(SharedString::from(format!("sel-{id}")))
            .flex()
            .flex_none()
            .justify_center()
            .w(px(16.0))
    }

    #[allow(clippy::too_many_arguments)]
    fn render_row(
        &self,
        t: &SetonTheme,
        row: Row,
        ix: usize,
        slot: Option<char>,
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
            // Selection box; the quick-open keycap takes its place while
            // the modifier is held, so nothing shifts.
            .child(match slot {
                Some(label) => self
                    .slot_column(&row.id)
                    .child(slot_badge(t, label, ix, is_active))
                    .into_any_element(),
                None => self
                    .slot_column(&row.id)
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
                    .child(check_box(t, is_selected))
                    .into_any_element(),
            })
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
