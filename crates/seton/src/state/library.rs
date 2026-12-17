use std::collections::HashMap;

use chrono::{Local, NaiveDate};
use gpui::{Context, EventEmitter, Task};
use seton_core::logic::format::upsert_history_item;
use seton_core::{
    DEFAULT_RECENT_LIMIT, EditableTextContext, KnownTextContext, NoteDetail, NoteSearchResult,
    RailSource, RecentNote, TextContextRelationship, UrlLabelLookup, WorkspaceBootstrap,
    local_date_of, move_index,
};

use crate::bridge::CoreHandle;

#[derive(Clone, Debug)]
pub enum LibraryEvent {
    /// Emitted when shared text contexts / co-occurrence relationships change (triggers graph rebuild).
    MetadataChanged,
    /// Emitted when search hits, filtered notes, recent list, or URL label cache change.
    ResultsChanged,
    ContextRenamed,
    ContextMerged,
    ContextDeleted,
    UrlRefreshQueued,
    Error(String),
}

pub struct Library {
    recent: Vec<RecentNote>,
    query: String,
    search_results: Vec<NoteSearchResult>,
    /// Keyboard cursor into the active rail list (see [`Library::rail_source`]).
    rail_cursor: Option<usize>,
    active_filter_labels: Vec<String>,
    filtered_notes: Vec<RecentNote>,
    filter_loading: bool,
    day_filter: Option<NaiveDate>,
    day_notes: Vec<RecentNote>,
    day_total: u32,
    day_loading: bool,
    day_generation: u64,
    day_task: Option<Task<()>>,
    known_text_contexts: Vec<KnownTextContext>,
    text_context_relationships: Vec<TextContextRelationship>,
    editable_text_contexts: Vec<EditableTextContext>,
    url_labels: HashMap<String, UrlLabelLookup>,
    search_generation: u64,
    filter_generation: u64,
    search_task: Option<Task<()>>,
    filter_task: Option<Task<()>>,
    refresh_task: Option<Task<()>>,
    rename_task: Option<Task<()>>,
}

impl Default for Library {
    fn default() -> Self {
        Self::new()
    }
}

impl EventEmitter<LibraryEvent> for Library {}

impl Library {
    pub fn new() -> Self {
        Self {
            recent: Vec::new(),
            query: String::new(),
            search_results: Vec::new(),
            rail_cursor: None,
            active_filter_labels: Vec::new(),
            filtered_notes: Vec::new(),
            filter_loading: false,
            day_filter: None,
            day_notes: Vec::new(),
            day_total: 0,
            day_loading: false,
            day_generation: 0,
            day_task: None,
            known_text_contexts: Vec::new(),
            text_context_relationships: Vec::new(),
            editable_text_contexts: Vec::new(),
            url_labels: HashMap::new(),
            search_generation: 0,
            filter_generation: 0,
            search_task: None,
            filter_task: None,
            refresh_task: None,
            rename_task: None,
        }
    }

    pub fn recent(&self) -> &[RecentNote] {
        &self.recent
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn search_results(&self) -> &[NoteSearchResult] {
        &self.search_results
    }

    /// Which list the notes rail shows: `Search > Day > Tag > Recent`.
    pub fn rail_source(&self) -> RailSource {
        RailSource::resolve(
            &self.query,
            self.day_filter.is_some(),
            !self.active_filter_labels.is_empty(),
        )
    }

    /// Note ids of the active rail list, in display order. The sidebar and the
    /// `Ctrl+1..0` quick-open both resolve against this exact list.
    pub fn rail_note_ids(&self) -> Vec<&str> {
        fn ids(notes: &[RecentNote]) -> Vec<&str> {
            notes.iter().map(|n| n.id.as_str()).collect()
        }
        match self.rail_source() {
            RailSource::Search => self.search_results.iter().map(|r| r.id.as_str()).collect(),
            RailSource::Day => ids(&self.day_notes),
            RailSource::Tag => ids(&self.filtered_notes),
            RailSource::Recent => ids(&self.recent),
        }
    }

    /// Row the keyboard cursor sits on, clamped to the current list. A search
    /// with results highlights its first hit until the cursor moves.
    pub fn rail_highlight(&self) -> Option<usize> {
        let len = self.rail_note_ids().len();
        move_index(self.rail_cursor, 0, len)
            .or_else(|| (self.rail_source() == RailSource::Search && len > 0).then_some(0))
    }

    pub fn rail_highlight_note_id(&self) -> Option<String> {
        let ix = self.rail_highlight()?;
        self.rail_note_ids().get(ix).map(|id| id.to_string())
    }

    /// Moves the rail cursor by `delta` (wrapping); returns the new row.
    pub fn move_rail_cursor(&mut self, delta: isize, cx: &mut Context<Self>) -> Option<usize> {
        let len = self.rail_note_ids().len();
        let from = self.rail_cursor.or(self.rail_highlight());
        self.rail_cursor = move_index(from, delta, len);
        cx.notify();
        self.rail_cursor
    }

    pub fn set_rail_cursor(&mut self, index: Option<usize>, cx: &mut Context<Self>) {
        if self.rail_cursor != index {
            self.rail_cursor = index;
            cx.notify();
        }
    }

    pub fn active_filter_labels(&self) -> &[String] {
        &self.active_filter_labels
    }

    pub fn filtered_notes(&self) -> &[RecentNote] {
        &self.filtered_notes
    }

    pub fn is_filter_loading(&self) -> bool {
        self.filter_loading
    }

    pub fn day_filter(&self) -> Option<NaiveDate> {
        self.day_filter
    }

    pub fn day_notes(&self) -> &[RecentNote] {
        &self.day_notes
    }

    /// Notes created on the filtered day, which may exceed `day_notes().len()`.
    pub fn day_total(&self) -> u32 {
        self.day_total
    }

    pub fn is_day_loading(&self) -> bool {
        self.day_loading
    }

    pub fn known_text_contexts(&self) -> &[KnownTextContext] {
        &self.known_text_contexts
    }

    pub fn text_context_relationships(&self) -> &[TextContextRelationship] {
        &self.text_context_relationships
    }

    pub fn editable_text_contexts(&self) -> &[EditableTextContext] {
        &self.editable_text_contexts
    }

    pub fn url_label(&self, url: &str) -> Option<&UrlLabelLookup> {
        self.url_labels.get(url)
    }

    pub fn apply_bootstrap(&mut self, data: WorkspaceBootstrap, cx: &mut Context<Self>) {
        self.recent = data.history;
        self.known_text_contexts = data.known_text_contexts;
        self.text_context_relationships = data.text_context_relationships;
        self.editable_text_contexts = data.editable_text_contexts;
        cx.emit(LibraryEvent::MetadataChanged);
        cx.emit(LibraryEvent::ResultsChanged);
        cx.notify();
    }

    pub fn upsert_saved_note(&mut self, saved: &NoteDetail, cx: &mut Context<Self>) {
        upsert_history_item(&mut self.recent, saved, DEFAULT_RECENT_LIMIT as usize);
        self.refresh_metadata(cx);
        if !self.query.trim().is_empty() {
            let q = self.query.clone();
            self.set_query(q, cx);
        }
        if !self.active_filter_labels.is_empty() {
            let labels = self.active_filter_labels.clone();
            self.set_filter(labels, cx);
        }
        if let Some(day) = self.day_filter
            && local_date_of(&saved.created_at, &Local) == Some(day)
        {
            self.set_day_filter(Some(day), cx);
        }
        cx.emit(LibraryEvent::ResultsChanged);
        cx.notify();
    }

    pub fn remove_deleted_note(&mut self, note_id: &str, cx: &mut Context<Self>) {
        self.recent.retain(|n| n.id != note_id);
        self.search_results.retain(|n| n.id != note_id);
        self.filtered_notes.retain(|n| n.id != note_id);
        let before = self.day_notes.len();
        self.day_notes.retain(|n| n.id != note_id);
        if self.day_notes.len() < before {
            self.day_total = self.day_total.saturating_sub(1);
        }
        self.rail_cursor = move_index(self.rail_cursor, 0, self.rail_note_ids().len());
        self.refresh_metadata(cx);
        cx.emit(LibraryEvent::ResultsChanged);
        cx.notify();
    }

    pub fn set_query(&mut self, query: String, cx: &mut Context<Self>) {
        if self.query.trim() != query.trim() {
            self.rail_cursor = None;
        }
        self.query = query.clone();
        self.search_generation = self.search_generation.wrapping_add(1);
        let generation = self.search_generation;

        if query.trim().is_empty() {
            self.search_task = None;
            self.search_results.clear();
            cx.emit(LibraryEvent::ResultsChanged);
            cx.notify();
            return;
        }

        let core = CoreHandle::get(cx);
        self.search_task = Some(cx.spawn(async move |this, cx| {
            let result = core.search_notes(query).await;
            let _ = this.update(cx, |lib, cx| {
                if lib.search_generation != generation {
                    return;
                }
                match result {
                    Ok(hits) => {
                        lib.search_results = hits;
                        lib.rail_cursor = None;
                        cx.emit(LibraryEvent::ResultsChanged);
                    }
                    Err(err) => cx.emit(LibraryEvent::Error(err.to_string())),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub fn set_filter(&mut self, labels: Vec<String>, cx: &mut Context<Self>) {
        if self.active_filter_labels != labels {
            self.rail_cursor = None;
        }
        self.active_filter_labels = labels.clone();
        self.filter_generation = self.filter_generation.wrapping_add(1);
        let generation = self.filter_generation;

        if labels.is_empty() {
            self.filter_task = None;
            self.filtered_notes.clear();
            self.filter_loading = false;
            cx.emit(LibraryEvent::ResultsChanged);
            cx.notify();
            return;
        }

        self.filter_loading = true;
        let core = CoreHandle::get(cx);
        self.filter_task = Some(cx.spawn(async move |this, cx| {
            let result = core.filter_notes_by_text_contexts(labels).await;
            let _ = this.update(cx, |lib, cx| {
                if lib.filter_generation != generation {
                    return;
                }
                lib.filter_loading = false;
                match result {
                    Ok(notes) => {
                        lib.filtered_notes = notes;
                        cx.emit(LibraryEvent::ResultsChanged);
                    }
                    Err(err) => cx.emit(LibraryEvent::Error(err.to_string())),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub fn clear_filter(&mut self, cx: &mut Context<Self>) {
        self.set_filter(Vec::new(), cx);
    }

    /// Toggles `label` in the active multi-tag AND filter.
    pub fn toggle_filter_label(&mut self, label: String, cx: &mut Context<Self>) {
        let mut next = self.active_filter_labels.clone();
        if let Some(pos) = next.iter().position(|l| l.eq_ignore_ascii_case(&label)) {
            next.remove(pos);
        } else {
            next.push(label);
        }
        self.set_filter(next, cx);
    }

    /// Filters the rail to notes created on `day` (local time); `None` clears.
    pub fn set_day_filter(&mut self, day: Option<NaiveDate>, cx: &mut Context<Self>) {
        if self.day_filter != day {
            self.rail_cursor = None;
        }
        self.day_filter = day;
        self.day_generation = self.day_generation.wrapping_add(1);
        let generation = self.day_generation;

        let Some(day) = day else {
            self.day_task = None;
            self.day_notes.clear();
            self.day_total = 0;
            self.day_loading = false;
            cx.emit(LibraryEvent::ResultsChanged);
            cx.notify();
            return;
        };

        self.day_loading = true;
        let core = CoreHandle::get(cx);
        self.day_task = Some(cx.spawn(async move |this, cx| {
            let result = core.filter_notes_by_day(day).await;
            let _ = this.update(cx, |lib, cx| {
                if lib.day_generation != generation {
                    return;
                }
                lib.day_loading = false;
                match result {
                    Ok(day_notes) => {
                        lib.day_notes = day_notes.notes;
                        lib.day_total = day_notes.total;
                        cx.emit(LibraryEvent::ResultsChanged);
                    }
                    Err(err) => cx.emit(LibraryEvent::Error(err.to_string())),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub fn refresh_metadata(&mut self, cx: &mut Context<Self>) {
        let core = CoreHandle::get(cx);
        self.refresh_task = Some(cx.spawn(async move |this, cx| {
            let result = core.bootstrap_workspace().await;
            let _ = this.update(cx, |lib, cx| match result {
                Ok(data) => lib.apply_bootstrap(data, cx),
                Err(err) => cx.emit(LibraryEvent::Error(err.to_string())),
            });
        }));
    }

    pub fn rename_text_context(
        &mut self,
        text_context_id: String,
        next_label: String,
        cx: &mut Context<Self>,
    ) {
        let core = CoreHandle::get(cx);
        self.rename_task = Some(cx.spawn(async move |this, cx| {
            let result = core
                .rename_or_merge_text_context(text_context_id, next_label)
                .await;
            let _ = this.update(cx, |lib, cx| match result {
                Ok(merged) => {
                    lib.refresh_metadata(cx);
                    if merged {
                        cx.emit(LibraryEvent::ContextMerged);
                    } else {
                        cx.emit(LibraryEvent::ContextRenamed);
                    }
                }
                Err(err) => cx.emit(LibraryEvent::Error(err.to_string())),
            });
        }));
    }

    pub fn delete_text_context(&mut self, text_context_id: String, cx: &mut Context<Self>) {
        let core = CoreHandle::get(cx);
        self.rename_task = Some(cx.spawn(async move |this, cx| {
            let result = core.delete_text_context(text_context_id).await;
            let _ = this.update(cx, |lib, cx| match result {
                Ok(()) => {
                    lib.refresh_metadata(cx);
                    cx.emit(LibraryEvent::ContextDeleted);
                }
                Err(err) => cx.emit(LibraryEvent::Error(err.to_string())),
            });
        }));
    }

    pub fn refresh_failed_url_titles(&mut self, cx: &mut Context<Self>) {
        let core = CoreHandle::get(cx);
        cx.spawn(async move |this, cx| {
            let result = core.refresh_failed_url_titles().await;
            let _ = this.update(cx, |_lib, cx| match result {
                Ok(()) => cx.emit(LibraryEvent::UrlRefreshQueued),
                Err(err) => cx.emit(LibraryEvent::Error(err.to_string())),
            });
        })
        .detach();
    }

    pub fn refresh_all_url_titles(&mut self, cx: &mut Context<Self>) {
        let core = CoreHandle::get(cx);
        cx.spawn(async move |this, cx| {
            let result = core.refresh_all_url_titles().await;
            let _ = this.update(cx, |_lib, cx| match result {
                Ok(()) => cx.emit(LibraryEvent::UrlRefreshQueued),
                Err(err) => cx.emit(LibraryEvent::Error(err.to_string())),
            });
        })
        .detach();
    }

    pub fn apply_url_title_update(
        &mut self,
        url: String,
        display_label: Option<String>,
        status: String,
        cx: &mut Context<Self>,
    ) {
        self.url_labels.insert(
            url.clone(),
            UrlLabelLookup {
                url,
                display_label,
                status,
            },
        );
        cx.emit(LibraryEvent::ResultsChanged);
        cx.notify();
    }
}
