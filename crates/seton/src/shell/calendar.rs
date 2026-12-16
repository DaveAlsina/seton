//! Calendar: an almanac page for the month. Each day carries an ink mark for how
//! much was written; picking a day filters the notes rail to it.

use chrono::{Datelike, Weekday};
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use seton_core::{Density, GridDay, format_day, weekday_labels};

use super::SetonShell;
use super::widgets::{ghost_button, kbd, meta, shortcut};
use crate::actions::ToggleCalendar;
use crate::state::calendar::WEEK_START;
use crate::theme::SetonTheme;

/// Number of ink dots drawn for a density tier.
fn dots(density: Density) -> usize {
    match density {
        Density::None => 0,
        Density::Low => 1,
        Density::Medium => 2,
        Density::High => 3,
        Density::Max => 4,
    }
}

fn plural(n: u32, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

impl SetonShell {
    pub(super) fn render_calendar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = SetonTheme::get(cx).clone();
        let calendar = self.calendar(cx).read(cx);
        let month = calendar.month();
        let cursor = calendar.cursor();
        let selected = calendar.selected();
        let grid = calendar.grid();

        let (month_notes, month_days) = grid
            .as_ref()
            .map(|g| {
                g.cells
                    .iter()
                    .filter(|c| c.in_month)
                    .fold((0, 0), |acc, c| {
                        (acc.0 + c.count, acc.1 + u32::from(c.count > 0))
                    })
            })
            .unwrap_or((0, 0));
        let month_name = month.first_day().format("%B").to_string();

        // ── header ──────────────────────────────────────────────────────
        let rail_toggle = self.render_rail_toggle(window, cx);
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .h(px(48.0))
            .px(px(24.0))
            .border_b_1()
            .border_color(t.hairline)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .children(rail_toggle)
                    .child(meta(&t).text_color(t.ink_soft).child("Calendar"))
                    .child(meta(&t).child(if month_notes == 0 {
                        format!("Nothing written in {month_name}")
                    } else {
                        format!(
                            "{} · {} in {month_name}",
                            plural(month_notes, "note", "notes"),
                            plural(month_days, "day", "days"),
                        )
                    })),
            )
            .child(
                ghost_button(&t, "calendar-back", "Back to writing")
                    .child(kbd(&t, shortcut("D")))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.on_toggle_calendar(&ToggleCalendar, window, cx);
                    })),
            );

        // ── title: month in the prose voice, year as metadata ───────────
        let selected_line = selected.map(|day| {
            let count = grid
                .as_ref()
                .and_then(|g| g.cells.iter().find(|c| c.date == day))
                .map(|c| c.count);
            let mut line = format!("{} · {}", day.format("%A"), format_day(day));
            if let Some(count) = count {
                line.push_str(" · ");
                line.push_str(&plural(count, "note", "notes"));
            }
            meta(&t)
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(div().size(px(6.0)).rounded(px(999.0)).bg(t.accent))
                .child(div().text_color(t.ink_soft).child(line))
                .child(div().text_color(t.faint).child("in the rail"))
        });

        let title = div()
            .flex()
            .items_end()
            .justify_between()
            .gap(px(16.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .font_family(t.prose_font.clone())
                                    .text_size(px(34.0))
                                    .line_height(px(40.0))
                                    .text_color(t.fg)
                                    .child(month_name.clone()),
                            )
                            .child(
                                meta(&t)
                                    .text_size(t.small_size)
                                    .child(month.year().to_string()),
                            ),
                    )
                    .child(div().h(px(18.0)).children(selected_line).when(
                        selected.is_none(),
                        |el| {
                            el.child(
                                meta(&t)
                                    .text_color(t.faint)
                                    .child("Pick a day to see what you wrote."),
                            )
                        },
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .child(ghost_button(&t, "calendar-prev", "‹").on_click(cx.listener(
                        |this, _, window, cx| {
                            this.calendar(cx).update(cx, |c, cx| c.shift_month(-1, cx));
                            window.focus(&this.calendar_focus, cx);
                        },
                    )))
                    .child(
                        ghost_button(&t, "calendar-today", "Today").on_click(cx.listener(
                            |this, _, window, cx| {
                                this.calendar(cx).update(cx, |c, cx| c.jump_to_today(cx));
                                window.focus(&this.calendar_focus, cx);
                            },
                        )),
                    )
                    .child(ghost_button(&t, "calendar-next", "›").on_click(cx.listener(
                        |this, _, window, cx| {
                            this.calendar(cx).update(cx, |c, cx| c.shift_month(1, cx));
                            window.focus(&this.calendar_focus, cx);
                        },
                    ))),
            );

        // ── weekday labels ──────────────────────────────────────────────
        let labels = weekday_labels(WEEK_START);
        let weekdays = div().flex().children(labels.iter().map(|label| {
            let weekend = matches!(*label, "Sat" | "Sun");
            meta(&t)
                .flex_1()
                .px(px(10.0))
                .pb(px(8.0))
                .text_color(if weekend { t.faint } else { t.muted })
                .child(*label)
        }));

        // ── the 6×7 ledger ──────────────────────────────────────────────
        let mut rows = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(6.0 * 56.0))
            .border_t_1()
            .border_l_1()
            .border_color(t.hairline);
        if let Some(grid) = &grid {
            for week in 0..6 {
                let mut row = div().flex().flex_1().min_h(px(56.0));
                for day in 0..7 {
                    let ix = week * 7 + day;
                    let cell = grid.cells[ix];
                    let is_selected = selected == Some(cell.date);
                    let is_cursor = !is_selected && cursor == cell.date;
                    row = row.child(self.render_day(&t, ix, cell, is_selected, is_cursor, cx));
                }
                rows = rows.child(row);
            }
        }

        let hints = meta(&t)
            .flex()
            .gap(px(14.0))
            .text_color(t.faint)
            .child("← → ↑ ↓  days")
            .child("PgUp PgDn  months")
            .child("T  today")
            .child("↵  open day")
            .child("Esc  back");

        let page = div()
            .flex()
            .flex_col()
            .flex_1()
            .w_full()
            .max_w(px(880.0))
            .gap(px(20.0))
            .child(title)
            .child(div().flex().flex_col().flex_1().child(weekdays).child(rows))
            .child(hints);

        div().flex().flex_col().size_full().child(header).child(
            div()
                .id("calendar-body")
                .key_context("Calendar")
                .track_focus(&self.calendar_focus)
                .flex()
                .flex_1()
                .min_h_0()
                .justify_center()
                .overflow_y_scroll()
                .px(px(32.0))
                .pt(px(28.0))
                .pb(px(20.0))
                .child(page),
        )
    }

    fn render_day(
        &self,
        t: &SetonTheme,
        ix: usize,
        cell: GridDay,
        is_selected: bool,
        is_cursor: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let date = cell.date;
        let hover = t.hover;
        let weekend = matches!(date.weekday(), Weekday::Sat | Weekday::Sun);
        let ink = if cell.in_month { t.accent } else { t.faint };

        let numeral_color = if cell.is_today {
            t.accent
        } else if !cell.in_month {
            t.faint
        } else if is_selected || cell.count > 0 {
            t.fg
        } else {
            t.muted
        };

        let top = div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .font_family(t.prose_font.clone())
                    .text_size(px(16.0))
                    .line_height(px(20.0))
                    .text_color(numeral_color)
                    .child(date.day().to_string()),
            )
            .when(cell.is_today, |el| {
                el.child(
                    meta(t)
                        .text_size(px(10.0))
                        .text_color(t.accent)
                        .child("today"),
                )
            });

        let bottom = div()
            .flex()
            .items_center()
            .justify_between()
            .h(px(12.0))
            .child(div().flex().gap(px(3.0)).children(
                (0..dots(cell.density)).map(|_| div().size(px(5.0)).rounded(px(999.0)).bg(ink)),
            ))
            .when(cell.count > 0, |el| {
                el.child(
                    meta(t)
                        .text_size(px(10.5))
                        .text_color(if is_selected { t.ink_soft } else { t.faint })
                        .child(cell.count.to_string()),
                )
            });

        div()
            .id(("cal-day", ix))
            .relative()
            .flex()
            .flex_col()
            .justify_between()
            .flex_1()
            .min_w_0()
            .px(px(10.0))
            .py(px(8.0))
            .border_r_1()
            .border_b_1()
            .border_color(t.hairline)
            .cursor_pointer()
            .when(weekend && !is_selected, |el| el.bg(t.hover.opacity(0.5)))
            .when(is_selected, |el| el.bg(t.accent_soft))
            .when(!is_selected, |el| el.hover(move |s| s.bg(hover)))
            .on_click(cx.listener(move |this, _, window, cx| {
                window.focus(&this.calendar_focus, cx);
                this.calendar(cx).update(cx, |c, cx| c.toggle(date, cx));
                this.reveal_rail_for_day(window, cx);
            }))
            // Same accent marker as the active row in the rail.
            .when(is_selected, |el| {
                el.child(
                    div()
                        .absolute()
                        .left(px(0.0))
                        .top(px(8.0))
                        .bottom(px(8.0))
                        .w(px(2.0))
                        .rounded(px(2.0))
                        .bg(t.accent),
                )
            })
            .when(is_cursor, |el| {
                el.child(
                    div()
                        .absolute()
                        .inset(px(3.0))
                        .rounded(t.radius_sm)
                        .border_1()
                        .border_color(t.rule),
                )
            })
            .child(top)
            .child(bottom)
            .into_any_element()
    }
}

/// Hint for the caption in the rail.
pub(super) fn day_caption(day: chrono::NaiveDate, shown: usize, total: u32) -> SharedString {
    if total as usize > shown {
        format!("Showing {} · {shown} of {total}", format_day(day)).into()
    } else {
        format!("Showing {}", format_day(day)).into()
    }
}
