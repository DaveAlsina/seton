use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaptureContextInput {
    Text {
        text: String,
    },
    Url {
        url: String,
        /// Optional pre-captured title/metadata (e.g. from the active browser
        /// tab, MPRIS video/podcast timestamp, Zotero item, or PDF filename).
        /// When present, persisted immediately as `resolved` without waiting
        /// for a background HTTP title fetch.
        display_label: Option<String>,
        /// Highlighted passage the URL points at, when captured from a
        /// browser selection or Zotero annotation.
        quote: Option<String>,
    },
    ImageFile {
        source_path: String,
    },
    ImageManaged {
        managed_path: String,
    },
    ImagePasted {
        bytes: Arc<[u8]>,
        mime_type: String,
        file_name: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureContextKind {
    Text,
    Url,
    Image,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptureContext {
    pub id: String,
    pub note_id: String,
    pub kind: CaptureContextKind,
    pub text_context_id: Option<String>,
    pub text_value: Option<String>,
    pub url_value: Option<String>,
    pub display_label: Option<String>,
    pub quote: Option<String>,
    pub url_title_status: Option<String>,
    pub url_title_error: Option<String>,
    pub url_title_fetched_at: Option<String>,
    pub source_path: Option<String>,
    pub managed_path: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

impl CaptureContext {
    pub fn is_image(&self) -> bool {
        matches!(self.kind, CaptureContextKind::Image)
    }

    pub fn managed_path(&self) -> Option<&str> {
        self.managed_path.as_deref()
    }
}
