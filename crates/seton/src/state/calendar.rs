use chrono::{NaiveDate, Weekday};
use gpui::{Context, EventEmitter, Task};
use seton_core::{
    DayCounts, DayStep, MonthGrid, YearMonth, build_month_grid, shift_month, step_day,
};

use crate::bridge::CoreHandle;

/// Weeks start on Monday, matching Seton's `DD.MM.YYYY` locale.
pub const WEEK_START: Weekday = Weekday::Mon;

#[derive(Clone, Debug)]
pub enum CalendarEvent {
    /// The day filter changed; `Workspace` forwards it to `Library`.
    DaySelected(Option<NaiveDate>),
    Error(String),
}

/// Month view state for the calendar pane. `Calendar` is the single mutator of
/// the day filter, the same way `Graph` owns the tag AND-filter.
pub struct Calendar {
    month: YearMonth,
    /// Keyboard cursor; equals `selected` whenever a day is selected.
    cursor: NaiveDate,
    selected: Option<NaiveDate>,
    today: NaiveDate,
    counts: DayCounts,
    generation: u64,
    counts_task: Option<Task<()>>,
}

impl EventEmitter<CalendarEvent> for Calendar {}

impl Calendar {
    pub fn new(today: NaiveDate) -> Self {
        Self {
            month: YearMonth::of(today),
            cursor: today,
            selected: None,
            today,
            counts: DayCounts::new(),
            generation: 0,
            counts_task: None,
        }
    }

    pub fn month(&self) -> YearMonth {
        self.month
    }

    pub fn cursor(&self) -> NaiveDate {
        self.cursor
    }

    pub fn selected(&self) -> Option<NaiveDate> {
        self.selected
    }

    pub fn today(&self) -> NaiveDate {
        self.today
    }

    pub fn grid(&self) -> Option<MonthGrid> {
        build_month_grid(self.month, WEEK_START, self.today, &self.counts)
    }

    /// Reloads today's date and the visible month's counts.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let core = CoreHandle::get(cx);
        self.today = core.today();
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        let month = self.month;
        self.counts_task = Some(cx.spawn(async move |this, cx| {
            let result = core.note_counts_for_month(month, WEEK_START).await;
            let _ = this.update(cx, |cal, cx| {
                if cal.generation != generation {
                    return;
                }
                match result {
                    Ok(counts) => cal.counts = counts,
                    Err(err) => cx.emit(CalendarEvent::Error(err.to_string())),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn move_cursor(&mut self, date: NaiveDate, cx: &mut Context<Self>) {
        self.cursor = date;
        if YearMonth::of(date) != self.month {
            self.month = YearMonth::of(date);
            self.refresh(cx);
        }
        cx.notify();
    }

    /// Pages the visible month; the selection (and so the rail) is kept.
    pub fn shift_month(&mut self, delta: i32, cx: &mut Context<Self>) {
        let date = shift_month(self.cursor, delta);
        self.move_cursor(date, cx);
    }

    pub fn jump_to_today(&mut self, cx: &mut Context<Self>) {
        let today = CoreHandle::get(cx).today();
        self.today = today;
        self.move_cursor(today, cx);
    }

    /// Arrow-key navigation: moves the cursor and selects the day it lands on.
    pub fn step(&mut self, step: DayStep, cx: &mut Context<Self>) {
        let from = self.selected.unwrap_or(self.cursor);
        self.select(Some(step_day(from, step)), cx);
    }

    pub fn select(&mut self, day: Option<NaiveDate>, cx: &mut Context<Self>) {
        if let Some(day) = day {
            self.move_cursor(day, cx);
        }
        if self.selected != day {
            self.selected = day;
            cx.emit(CalendarEvent::DaySelected(day));
            cx.notify();
        }
    }

    /// Click behaviour: selecting the selected day again clears the filter.
    pub fn toggle(&mut self, day: NaiveDate, cx: &mut Context<Self>) {
        if self.selected == Some(day) {
            self.select(None, cx);
        } else {
            self.select(Some(day), cx);
        }
    }
}
