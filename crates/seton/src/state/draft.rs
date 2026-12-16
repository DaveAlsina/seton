use std::sync::Arc;

use gpui::{ClipboardEntry, Context, EventEmitter, ImageFormat, PathPromptOptions, Task};
use seton_core::logic::contexts::{DraftCaptureContext, DraftImage, append_unique_context};
use seton_core::logic::draft::{DraftModel, SaveDecision};
use seton_core::logic::suggestions::{Suggestion, build_suggestion_belt};
use seton_core::{KnownTextContext, NoteDetail, TextContextRelationship};

use crate::bridge::CoreHandle;

#[derive(Clone, Debug)]
pub enum DraftEvent {
    Saved {
        note: NoteDetail,
        /// `true` when no newer edits/navigation happened while saving, so the
        /// editor view should clear its input buffer.
        reset_editor: bool,
    },
    Deleted(String),
    Opened(NoteDetail),
    Cleared,
    ImagePickFinished,
    Warning(String),
    Error(String),
}

pub struct Draft {
    model: DraftModel,
    context_input_draft: String,
    active_suggestion_index: usize,
    generation: u64,
    saving: bool,
    save_task: Option<Task<()>>,
    open_task: Option<Task<()>>,
    delete_task: Option<Task<()>>,
    pick_image_task: Option<Task<()>>,
}

impl Default for Draft {
    fn default() -> Self {
        Self::new()
    }
}

impl EventEmitter<DraftEvent> for Draft {}

impl Draft {
    pub fn new() -> Self {
        Self {
            model: DraftModel::default(),
            context_input_draft: String::new(),
            active_suggestion_index: 0,
            generation: 0,
            saving: false,
            save_task: None,
            open_task: None,
            delete_task: None,
            pick_image_task: None,
        }
    }

    pub fn editing_note_id(&self) -> Option<&str> {
        self.model.editing_note_id.as_deref()
    }

    pub fn body(&self) -> &str {
        &self.model.body
    }

    pub fn contexts(&self) -> &[DraftCaptureContext] {
        &self.model.contexts
    }

    pub fn context_input_draft(&self) -> &str {
        &self.context_input_draft
    }

    pub fn active_suggestion_index(&self) -> usize {
        self.active_suggestion_index
    }

    pub fn is_dirty(&self) -> bool {
        self.model.is_dirty()
    }

    pub fn is_saving(&self) -> bool {
        self.saving
    }

    pub fn request_analysis_after_save(&self) -> bool {
        self.model.request_analysis_after_save
    }

    pub fn set_request_analysis_after_save(&mut self, value: bool, cx: &mut Context<Self>) {
        if self.model.request_analysis_after_save != value {
            self.model.request_analysis_after_save = value;
            cx.notify();
        }
    }

    pub fn set_body(&mut self, body: impl Into<String>, cx: &mut Context<Self>) {
        let next = body.into();
        if self.model.body != next {
            self.model.body = next;
            self.generation = self.generation.wrapping_add(1);
            cx.notify();
        }
    }

    pub fn set_context_input_draft(&mut self, draft: impl Into<String>, cx: &mut Context<Self>) {
        let next = draft.into();
        if self.context_input_draft != next {
            self.context_input_draft = next;
            self.active_suggestion_index = 0;
            cx.notify();
        }
    }

    pub fn suggestions(
        &self,
        known_contexts: &[KnownTextContext],
        relationships: &[TextContextRelationship],
    ) -> Vec<Suggestion> {
        let selected_labels: Vec<String> = self
            .model
            .contexts
            .iter()
            .filter_map(|c| c.text_label().map(str::to_string))
            .collect();

        build_suggestion_belt(
            &self.context_input_draft,
            &selected_labels,
            known_contexts,
            relationships,
        )
    }

    pub fn next_suggestion(&mut self, belt_len: usize, cx: &mut Context<Self>) {
        if belt_len == 0 {
            self.active_suggestion_index = 0;
        } else {
            self.active_suggestion_index = (self.active_suggestion_index + 1) % belt_len;
        }
        cx.notify();
    }

    pub fn prev_suggestion(&mut self, belt_len: usize, cx: &mut Context<Self>) {
        if belt_len == 0 {
            self.active_suggestion_index = 0;
        } else {
            self.active_suggestion_index = (self.active_suggestion_index + belt_len - 1) % belt_len;
        }
        cx.notify();
    }

    pub fn add_context(&mut self, context: DraftCaptureContext, cx: &mut Context<Self>) -> bool {
        let inserted = append_unique_context(&mut self.model.contexts, context);
        if inserted {
            self.generation = self.generation.wrapping_add(1);
            cx.notify();
        }
        inserted
    }

    pub fn add_raw_context(&mut self, raw: &str, cx: &mut Context<Self>) -> bool {
        let Some(context) = DraftCaptureContext::from_raw_input(raw) else {
            return false;
        };
        self.context_input_draft.clear();
        self.active_suggestion_index = 0;
        self.add_context(context, cx)
    }

    pub fn add_text_context(&mut self, label: impl Into<String>, cx: &mut Context<Self>) -> bool {
        let trimmed = label.into().trim().to_string();
        if trimmed.is_empty() {
            return false;
        }
        self.context_input_draft.clear();
        self.active_suggestion_index = 0;
        self.add_context(DraftCaptureContext::Text { label: trimmed }, cx)
    }

    pub fn remove_context(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.model.contexts.len() {
            self.model.contexts.remove(index);
            self.generation = self.generation.wrapping_add(1);
            cx.notify();
        }
    }

    pub fn retain_contexts(
        &mut self,
        predicate: impl Fn(&DraftCaptureContext) -> bool,
        cx: &mut Context<Self>,
    ) {
        let before = self.model.contexts.len();
        self.model.contexts.retain(predicate);
        if self.model.contexts.len() != before {
            self.generation = self.generation.wrapping_add(1);
            cx.notify();
        }
    }

    pub fn new_note(&mut self, cx: &mut Context<Self>) {
        self.model.clear_all();
        self.context_input_draft.clear();
        self.active_suggestion_index = 0;
        self.generation = self.generation.wrapping_add(1);
        cx.emit(DraftEvent::Cleared);
        cx.notify();
    }

    /// Reads an image from the OS clipboard (if present) and attaches it directly
    /// as raw bytes without JSON encoding or phantom chips.
    pub fn paste_clipboard_image(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(item) = cx.read_from_clipboard() else {
            return false;
        };

        for entry in item.entries() {
            if let ClipboardEntry::Image(image) = entry {
                let (mime_type, ext) = image_format_meta(image.format);
                let bytes: Arc<[u8]> = image.bytes.clone().into();
                let inserted = self.add_context(
                    DraftCaptureContext::Image(DraftImage::Pasted {
                        bytes,
                        mime_type: mime_type.into(),
                        file_name: Some(format!("pasted-image.{ext}")),
                    }),
                    cx,
                );
                return inserted;
            }
        }

        false
    }

    /// Opens the native OS file picker to attach an image file.
    pub fn pick_image_file(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Select an image to attach".into()),
        });

        self.pick_image_task = Some(cx.spawn(async move |this, cx| {
            let picked = receiver
                .await
                .ok()
                .and_then(|res| res.ok())
                .flatten()
                .and_then(|paths| paths.into_iter().next());
            let _ = this.update(cx, |draft, cx| {
                if let Some(path) = picked {
                    let path_str = path.display().to_string();
                    draft.add_context(
                        DraftCaptureContext::Image(DraftImage::File {
                            source_path: path_str,
                        }),
                        cx,
                    );
                }
                cx.emit(DraftEvent::ImagePickFinished);
            });
        }));
    }

    pub fn save(&mut self, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }

        match self.model.decide_save() {
            SaveDecision::NoOp => {}
            SaveDecision::ClearEditor => {
                self.model.clear_all();
                self.context_input_draft.clear();
                cx.emit(DraftEvent::Cleared);
                cx.notify();
            }
            SaveDecision::Warn(message) => {
                cx.emit(DraftEvent::Warning(message));
            }
            SaveDecision::Save(input) => {
                let core = CoreHandle::get(cx);
                let save_gen = self.generation;
                self.saving = true;
                cx.notify();

                self.save_task = Some(cx.spawn(async move |this, cx| {
                    let result = core.save_note(input).await;
                    let _ = this.update(cx, |draft, cx| {
                        draft.saving = false;
                        match result {
                            Ok(saved) => {
                                let reset_editor = draft.generation == save_gen;
                                if reset_editor {
                                    draft.model.apply_saved_note(&saved);
                                    draft.context_input_draft.clear();
                                    draft.active_suggestion_index = 0;
                                    draft.generation = draft.generation.wrapping_add(1);
                                }
                                cx.emit(DraftEvent::Saved {
                                    note: saved,
                                    reset_editor,
                                });
                            }
                            Err(err) => {
                                cx.emit(DraftEvent::Error(err.to_string()));
                            }
                        }
                        cx.notify();
                    });
                }));
            }
        }
    }

    pub fn open(&mut self, note_id: String, cx: &mut Context<Self>) {
        let core = CoreHandle::get(cx);
        self.generation = self.generation.wrapping_add(1);
        let open_gen = self.generation;
        self.open_task = Some(cx.spawn(async move |this, cx| {
            let result = core.open_note(note_id).await;
            let _ = this.update(cx, |draft, cx| {
                if draft.generation != open_gen {
                    return;
                }
                match result {
                    Ok(detail) => {
                        draft.model.load_note(&detail);
                        draft.context_input_draft.clear();
                        draft.active_suggestion_index = 0;
                        cx.emit(DraftEvent::Opened(detail));
                    }
                    Err(err) => {
                        cx.emit(DraftEvent::Error(err.to_string()));
                    }
                }
                cx.notify();
            });
        }));
    }

    pub fn delete(&mut self, note_id: String, cx: &mut Context<Self>) {
        let core = CoreHandle::get(cx);
        self.delete_task = Some(cx.spawn(async move |this, cx| {
            let result = core.delete_note(note_id.clone()).await;
            let _ = this.update(cx, |draft, cx| {
                match result {
                    Ok(()) => {
                        if draft.model.editing_note_id.as_deref() == Some(note_id.as_str()) {
                            draft.model.clear_all();
                            draft.context_input_draft.clear();
                            cx.emit(DraftEvent::Cleared);
                        }
                        cx.emit(DraftEvent::Deleted(note_id));
                    }
                    Err(err) => {
                        cx.emit(DraftEvent::Error(err.to_string()));
                    }
                }
                cx.notify();
            });
        }));
    }

    pub fn apply_url_title_update(
        &mut self,
        url: &str,
        display_label: Option<&str>,
        status: &str,
        cx: &mut Context<Self>,
    ) {
        if self
            .model
            .apply_url_label_update(url, display_label, status)
        {
            cx.notify();
        }
    }
}

fn image_format_meta(format: ImageFormat) -> (&'static str, &'static str) {
    match format {
        ImageFormat::Png => ("image/png", "png"),
        ImageFormat::Jpeg => ("image/jpeg", "jpg"),
        ImageFormat::Webp => ("image/webp", "webp"),
        ImageFormat::Gif => ("image/gif", "gif"),
        ImageFormat::Bmp => ("image/bmp", "bmp"),
        ImageFormat::Svg => ("image/svg+xml", "svg"),
        ImageFormat::Tiff => ("image/tiff", "tiff"),
        ImageFormat::Ico => ("image/x-icon", "ico"),
        ImageFormat::Pnm => ("image/x-portable-anymap", "pnm"),
    }
}
