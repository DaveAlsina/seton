/// Number of quick-open rail slots (digits `1`–`9`, followed by `0`).
pub const RAIL_SLOT_COUNT: usize = 10;

/// Which list the notes rail is currently displaying.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RailSource {
    Search,
    Day,
    Tag,
    Recent,
}

impl RailSource {
    /// Resolves the active rail source with precedence:
    /// `Search > Day > Tag > Recent`.
    ///
    /// A whitespace-only query is not treated as an active search.
    pub fn resolve(query: &str, has_day_filter: bool, has_tag_filter: bool) -> Self {
        if !query.trim().is_empty() {
            Self::Search
        } else if has_day_filter {
            Self::Day
        } else if has_tag_filter {
            Self::Tag
        } else {
            Self::Recent
        }
    }
}

/// Maps a digit key (`0..=9`) to its 0-based rail index:
/// `1..=9 -> 0..=8`, `0 -> 9`, and `None` for any value above `9`.
pub fn slot_index(digit: u8) -> Option<usize> {
    match digit {
        1..=9 => Some((digit - 1) as usize),
        0 => Some(9),
        _ => None,
    }
}

/// Maps a 0-based rail index to its shortcut badge character:
/// `0..=8 -> '1'..='9'`, `9 -> '0'`, and `None` for index `>= 10`.
pub fn slot_label(index: usize) -> Option<char> {
    match index {
        0..=8 => Some((b'1' + index as u8) as char),
        9 => Some('0'),
        _ => None,
    }
}

/// Resolves the item in `items` corresponding to shortcut `digit`, or `None` if
/// `digit > 9` or `items` has fewer rows than that slot.
pub fn resolve_slot<T>(items: &[T], digit: u8) -> Option<&T> {
    items.get(slot_index(digit)?)
}

/// Moves a 0-based rail cursor by `delta`, wrapping around both ends of a list
/// of length `len`.
///
/// - Empty list (`len == 0`): returns `None`.
/// - No active cursor (`None`): positive `delta` selects the first row (`0`),
///   negative `delta` selects the last row (`len - 1`), and `0` stays `None`.
/// - Active cursor past the end (e.g. after a delete or refresh) is clamped to
///   `len - 1` before applying `delta`, so `delta == 0` acts as a clamp.
pub fn move_index(current: Option<usize>, delta: isize, len: usize) -> Option<usize> {
    if len == 0 {
        return None;
    }

    match current {
        None => {
            if delta > 0 {
                Some(0)
            } else if delta < 0 {
                Some(len - 1)
            } else {
                None
            }
        }
        Some(index) => {
            let clamped = index.min(len - 1);
            let next = (clamped as i128 + delta as i128).rem_euclid(len as i128);
            Some(next as usize)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rail_source_follows_search_day_tag_recent_precedence() {
        assert_eq!(RailSource::resolve("rust", true, true), RailSource::Search);
        assert_eq!(
            RailSource::resolve("  rust ", false, false),
            RailSource::Search
        );
        assert_eq!(RailSource::resolve("", true, true), RailSource::Day);
        assert_eq!(RailSource::resolve("  \t\n ", true, false), RailSource::Day);
        assert_eq!(RailSource::resolve("   ", false, true), RailSource::Tag);
        assert_eq!(RailSource::resolve("", false, false), RailSource::Recent);
    }

    #[test]
    fn slot_index_and_label_round_trip_for_all_ten_slots() {
        let expected: [(u8, usize, char); RAIL_SLOT_COUNT] = [
            (1, 0, '1'),
            (2, 1, '2'),
            (3, 2, '3'),
            (4, 3, '4'),
            (5, 4, '5'),
            (6, 5, '6'),
            (7, 6, '7'),
            (8, 7, '8'),
            (9, 8, '9'),
            (0, 9, '0'),
        ];

        for (digit, index, label) in expected {
            assert_eq!(slot_index(digit), Some(index));
            assert_eq!(slot_label(index), Some(label));
        }

        assert_eq!(slot_index(10), None);
        assert_eq!(slot_index(u8::MAX), None);
        assert_eq!(slot_label(10), None);
        assert_eq!(slot_label(usize::MAX), None);
    }

    #[test]
    fn resolve_slot_respects_bounds_and_invalid_digits() {
        let items = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k"];
        assert_eq!(resolve_slot(&items, 1), Some(&"a"));
        assert_eq!(resolve_slot(&items, 9), Some(&"i"));
        assert_eq!(resolve_slot(&items, 0), Some(&"j"));
        assert_eq!(resolve_slot(&items, 10), None);

        let short = ["only-one", "second"];
        assert_eq!(resolve_slot(&short, 1), Some(&"only-one"));
        assert_eq!(resolve_slot(&short, 2), Some(&"second"));
        assert_eq!(resolve_slot(&short, 3), None);
        assert_eq!(resolve_slot(&short, 0), None);

        let empty: [&str; 0] = [];
        assert_eq!(resolve_slot(&empty, 1), None);
        assert_eq!(resolve_slot(&empty, 0), None);
    }

    #[test]
    fn move_index_handles_empty_init_wrap_clamp_and_large_deltas() {
        // Empty list always returns None.
        assert_eq!(move_index(None, 1, 0), None);
        assert_eq!(move_index(Some(0), 1, 0), None);

        // Initial selection from None.
        assert_eq!(move_index(None, 1, 5), Some(0));
        assert_eq!(move_index(None, -1, 5), Some(4));
        assert_eq!(move_index(None, 0, 5), None);

        // Wrapping forward and backward.
        assert_eq!(move_index(Some(0), -1, 5), Some(4));
        assert_eq!(move_index(Some(4), 1, 5), Some(0));
        assert_eq!(move_index(Some(2), 1, 5), Some(3));
        assert_eq!(move_index(Some(2), -1, 5), Some(1));

        // Clamping a stale cursor when the list shrank.
        assert_eq!(move_index(Some(9), 0, 3), Some(2));
        assert_eq!(move_index(Some(9), 1, 3), Some(0));
        assert_eq!(move_index(Some(9), -1, 3), Some(1));

        // Single-item list stays on 0.
        assert_eq!(move_index(Some(0), 1, 1), Some(0));
        assert_eq!(move_index(Some(0), -1, 1), Some(0));

        // Large deltas do not overflow (including nonzero starting index).
        assert_eq!(move_index(Some(0), isize::MAX, 1), Some(0));
        assert_eq!(move_index(Some(0), isize::MIN, 1), Some(0));
        assert!(move_index(Some(2), isize::MAX, 5).is_some());
        assert!(move_index(Some(2), isize::MIN, 5).is_some());
    }
}
