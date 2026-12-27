use crate::db::repository::SaveNoteInput;
use crate::domain::capture_context::CaptureContextInput;
use crate::domain::note::NoteDetail;
use crate::logic::contexts::{DraftCaptureContext, context_key};
use crate::logic::resonance::extract_inline_tags;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftSnapshot {
    pub body: String,
    pub context_keys: Vec<String>,
}

impl DraftSnapshot {
    pub fn from_draft(body: &str, contexts: &[DraftCaptureContext]) -> Self {
        Self {
            body: body.trim().to_string(),
            context_keys: contexts.iter().map(context_key).collect(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SaveDecision {
    Save(SaveNoteInput),
    ClearEditor,
    Warn(String),
    NoOp,
}

#[derive(Clone, Debug, Default)]
pub struct DraftModel {
    pub editing_note_id: Option<String>,
    pub body: String,
    pub contexts: Vec<DraftCaptureContext>,
    pub loaded_snapshot: Option<DraftSnapshot>,
    pub request_analysis_after_save: bool,
    /// When `true`, saving a note keeps its text tags attached for the next note.
    /// Defaults to `false` so contexts never silently carry over.
    pub sticky_contexts: bool,
}

impl DraftModel {
    pub fn is_dirty(&self) -> bool {
        let current = DraftSnapshot::from_draft(&self.body, &self.contexts);
        match &self.loaded_snapshot {
            Some(snapshot) => snapshot != &current,
            None => !current.body.is_empty() || !current.context_keys.is_empty(),
        }
    }

    pub fn is_unchanged(&self) -> bool {
        !self.is_dirty()
    }

    pub fn load_note(&mut self, note: &NoteDetail) {
        self.editing_note_id = Some(note.id.clone());
        self.body = note.body.clone();
        self.contexts = note
            .capture_contexts
            .iter()
            .filter_map(DraftCaptureContext::from_domain)
            .collect();
        self.loaded_snapshot = Some(DraftSnapshot::from_draft(&self.body, &self.contexts));
    }

    /// Starts a fresh empty note, clearing both body and contexts.
    pub fn clear_all(&mut self) {
        self.editing_note_id = None;
        self.body.clear();
        self.contexts.clear();
        self.loaded_snapshot = None;
    }

    /// Clears all attached contexts and returns them (for undo support).
    pub fn clear_contexts(&mut self) -> Vec<DraftCaptureContext> {
        std::mem::take(&mut self.contexts)
    }

    /// Applies post-save reset behavior:
    /// clears `editing_note_id` and `body`; when `sticky_contexts` is enabled,
    /// preserves the saved text tags for the next note, otherwise clears all
    /// contexts so there is no hidden carryover mode.
    pub fn apply_saved_note(&mut self, saved: &NoteDetail) {
        self.editing_note_id = None;
        self.body.clear();
        if self.sticky_contexts {
            self.contexts = saved
                .capture_contexts
                .iter()
                .filter_map(DraftCaptureContext::from_domain)
                .filter(|c| matches!(c, DraftCaptureContext::Text { .. }))
                .collect();
        } else {
            self.contexts.clear();
        }
        self.loaded_snapshot = None;
    }

    /// Applies post-save in-place behavior: keeps the note open and body text
    /// untouched (preserving cursor position / trailing whitespace), while
    /// syncing `editing_note_id`, persisted `contexts`, and `loaded_snapshot`.
    pub fn apply_saved_note_in_place(&mut self, saved: &NoteDetail) {
        self.editing_note_id = Some(saved.id.clone());
        self.contexts = saved
            .capture_contexts
            .iter()
            .filter_map(DraftCaptureContext::from_domain)
            .collect();
        self.loaded_snapshot = Some(DraftSnapshot::from_draft(&self.body, &self.contexts));
    }

    /// Mirrors Seton's `attemptSave` decision tree:
    /// - Empty body + any image context -> `Warn`
    /// - Empty body + other contexts -> `ClearEditor`
    /// - Empty body + no contexts -> `NoOp`
    /// - Loaded note unchanged -> `ClearEditor`
    /// - Otherwise -> `Save(SaveNoteInput)`
    pub fn decide_save(&self) -> SaveDecision {
        self.decide_save_inner(true)
    }

    /// Same as `decide_save`, except it never closes/clears the editor on an
    /// unchanged note or empty draft.
    pub fn decide_save_in_place(&self) -> SaveDecision {
        self.decide_save_inner(false)
    }

    fn decide_save_inner(&self, clear_when_done: bool) -> SaveDecision {
        let trimmed_body = self.body.trim();
        if trimmed_body.is_empty() {
            if self.contexts.iter().any(DraftCaptureContext::is_image) {
                return SaveDecision::Warn("add text before saving image context".into());
            }
            if clear_when_done && !self.contexts.is_empty() {
                return SaveDecision::ClearEditor;
            }
            return SaveDecision::NoOp;
        }

        if let Some(snapshot) = &self.loaded_snapshot {
            let current = DraftSnapshot::from_draft(&self.body, &self.contexts);
            if snapshot == &current {
                return if clear_when_done {
                    SaveDecision::ClearEditor
                } else {
                    SaveDecision::NoOp
                };
            }
        }

        let mut capture_contexts: Vec<CaptureContextInput> = self
            .contexts
            .iter()
            .map(DraftCaptureContext::to_save_input)
            .collect();

        // Incremental formalization: any inline `#tag` written directly in prose
        // is automatically persisted as a text context on save (deduplicated).
        let mut seen_tags: std::collections::HashSet<String> = self
            .contexts
            .iter()
            .filter_map(|c| c.text_label().map(|l| l.trim().to_lowercase()))
            .collect();
        for inline_tag in extract_inline_tags(trimmed_body) {
            if seen_tags.insert(inline_tag.to_lowercase()) {
                capture_contexts.push(CaptureContextInput::Text { text: inline_tag });
            }
        }

        SaveDecision::Save(SaveNoteInput {
            note_id: self.editing_note_id.clone(),
            body: trimmed_body.to_string(),
            capture_contexts,
            request_analysis: self.request_analysis_after_save,
        })
    }

    /// Updates any matching URL context's `display_label` and `status` in place.
    /// Returns `true` if any context changed.
    pub fn apply_url_label_update(
        &mut self,
        url: &str,
        display_label: Option<&str>,
        status: &str,
    ) -> bool {
        let mut changed = false;
        for ctx in &mut self.contexts {
            if let DraftCaptureContext::Url {
                url: ctx_url,
                display_label: ctx_label,
                status: ctx_status,
                ..
            } = ctx
                && ctx_url == url
            {
                let next_label = display_label.map(str::to_string);
                let next_status = Some(status.to_string());
                if *ctx_label != next_label || *ctx_status != next_status {
                    *ctx_label = next_label;
                    *ctx_status = next_status;
                    changed = true;
                }
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::logic::contexts::DraftImage;

    #[test]
    fn empty_body_with_image_warns_user() {
        let mut draft = DraftModel::default();
        draft.contexts.push(DraftCaptureContext::Image(DraftImage::File {
            source_path: "/tmp/a.png".into(),
        }));
        assert_eq!(
            draft.decide_save(),
            SaveDecision::Warn("add text before saving image context".into())
        );
    }

    #[test]
    fn empty_body_with_sticky_text_contexts_clears_editor() {
        let mut draft = DraftModel::default();
        draft.contexts.push(DraftCaptureContext::Text {
            label: "math".into(),
        });
        assert_eq!(draft.decide_save(), SaveDecision::ClearEditor);
    }

    #[test]
    fn empty_body_and_no_contexts_is_noop() {
        let draft = DraftModel::default();
        assert_eq!(draft.decide_save(), SaveDecision::NoOp);
    }

    #[test]
    fn unchanged_loaded_note_clears_editor_without_saving() {
        let mut draft = DraftModel {
            editing_note_id: Some("n1".into()),
            body: "Hello".into(),
            contexts: vec![DraftCaptureContext::Text {
                label: "rust".into(),
            }],
            loaded_snapshot: None,
            request_analysis_after_save: false,
            sticky_contexts: false,
        };
        draft.loaded_snapshot = Some(DraftSnapshot::from_draft(&draft.body, &draft.contexts));

        assert!(!draft.is_dirty());
        assert_eq!(draft.decide_save(), SaveDecision::ClearEditor);

        draft.body = "Hello updated".into();
        assert!(draft.is_dirty());
        assert!(matches!(draft.decide_save(), SaveDecision::Save(_)));
    }

    #[test]
    fn save_in_place_does_not_clear_unchanged_or_empty_contexts() {
        let mut draft = DraftModel {
            editing_note_id: Some("n1".into()),
            body: "Hello".into(),
            contexts: vec![DraftCaptureContext::Text {
                label: "rust".into(),
            }],
            loaded_snapshot: None,
            request_analysis_after_save: false,
            sticky_contexts: false,
        };
        draft.loaded_snapshot = Some(DraftSnapshot::from_draft(&draft.body, &draft.contexts));

        assert_eq!(draft.decide_save_in_place(), SaveDecision::NoOp);

        draft.body = "Hello updated".into();
        assert!(matches!(draft.decide_save_in_place(), SaveDecision::Save(_)));

        draft.body.clear();
        assert_eq!(draft.decide_save_in_place(), SaveDecision::NoOp);
    }

    #[test]
    fn apply_saved_note_in_place_keeps_body_and_sets_snapshot() {
        let mut draft = DraftModel {
            editing_note_id: None,
            body: "Draft line\n".into(),
            contexts: vec![],
            loaded_snapshot: None,
            request_analysis_after_save: false,
            sticky_contexts: false,
        };
        let saved = NoteDetail {
            id: "note-42".into(),
            body: "Draft line".into(),
            content_hash: "hash".into(),
            analysis_status: crate::domain::note::AnalysisStatus::NotRequested,
            analysis_requested_at: None,
            last_opened_at: None,
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
            capture_contexts: vec![],
        };
        draft.apply_saved_note_in_place(&saved);
        assert_eq!(draft.editing_note_id.as_deref(), Some("note-42"));
        assert_eq!(draft.body, "Draft line\n");
        assert!(!draft.is_dirty());
    }
}
