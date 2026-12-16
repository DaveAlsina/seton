pub mod db;
pub mod domain;
pub mod error;
pub mod logic;
pub mod paths;
pub mod service;
pub mod url_titles;

pub use db::repository::{NoteRepository, ProcessedUrlTitleJob, SaveNoteInput};
pub use domain::capture_context::{CaptureContext, CaptureContextInput, CaptureContextKind};
pub use domain::note::{
    AnalysisStatus, EditableTextContext, HighlightedText, KnownTextContext, MatchedTag, NoteDetail,
    NoteSearchResult, RecentNote, TextContextRelationship, TextContextSuggestionData,
    UrlLabelLookup, WorkspaceBootstrap,
};
pub use error::{CoreError, CoreResult};
pub use paths::{APP_IDENTIFIER, AppPaths, DATA_DIR_ENV_VAR};
pub use service::{
    Core, CoreEvent, DEFAULT_GRAPH_FILTER_LIMIT, DEFAULT_RECENT_LIMIT, DEFAULT_SEARCH_LIMIT,
};
