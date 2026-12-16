use std::ops::Range;

use crate::domain::note::HighlightedText;

/// Private-use Unicode sentinels used in SQLite FTS5 `snippet()` / `highlight()`.
/// Unlike `<mark>` / `</mark>`, these cannot collide with HTML tags in user notes
/// and never require HTML parsing or `dangerouslySetInnerHTML`.
pub const HIGHLIGHT_START: char = '\u{E000}';
pub const HIGHLIGHT_END: char = '\u{E001}';

pub const HIGHLIGHT_START_STR: &str = "\u{E000}";
pub const HIGHLIGHT_END_STR: &str = "\u{E001}";

/// Strips sentinel markers from an FTS5 highlighted string and computes exact
/// UTF-8 byte ranges for every highlighted span.
pub fn parse_highlighted_text(raw: &str) -> HighlightedText {
    let mut text = String::with_capacity(raw.len());
    let mut highlights: Vec<Range<usize>> = Vec::new();
    let mut active_start: Option<usize> = None;

    for ch in raw.chars() {
        if ch == HIGHLIGHT_START {
            if active_start.is_none() {
                active_start = Some(text.len());
            }
        } else if ch == HIGHLIGHT_END {
            if let Some(start) = active_start.take() {
                let end = text.len();
                if end > start {
                    highlights.push(start..end);
                }
            }
        } else {
            text.push(ch);
        }
    }

    if let Some(start) = active_start {
        let end = text.len();
        if end > start {
            highlights.push(start..end);
        }
    }

    HighlightedText { text, highlights }
}

/// Strips any stray sentinel characters from user input before indexing into FTS5.
pub fn strip_highlight_sentinels(input: &str) -> String {
    if !input.contains([HIGHLIGHT_START, HIGHLIGHT_END]) {
        return input.to_string();
    }
    input
        .chars()
        .filter(|&c| c != HIGHLIGHT_START && c != HIGHLIGHT_END)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ascii_and_unicode_highlight_ranges() {
        let raw = format!(
            "Notes about {HIGHLIGHT_START}cipher{HIGHLIGHT_END} and 🚀 {HIGHLIGHT_START}café{HIGHLIGHT_END}!"
        );
        let parsed = parse_highlighted_text(&raw);

        assert_eq!(parsed.text, "Notes about cipher and 🚀 café!");
        assert_eq!(parsed.highlights.len(), 2);
        assert_eq!(&parsed.text[parsed.highlights[0].clone()], "cipher");
        assert_eq!(&parsed.text[parsed.highlights[1].clone()], "café");
    }

    #[test]
    fn preserves_html_literally_without_interpretation() {
        let raw = format!("<b>{HIGHLIGHT_START}script{HIGHLIGHT_END}</b>");
        let parsed = parse_highlighted_text(&raw);

        assert_eq!(parsed.text, "<b>script</b>");
        assert_eq!(parsed.highlights, vec![3..9]);
        assert_eq!(&parsed.text[parsed.highlights[0].clone()], "script");
    }

    #[test]
    fn handles_unclosed_or_empty_sentinels_gracefully() {
        let raw = format!("{HIGHLIGHT_START}{HIGHLIGHT_END}tail {HIGHLIGHT_START}open");
        let parsed = parse_highlighted_text(&raw);

        assert_eq!(parsed.text, "tail open");
        assert_eq!(parsed.highlights, vec![5..9]);
    }
}
