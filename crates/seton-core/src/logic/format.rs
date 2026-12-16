use chrono::Local;

use crate::domain::capture_context::CaptureContextKind;
use crate::domain::note::{NoteDetail, RecentNote};
use crate::logic::calendar::{format_day, local_date_of};

pub fn preview_text(body: &str) -> String {
    let trimmed = body.trim();
    let preview: String = trimmed.chars().take(80).collect();
    if trimmed.chars().count() > 80 {
        format!("{preview}...")
    } else {
        preview
    }
}

/// Formats an RFC3339 timestamp as local `DD.MM.YYYY`, falling back to the raw string.
pub fn format_history_timestamp(rfc3339: &str) -> String {
    local_date_of(rfc3339, &Local)
        .map(format_day)
        .unwrap_or_else(|| rfc3339.to_string())
}

/// Upserts a saved note at the top of the recent history list, capping at `limit`.
pub fn upsert_history_item(history: &mut Vec<RecentNote>, saved: &NoteDetail, limit: usize) {
    let text_context_labels: Vec<String> = saved
        .capture_contexts
        .iter()
        .filter(|c| matches!(c.kind, CaptureContextKind::Text))
        .filter_map(|c| c.text_value.as_ref().map(|v| v.trim().to_string()))
        .filter(|v| !v.is_empty())
        .collect();

    let next = RecentNote {
        id: saved.id.clone(),
        preview: preview_text(&saved.body),
        last_opened_at: saved.last_opened_at.clone(),
        created_at: saved.created_at.clone(),
        updated_at: saved.updated_at.clone(),
        text_context_labels,
    };

    history.retain(|item| item.id != next.id);
    history.insert(0, next);
    history.truncate(limit);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncates_preview_at_80_chars_with_ellipsis() {
        let short = "hello world";
        assert_eq!(preview_text(short), "hello world");

        let long = "a".repeat(90);
        let preview = preview_text(&long);
        assert_eq!(preview.len(), 83);
        assert!(preview.ends_with("..."));
    }

    #[test]
    fn formats_rfc3339_as_dd_mm_yyyy() {
        let formatted = format_history_timestamp("2026-03-20T12:00:00+00:00");
        assert_eq!(formatted.len(), 10);
        assert_eq!(&formatted[2..3], ".");
        assert_eq!(&formatted[5..6], ".");
    }
}
