use std::collections::BTreeSet;

/// Cross-view selection state.
///
/// Rules (preserved from `2026-04-08-cross-view-selection-rules-design.md`):
/// - Selection is the ONLY export-targeting state.
/// - Focus (graph/list highlight) is visual-only and never mutates selection.
/// - Filtering (search/graph filter) changes visible notes without mutating selection.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CrossViewSelection {
    pub note_ids: BTreeSet<String>,
    pub text_context_labels: BTreeSet<String>,
}

impl CrossViewSelection {
    pub fn toggle_note(&mut self, note_id: impl Into<String>) {
        let id = note_id.into();
        if !self.note_ids.remove(&id) {
            self.note_ids.insert(id);
        }
    }

    pub fn remove_note(&mut self, note_id: &str) -> bool {
        self.note_ids.remove(note_id)
    }

    pub fn toggle_text_context(&mut self, label: impl Into<String>) {
        let normalized = label.into().trim().to_lowercase();
        if normalized.is_empty() {
            return;
        }
        if !self.text_context_labels.remove(&normalized) {
            self.text_context_labels.insert(normalized);
        }
    }

    pub fn is_note_selected(&self, note_id: &str) -> bool {
        self.note_ids.contains(note_id)
    }

    pub fn selected_note_ids(&self) -> Vec<String> {
        self.note_ids.iter().cloned().collect()
    }

    pub fn is_empty(&self) -> bool {
        self.note_ids.is_empty() && self.text_context_labels.is_empty()
    }

    pub fn clear(&mut self) {
        self.note_ids.clear();
        self.text_context_labels.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::CrossViewSelection;

    #[test]
    fn toggles_notes_and_labels_independently() {
        let mut sel = CrossViewSelection::default();
        sel.toggle_note("n1");
        sel.toggle_note("n2");
        assert!(sel.is_note_selected("n1"));
        sel.toggle_note("n1");
        assert!(!sel.is_note_selected("n1"));
        assert_eq!(sel.selected_note_ids(), vec!["n2"]);

        sel.toggle_text_context(" Rust ");
        assert!(sel.text_context_labels.contains("rust"));
        sel.toggle_text_context("rust");
        assert!(sel.text_context_labels.is_empty());
    }
}
