use std::time::Duration;

use gpui::{AppContext, Context, Entity, Subscription, Task};
use seton_core::{CoreEvent, NoteDetail};

use crate::bridge::CoreHandle;
use crate::state::calendar::{Calendar, CalendarEvent};
use crate::state::capture::{CaptureEvent, QuickCapture};
use crate::state::draft::{Draft, DraftEvent};
use crate::state::graph::{Graph, GraphEvent};
use crate::state::library::{Library, LibraryEvent};
use crate::state::selection::{Selection, SelectionEvent};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ActivePane {
    #[default]
    Editor,
    Notes,
    Graph,
    Calendar,
    Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastAction {
    UndoRemoveContext,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Toast {
    pub message: String,
    pub action_label: Option<String>,
    pub action: Option<ToastAction>,
}

/// Root state coordinator that owns the focused domain entities and wires
/// all cross-entity reactions so UI views remain purely presentational.
pub struct Workspace {
    pub draft: Entity<Draft>,
    pub capture: Entity<QuickCapture>,
    pub library: Entity<Library>,
    pub selection: Entity<Selection>,
    pub graph: Entity<Graph>,
    pub calendar: Entity<Calendar>,
    pub active_pane: ActivePane,
    pub toast: Option<Toast>,
    toast_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl Workspace {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let draft = cx.new(|_| Draft::new());
        let capture = cx.new(QuickCapture::new);
        let library = cx.new(|_| Library::new());
        let selection = cx.new(|_| Selection::new());
        let graph = cx.new(|_| Graph::new());
        let today = CoreHandle::get(cx).today();
        let calendar = cx.new(|_| Calendar::new(today));

        let mut subscriptions = Vec::new();

        subscriptions.push(cx.subscribe(&draft, |ws, _draft, event, cx| match event {
            DraftEvent::Saved { note, .. } => {
                let saved = note.clone();
                ws.on_note_saved(&saved, true, cx);
            }
            DraftEvent::SynthesisSaved(note) => {
                let saved = note.clone();
                ws.on_note_saved(&saved, false, cx);
                ws.show_toast("Saved linked note", cx);
            }
            DraftEvent::Deleted(note_id) => {
                let note_id = note_id.clone();
                ws.library
                    .update(cx, |lib, cx| lib.remove_deleted_note(&note_id, cx));
                ws.selection
                    .update(cx, |sel, cx| sel.remove_note(&note_id, cx));
                ws.calendar.update(cx, |cal, cx| cal.refresh(cx));
                ws.show_toast("Note deleted", cx);
            }
            DraftEvent::Opened(_) => {
                ws.active_pane = ActivePane::Editor;
                cx.notify();
            }
            DraftEvent::Cleared | DraftEvent::ImagePickFinished => {
                cx.notify();
            }
            DraftEvent::ContextRemoved { label } => {
                ws.show_action_toast(
                    format!("Removed {label}"),
                    "Undo",
                    ToastAction::UndoRemoveContext,
                    cx,
                );
            }
            DraftEvent::Warning(msg) | DraftEvent::Error(msg) => {
                ws.show_toast(msg.clone(), cx);
            }
        }));

        subscriptions.push(cx.subscribe(&capture, |ws, _capture, event, cx| {
            if let CaptureEvent::Saved { note, .. } = event {
                let saved = note.clone();
                ws.on_note_saved(&saved, false, cx);
            }
        }));

        subscriptions.push(cx.subscribe(&library, |ws, lib, event, cx| match event {
            LibraryEvent::MetadataChanged => {
                let (known, rels) = {
                    let lib_ref = lib.read(cx);
                    (
                        lib_ref.known_text_contexts().to_vec(),
                        lib_ref.text_context_relationships().to_vec(),
                    )
                };
                ws.graph.update(cx, |g, cx| g.rebuild(&known, &rels, cx));
            }
            LibraryEvent::ResultsChanged => {}
            LibraryEvent::ContextRenamed => {
                ws.show_toast("Tag renamed", cx);
            }
            LibraryEvent::ContextMerged => {
                ws.show_toast("Tags merged", cx);
            }
            LibraryEvent::ContextDeleted => {
                ws.show_toast("Tag deleted", cx);
            }
            LibraryEvent::UrlRefreshQueued => {
                ws.show_toast("URL title refresh queued", cx);
            }
            LibraryEvent::Error(msg) => {
                ws.show_toast(msg.clone(), cx);
            }
        }));

        subscriptions.push(cx.subscribe(&selection, |ws, _sel, event, cx| match event {
            SelectionEvent::Exported(path) => {
                ws.show_toast(format!("Exported to {}", path.display()), cx);
            }
            SelectionEvent::Error(msg) => {
                ws.show_toast(msg.clone(), cx);
            }
            SelectionEvent::Changed => {}
        }));

        subscriptions.push(cx.subscribe(&graph, |ws, _graph, event, cx| {
            if let GraphEvent::FilterRequested(labels) = event {
                let labels = labels.clone();
                // Tag and day filters are exclusive: picking tags drops the day.
                if !labels.is_empty() {
                    ws.calendar.update(cx, |cal, cx| cal.select(None, cx));
                }
                ws.library.update(cx, |lib, cx| lib.set_filter(labels, cx));
            }
        }));

        subscriptions.push(cx.subscribe(&calendar, |ws, _cal, event, cx| match event {
            CalendarEvent::DaySelected(day) => {
                let day = *day;
                if day.is_some() && !ws.graph.read(cx).and_filter().is_empty() {
                    ws.graph.update(cx, |g, cx| g.clear_filter(cx));
                }
                ws.library.update(cx, |lib, cx| lib.set_day_filter(day, cx));
            }
            CalendarEvent::Error(msg) => ws.show_toast(msg.clone(), cx),
        }));

        // Kick off initial bootstrap load from SQLite.
        library.update(cx, |lib, cx| lib.refresh_metadata(cx));

        Self {
            draft,
            capture,
            library,
            selection,
            graph,
            calendar,
            active_pane: ActivePane::Editor,
            toast: None,
            toast_task: None,
            _subscriptions: subscriptions,
        }
    }

    fn on_note_saved(&mut self, saved: &NoteDetail, show_toast: bool, cx: &mut Context<Self>) {
        self.library
            .update(cx, |lib, cx| lib.upsert_saved_note(saved, cx));
        self.calendar.update(cx, |cal, cx| cal.refresh(cx));
        if show_toast {
            self.show_toast("Note saved", cx);
        }
    }

    pub fn set_active_pane(&mut self, pane: ActivePane, cx: &mut Context<Self>) {
        if self.active_pane != pane {
            self.active_pane = pane;
            cx.notify();
        }
    }

    pub fn handle_core_event(&mut self, event: CoreEvent, cx: &mut Context<Self>) {
        match event {
            CoreEvent::UrlTitleUpdated {
                url,
                display_label,
                status,
            } => {
                self.draft.update(cx, |draft, cx| {
                    draft.apply_url_title_update(&url, display_label.as_deref(), &status, cx);
                });
                let capture_draft = self.capture.read(cx).draft().clone();
                capture_draft.update(cx, |draft, cx| {
                    draft.apply_url_title_update(&url, display_label.as_deref(), &status, cx);
                });
                self.library.update(cx, |lib, cx| {
                    lib.apply_url_title_update(url, display_label, status, cx);
                });
            }
        }
    }

    pub fn show_toast(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.set_toast(
            Toast {
                message: message.into(),
                action_label: None,
                action: None,
            },
            Duration::from_millis(2000),
            cx,
        );
    }

    pub fn show_action_toast(
        &mut self,
        message: impl Into<String>,
        action_label: impl Into<String>,
        action: ToastAction,
        cx: &mut Context<Self>,
    ) {
        self.set_toast(
            Toast {
                message: message.into(),
                action_label: Some(action_label.into()),
                action: Some(action),
            },
            Duration::from_millis(4500),
            cx,
        );
    }

    pub fn trigger_toast_action(&mut self, cx: &mut Context<Self>) {
        let Some(action) = self.toast.as_ref().and_then(|t| t.action) else {
            return;
        };
        self.toast = None;
        self.toast_task = None;
        match action {
            ToastAction::UndoRemoveContext => {
                self.draft
                    .update(cx, |draft, cx| draft.undo_remove_context(cx));
            }
        }
        cx.notify();
    }

    fn set_toast(&mut self, toast: Toast, duration: Duration, cx: &mut Context<Self>) {
        self.toast = Some(toast);
        self.toast_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(duration).await;
            let _ = this.update(cx, |ws, cx| {
                ws.toast = None;
                cx.notify();
            });
        }));
        cx.notify();
    }
}
