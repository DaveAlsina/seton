use std::time::Duration;

use gpui::{AppContext, Context, Entity, EventEmitter, Subscription, Task};
use seton_core::logic::contexts::DraftCaptureContext;
use seton_core::{ActiveContext, ActiveContextKind, CapturePrefill, CaptureState, NoteDetail, PendingLink};

use crate::bridge::CoreHandle;
use crate::state::draft::{Draft, DraftEvent};

const AUTOSAVE_DEBOUNCE: Duration = Duration::from_millis(500);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum CaptureStatus {
    #[default]
    Idle,
    Warning(String),
    Error(String),
}

#[derive(Clone, Debug)]
pub enum CaptureEvent {
    Opened,
    Saved {
        note: NoteDetail,
        /// `true` when no newer edits arrived while saving, so the view should
        /// clear its input buffers.
        reset_editor: bool,
    },
    SaveFailed,
    DismissRequested {
        /// `true` when triggered by window blur rather than explicit Esc/save.
        from_blur: bool,
    },
    ImagePickStarted,
    ImagePickFinished,
}

/// Independent quick-capture controller owned by `Workspace`.
///
/// Owns its own `Draft` entity so summoning the floating bar never touches or
/// clobbers an unsaved note in the main editor, while still reusing `seton-core`
/// save/context/suggestion logic and keeping `Workspace` in sync on save.
pub struct QuickCapture {
    draft: Entity<Draft>,
    sticky: bool,
    sticky_labels: Vec<String>,
    status: CaptureStatus,
    picking_image: bool,
    /// Optional snapshot of the focused window/video/webpage/PDF/Zotero item
    /// captured when QuickCapture was summoned. Attached when the user pins it
    /// (`Alt+C` or click), or by `link_highlight` when it carries a passage.
    active_context: Option<ActiveContext>,
    /// Draft body when the overlay opened, to tell whether the user wrote
    /// anything about the current highlight.
    opened_body: String,
    autosave_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<CaptureEvent> for QuickCapture {}

impl QuickCapture {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let core = CoreHandle::get(cx);
        let persisted = CaptureState::load(core.paths());

        let draft = cx.new(|_| Draft::new());
        draft.update(cx, |draft, cx| {
            draft.set_sticky_contexts(persisted.sticky, cx);
            if !persisted.pending_body.is_empty() {
                draft.set_body(persisted.pending_body.clone(), cx);
            }
            for link in persisted.pending_links {
                draft.add_source_context(link.url, link.label, link.quote, cx);
            }
            if persisted.sticky {
                for label in &persisted.sticky_labels {
                    draft.add_text_context(label.clone(), cx);
                }
            }
        });

        let sub = cx.subscribe(&draft, |capture, draft, event, cx| match event {
            DraftEvent::Saved { note, reset_editor } => {
                let saved = note.clone();
                let reset = *reset_editor;
                if reset {
                    if capture.sticky {
                        let text_labels: Vec<String> = draft
                            .read(cx)
                            .contexts()
                            .iter()
                            .filter_map(|c| c.text_label().map(str::to_string))
                            .collect();
                        capture.sticky_labels = text_labels;
                        draft.update(cx, |d, cx| {
                            d.retain_contexts(
                                |c| matches!(c, DraftCaptureContext::Text { .. }),
                                cx,
                            );
                        });
                    } else {
                        capture.sticky_labels.clear();
                        draft.update(cx, |d, cx| {
                            d.retain_contexts(|_| false, cx);
                        });
                    }

                    capture.status = CaptureStatus::Idle;
                    capture.active_context = None;
                    capture.persist_state_with_body(String::new(), cx);
                    cx.emit(CaptureEvent::Saved {
                        note: saved,
                        reset_editor: true,
                    });
                    cx.emit(CaptureEvent::DismissRequested { from_blur: false });
                } else {
                    // User typed newer edits while the save was in flight:
                    // sync the saved note to Workspace, keep the overlay open
                    // with their new draft intact.
                    capture.status = CaptureStatus::Idle;
                    capture.persist_state(cx);
                    cx.emit(CaptureEvent::Saved {
                        note: saved,
                        reset_editor: false,
                    });
                }
                cx.notify();
            }
            DraftEvent::Warning(msg) => {
                capture.status = CaptureStatus::Warning(msg.clone());
                cx.notify();
            }
            DraftEvent::Error(msg) => {
                capture.status = CaptureStatus::Error(msg.clone());
                cx.emit(CaptureEvent::SaveFailed);
                cx.notify();
            }
            DraftEvent::ImagePickFinished => {
                if capture.picking_image {
                    capture.picking_image = false;
                    cx.emit(CaptureEvent::ImagePickFinished);
                    cx.notify();
                }
            }
            DraftEvent::ContextRemoved { .. }
            | DraftEvent::SynthesisSaved(_)
            | DraftEvent::Cleared
            | DraftEvent::Deleted(_)
            | DraftEvent::Opened(_) => {}
        });

        let obs = cx.observe(&draft, |capture, _draft, cx| {
            capture.schedule_autosave(cx);
        });

        Self {
            draft,
            sticky: persisted.sticky,
            sticky_labels: persisted.sticky_labels,
            status: CaptureStatus::Idle,
            picking_image: false,
            active_context: None,
            opened_body: String::new(),
            autosave_task: None,
            _subscriptions: vec![sub, obs],
        }
    }

    fn schedule_autosave(&mut self, cx: &mut Context<Self>) {
        let timer = cx.background_executor().timer(AUTOSAVE_DEBOUNCE);
        self.autosave_task = Some(cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |capture, cx| {
                capture.persist_state(cx);
            });
        }));
    }

    pub fn draft(&self) -> &Entity<Draft> {
        &self.draft
    }

    pub fn status(&self) -> &CaptureStatus {
        &self.status
    }

    pub fn is_sticky(&self) -> bool {
        self.sticky
    }

    /// Derived directly from `Draft::is_saving()` so it can never get stuck.
    pub fn is_saving(&self, cx: &gpui::App) -> bool {
        self.draft.read(cx).is_saving()
    }

    pub fn is_picking_image(&self) -> bool {
        self.picking_image
    }

    pub fn active_context(&self) -> Option<&ActiveContext> {
        self.active_context.as_ref()
    }

    /// Pins the detected active window/video/webpage/PDF/Zotero context into
    /// the current capture draft (as a clickable URL/deep-link if available,
    /// or as a clean text reference otherwise).
    pub fn pin_active_context(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(active) = self.active_context.take() else {
            return false;
        };
        let label = match &active.subtitle {
            Some(sub)
                if active.kind == ActiveContextKind::Video
                    || (active.kind == ActiveContextKind::Zotero && sub != "Zotero") =>
            {
                format!("{} ({sub})", active.title)
            }
            _ => active.title.clone(),
        };
        let attached = self.draft.update(cx, |draft, cx| {
            if let Some(url) = active.url.as_ref() {
                draft.add_source_context(url.clone(), Some(label), active.quote.clone(), cx)
            } else {
                draft.add_text_context(active.title.clone(), cx)
            }
        });
        cx.notify();
        attached
    }

    /// A highlighted passage belongs to the note unless dismissed. Plain
    /// windows stay a mere offer.
    fn link_highlight(&mut self, cx: &mut Context<Self>) {
        if self
            .active_context
            .as_ref()
            .is_some_and(|active| active.quote.is_some())
        {
            self.pin_active_context(cx);
        }
    }

    /// Links the highlight only if the user wrote something since the overlay
    /// opened, so peeking at an older draft never picks up a stray passage.
    fn link_highlight_if_edited(&mut self, cx: &mut Context<Self>) {
        let body = self.draft.read(cx).body().trim().to_string();
        if !body.is_empty() && body != self.opened_body.trim() {
            self.link_highlight(cx);
        }
    }

    /// Ends the overlay session when its window goes away, by any route.
    pub fn settle_session(&mut self, cx: &mut Context<Self>) {
        self.link_highlight_if_edited(cx);
        self.active_context = None;
    }

    pub fn begin_session(&mut self, cx: &mut Context<Self>) {
        self.settle_session(cx);
        self.opened_body = self.draft.read(cx).body().to_string();
    }

    pub fn dismiss_active_context(&mut self, cx: &mut Context<Self>) {
        if self.active_context.take().is_some() {
            cx.notify();
        }
    }

    pub fn set_picking_image(&mut self, active: bool, cx: &mut Context<Self>) {
        if self.picking_image != active {
            self.picking_image = active;
            if active {
                cx.emit(CaptureEvent::ImagePickStarted);
            }
            cx.notify();
        }
    }

    /// Prepares the capture session for opening/focusing, applying sticky tags
    /// (only when no contexts are currently attached) and any CLI/IPC prefill
    /// without clobbering an in-progress unsaved body.
    pub fn prepare_open(&mut self, prefill: Option<CapturePrefill>, cx: &mut Context<Self>) {
        self.status = CaptureStatus::Idle;

        if let Some(prefill) = prefill {
            if prefill.active_context.is_some() {
                // A second highlight joins the note in progress.
                self.link_highlight_if_edited(cx);
                self.active_context = prefill.active_context;
                self.opened_body = self.draft.read(cx).body().to_string();
            }
            if let Some(sticky) = prefill.sticky {
                self.sticky = sticky;
                self.draft
                    .update(cx, |draft, cx| draft.set_sticky_contexts(sticky, cx));
                if !sticky {
                    self.sticky_labels.clear();
                    self.draft.update(cx, |draft, cx| {
                        draft.retain_contexts(
                            |c| !matches!(c, DraftCaptureContext::Text { .. }),
                            cx,
                        );
                    });
                }
            }

            self.draft.update(cx, |draft, cx| {
                if self.sticky && draft.contexts().is_empty() {
                    for label in &self.sticky_labels {
                        draft.add_text_context(label.clone(), cx);
                    }
                }
                for tag in &prefill.tags {
                    draft.add_text_context(tag.clone(), cx);
                }
                for url in &prefill.urls {
                    draft.add_raw_context(url, cx);
                }
                if let Some(text) = prefill.text
                    && !text.is_empty()
                {
                    let existing = draft.body().to_string();
                    if existing.trim().is_empty() {
                        draft.set_body(text, cx);
                    } else {
                        draft.set_body(format!("{existing}\n{text}"), cx);
                    }
                }
            });

            if self.sticky {
                self.sync_sticky_labels_from_draft(cx);
            }
        } else if self.sticky && self.draft.read(cx).contexts().is_empty() {
            let labels = self.sticky_labels.clone();
            self.draft.update(cx, |draft, cx| {
                for label in labels {
                    draft.add_text_context(label, cx);
                }
            });
        }

        self.draft.update(cx, |draft, cx| {
            draft.refresh_clipboard_url(cx);
        });
        cx.emit(CaptureEvent::Opened);
        cx.notify();
    }

    /// Commits any pending context input, validates non-empty body, and saves
    /// via `seton-core`. On success, emits `CaptureEvent::Saved` and
    /// `CaptureEvent::DismissRequested`.
    pub fn save(&mut self, cx: &mut Context<Self>) {
        if self.is_saving(cx) {
            return;
        }

        // Commit any pending tag/URL typed into the context box before saving.
        self.draft.update(cx, |draft, cx| {
            let pending = draft.context_input_draft().trim().to_string();
            if !pending.is_empty() {
                draft.add_raw_context(&pending, cx);
            }
        });

        let body_empty = self.draft.read(cx).body().trim().is_empty();
        if body_empty {
            self.status = CaptureStatus::Warning("Write a note before saving".into());
            cx.notify();
            return;
        }

        self.link_highlight(cx);
        self.status = CaptureStatus::Idle;
        cx.notify();
        self.draft.update(cx, |draft, cx| draft.save(cx));
    }

    /// Dismisses the overlay while persisting sticky tags and any unsaved body.
    /// Always closes the overlay immediately — even while a save is in flight —
    /// so `Esc` can never leave an exclusive layer-shell window stuck on screen.
    /// `AppState::maybe_quit` keeps the process alive until any in-flight save
    /// completes.
    pub fn dismiss(&mut self, cx: &mut Context<Self>) {
        self.dismiss_inner(false, cx);
    }

    pub fn dismiss_from_blur(&mut self, cx: &mut Context<Self>) {
        self.dismiss_inner(true, cx);
    }

    fn dismiss_inner(&mut self, from_blur: bool, cx: &mut Context<Self>) {
        self.settle_session(cx);
        self.status = CaptureStatus::Idle;
        self.persist_state(cx);
        cx.emit(CaptureEvent::DismissRequested { from_blur });
        cx.notify();
    }

    pub fn toggle_sticky(&mut self, cx: &mut Context<Self>) {
        self.sticky = !self.sticky;
        let sticky = self.sticky;
        self.draft
            .update(cx, |draft, cx| draft.set_sticky_contexts(sticky, cx));
        if self.sticky {
            self.sync_sticky_labels_from_draft(cx);
        } else {
            self.sticky_labels.clear();
        }
        self.persist_state(cx);
        cx.notify();
    }

    pub fn clear_status(&mut self, cx: &mut Context<Self>) {
        if matches!(
            self.status,
            CaptureStatus::Warning(_) | CaptureStatus::Error(_)
        ) {
            self.status = CaptureStatus::Idle;
            cx.notify();
        }
    }

    pub fn persist_state(&mut self, cx: &mut Context<Self>) {
        if self.sticky {
            self.sync_sticky_labels_from_draft(cx);
        }
        let body = self.draft.read(cx).body().to_string();
        self.persist_state_with_body(body, cx);
    }

    fn sync_sticky_labels_from_draft(&mut self, cx: &gpui::App) {
        self.sticky_labels = self
            .draft
            .read(cx)
            .contexts()
            .iter()
            .filter_map(|c| c.text_label().map(str::to_string))
            .collect();
    }

    fn persist_state_with_body(&self, pending_body: String, cx: &gpui::App) {
        let state = CaptureState {
            sticky: self.sticky,
            sticky_labels: self.sticky_labels.clone(),
            pending_body,
            pending_links: self
                .draft
                .read(cx)
                .contexts()
                .iter()
                .filter_map(|context| match context {
                    DraftCaptureContext::Url {
                        url,
                        display_label,
                        quote,
                        ..
                    } => Some(PendingLink {
                        url: url.clone(),
                        label: display_label.clone(),
                        quote: quote.clone(),
                    }),
                    _ => None,
                })
                .collect(),
        };
        let paths = CoreHandle::get(cx).paths().clone();
        if let Err(err) = state.save(&paths) {
            log::warn!("failed to persist quick-capture state: {err}");
        }
    }
}
