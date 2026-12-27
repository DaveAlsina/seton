use std::collections::HashMap;
use std::sync::Arc;

use gpui::{ClipboardEntry, Context, EventEmitter, ImageFormat, PathPromptOptions, Task};
use seton_core::logic::contexts::{
    DraftCaptureContext, DraftImage, append_unique_context, context_key, normalize_url,
    unattached_prose_urls,
};
use seton_core::logic::draft::{DraftModel, SaveDecision};
use seton_core::logic::memory::{NoteRelation, RecallGrade};
use seton_core::logic::resonance::{
    GhostTag, MAX_GHOST_TAGS, ResonantEcho, extract_inline_tags, infer_ghost_tags,
    merge_semantic_ghost_tags,
};
use seton_core::logic::suggestions::{
    CommitTarget, GhostCompletion, Suggestion, build_grouped_suggestions, inline_ghost_completion,
    resolve_commit_target,
};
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
    SynthesisSaved(NoteDetail),
    ContextRemoved {
        label: String,
    },
    ImagePickFinished,
    Warning(String),
    Error(String),
}

#[derive(Clone, Debug)]
enum RemovedContexts {
    Single {
        index: usize,
        context: DraftCaptureContext,
    },
    Batch(Vec<DraftCaptureContext>),
}

pub struct Draft {
    model: DraftModel,
    context_input_draft: String,
    /// `None` until the user explicitly arrows into the suggestion popover so
    /// `Enter` never hijacks a novel tag prefix into a longer existing tag.
    active_suggestion_index: Option<usize>,
    /// Two-step Backspace removal: first Backspace on empty composer arms the
    /// last chip; second Backspace deletes it.
    backspace_armed: bool,
    /// Most recent chip removal (single or clear-all) available for Undo.
    last_removed: Option<RemovedContexts>,
    /// Live-inferred Ghost Tags in stable numbered slots (`Alt+1..5`).
    ghost_tags: Vec<GhostTag>,
    /// Ghost tags explicitly dismissed for this draft so they stay quiet.
    dismissed_ghosts: Vec<String>,
    /// Live-resurfaced past notes ("Echoes") from FTS5 + tag overlap (enriched by Jev when configured).
    echoes: Vec<ResonantEcho>,
    /// Revealed/graded recall results keyed by past note id (drives per-sentence ink opacity).
    revealed_recalls: HashMap<String, RecallGrade>,
    /// Past note id currently being graded by Jev after a recall attempt.
    grading_recall_id: Option<String>,
    recall_task: Option<Task<()>>,
    synthesis_task: Option<Task<()>>,
    /// True while a background TypeSafe Jev semantic scoring pass is in flight.
    jev_thinking: bool,
    resonance_generation: u64,
    resonance_task: Option<Task<()>>,
    generation: u64,
    saving: bool,
    save_task: Option<Task<()>>,
    open_task: Option<Task<()>>,
    delete_task: Option<Task<()>>,
    pick_image_task: Option<Task<()>>,
    cached_clipboard_url: Option<String>,
    clipboard_task: Option<Task<()>>,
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
            active_suggestion_index: None,
            backspace_armed: false,
            last_removed: None,
            ghost_tags: Vec::new(),
            dismissed_ghosts: Vec::new(),
            echoes: Vec::new(),
            revealed_recalls: HashMap::new(),
            grading_recall_id: None,
            recall_task: None,
            synthesis_task: None,
            jev_thinking: false,
            resonance_generation: 0,
            resonance_task: None,
            generation: 0,
            saving: false,
            save_task: None,
            open_task: None,
            delete_task: None,
            pick_image_task: None,
            cached_clipboard_url: None,
            clipboard_task: None,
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

    pub fn active_suggestion_index(&self) -> Option<usize> {
        self.active_suggestion_index
    }

    pub fn is_last_chip_armed(&self) -> bool {
        self.backspace_armed && !self.model.contexts.is_empty()
    }

    pub fn has_undoable_removal(&self) -> bool {
        self.last_removed.is_some()
    }

    pub fn sticky_contexts(&self) -> bool {
        self.model.sticky_contexts
    }

    pub fn set_sticky_contexts(&mut self, sticky: bool, cx: &mut Context<Self>) {
        if self.model.sticky_contexts != sticky {
            self.model.sticky_contexts = sticky;
            cx.notify();
        }
    }

    pub fn toggle_sticky_contexts(&mut self, cx: &mut Context<Self>) {
        self.model.sticky_contexts = !self.model.sticky_contexts;
        cx.notify();
    }

    pub fn unattached_prose_urls(&self) -> Vec<String> {
        unattached_prose_urls(&self.model.body, &self.model.contexts)
    }

    pub fn ghost_tags(&self) -> &[GhostTag] {
        &self.ghost_tags
    }

    pub fn echoes(&self) -> &[ResonantEcho] {
        &self.echoes
    }

    pub fn revealed_recall(&self, note_id: &str) -> Option<&RecallGrade> {
        self.revealed_recalls.get(note_id)
    }

    pub fn is_grading_recall(&self, note_id: &str) -> bool {
        self.grading_recall_id.as_deref() == Some(note_id)
    }

    /// Grades a recall attempt (or covert reveal if `attempt` is empty),
    /// updates silent spaced-memory state in SQLite, and stores per-sentence
    /// recall ink scores for rendering.
    pub fn submit_recall(&mut self, note_id: String, attempt: String, cx: &mut Context<Self>) {
        let core = CoreHandle::get(cx);
        self.grading_recall_id = Some(note_id.clone());
        cx.notify();

        self.recall_task = Some(cx.spawn(async move |this, cx| {
            let result = core.grade_recall_and_record(note_id.clone(), attempt).await;
            let _ = this.update(cx, |draft, cx| {
                if draft.grading_recall_id.as_deref() == Some(note_id.as_str()) {
                    draft.grading_recall_id = None;
                }
                match result {
                    Ok(grade) => {
                        draft.revealed_recalls.insert(note_id.clone(), grade);
                        for echo in &mut draft.echoes {
                            if echo.id == note_id {
                                echo.is_due = false;
                            }
                        }
                    }
                    Err(err) => {
                        log::warn!("recall grading failed: {err}");
                        cx.emit(DraftEvent::Error(err.to_string()));
                    }
                }
                cx.notify();
            });
        }));
    }

    /// Saves a one-line reconciliation or cross-domain takeaway as a new note
    /// linked to both the current note (if saved) and the compared past note.
    pub fn save_synthesis(
        &mut self,
        body: String,
        source_b_id: String,
        relation: NoteRelation,
        extra_tags: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let trimmed = body.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        let mut tags: Vec<String> = self
            .model
            .contexts
            .iter()
            .filter_map(|c| c.text_label().map(str::to_string))
            .collect();
        for tag in extra_tags {
            if !tags.iter().any(|t| t.eq_ignore_ascii_case(&tag)) {
                tags.push(tag);
            }
        }
        let source_a_id = self.model.editing_note_id.clone();
        let core = CoreHandle::get(cx);

        self.synthesis_task = Some(cx.spawn(async move |this, cx| {
            let result = core
                .save_synthesis_note(trimmed, source_a_id, source_b_id, relation, tags)
                .await;
            let _ = this.update(cx, |_draft, cx| match result {
                Ok(saved) => {
                    cx.emit(DraftEvent::SynthesisSaved(saved));
                }
                Err(err) => {
                    cx.emit(DraftEvent::Error(err.to_string()));
                }
            });
        }));
    }

    pub fn is_jev_thinking(&self) -> bool {
        self.jev_thinking
    }

    pub fn is_jev_configured(&self, cx: &gpui::App) -> bool {
        CoreHandle::get(cx).jev_configured()
    }

    /// Inline `#tags` written directly in prose that aren't already in explicit
    /// attached contexts (shown as live prose-sourced pills in the Living Margin).
    pub fn inline_prose_tags(&self) -> Vec<String> {
        let attached: std::collections::HashSet<String> = self
            .model
            .contexts
            .iter()
            .filter_map(|c| c.text_label().map(|l| l.trim().to_lowercase()))
            .collect();
        extract_inline_tags(&self.model.body)
            .into_iter()
            .filter(|t| !attached.contains(&t.to_lowercase()))
            .collect()
    }

    /// Runs on-demand Ghost Tag inference and optional Echo retrieval
    /// immediately when requested by the user (`Alt+S` or the `Suggest` button).
    /// Runs local matching + FTS5 immediately, then enriches with TypeSafe Jev
    /// off the main thread when configured.
    pub fn request_suggestions(
        &mut self,
        known_contexts: Vec<KnownTextContext>,
        relationships: Vec<TextContextRelationship>,
        include_echoes: bool,
        cx: &mut Context<Self>,
    ) {
        self.resonance_generation = self.resonance_generation.wrapping_add(1);
        let gen_id = self.resonance_generation;
        let body = self.model.body.clone();
        let editing_id = self.model.editing_note_id.clone();

        let mut all_tags: Vec<String> = self
            .model
            .contexts
            .iter()
            .filter_map(|c| c.text_label().map(str::to_string))
            .collect();
        for inline in extract_inline_tags(&body) {
            if !all_tags.iter().any(|t| t.eq_ignore_ascii_case(&inline)) {
                all_tags.push(inline);
            }
        }

        if body.trim().is_empty() && all_tags.is_empty() {
            self.resonance_task = None;
            let changed =
                !self.ghost_tags.is_empty() || !self.echoes.is_empty() || self.jev_thinking;
            self.ghost_tags.clear();
            self.echoes.clear();
            self.jev_thinking = false;
            if changed {
                cx.notify();
            }
            return;
        }

        let dismissed = self.dismissed_ghosts.clone();
        let prev_slots: Vec<String> = self.ghost_tags.iter().map(|g| g.label.clone()).collect();
        let core = CoreHandle::get(cx);

        // Include attached link titles (e.g. pinned YouTube video / Zotero paper / webpage)
        // in the text sent to Jev so even a short note gets rich semantic context.
        let url_titles: Vec<String> = self
            .model
            .contexts
            .iter()
            .filter_map(|c| match c {
                DraftCaptureContext::Url {
                    display_label: Some(lbl),
                    ..
                } if !lbl.trim().is_empty() => Some(lbl.trim().to_string()),
                _ => None,
            })
            .collect();
        let jev_body = if url_titles.is_empty() {
            body.clone()
        } else {
            format!("{body}\n\n[Attached sources: {}]", url_titles.join(" | "))
        };
        let jev_enabled = core.jev_configured() && jev_body.trim().len() >= 6;

        // Show sensing indicator right away when Jev is enabled.
        self.jev_thinking = jev_enabled;
        cx.notify();

        self.resonance_task = Some(cx.spawn(async move |this, cx| {
            let ghosts = infer_ghost_tags(
                &body,
                &all_tags,
                &dismissed,
                &known_contexts,
                &relationships,
                &prev_slots,
                MAX_GHOST_TAGS,
            );

            let raw_echoes = if include_echoes {
                core.find_echoes(body.clone(), all_tags.clone(), editing_id.clone(), 5)
                    .await
                    .unwrap_or_default()
            } else {
                Vec::new()
            };

            let local_echoes: Vec<ResonantEcho> = raw_echoes
                .iter()
                .filter(|e| {
                    !e.shared_tags.is_empty()
                        || e.matched_terms.len() >= 2
                        || e.matched_terms.iter().any(|t| t.len() >= 6)
                })
                .take(3)
                .cloned()
                .collect();

            if !jev_enabled {
                let _ = this.update(cx, |draft, cx| {
                    if draft.resonance_generation != gen_id {
                        return;
                    }
                    draft.ghost_tags = ghosts;
                    if include_echoes {
                        draft.echoes = local_echoes;
                    }
                    draft.jev_thinking = false;
                    cx.notify();
                });
                return;
            }

            let local_ghost_labels: Vec<String> = ghosts.iter().map(|g| g.label.clone()).collect();
            let enrichment = core
                .enrich_marginalia_with_jev(
                    jev_body,
                    all_tags,
                    dismissed,
                    editing_id,
                    known_contexts,
                    local_ghost_labels,
                    raw_echoes,
                    include_echoes,
                )
                .await;

            let _ = this.update(cx, |draft, cx| {
                if draft.resonance_generation != gen_id {
                    return;
                }
                draft.jev_thinking = false;
                match enrichment {
                    Ok(result) => {
                        let live_slots: Vec<String> =
                            draft.ghost_tags.iter().map(|g| g.label.clone()).collect();
                        let merged_ghosts = merge_semantic_ghost_tags(
                            ghosts,
                            result.semantic_ghosts,
                            &result.evaluated_tags,
                            &live_slots,
                            MAX_GHOST_TAGS,
                        );
                        draft.ghost_tags = merged_ghosts;
                        if include_echoes {
                            draft.echoes = result.reranked_echoes;
                        }
                    }
                    Err(err) => {
                        log::warn!("Jev marginalia enrichment failed: {err}");
                        draft.ghost_tags = ghosts;
                        if include_echoes {
                            draft.echoes = local_echoes;
                        }
                    }
                }
                cx.notify();
            });
        }));
    }

    /// Promotes the ghost tag at 0-based `slot` into a solid attached tag.
    pub fn promote_ghost_slot(&mut self, slot: usize, cx: &mut Context<Self>) -> Option<String> {
        if slot >= self.ghost_tags.len() {
            return None;
        }
        let ghost = self.ghost_tags.remove(slot);
        let label = ghost.label;
        self.add_text_context(label.clone(), cx);
        Some(label)
    }

    /// Suppresses a ghost tag for the remainder of this draft.
    pub fn dismiss_ghost(&mut self, label: &str, cx: &mut Context<Self>) {
        let norm = label.trim().to_lowercase();
        if norm.is_empty() {
            return;
        }
        if !self
            .dismissed_ghosts
            .iter()
            .any(|d| d.eq_ignore_ascii_case(&norm))
        {
            self.dismissed_ghosts.push(norm.clone());
        }
        let before = self.ghost_tags.len();
        self.ghost_tags
            .retain(|g| !g.label.eq_ignore_ascii_case(&norm));
        if self.ghost_tags.len() != before {
            cx.notify();
        }
    }

    /// Returns the cached clipboard URL if it holds a web URL that is not
    /// already attached to this draft. Never performs blocking clipboard I/O
    /// during rendering; call `refresh_clipboard_url` on open/focus instead.
    pub fn clipboard_url(&self, _cx: &gpui::App) -> Option<String> {
        let normalized = self.cached_clipboard_url.as_ref()?;
        let already = self
            .model
            .contexts
            .iter()
            .filter_map(DraftCaptureContext::url)
            .any(|u| u.trim().eq_ignore_ascii_case(normalized));
        (!already).then(|| normalized.clone())
    }

    /// Probes the OS clipboard off the UI thread (with a short timeout on Linux
    /// so an unresponsive Wayland clipboard owner can never freeze rendering)
    /// and caches any normalized URL for the margin offer.
    pub fn refresh_clipboard_url(&mut self, cx: &mut Context<Self>) {
        #[cfg(target_os = "linux")]
        {
            let bg = cx.background_executor().clone();
            self.clipboard_task = Some(cx.spawn(async move |this, cx| {
                let url = bg.spawn(async move { read_clipboard_url_linux() }).await;
                let _ = this.update(cx, |draft, cx| {
                    if draft.cached_clipboard_url != url {
                        draft.cached_clipboard_url = url;
                        cx.notify();
                    }
                });
            }));
        }
        #[cfg(not(target_os = "linux"))]
        {
            let url = cx
                .read_from_clipboard()
                .and_then(|item| item.text())
                .and_then(|text| normalize_url(&text));
            if self.cached_clipboard_url != url {
                self.cached_clipboard_url = url;
                cx.notify();
            }
        }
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
            self.active_suggestion_index = None;
            self.backspace_armed = false;
            cx.notify();
        }
    }

    pub fn disarm_backspace(&mut self, cx: &mut Context<Self>) {
        if self.backspace_armed {
            self.backspace_armed = false;
            cx.notify();
        }
    }

    pub fn clear_suggestion_selection(&mut self, cx: &mut Context<Self>) {
        if self.active_suggestion_index.is_some() {
            self.active_suggestion_index = None;
            cx.notify();
        }
    }

    /// Two-step Backspace removal when the context composer is empty:
    /// - 1st press arms the last chip (returns `true` to consume key)
    /// - 2nd press removes the last chip with Undo support (returns `true`)
    /// - Returns `false` if there are no chips to remove.
    pub fn handle_empty_backspace(&mut self, cx: &mut Context<Self>) -> bool {
        if self.model.contexts.is_empty() {
            self.backspace_armed = false;
            return false;
        }
        if self.backspace_armed {
            let last_ix = self.model.contexts.len() - 1;
            self.backspace_armed = false;
            self.remove_context(last_ix, cx);
        } else {
            self.backspace_armed = true;
            cx.notify();
        }
        true
    }

    pub fn suggestions(
        &self,
        known_contexts: &[KnownTextContext],
        relationships: &[TextContextRelationship],
        clipboard_url: Option<&str>,
    ) -> Vec<Suggestion> {
        let selected_labels: Vec<String> = self
            .model
            .contexts
            .iter()
            .filter_map(|c| c.text_label().map(str::to_string))
            .collect();
        let selected_urls: Vec<String> = self
            .model
            .contexts
            .iter()
            .filter_map(|c| c.url().map(str::to_string))
            .collect();

        build_grouped_suggestions(
            &self.context_input_draft,
            &selected_labels,
            &selected_urls,
            known_contexts,
            relationships,
            clipboard_url,
        )
    }

    pub fn ghost_completion(
        &self,
        known_contexts: &[KnownTextContext],
        relationships: &[TextContextRelationship],
        clipboard_url: Option<&str>,
    ) -> Option<GhostCompletion> {
        let suggestions = self.suggestions(known_contexts, relationships, clipboard_url);
        inline_ghost_completion(&self.context_input_draft, &suggestions)
    }

    pub fn resolve_composer_commit(
        &self,
        known_contexts: &[KnownTextContext],
        relationships: &[TextContextRelationship],
        clipboard_url: Option<&str>,
        accept_suggestion: bool,
    ) -> Option<CommitTarget> {
        let suggestions = self.suggestions(known_contexts, relationships, clipboard_url);
        resolve_commit_target(
            &self.context_input_draft,
            &suggestions,
            self.active_suggestion_index,
            accept_suggestion,
        )
    }

    pub fn next_suggestion(&mut self, belt_len: usize, cx: &mut Context<Self>) {
        if belt_len == 0 {
            self.active_suggestion_index = None;
        } else {
            self.active_suggestion_index = Some(match self.active_suggestion_index {
                None => 0,
                Some(i) => (i + 1) % belt_len,
            });
        }
        self.backspace_armed = false;
        cx.notify();
    }

    pub fn prev_suggestion(&mut self, belt_len: usize, cx: &mut Context<Self>) {
        if belt_len == 0 {
            self.active_suggestion_index = None;
        } else {
            self.active_suggestion_index = Some(match self.active_suggestion_index {
                None => belt_len - 1,
                Some(i) => (i + belt_len - 1) % belt_len,
            });
        }
        self.backspace_armed = false;
        cx.notify();
    }

    pub fn add_context(&mut self, context: DraftCaptureContext, cx: &mut Context<Self>) -> bool {
        self.backspace_armed = false;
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
        self.active_suggestion_index = None;
        self.backspace_armed = false;
        self.add_context(context, cx)
    }

    pub fn add_text_context(&mut self, label: impl Into<String>, cx: &mut Context<Self>) -> bool {
        let trimmed = label.into().trim().to_string();
        if trimmed.is_empty() {
            return false;
        }
        self.context_input_draft.clear();
        self.active_suggestion_index = None;
        self.backspace_armed = false;
        self.add_context(DraftCaptureContext::Text { label: trimmed }, cx)
    }

    /// Toggles a text tag on this draft (attaches if absent, removes if present).
    /// Returns `true` if the tag is now attached, `false` if removed.
    pub fn toggle_text_context(
        &mut self,
        label: impl Into<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let trimmed = label.into().trim().to_string();
        if trimmed.is_empty() {
            return false;
        }
        if let Some(ix) = self.model.contexts.iter().position(|c| {
            c.text_label()
                .is_some_and(|existing| existing.eq_ignore_ascii_case(&trimmed))
        }) {
            self.remove_context(ix, cx);
            false
        } else {
            self.add_context(DraftCaptureContext::Text { label: trimmed }, cx);
            true
        }
    }

    pub fn add_url_context(&mut self, url: impl Into<String>, cx: &mut Context<Self>) -> bool {
        self.add_url_context_with_label(url, None, cx)
    }

    pub fn add_url_context_with_label(
        &mut self,
        url: impl Into<String>,
        display_label: Option<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        self.add_source_context(url, display_label, None, cx)
    }

    /// Attaches a link together with the highlighted passage it reopens.
    pub fn add_source_context(
        &mut self,
        url: impl Into<String>,
        display_label: Option<String>,
        quote: Option<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let raw = url.into();
        let Some(normalized) = normalize_url(&raw) else {
            return false;
        };
        self.context_input_draft.clear();
        self.active_suggestion_index = None;
        self.backspace_armed = false;
        let status = if display_label.is_some() {
            Some("resolved".into())
        } else {
            Some("pending".into())
        };
        self.add_context(
            DraftCaptureContext::Url {
                url: normalized,
                display_label,
                status,
                quote,
            },
            cx,
        )
    }

    pub fn remove_context(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.model.contexts.len() {
            let removed = self.model.contexts.remove(index);
            let label = removed.summary_label();
            self.last_removed = Some(RemovedContexts::Single {
                index,
                context: removed,
            });
            self.backspace_armed = false;
            self.generation = self.generation.wrapping_add(1);
            cx.emit(DraftEvent::ContextRemoved { label });
            cx.notify();
        }
    }

    pub fn clear_contexts(&mut self, cx: &mut Context<Self>) -> bool {
        if self.model.contexts.is_empty() {
            return false;
        }
        let removed = self.model.clear_contexts();
        self.last_removed = Some(RemovedContexts::Batch(removed));
        self.backspace_armed = false;
        self.generation = self.generation.wrapping_add(1);
        cx.emit(DraftEvent::ContextRemoved {
            label: "all tags & links".into(),
        });
        cx.notify();
        true
    }

    /// Restores the most recently removed chip (or cleared batch).
    pub fn undo_remove_context(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(removed) = self.last_removed.take() else {
            return false;
        };
        let mut restored_any = false;
        match removed {
            RemovedContexts::Single { index, context } => {
                let key = context_key(&context);
                if !self
                    .model
                    .contexts
                    .iter()
                    .any(|existing| context_key(existing) == key)
                {
                    let pos = index.min(self.model.contexts.len());
                    self.model.contexts.insert(pos, context);
                    restored_any = true;
                }
            }
            RemovedContexts::Batch(contexts) => {
                for ctx in contexts {
                    if append_unique_context(&mut self.model.contexts, ctx) {
                        restored_any = true;
                    }
                }
            }
        }
        if restored_any {
            self.backspace_armed = false;
            self.generation = self.generation.wrapping_add(1);
            cx.notify();
        }
        restored_any
    }

    pub fn retain_contexts(
        &mut self,
        predicate: impl Fn(&DraftCaptureContext) -> bool,
        cx: &mut Context<Self>,
    ) {
        let before = self.model.contexts.len();
        self.model.contexts.retain(predicate);
        if self.model.contexts.len() != before {
            self.backspace_armed = false;
            self.generation = self.generation.wrapping_add(1);
            cx.notify();
        }
    }

    pub fn new_note(&mut self, cx: &mut Context<Self>) {
        self.model.clear_all();
        self.context_input_draft.clear();
        self.active_suggestion_index = None;
        self.backspace_armed = false;
        self.last_removed = None;
        self.ghost_tags.clear();
        self.dismissed_ghosts.clear();
        self.echoes.clear();
        self.revealed_recalls.clear();
        self.grading_recall_id = None;
        self.jev_thinking = false;
        self.resonance_generation = self.resonance_generation.wrapping_add(1);
        self.resonance_task = None;
        self.generation = self.generation.wrapping_add(1);
        cx.emit(DraftEvent::Cleared);
        cx.notify();
    }

    /// Reads text from the OS clipboard and, if it is a web URL, attaches it
    /// directly as a URL chip. Returns `true` when consumed as a URL.
    pub fn paste_clipboard_url(&mut self, cx: &mut Context<Self>) -> bool {
        #[cfg(target_os = "linux")]
        let normalized = read_clipboard_url_linux().or_else(|| self.cached_clipboard_url.clone());

        #[cfg(not(target_os = "linux"))]
        let normalized = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .and_then(|text| normalize_url(&text));

        let Some(url) = normalized else {
            return false;
        };
        self.cached_clipboard_url = Some(url.clone());
        self.add_url_context(url, cx);
        true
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
        self.save_with_reset(true, cx);
    }

    /// Saves the current draft without closing/clearing the editor.
    /// Returns `true` if the note was already cleanly saved (no-op) so the
    /// caller can still show a quiet "saved" confirmation.
    pub fn save_in_place(&mut self, cx: &mut Context<Self>) -> bool {
        self.save_with_reset(false, cx)
    }

    fn save_with_reset(&mut self, reset_after_save: bool, cx: &mut Context<Self>) -> bool {
        if self.saving {
            return false;
        }

        // Commit any uncommitted tag/URL sitting in the composer so Save never
        // silently drops what the user typed (parity with QuickCapture).
        let pending = self.context_input_draft.trim().to_string();
        if !pending.is_empty() {
            self.add_raw_context(&pending, cx);
        }

        let decision = if reset_after_save {
            self.model.decide_save()
        } else {
            self.model.decide_save_in_place()
        };

        match decision {
            SaveDecision::NoOp => {
                !reset_after_save && !self.model.body.trim().is_empty()
            }
            SaveDecision::ClearEditor => {
                self.model.clear_all();
                self.context_input_draft.clear();
                self.active_suggestion_index = None;
                self.backspace_armed = false;
                self.last_removed = None;
                cx.emit(DraftEvent::Cleared);
                cx.notify();
                false
            }
            SaveDecision::Warn(message) => {
                cx.emit(DraftEvent::Warning(message));
                false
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
                                let same_draft = draft.generation == save_gen;
                                let reset_editor = reset_after_save && same_draft;
                                if reset_editor {
                                    draft.model.apply_saved_note(&saved);
                                    draft.context_input_draft.clear();
                                    draft.active_suggestion_index = None;
                                    draft.backspace_armed = false;
                                    draft.last_removed = None;
                                    draft.ghost_tags.clear();
                                    draft.dismissed_ghosts.clear();
                                    draft.echoes.clear();
                                    draft.resonance_generation =
                                        draft.resonance_generation.wrapping_add(1);
                                    draft.generation = draft.generation.wrapping_add(1);
                                } else if !reset_after_save && same_draft {
                                    draft.model.apply_saved_note_in_place(&saved);
                                    draft.context_input_draft.clear();
                                    draft.active_suggestion_index = None;
                                    draft.backspace_armed = false;
                                    draft.last_removed = None;
                                    let attached: std::collections::HashSet<String> = draft
                                        .model
                                        .contexts
                                        .iter()
                                        .filter_map(|c| {
                                            c.text_label().map(|l| l.trim().to_lowercase())
                                        })
                                        .collect();
                                    draft
                                        .ghost_tags
                                        .retain(|g| !attached.contains(&g.label.to_lowercase()));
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
                false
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
                        draft.active_suggestion_index = None;
                        draft.backspace_armed = false;
                        draft.last_removed = None;
                        draft.ghost_tags.clear();
                        draft.dismissed_ghosts.clear();
                        draft.echoes.clear();
                        draft.resonance_generation = draft.resonance_generation.wrapping_add(1);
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

#[cfg(target_os = "linux")]
fn read_clipboard_url_linux() -> Option<String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    fn run_bounded(program: &str, args: &[&str], timeout: Duration) -> Option<String> {
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let mut stdout = child.stdout.take()?;
        let reader = std::thread::spawn(move || {
            // URLs are short; cap read so huge clipboard blobs never slow us down.
            let mut buf = Vec::new();
            let _ = stdout.by_ref().take(8 * 1024).read_to_end(&mut buf);
            buf
        });
        let deadline = Instant::now() + timeout;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    let bytes = reader.join().ok()?;
                    if !status.success() {
                        return None;
                    }
                    return String::from_utf8(bytes).ok();
                }
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = reader.join();
                        return None;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = reader.join();
                    return None;
                }
            }
        }
    }

    let timeout = Duration::from_millis(300);
    let raw = run_bounded("wl-paste", &["--no-newline", "--type", "text/plain"], timeout)
        .or_else(|| run_bounded("wl-paste", &["--no-newline"], timeout))
        .or_else(|| run_bounded("xclip", &["-o", "-selection", "clipboard"], timeout))?;
    normalize_url(&raw)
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
