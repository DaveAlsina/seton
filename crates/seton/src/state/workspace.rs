use std::time::Duration;

use gpui::{AppContext, Context, Entity, Subscription, Task};
use seton_core::CoreEvent;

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
    Settings,
}

/// Root state coordinator that owns the four focused domain entities and wires
/// all cross-entity reactions so UI views remain purely presentational.
pub struct Workspace {
    pub draft: Entity<Draft>,
    pub library: Entity<Library>,
    pub selection: Entity<Selection>,
    pub graph: Entity<Graph>,
    pub active_pane: ActivePane,
    pub toast: Option<String>,
    toast_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl Workspace {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let draft = cx.new(|_| Draft::new());
        let library = cx.new(|_| Library::new());
        let selection = cx.new(|_| Selection::new());
        let graph = cx.new(|_| Graph::new());

        let mut subscriptions = Vec::new();

        subscriptions.push(cx.subscribe(&draft, |ws, _draft, event, cx| match event {
            DraftEvent::Saved { note, .. } => {
                let saved = note.clone();
                ws.library
                    .update(cx, |lib, cx| lib.upsert_saved_note(&saved, cx));
                ws.show_toast("Note saved", cx);
            }
            DraftEvent::Deleted(note_id) => {
                let note_id = note_id.clone();
                ws.library
                    .update(cx, |lib, cx| lib.remove_deleted_note(&note_id, cx));
                ws.selection
                    .update(cx, |sel, cx| sel.remove_note(&note_id, cx));
                ws.show_toast("Note deleted", cx);
            }
            DraftEvent::Opened(_) => {
                ws.active_pane = ActivePane::Editor;
                cx.notify();
            }
            DraftEvent::Cleared => {
                cx.notify();
            }
            DraftEvent::Warning(msg) | DraftEvent::Error(msg) => {
                ws.show_toast(msg.clone(), cx);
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
                ws.show_toast("Context tag renamed", cx);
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
                ws.library.update(cx, |lib, cx| lib.set_filter(labels, cx));
            }
        }));

        // Kick off initial bootstrap load from SQLite.
        library.update(cx, |lib, cx| lib.refresh_metadata(cx));

        Self {
            draft,
            library,
            selection,
            graph,
            active_pane: ActivePane::Editor,
            toast: None,
            toast_task: None,
            _subscriptions: subscriptions,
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
                self.library.update(cx, |lib, cx| {
                    lib.apply_url_title_update(url, display_label, status, cx);
                });
            }
        }
    }

    pub fn show_toast(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.toast = Some(message.into());
        self.toast_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(2000))
                .await;
            let _ = this.update(cx, |ws, cx| {
                ws.toast = None;
                cx.notify();
            });
        }));
        cx.notify();
    }
}
