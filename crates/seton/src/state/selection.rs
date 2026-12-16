use std::path::PathBuf;

use gpui::{Context, EventEmitter, Task};
use seton_core::logic::selection::CrossViewSelection;

use crate::bridge::CoreHandle;

#[derive(Clone, Debug)]
pub enum SelectionEvent {
    Changed,
    Exported(PathBuf),
    Error(String),
}

pub struct Selection {
    inner: CrossViewSelection,
    export_task: Option<Task<()>>,
}

impl Default for Selection {
    fn default() -> Self {
        Self::new()
    }
}

impl EventEmitter<SelectionEvent> for Selection {}

impl Selection {
    pub fn new() -> Self {
        Self {
            inner: CrossViewSelection::default(),
            export_task: None,
        }
    }

    pub fn is_note_selected(&self, note_id: &str) -> bool {
        self.inner.is_note_selected(note_id)
    }

    pub fn selected_note_ids(&self) -> Vec<String> {
        self.inner.selected_note_ids()
    }

    pub fn selected_note_count(&self) -> usize {
        self.inner.note_ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    pub fn toggle_note(&mut self, note_id: impl Into<String>, cx: &mut Context<Self>) {
        self.inner.toggle_note(note_id);
        cx.emit(SelectionEvent::Changed);
        cx.notify();
    }

    pub fn remove_note(&mut self, note_id: &str, cx: &mut Context<Self>) {
        if self.inner.remove_note(note_id) {
            cx.emit(SelectionEvent::Changed);
            cx.notify();
        }
    }

    pub fn toggle_text_context(&mut self, label: impl Into<String>, cx: &mut Context<Self>) {
        self.inner.toggle_text_context(label);
        cx.emit(SelectionEvent::Changed);
        cx.notify();
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        if !self.inner.is_empty() {
            self.inner.clear();
            cx.emit(SelectionEvent::Changed);
            cx.notify();
        }
    }

    /// Prompts the user for an export file path (`seton-notes-export.md`) and
    /// writes the selected notes as Markdown in created-at order.
    pub fn export_selected(&mut self, cx: &mut Context<Self>) {
        let note_ids = self.selected_note_ids();
        if note_ids.is_empty() {
            cx.emit(SelectionEvent::Error(
                "select at least one note to export".into(),
            ));
            return;
        }

        let core = CoreHandle::get(cx);
        let default_dir = core.paths().data_dir.clone();
        let receiver = cx.prompt_for_new_path(&default_dir, Some("seton-notes-export.md"));

        self.export_task = Some(cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(destination))) = receiver.await else {
                return;
            };

            let result = core
                .export_notes_markdown_to_file(note_ids, destination.clone())
                .await;

            let _ = this.update(cx, |_sel, cx| match result {
                Ok(()) => cx.emit(SelectionEvent::Exported(destination)),
                Err(err) => cx.emit(SelectionEvent::Error(err.to_string())),
            });
        }));
    }
}
