use std::collections::BTreeMap;
use std::ops::Range;

use chrono::NaiveDate;

use crate::domain::capture_context::CaptureContext;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnalysisStatus {
    NotRequested,
    Requested,
}

impl AnalysisStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::NotRequested => "not_requested",
            Self::Requested => "requested",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HighlightedText {
    pub text: String,
    /// Byte ranges on valid UTF-8 char boundaries, ready for GPUI `StyledText::with_highlights`.
    pub highlights: Vec<Range<usize>>,
}

impl HighlightedText {
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            highlights: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoteDetail {
    pub id: String,
    pub body: String,
    pub content_hash: String,
    pub analysis_status: AnalysisStatus,
    pub analysis_requested_at: Option<String>,
    pub last_opened_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub capture_contexts: Vec<CaptureContext>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecentNote {
    pub id: String,
    pub preview: String,
    pub last_opened_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub text_context_labels: Vec<String>,
}

/// Sparse map of local calendar dates to the number of notes created on that day.
/// Dates with zero notes are omitted.
pub type DayCounts = BTreeMap<NaiveDate, u32>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DayNotes {
    pub date: NaiveDate,
    /// Matching notes created on `date`, newest first (`created_at DESC, id DESC`).
    pub notes: Vec<RecentNote>,
    /// Total number of notes created on `date` (may exceed `notes.len()` if capped).
    pub total: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchedTag {
    pub text: HighlightedText,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoteSearchResult {
    pub id: String,
    pub preview: HighlightedText,
    pub last_opened_at: Option<String>,
    pub updated_at: String,
    pub matched_tags: Vec<MatchedTag>,
    pub text_context_labels: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownTextContext {
    pub label: String,
    pub normalized_label: String,
    pub use_count: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditableTextContext {
    pub id: String,
    pub label: String,
    pub normalized_label: String,
    pub use_count: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextContextRelationship {
    pub left: String,
    pub right: String,
    pub use_count: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TextContextSuggestionData {
    pub known_text_contexts: Vec<KnownTextContext>,
    pub text_context_relationships: Vec<TextContextRelationship>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UrlLabelLookup {
    pub url: String,
    pub display_label: Option<String>,
    pub status: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceBootstrap {
    pub history: Vec<RecentNote>,
    pub known_text_contexts: Vec<KnownTextContext>,
    pub text_context_relationships: Vec<TextContextRelationship>,
    pub editable_text_contexts: Vec<EditableTextContext>,
}
