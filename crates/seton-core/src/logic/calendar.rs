use chrono::{DateTime, Datelike, Days, Months, NaiveDate, TimeZone, Utc, Weekday};

use crate::domain::note::DayCounts;

/// Validated `(year, month)` pair for calendar navigation (`month` in `1..=12`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct YearMonth {
    year: i32,
    month: u32,
}

impl YearMonth {
    pub fn new(year: i32, month: u32) -> Option<Self> {
        NaiveDate::from_ymd_opt(year, month, 1)?;
        Some(Self { year, month })
    }

    pub fn of(date: NaiveDate) -> Self {
        Self {
            year: date.year(),
            month: date.month(),
        }
    }

    pub fn year(self) -> i32 {
        self.year
    }

    pub fn month(self) -> u32 {
        self.month
    }

    pub fn first_day(self) -> NaiveDate {
        NaiveDate::from_ymd_opt(self.year, self.month, 1)
            .expect("YearMonth invariants guarantee day 1 is valid")
    }

    pub fn last_day(self) -> NaiveDate {
        self.first_day()
            .checked_add_months(Months::new(1))
            .and_then(|d| d.pred_opt())
            .or_else(|| NaiveDate::from_ymd_opt(self.year, self.month, 31))
            .unwrap_or_else(|| self.first_day())
    }

    pub fn days_in_month(self) -> u32 {
        self.last_day().day()
    }

    /// Previous calendar month, rolling January back to December of `year - 1`.
    /// Saturates at `self` if `year - 1` cannot be represented by `NaiveDate`.
    pub fn prev(self) -> Self {
        let (year, month) = if self.month == 1 {
            (self.year.saturating_sub(1), 12)
        } else {
            (self.year, self.month - 1)
        };
        Self::new(year, month).unwrap_or(self)
    }

    /// Next calendar month, rolling December forward to January of `year + 1`.
    /// Saturates at `self` if `year + 1` cannot be represented by `NaiveDate`.
    pub fn next(self) -> Self {
        let (year, month) = if self.month == 12 {
            (self.year.saturating_add(1), 1)
        } else {
            (self.year, self.month + 1)
        };
        Self::new(year, month).unwrap_or(self)
    }
}

/// Fixed note-density bucket for rendering calendar day indicators.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Density {
    None,
    Low,
    Medium,
    High,
    Max,
}

/// Maps a daily note count to a fixed visual density tier:
/// `0 -> None`, `1 -> Low`, `2..=3 -> Medium`, `4..=7 -> High`, `8+ -> Max`.
pub fn density(count: u32) -> Density {
    match count {
        0 => Density::None,
        1 => Density::Low,
        2..=3 => Density::Medium,
        4..=7 => Density::High,
        _ => Density::Max,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridDay {
    pub date: NaiveDate,
    pub in_month: bool,
    pub is_today: bool,
    pub count: u32,
    pub density: Density,
}

/// Fixed 6x7 (42-cell) month grid so the calendar layout never shifts height
/// between months.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MonthGrid {
    pub month: YearMonth,
    pub cells: [GridDay; 42],
}

/// Inclusive `(first_cell, last_cell)` date range covered by the 6x7 grid for
/// `month` when weeks start on `week_start`.
pub fn grid_range(month: YearMonth, week_start: Weekday) -> Option<(NaiveDate, NaiveDate)> {
    let first = month.first_day();
    let offset = (first.weekday().num_days_from_monday() as i64
        - week_start.num_days_from_monday() as i64)
        .rem_euclid(7) as u64;
    let start = first.checked_sub_days(Days::new(offset))?;
    let end = start.checked_add_days(Days::new(41))?;
    Some((start, end))
}

/// Builds the 42-cell month grid for `month`, attaching note counts and density
/// buckets from `counts`.
pub fn build_month_grid(
    month: YearMonth,
    week_start: Weekday,
    today: NaiveDate,
    counts: &DayCounts,
) -> Option<MonthGrid> {
    let (start, _) = grid_range(month, week_start)?;
    let mut cells = Vec::with_capacity(42);

    for offset in 0..42u64 {
        let date = start.checked_add_days(Days::new(offset))?;
        let count = counts.get(&date).copied().unwrap_or(0);
        cells.push(GridDay {
            date,
            in_month: date.year() == month.year() && date.month() == month.month(),
            is_today: date == today,
            count,
            density: density(count),
        });
    }

    let cells: [GridDay; 42] = cells
        .try_into()
        .expect("loop pushes exactly 42 GridDay cells");

    Some(MonthGrid { month, cells })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DayStep {
    Left,
    Right,
    Up,
    Down,
}

/// Moves `date` by ±1 day (`Left`/`Right`) or ±7 days (`Up`/`Down`),
/// saturating at `NaiveDate::MIN` / `NaiveDate::MAX`.
pub fn step_day(date: NaiveDate, step: DayStep) -> NaiveDate {
    match step {
        DayStep::Left => date
            .checked_sub_days(Days::new(1))
            .unwrap_or(NaiveDate::MIN),
        DayStep::Right => date
            .checked_add_days(Days::new(1))
            .unwrap_or(NaiveDate::MAX),
        DayStep::Up => date
            .checked_sub_days(Days::new(7))
            .unwrap_or(NaiveDate::MIN),
        DayStep::Down => date
            .checked_add_days(Days::new(7))
            .unwrap_or(NaiveDate::MAX),
    }
}

/// Shifts `date` by `delta_months`, clamping the day of month when the target
/// month is shorter (e.g. `31.01.2026 + 1 month -> 28.02.2026`).
pub fn shift_month(date: NaiveDate, delta_months: i32) -> NaiveDate {
    if delta_months == 0 {
        return date;
    }
    let abs = Months::new(delta_months.unsigned_abs());
    if delta_months > 0 {
        date.checked_add_months(abs).unwrap_or(NaiveDate::MAX)
    } else {
        date.checked_sub_months(abs).unwrap_or(NaiveDate::MIN)
    }
}

/// Returns short weekday column headers rotated to start on `week_start`.
pub fn weekday_labels(week_start: Weekday) -> [&'static str; 7] {
    const ALL: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    let offset = week_start.num_days_from_monday() as usize;
    std::array::from_fn(|i| ALL[(offset + i) % 7])
}

/// Formats a calendar date using Seton's `DD.MM.YYYY` convention.
pub fn format_day(date: NaiveDate) -> String {
    date.format("%d.%m.%Y").to_string()
}

/// Formats a month heading such as `"March 2026"`.
pub fn format_month_title(month: YearMonth) -> String {
    month.first_day().format("%B %Y").to_string()
}

/// Parses an RFC3339 timestamp and maps it to its local calendar date in `tz`.
pub fn local_date_of<Tz: TimeZone>(rfc3339: &str, tz: &Tz) -> Option<NaiveDate> {
    DateTime::parse_from_rfc3339(rfc3339)
        .ok()
        .map(|dt| dt.with_timezone(tz).date_naive())
}

/// Computes the local calendar date for `now` in `tz`.
pub fn today_in<Tz: TimeZone>(tz: &Tz, now: DateTime<Utc>) -> NaiveDate {
    now.with_timezone(tz).date_naive()
}

#[cfg(test)]
mod tests {
    use chrono::FixedOffset;

    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn year_month_prev_next_and_leap_year_lengths() {
        let jan = YearMonth::new(2026, 1).unwrap();
        assert_eq!(jan.prev(), YearMonth::new(2025, 12).unwrap());
        assert_eq!(jan.prev().next(), jan);

        let dec = YearMonth::new(2025, 12).unwrap();
        assert_eq!(dec.next(), YearMonth::new(2026, 1).unwrap());

        assert_eq!(YearMonth::new(2024, 2).unwrap().days_in_month(), 29);
        assert_eq!(YearMonth::new(2026, 2).unwrap().days_in_month(), 28);
        assert_eq!(YearMonth::new(2026, 0), None);
        assert_eq!(YearMonth::new(2026, 13), None);
    }

    #[test]
    fn grid_range_and_month_grid_for_leap_and_aligned_months() {
        // February 2024 started on a Thursday.
        let feb_2024 = YearMonth::new(2024, 2).unwrap();
        let (start, end) = grid_range(feb_2024, Weekday::Mon).unwrap();
        assert_eq!(start, d(2024, 1, 29));
        assert_eq!(end, d(2024, 3, 10));

        // June 2026 starts on a Monday — grid still has 42 cells starting 01.06.2026.
        let jun_2026 = YearMonth::new(2026, 6).unwrap();
        let (start, end) = grid_range(jun_2026, Weekday::Mon).unwrap();
        assert_eq!(start, d(2026, 6, 1));
        assert_eq!(end, d(2026, 7, 12));

        // Sunday week start for February 2026 (starts on Sunday).
        let feb_2026 = YearMonth::new(2026, 2).unwrap();
        let (start_sun, end_sun) = grid_range(feb_2026, Weekday::Sun).unwrap();
        assert_eq!(start_sun, d(2026, 2, 1));
        assert_eq!(end_sun, d(2026, 3, 14));

        let mut counts = DayCounts::new();
        counts.insert(d(2024, 1, 30), 1);
        counts.insert(d(2024, 2, 29), 5);

        let grid = build_month_grid(feb_2024, Weekday::Mon, d(2024, 2, 29), &counts).unwrap();
        assert_eq!(grid.cells.len(), 42);
        assert_eq!(grid.cells[1].date, d(2024, 1, 30));
        assert!(!grid.cells[1].in_month);
        assert_eq!(grid.cells[1].count, 1);
        assert_eq!(grid.cells[1].density, Density::Low);

        let leap_cell = grid
            .cells
            .iter()
            .find(|c| c.date == d(2024, 2, 29))
            .unwrap();
        assert!(leap_cell.in_month);
        assert!(leap_cell.is_today);
        assert_eq!(leap_cell.count, 5);
        assert_eq!(leap_cell.density, Density::High);
    }

    #[test]
    fn shift_month_clamps_end_of_month() {
        assert_eq!(shift_month(d(2024, 1, 31), 1), d(2024, 2, 29));
        assert_eq!(shift_month(d(2026, 1, 31), 1), d(2026, 2, 28));
        assert_eq!(shift_month(d(2026, 3, 31), -1), d(2026, 2, 28));
        assert_eq!(shift_month(d(2026, 1, 15), -1), d(2025, 12, 15));
        assert_eq!(shift_month(d(2025, 12, 15), 1), d(2026, 1, 15));
    }

    #[test]
    fn step_day_crosses_month_and_year_boundaries() {
        assert_eq!(step_day(d(2026, 1, 1), DayStep::Left), d(2025, 12, 31));
        assert_eq!(step_day(d(2025, 12, 31), DayStep::Right), d(2026, 1, 1));
        assert_eq!(step_day(d(2026, 3, 1), DayStep::Up), d(2026, 2, 22));
        assert_eq!(step_day(d(2024, 2, 25), DayStep::Down), d(2024, 3, 3));
    }

    #[test]
    fn density_thresholds_are_fixed() {
        assert_eq!(density(0), Density::None);
        assert_eq!(density(1), Density::Low);
        assert_eq!(density(2), Density::Medium);
        assert_eq!(density(3), Density::Medium);
        assert_eq!(density(4), Density::High);
        assert_eq!(density(7), Density::High);
        assert_eq!(density(8), Density::Max);
        assert_eq!(density(100), Density::Max);
    }

    #[test]
    fn format_day_and_month_title() {
        assert_eq!(format_day(d(2026, 1, 5)), "05.01.2026");
        assert_eq!(format_day(d(2026, 12, 31)), "31.12.2026");
        assert_eq!(
            format_month_title(YearMonth::new(2026, 3).unwrap()),
            "March 2026"
        );
        assert_eq!(
            weekday_labels(Weekday::Mon),
            ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]
        );
        assert_eq!(
            weekday_labels(Weekday::Sun),
            ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"]
        );
    }

    #[test]
    fn today_in_respects_extreme_timezone_offsets() {
        let utc_instant = DateTime::parse_from_rfc3339("2026-03-15T11:30:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let plus_14 = FixedOffset::east_opt(14 * 3600).unwrap();
        let minus_12 = FixedOffset::west_opt(12 * 3600).unwrap();

        assert_eq!(today_in(&plus_14, utc_instant), d(2026, 3, 16));
        assert_eq!(today_in(&minus_12, utc_instant), d(2026, 3, 14));
    }
}
