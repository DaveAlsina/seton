//! The floating quick-capture card: an index card split by a hairline. On the
//! left, a single-stream writing slip (serif prose, `#tags` and links typed
//! inline, an on-demand tag composer, a quiet footer). On the right, a living
//! Mini-Margin that gathers what the prose implies: attached and inline tags,
//! ghost tags (local and Jev-inferred), links, the clipboard URL offer and
//! image stamps — the same paradigm as the editor's Living Margin.
//!
//! Designer surface: visual layout, typography, spacing, and `CAPTURE_SIZE`
//! live in `render()` and `crate::theme::SetonTheme`. Behavioral wiring
//! (`wire_root`, `body_slot`, `context_slot`, subscriptions, and action
//! handlers) is kept separate so restyling `render()` cannot break keybindings
//! or capture persistence.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, ClipboardItem, Context, Div, Entity, FocusHandle, Focusable,
    Image, ImageFormat, ImageSource, InteractiveElement, IntoElement, ObjectFit, ParentElement,
    Pixels, Render, ScrollHandle, SharedString, Size, Stateful, StatefulInteractiveElement, Styled,
    StyledImage, Subscription, Window, div, img, px, relative, size,
};
use gpui_component::input::{Input, InputEvent, InputState, TextareaState};
use seton_core::logic::contexts::{DraftCaptureContext, DraftImage};
use seton_core::logic::resonance::{GhostReason, GhostTag};
use seton_core::logic::suggestions::{CommitTarget, GhostCompletion, Suggestion, SuggestionKind};
use seton_core::{ActiveContext, ActiveContextKind};

use crate::actions::{
    AcceptSuggestion, AttachActiveContext, AttachClipboardUrl, AttachImage, CaptureDismiss,
    CaptureSave, CaptureToggleSticky, ComposerBackspace, FocusContextInput, NextSuggestion,
    PasteImage, PrevSuggestion, PromoteGhostTag, SuggestMarginalia,
};
use crate::shell::formatting::with_formatting;
use crate::shell::live::{LiveEditor, live_editor};
use crate::shell::widgets::{
    ChipAction, ChipLook, PopoverOptions, above, alt_key, chip_body, chip_button, context_chip,
    ghost_tag_pill, jev_status, kbd, meta, mod_key, quote_block, semantic_cue, shortcut,
    suggestion_popover, url_host,
};
use crate::state::capture::{CaptureEvent, CaptureStatus, QuickCapture};
use crate::state::workspace::Workspace;
use crate::theme::SetonTheme;

/// Default window dimensions for the floating quick-capture overlay.
pub const CAPTURE_SIZE: Size<Pixels> = size(px(720.0), px(244.0));

/// Most suggestion rows shown at once; the popover must fit above the
/// composer inside the 244px card.
const POPOVER_LIMIT: usize = 4;

/// Width of the Mini-Margin column and its inner side padding.
const MARGIN_W: f32 = 216.0;
const MARGIN_PAD: f32 = 14.0;

/// Ghost tags offered at once (`Alt+1..4`).
const GHOST_SLOTS: usize = 4;

pub struct CaptureView {
    workspace: Entity<Workspace>,
    capture: Entity<QuickCapture>,
    body_input: Entity<TextareaState>,
    body: Entity<LiveEditor>,
    context_input: Entity<InputState>,
    focus_handle: FocusHandle,
    needs_initial_focus: bool,
    /// Decoded clipboard images, keyed by their byte buffer's address.
    pasted_images: HashMap<usize, Arc<Image>>,
    /// The tag composer is hidden until summoned (`Ctrl+T` or the margin's `+`).
    composer_open: bool,
    margin_scroll: ScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for CaptureView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl CaptureView {
    pub fn new(workspace: Entity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let capture = workspace.read(cx).capture.clone();
        let draft = capture.read(cx).draft().clone();
        let library = workspace.read(cx).library.clone();
        let initial_body = draft.read(cx).body().to_string();

        let body_input = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx)
                .soft_wrap(true)
                .placeholder("Capture a thought…");
            if !initial_body.is_empty() {
                state.set_value(&initial_body, window, cx);
            }
            state
        });
        let body = live_editor(
            &body_input,
            px(17.0),
            relative(1.55),
            |t| t.raised,
            px(32.0),
            window,
            cx,
        );
        let context_input = cx.new(|cx| InputState::new(window, cx).placeholder("Tag or link…"));

        let mut subscriptions = Vec::new();
        subscriptions.push(cx.observe(&capture, |_, _, cx| cx.notify()));
        subscriptions.push(cx.observe(&draft, |_, _, cx| cx.notify()));
        subscriptions.push(cx.observe(&library, |_, _, cx| cx.notify()));

        subscriptions.push(cx.subscribe_in(
            &body_input,
            window,
            |view, input, event, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = input.read(cx).value().to_string();
                    let draft = view.capture.read(cx).draft().clone();
                    draft.update(cx, |d, cx| d.set_body(value, cx));
                    view.capture.update(cx, |c, cx| c.clear_status(cx));
                }
            },
        ));

        subscriptions.push(cx.subscribe_in(
            &context_input,
            window,
            |view, input, event, window, cx| match event {
                InputEvent::Change => {
                    let value = input.read(cx).value().to_string();
                    let draft = view.capture.read(cx).draft().clone();
                    draft.update(cx, |d, cx| d.set_context_input_draft(value, cx));
                }
                InputEvent::PressEnter { .. } => {
                    view.commit_context_input(false, window, cx);
                }
                _ => {}
            },
        ));

        subscriptions.push(cx.subscribe_in(
            &capture,
            window,
            |view, capture, event, window, cx| match event {
                CaptureEvent::Opened => {
                    let draft = capture.read(cx).draft().clone();
                    let body = draft.read(cx).body().to_string();
                    if view.body_input.read(cx).value().as_ref() != body.as_str() {
                        view.body_input
                            .update(cx, |i, cx| i.set_value(&body, window, cx));
                    }
                    view.context_input
                        .update(cx, |i, cx| i.set_value("", window, cx));
                    draft.update(cx, |d, cx| d.set_context_input_draft("", cx));
                    view.composer_open = false;
                    view.focus_body(window, cx);
                }
                CaptureEvent::Saved { reset_editor, .. } => {
                    if *reset_editor {
                        view.body_input
                            .update(cx, |i, cx| i.set_value("", window, cx));
                        view.context_input
                            .update(cx, |i, cx| i.set_value("", window, cx));
                    }
                }
                CaptureEvent::DismissRequested => {
                    // Each CaptureView closes its own window directly so closing
                    // never depends solely on AppState's global handle.
                    window.remove_window();
                }
                CaptureEvent::SaveFailed
                | CaptureEvent::ImagePickStarted
                | CaptureEvent::ImagePickFinished => {}
            },
        ));

        // If focus ever drops to nothing inside an active capture window (e.g.,
        // after clicking a non-focusable margin element), restore it to the body
        // so `QuickCapture` keybindings (especially `Esc`) always remain active.
        subscriptions.push(cx.on_focus_lost(window, |view, window, cx| {
            if window.is_window_active() && !view.capture.read(cx).is_picking_image() {
                view.focus_body(window, cx);
            }
        }));

        // When capture regains focus after the user interacted with another
        // window, keep it open, ensure an input is focused, and refresh the
        // clipboard URL offer in case they copied a link while away.
        subscriptions.push(cx.observe_window_activation(window, |view, window, cx| {
            if window.is_window_active() {
                let body_focused = view.body_input.read(cx).focus_handle(cx).is_focused(window);
                let context_focused = view
                    .context_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window);
                if !body_focused && !context_focused {
                    view.focus_body(window, cx);
                }
                let draft = view.capture.read(cx).draft().clone();
                draft.update(cx, |d, cx| d.refresh_clipboard_url(cx));
            }
        }));

        Self {
            workspace,
            capture,
            body_input,
            body,
            context_input,
            focus_handle: cx.focus_handle(),
            needs_initial_focus: true,
            pasted_images: HashMap::new(),
            composer_open: false,
            margin_scroll: ScrollHandle::new(),
            _subscriptions: subscriptions,
        }
    }

    pub fn focus_body(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.body_input.read(cx).focus_handle(cx).focus(window, cx);
    }

    /// Attaches the required `QuickCapture` key context, focus handle, and
    /// action handlers to the root element. Keep this call in `render()`.
    fn wire_root(&self, root: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        root.key_context("QuickCapture")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_save))
            .on_action(cx.listener(Self::on_dismiss))
            .on_action(cx.listener(Self::on_toggle_sticky))
            .on_action(cx.listener(Self::on_focus_context))
            .on_action(cx.listener(Self::on_paste_image))
            .on_action(cx.listener(Self::on_attach_image))
            .on_action(cx.listener(Self::on_attach_clipboard_url))
            .on_action(cx.listener(Self::on_accept_suggestion))
            .on_action(cx.listener(Self::on_next_suggestion))
            .on_action(cx.listener(Self::on_prev_suggestion))
            .on_action(cx.listener(Self::on_composer_backspace))
            .on_action(cx.listener(Self::on_promote_ghost_tag))
            .on_action(cx.listener(Self::on_suggest_marginalia))
            .on_action(cx.listener(Self::on_attach_active_context))
    }

    fn on_attach_active_context(
        &mut self,
        _: &AttachActiveContext,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pinned = self.capture.update(cx, |c, cx| c.pin_active_context(cx));
        if !pinned {
            cx.propagate();
        }
    }

    fn request_capture_suggestions(&self, cx: &mut Context<Self>) {
        let (known, rels) = {
            let lib = self.workspace.read(cx).library.read(cx);
            (
                lib.known_text_contexts().to_vec(),
                lib.text_context_relationships().to_vec(),
            )
        };
        let draft = self.capture.read(cx).draft().clone();
        draft.update(cx, |d, cx| d.request_suggestions(known, rels, false, cx));
    }

    fn on_suggest_marginalia(
        &mut self,
        _: &SuggestMarginalia,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.request_capture_suggestions(cx);
    }

    fn promote_ghost_slot(&mut self, slot: usize, cx: &mut Context<Self>) {
        let draft = self.capture.read(cx).draft().clone();
        draft.update(cx, |d, cx| d.promote_ghost_slot(slot, cx));
    }

    fn on_promote_ghost_tag(
        &mut self,
        action: &PromoteGhostTag,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if action.slot == 0 {
            return;
        }
        let slot = (action.slot - 1) as usize;
        let len = self.capture.read(cx).draft().read(cx).ghost_tags().len();
        if slot < len {
            self.promote_ghost_slot(slot, cx);
        } else {
            cx.propagate();
        }
    }

    /// Required key-context wrapper for the body input (`CaptureBody`).
    fn body_slot(&self) -> Div {
        with_formatting(div().key_context("CaptureBody"), &self.body)
    }

    /// Required key-context wrapper for the tag/URL composer (`CaptureContextInput`).
    fn context_slot(&self) -> Div {
        div().key_context("CaptureContextInput")
    }

    fn suggestion_belt(&self, cx: &App) -> Vec<Suggestion> {
        let lib = self.workspace.read(cx).library.read(cx);
        let draft = self.capture.read(cx).draft().read(cx);
        let clip_url = draft.clipboard_url(cx);
        draft.suggestions(
            lib.known_text_contexts(),
            lib.text_context_relationships(),
            clip_url.as_deref(),
        )
    }

    pub(crate) fn ghost_completion(&self, cx: &App) -> Option<GhostCompletion> {
        let lib = self.workspace.read(cx).library.read(cx);
        let draft = self.capture.read(cx).draft().read(cx);
        let clip_url = draft.clipboard_url(cx);
        draft.ghost_completion(
            lib.known_text_contexts(),
            lib.text_context_relationships(),
            clip_url.as_deref(),
        )
    }

    pub(crate) fn open_url(&mut self, url: &str, cx: &mut Context<Self>) {
        cx.open_url(url);
    }

    pub(crate) fn copy_url(&mut self, url: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(url.to_string()));
    }

    fn commit_suggestion(
        &mut self,
        suggestion: &Suggestion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let draft = self.capture.read(cx).draft().clone();
        match suggestion.kind {
            SuggestionKind::ClipboardUrl => {
                draft.update(cx, |d, cx| d.add_url_context(suggestion.label.clone(), cx));
            }
            SuggestionKind::Existing | SuggestionKind::Create => {
                draft.update(cx, |d, cx| d.add_text_context(suggestion.label.clone(), cx));
            }
        }
        self.context_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        // A click on a suggestion row may steal focus; keep composing.
        self.context_input
            .read(cx)
            .focus_handle(cx)
            .focus(window, cx);
    }

    fn commit_context_input(
        &mut self,
        accept_suggestion: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let target = {
            let lib = self.workspace.read(cx).library.read(cx);
            let draft = self.capture.read(cx).draft().read(cx);
            let clip_url = draft.clipboard_url(cx);
            draft.resolve_composer_commit(
                lib.known_text_contexts(),
                lib.text_context_relationships(),
                clip_url.as_deref(),
                accept_suggestion,
            )
        };

        let Some(target) = target else {
            return false;
        };

        let draft = self.capture.read(cx).draft().clone();
        match target {
            CommitTarget::Url(url) => {
                draft.update(cx, |d, cx| d.add_url_context(url, cx));
            }
            CommitTarget::Tag(label) => {
                draft.update(cx, |d, cx| d.add_text_context(label, cx));
            }
        }
        self.context_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        true
    }

    fn on_save(&mut self, _: &CaptureSave, window: &mut Window, cx: &mut Context<Self>) {
        // The change event of a last tidy-up would arrive after the save.
        self.body.update(cx, |e, cx| e.finish(window, cx));
        let body = self.body_input.read(cx).value().to_string();
        let draft = self.capture.read(cx).draft().clone();
        if draft.read(cx).body() != body {
            draft.update(cx, |d, cx| d.set_body(body, cx));
        }
        if !self.context_input.read(cx).value().trim().is_empty() {
            self.commit_context_input(false, window, cx);
        }
        self.capture.update(cx, |c, cx| c.save(cx));
    }

    fn on_dismiss(&mut self, _: &CaptureDismiss, window: &mut Window, cx: &mut Context<Self>) {
        let context_focused = self
            .context_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        // Esc in the composer clears and folds it away, back to the prose.
        if context_focused || self.composer_open {
            self.close_composer(window, cx);
            return;
        }
        self.capture.update(cx, |c, cx| c.dismiss(cx));
    }

    fn on_toggle_sticky(
        &mut self,
        _: &CaptureToggleSticky,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.capture.update(cx, |c, cx| c.toggle_sticky(cx));
    }

    fn on_focus_context(
        &mut self,
        _: &FocusContextInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_composer(window, cx);
    }

    fn open_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.composer_open = true;
        self.context_input
            .read(cx)
            .focus_handle(cx)
            .focus(window, cx);
        cx.notify();
    }

    fn close_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.context_input.read(cx).value().is_empty() {
            self.context_input
                .update(cx, |i, cx| i.set_value("", window, cx));
        }
        let draft = self.capture.read(cx).draft().clone();
        draft.update(cx, |d, cx| d.set_context_input_draft("", cx));
        self.composer_open = false;
        self.focus_body(window, cx);
        cx.notify();
    }

    fn attach_clipboard_url(&mut self, cx: &mut Context<Self>) -> bool {
        let draft = self.capture.read(cx).draft().clone();
        draft.update(cx, |d, cx| d.paste_clipboard_url(cx))
    }

    fn pin_prose_url(&mut self, url: String, cx: &mut Context<Self>) {
        let draft = self.capture.read(cx).draft().clone();
        draft.update(cx, |d, cx| d.add_url_context(url, cx));
    }

    fn remove_context(&mut self, ix: usize, cx: &mut Context<Self>) {
        let draft = self.capture.read(cx).draft().clone();
        draft.update(cx, |d, cx| d.remove_context(ix, cx));
    }

    fn on_paste_image(&mut self, _: &PasteImage, window: &mut Window, cx: &mut Context<Self>) {
        let draft = self.capture.read(cx).draft().clone();
        let pasted = draft.update(cx, |d, cx| d.paste_clipboard_image(cx));
        if pasted {
            return;
        }

        let context_focused = self
            .context_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        if context_focused {
            let pasted_url = draft.update(cx, |d, cx| d.paste_clipboard_url(cx));
            if pasted_url {
                self.context_input
                    .update(cx, |i, cx| i.set_value("", window, cx));
                return;
            }
        }

        cx.propagate();
    }

    fn on_attach_image(&mut self, _: &AttachImage, _window: &mut Window, cx: &mut Context<Self>) {
        self.capture
            .update(cx, |c, cx| c.set_picking_image(true, cx));
        let draft = self.capture.read(cx).draft().clone();
        draft.update(cx, |d, cx| d.pick_image_file(cx));
    }

    fn on_attach_clipboard_url(
        &mut self,
        _: &AttachClipboardUrl,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.attach_clipboard_url(cx) {
            cx.propagate();
        }
    }

    fn on_accept_suggestion(
        &mut self,
        _: &AcceptSuggestion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.commit_context_input(true, window, cx) {
            cx.propagate();
        }
    }

    fn on_next_suggestion(
        &mut self,
        _: &NextSuggestion,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let len = self.suggestion_belt(cx).len();
        if len == 0 {
            cx.propagate();
            return;
        }
        let draft = self.capture.read(cx).draft().clone();
        draft.update(cx, |d, cx| d.next_suggestion(len, cx));
    }

    fn on_prev_suggestion(
        &mut self,
        _: &PrevSuggestion,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let len = self.suggestion_belt(cx).len();
        if len == 0 {
            cx.propagate();
            return;
        }
        let draft = self.capture.read(cx).draft().clone();
        draft.update(cx, |d, cx| d.prev_suggestion(len, cx));
    }

    fn on_composer_backspace(
        &mut self,
        _: &ComposerBackspace,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.context_input.read(cx).value().is_empty() {
            cx.propagate();
            return;
        }
        let draft = self.capture.read(cx).draft().clone();
        let handled = draft.update(cx, |d, cx| d.handle_empty_backspace(cx));
        if !handled {
            cx.propagate();
        }
    }
}

// ── presentation ────────────────────────────────────────────────────────────

/// Everything the Mini-Margin shows, read out of the draft before rendering so
/// the margin's listeners can borrow the view freely.
struct SlipModel {
    contexts: Vec<DraftCaptureContext>,
    inline_tags: Vec<String>,
    ghosts: Vec<GhostTag>,
    prose_urls: Vec<String>,
    clip_url: Option<String>,
    active_context: Option<ActiveContext>,
    sticky: bool,
    armed_last: bool,
    /// `Some(thinking)` when Jev is configured; `None` hides its status.
    jev: Option<bool>,
}

/// Key-cap followed by a muted verb: `[Ctrl+T] tag`.
fn hint(t: &SetonTheme, keys: impl Into<SharedString>, verb: &'static str) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(5.0))
        .child(kbd(t, keys))
        .child(meta(t).text_color(t.muted).child(verb))
}

fn attach_keys() -> &'static str {
    if cfg!(target_os = "macos") {
        "⌘⇧I"
    } else {
        "Ctrl+Shift+I"
    }
}

fn clip_keys() -> &'static str {
    if cfg!(target_os = "macos") {
        "⌥L"
    } else {
        "Alt L"
    }
}

fn ghost_keys() -> &'static str {
    if cfg!(target_os = "macos") {
        "⌥1–4"
    } else {
        "Alt 1–4"
    }
}

/// A margin group caption: a small serif title and a faint count.
fn caption(t: &SetonTheme, title: &'static str, count: Option<usize>) -> Div {
    div()
        .flex()
        .items_baseline()
        .gap(px(6.0))
        .child(
            div()
                .font_family(t.prose_font.clone())
                .italic()
                .text_size(px(12.5))
                .text_color(t.muted)
                .child(title),
        )
        .when_some(count, |el, n| {
            el.child(meta(t).text_color(t.faint).child(n.to_string()))
        })
}

impl CaptureView {
    fn pasted_image(&mut self, bytes: &Arc<[u8]>, mime: &str) -> Option<Arc<Image>> {
        let key = Arc::as_ptr(bytes) as *const u8 as usize;
        if let Some(image) = self.pasted_images.get(&key) {
            return Some(image.clone());
        }
        let format = ImageFormat::from_mime_type(mime)?;
        let image = Arc::new(Image::from_bytes(format, bytes.to_vec()));
        self.pasted_images.insert(key, image.clone());
        Some(image)
    }

    fn prune_pasted_images(&mut self, contexts: &[DraftCaptureContext]) {
        if self.pasted_images.is_empty() {
            return;
        }
        let live: Vec<usize> = contexts
            .iter()
            .filter_map(|c| match c {
                DraftCaptureContext::Image(DraftImage::Pasted { bytes, .. }) => {
                    Some(Arc::as_ptr(bytes) as *const u8 as usize)
                }
                _ => None,
            })
            .collect();
        self.pasted_images.retain(|key, _| live.contains(key));
    }

    /// An attached tag: a solid pill whose `×` surfaces on hover (or stays
    /// lit while the pill is armed by Backspace).
    fn render_tag_pill(
        &self,
        t: &SetonTheme,
        ix: usize,
        label: &str,
        look: ChipLook,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let group = SharedString::from(format!("slip-tag-{ix}"));
        context_chip(t, ("slip-tag", ix), group.clone(), look)
            .max_w(px(MARGIN_W - 2.0 * MARGIN_PAD))
            .child(
                chip_body(t, ("slip-tag-body", ix), false)
                    .pr(px(4.0))
                    .child(div().text_color(t.accent).child("#"))
                    .child(div().min_w_0().truncate().child(label.to_string())),
            )
            .child(
                chip_button(t, ("slip-tag-x", ix), group.clone(), ChipAction::Remove)
                    .ml(px(0.0))
                    .when(!look.armed, |el| {
                        el.opacity(0.0).group_hover(group, |s| s.opacity(1.0))
                    })
                    .on_click(cx.listener(move |view, _, _, cx| {
                        cx.stop_propagation();
                        view.remove_context(ix, cx);
                    })),
            )
            .into_any_element()
    }

    /// A `#tag` written in the prose: no frame, ink over a dashed rule, and a
    /// pilcrow to say where it came from.
    fn render_inline_tag(t: &SetonTheme, label: &str) -> AnyElement {
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(1.0))
            .h(px(24.0))
            .px(px(2.0))
            .text_size(t.small_size)
            .text_color(t.ink_soft)
            .child(
                div()
                    .flex()
                    .items_center()
                    .border_b_1()
                    .border_dashed()
                    .border_color(t.muted)
                    .child(div().text_color(t.accent).opacity(0.7).child("#"))
                    .child(div().max_w(px(150.0)).truncate().child(label.to_string())),
            )
            .child(
                div()
                    .font_family(t.prose_font.clone())
                    .text_size(px(10.0))
                    .text_color(t.faint)
                    .mb(px(6.0))
                    .child("¶"),
            )
            .into_any_element()
    }

    /// One inferred tag, one keystroke away: `[Alt 1] #ghost ✦ 92%`.
    fn render_ghost_row(
        &self,
        t: &SetonTheme,
        ix: usize,
        ghost: &GhostTag,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let semantic = match ghost.reason {
            GhostReason::Semantic(pct) => Some(pct),
            _ => None,
        };
        div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .h(px(24.0))
            .min_w_0()
            .child(
                kbd(t, alt_key(ix + 1))
                    .flex_none()
                    .text_color(t.faint)
                    .border_color(t.hairline),
            )
            .child(
                ghost_tag_pill(t, ("slip-ghost", ix), &ghost.label, ghost.strength)
                    .max_w(px(112.0))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.promote_ghost_slot(ix, cx);
                    })),
            )
            .when_some(semantic, |el, pct| el.child(semantic_cue(t, pct)))
            .into_any_element()
    }

    /// An attached link as a compact one-line card: click to open; copy and
    /// remove surface on hover.
    fn render_link_card(
        &self,
        t: &SetonTheme,
        ix: usize,
        url: &str,
        display_label: Option<&str>,
        status: Option<&str>,
        quote: Option<&str>,
        armed: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let host = url_host(url);
        let title = display_label
            .filter(|l| !l.trim().is_empty())
            .map(str::to_string);
        let pending = title.is_none() && matches!(status, None | Some("pending"));
        let group = SharedString::from(format!("slip-link-{ix}"));
        let (open, copy) = (url.to_string(), url.to_string());
        let (rule, bg) = (t.rule, t.bg);
        div()
            .id(("slip-link", ix))
            .group(group.clone())
            .flex()
            .items_center()
            .gap(px(6.0))
            .map(|el| match quote {
                Some(_) => el.py(px(5.0)),
                None => el.h(px(36.0)),
            })
            .pl(px(9.0))
            .pr(px(2.0))
            .rounded(t.radius_sm)
            .border_1()
            .border_color(if armed { t.danger } else { t.hairline })
            .bg(if armed { t.danger_soft } else { t.raised })
            .cursor_pointer()
            .hover(move |s| s.border_color(rule).bg(bg))
            .on_click(cx.listener(move |view, _, _, cx| view.open_url(&open, cx)))
            .child(div().flex_none().text_color(t.accent).child("↗"))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_size(t.small_size)
                            .text_color(t.fg)
                            .truncate()
                            .child(title.clone().unwrap_or_else(|| host.clone())),
                    )
                    .child(
                        meta(t)
                            .text_size(px(10.0))
                            .text_color(t.faint)
                            .truncate()
                            .child(if pending {
                                format!("{host} · fetching…")
                            } else {
                                host
                            }),
                    )
                    .when_some(quote, |el, quote| el.child(quote_block(t, quote, 3))),
            )
            .child(
                chip_button(t, ("slip-link-copy", ix), group.clone(), ChipAction::Copy)
                    .mx(px(0.0))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        cx.stop_propagation();
                        view.copy_url(&copy, cx);
                    })),
            )
            .child(
                chip_button(t, ("slip-link-x", ix), group.clone(), ChipAction::Remove)
                    .mx(px(0.0))
                    .when(!armed, |el| {
                        el.opacity(0.0).group_hover(group, |s| s.opacity(1.0))
                    })
                    .on_click(cx.listener(move |view, _, _, cx| {
                        cx.stop_propagation();
                        view.remove_context(ix, cx);
                    })),
            )
            .into_any_element()
    }

    /// A link written in the prose: dashed and faint, one click to pin.
    fn render_prose_url(
        &self,
        t: &SetonTheme,
        ix: usize,
        url: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (open, pin) = (url.to_string(), url.to_string());
        let (rule, fg, hover) = (t.rule, t.fg, t.hover);
        div()
            .id(("slip-prose-url", ix))
            .flex()
            .items_center()
            .gap(px(6.0))
            .h(px(28.0))
            .pl(px(9.0))
            .pr(px(4.0))
            .rounded(t.radius_sm)
            .border_1()
            .border_dashed()
            .border_color(t.rule)
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .on_click(cx.listener(move |view, _, _, cx| view.open_url(&open, cx)))
            .child(div().flex_none().text_color(t.faint).child("¶"))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .italic()
                    .text_size(t.small_size)
                    .text_color(t.ink_soft)
                    .child(url_host(url)),
            )
            .child(
                div()
                    .id(("slip-prose-url-pin", ix))
                    .flex_none()
                    .flex()
                    .items_center()
                    .h(px(18.0))
                    .px(px(6.0))
                    .rounded(px(999.0))
                    .border_1()
                    .border_color(t.hairline)
                    .font_family(t.mono_font.clone())
                    .text_size(px(10.0))
                    .text_color(t.muted)
                    .hover(move |s| s.text_color(fg).border_color(rule))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        cx.stop_propagation();
                        view.pin_prose_url(pin.clone(), cx);
                    }))
                    .child("pin"),
            )
            .into_any_element()
    }

    /// The URL sitting on the clipboard, offered quietly: click or `Alt+L`.
    fn render_clip_offer(&self, t: &SetonTheme, url: &str, cx: &mut Context<Self>) -> AnyElement {
        let (accent, fg, accent_soft) = (t.accent, t.fg, t.accent_soft);
        div()
            .id("slip-clip-offer")
            .flex()
            .items_center()
            .gap(px(6.0))
            .h(px(28.0))
            .pl(px(9.0))
            .pr(px(5.0))
            .rounded(t.radius_sm)
            .border_1()
            .border_dashed()
            .border_color(t.rule)
            .text_color(t.muted)
            .cursor_pointer()
            .hover(move |s| s.border_color(accent).bg(accent_soft).text_color(fg))
            .on_click(cx.listener(|view, _, _, cx| {
                view.attach_clipboard_url(cx);
            }))
            .child(
                div()
                    .flex_none()
                    .text_color(t.accent)
                    .opacity(0.8)
                    .child("↗"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(t.small_size)
                    .child(url_host(url)),
            )
            .child(kbd(t, clip_keys()).flex_none().text_color(t.faint))
            .into_any_element()
    }

    /// An attached image as a small plate with a hover `×`.
    fn render_stamp(
        &mut self,
        t: &SetonTheme,
        ix: usize,
        image: &DraftImage,
        armed: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let source: Option<ImageSource> = match image {
            DraftImage::Pasted {
                bytes, mime_type, ..
            } => self.pasted_image(bytes, mime_type).map(Into::into),
            other => other.preview_path().map(|p| PathBuf::from(p).into()),
        };
        let group = SharedString::from(format!("slip-stamp-{ix}"));
        div()
            .id(("slip-stamp", ix))
            .group(group.clone())
            .relative()
            .flex_none()
            .size(px(42.0))
            .rounded(px(3.0))
            .overflow_hidden()
            .bg(t.raised)
            .border_1()
            .border_color(if armed { t.danger } else { t.hairline })
            .when_some(source, |el, src| {
                el.child(
                    img(src)
                        .size_full()
                        .object_fit(ObjectFit::Cover)
                        .with_fallback(|| div().into_any_element()),
                )
            })
            .child(
                div()
                    .absolute()
                    .top(px(1.0))
                    .right(px(1.0))
                    .rounded(px(999.0))
                    .bg(t.raised)
                    .when(!armed, |el| {
                        el.opacity(0.0)
                            .group_hover(group.clone(), |s| s.opacity(1.0))
                    })
                    .child(
                        chip_button(t, ("slip-stamp-x", ix), group, ChipAction::Remove)
                            .size(px(16.0))
                            .mx(px(0.0))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                cx.stop_propagation();
                                view.remove_context(ix, cx);
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_popover(
        &self,
        t: &SetonTheme,
        belt: Vec<Suggestion>,
        active: Option<usize>,
        ghost: Option<&GhostCompletion>,
        cx: &mut Context<Self>,
    ) -> Div {
        let tab_ix = ghost
            .and_then(|g| belt.iter().position(|s| s.label == g.full_label))
            .or(Some(0));
        above(suggestion_popover(
            t,
            &belt,
            active,
            PopoverOptions {
                limit: POPOVER_LIMIT,
                compact: true,
                tab_ix,
                has_typed: false,
            },
            |ix, row| {
                let suggestion = belt[ix].clone();
                row.on_click(cx.listener(move |view, _, window, cx| {
                    view.commit_suggestion(&suggestion, window, cx);
                }))
            },
        ))
    }

    fn render_status(
        &self,
        t: &SetonTheme,
        saving: bool,
        status: CaptureStatus,
        composing: bool,
        m: &SlipModel,
    ) -> Div {
        let row = div()
            .flex()
            .items_center()
            .gap(px(7.0))
            .min_w_0()
            .overflow_hidden();
        if saving {
            return row
                .child(div().size(px(6.0)).rounded(px(999.0)).bg(t.accent))
                .child(meta(t).text_color(t.ink_soft).child("Saving…"));
        }
        match status {
            // Warnings read like a highlighter stroke across the margin.
            CaptureStatus::Warning(msg) => row.child(
                meta(t)
                    .px(px(6.0))
                    .py(px(1.0))
                    .rounded(px(2.0))
                    .bg(t.mark)
                    .text_color(t.mark_fg)
                    .truncate()
                    .child(msg),
            ),
            CaptureStatus::Error(msg) => row
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(px(14.0))
                        .rounded(px(999.0))
                        .bg(t.danger)
                        .text_color(t.accent_fg)
                        .text_size(px(10.0))
                        .child("!"),
                )
                .child(meta(t).text_color(t.danger).truncate().child(msg)),
            CaptureStatus::Idle if composing => row
                .gap(px(14.0))
                .child(hint(t, "↵", "add"))
                .child(hint(t, "Tab", "accept"))
                .child(hint(t, "↑↓", "choose"))
                .child(hint(t, "Esc", "back to prose")),
            CaptureStatus::Idle => {
                // Contextual: only offer the keys that would do something now.
                let mut hints = vec![hint(t, "#word", "tag inline")];
                if !m.ghosts.is_empty() {
                    hints.push(hint(t, ghost_keys(), "keep"));
                }
                if m.active_context.as_ref().is_some_and(|a| a.quote.is_none()) {
                    hints.push(hint(
                        t,
                        if cfg!(target_os = "macos") {
                            "⌥C"
                        } else {
                            "Alt C"
                        },
                        "pin source",
                    ));
                }
                if m.clip_url.is_some() {
                    hints.push(hint(t, clip_keys(), "link"));
                }
                hints.push(hint(t, attach_keys(), "image"));
                hints.push(hint(t, "Esc", "close"));
                row.gap(px(14.0)).children(hints.into_iter().take(4))
            }
        }
    }

    /// The tag composer, summoned on demand: `+`, the input with its inline
    /// ghost completion, and the suggestion list floating above the prose.
    fn render_composer(
        &self,
        t: &SetonTheme,
        belt: Vec<Suggestion>,
        active: Option<usize>,
        ghost: Option<GhostCompletion>,
        cx: &mut Context<Self>,
    ) -> Div {
        let ghost_hint = ghost.as_ref().map(|g| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.0))
                .child(div().text_color(t.faint).child(g.suffix.clone()))
                .child(kbd(t, "Tab"))
        });
        let popover =
            (!belt.is_empty()).then(|| self.render_popover(t, belt, active, ghost.as_ref(), cx));
        self.context_slot()
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.0))
            .h(px(36.0))
            .mx(px(20.0))
            .border_t_1()
            .border_color(t.hairline)
            .child(div().flex_none().text_color(t.accent).child("+"))
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&self.context_input)
                        .appearance(false)
                        .when_some(ghost_hint, |el, hint| el.suffix(hint))
                        .text_size(t.small_size)
                        .px_0(),
                ),
            )
            .child(kbd(t, "Esc").flex_none().text_color(t.faint))
            .children(popover)
    }

    /// Dashed card for the detected active window/video/webpage/PDF/Zotero source.
    /// Click or press `Alt+C` to pin it onto the note; hover `×` to dismiss.
    /// A highlighted passage is linked on save already, so it reads as attached.
    fn render_active_context_offer(
        &self,
        t: &SetonTheme,
        active: &ActiveContext,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let glyph = match active.kind {
            ActiveContextKind::Video => "▶",
            ActiveContextKind::Webpage => "↗",
            ActiveContextKind::Document => "¶",
            ActiveContextKind::Zotero => "§",
            ActiveContextKind::Window => "□",
        };
        let keycap = if cfg!(target_os = "macos") {
            "⌥C"
        } else {
            "Alt C"
        };
        let (hover, rule, fg, danger) = (t.hover, t.rule, t.fg, t.danger);
        let group = SharedString::from("slip-active-ctx");
        let linked = active.quote.is_some();

        div()
            .id("slip-active-context")
            .group(group.clone())
            .flex()
            .flex_col()
            .gap(px(3.0))
            .px(px(8.0))
            .py(px(6.0))
            .rounded(t.radius)
            .border_1()
            .border_color(t.hairline)
            .map(|el| {
                if linked {
                    el.bg(t.raised)
                } else {
                    el.border_dashed()
                }
            })
            .cursor_pointer()
            .hover(move |s| s.bg(hover).border_color(rule))
            .on_click(cx.listener(|view, _, _, cx| {
                view.capture.update(cx, |c, cx| {
                    c.pin_active_context(cx);
                });
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .min_w_0()
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(11.0))
                                    .text_color(t.accent)
                                    .child(glyph),
                            )
                            .child(
                                meta(t).min_w_0().truncate().text_color(t.muted).child(
                                    active
                                        .subtitle
                                        .clone()
                                        .unwrap_or_else(|| active.source_app.clone()),
                                ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(4.0))
                            .when(!linked, |el| el.child(kbd(t, keycap).text_color(t.faint)))
                            .child(
                                div()
                                    .id("slip-active-ctx-dismiss")
                                    .px(px(2.0))
                                    .text_size(t.meta_size)
                                    .text_color(t.faint)
                                    .opacity(0.0)
                                    .group_hover(group, |s| s.opacity(1.0))
                                    .hover(move |s| s.text_color(danger))
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        cx.stop_propagation();
                                        view.capture
                                            .update(cx, |c, cx| c.dismiss_active_context(cx));
                                    }))
                                    .child("×"),
                            ),
                    ),
            )
            .child(
                div()
                    .text_size(t.small_size)
                    .line_height(relative(1.3))
                    .text_color(fg)
                    .truncate()
                    .child(active.title.clone()),
            )
            .when_some(active.quote.as_deref(), |el, quote| {
                el.child(quote_block(t, quote, 5))
            })
            .into_any_element()
    }

    /// The Mini-Margin: what the prose implies, gathered beside it.
    fn render_margin(&mut self, t: &SetonTheme, m: &SlipModel, cx: &mut Context<Self>) -> Div {
        let armed_ix = m.armed_last.then(|| m.contexts.len().saturating_sub(1));

        // ── tags: attached, then written-in-prose ──
        let mut tags: Vec<AnyElement> = Vec::new();
        let mut links: Vec<AnyElement> = Vec::new();
        let mut stamps: Vec<AnyElement> = Vec::new();
        for (ix, item) in m.contexts.iter().enumerate() {
            let armed = armed_ix == Some(ix);
            match item {
                DraftCaptureContext::Text { label } => {
                    let look = ChipLook {
                        armed,
                        // Sticky tags travel to the next capture: tint them.
                        sticky: m.sticky,
                        filtered: false,
                    };
                    tags.push(self.render_tag_pill(t, ix, label, look, cx));
                }
                DraftCaptureContext::Url {
                    url,
                    display_label,
                    status,
                    quote,
                } => links.push(self.render_link_card(
                    t,
                    ix,
                    url,
                    display_label.as_deref(),
                    status.as_deref(),
                    quote.as_deref(),
                    armed,
                    cx,
                )),
                DraftCaptureContext::Image(image) => {
                    stamps.push(self.render_stamp(t, ix, image, armed, cx));
                }
            }
        }
        let tag_count = tags.len() + m.inline_tags.len();
        tags.extend(m.inline_tags.iter().map(|l| Self::render_inline_tag(t, l)));
        for (ix, url) in m.prose_urls.iter().take(3).enumerate() {
            links.push(self.render_prose_url(t, ix, url, cx));
        }
        let link_count = links.len();
        if let Some(url) = &m.clip_url {
            links.push(self.render_clip_offer(t, url, cx));
        }

        let tags_group = (!tags.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(caption(t, "Tags", Some(tag_count)))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(5.0))
                        .children(tags),
                )
        });
        let ghosts_group = (!m.ghosts.is_empty()).then(|| {
            let rows: Vec<AnyElement> = m
                .ghosts
                .iter()
                .enumerate()
                .map(|(ix, g)| self.render_ghost_row(t, ix, g, cx))
                .collect();
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(caption(t, "perhaps…", None))
                .children(rows)
        });
        let links_group = (!links.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .gap(px(5.0))
                .child(caption(t, "Links", (link_count > 0).then_some(link_count)))
                .children(links)
        });
        let active_group = m.active_context.as_ref().map(|active| {
            div()
                .flex()
                .flex_col()
                .gap(px(5.0))
                .child(caption(
                    t,
                    if active.quote.is_some() {
                        "Linked passage"
                    } else {
                        "From window"
                    },
                    None,
                ))
                .child(self.render_active_context_offer(t, active, cx))
        });
        let plates_group = (!stamps.is_empty()).then(|| {
            let n = stamps.len();
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(caption(t, "Plates", Some(n)))
                .child(div().flex().flex_wrap().gap(px(6.0)).children(stamps))
        });
        let quiet = active_group.is_none()
            && tags_group.is_none()
            && ghosts_group.is_none()
            && links_group.is_none()
            && plates_group.is_none();
        let empty_note = quiet.then(|| {
            div()
                .pt(px(2.0))
                .font_family(t.prose_font.clone())
                .italic()
                .text_size(px(12.5))
                .line_height(relative(1.55))
                .text_color(t.faint)
                .child("Write a #tag inline, or paste a link — the margin gathers what the note implies.")
        });

        // ── header: title, Jev's whisper, and the sticky toggle ──
        let sticky = m.sticky;
        let (fg, accent) = (t.fg, t.accent);
        let sticky_pill = div()
            .id("slip-sticky")
            .flex()
            .flex_none()
            .items_center()
            .gap(px(5.0))
            .h(px(20.0))
            .px(px(7.0))
            .rounded(px(999.0))
            .font_family(t.mono_font.clone())
            .text_size(px(10.5))
            .cursor_pointer()
            .map(|el| {
                if sticky {
                    el.bg(t.accent_soft).text_color(accent)
                } else {
                    el.text_color(t.faint).hover(move |s| s.text_color(fg))
                }
            })
            .child(div().size(px(6.0)).rounded(px(999.0)).map(|d| {
                if sticky {
                    d.bg(accent)
                } else {
                    d.border_1().border_color(t.muted)
                }
            }))
            .child("sticky")
            .on_click(cx.listener(|view, _, _, cx| {
                view.capture.update(cx, |c, cx| c.toggle_sticky(cx));
            }));
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap(px(6.0))
            .h(px(38.0))
            .pl(px(MARGIN_PAD))
            .pr(px(MARGIN_PAD - 7.0))
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(px(8.0))
                    .min_w_0()
                    .child(
                        div()
                            .font_family(t.prose_font.clone())
                            .italic()
                            .text_size(px(14.0))
                            .text_color(t.ink_soft)
                            .child("Margin"),
                    )
                    .child(
                        div()
                            .id("slip-suggest")
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(999.0))
                            .cursor_pointer()
                            .hover({
                                let hover = t.hover;
                                move |s| s.bg(hover)
                            })
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.on_suggest_marginalia(&SuggestMarginalia, window, cx);
                            }))
                            .child(match m.jev {
                                Some(true) => jev_status(t, "slip-jev", true),
                                Some(false) => meta(t)
                                    .text_color(t.muted)
                                    .child("✦ Suggest")
                                    .into_any_element(),
                                None => meta(t)
                                    .text_color(t.muted)
                                    .child("Suggest")
                                    .into_any_element(),
                            }),
                    ),
            )
            .child(sticky_pill);

        // ── foot: the quiet way into the composer ──
        let (hover, muted) = (t.hover, t.muted);
        let open = self.composer_open;
        let trigger = div()
            .id("slip-compose")
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .h(px(30.0))
            .px(px(MARGIN_PAD))
            .border_t_1()
            .border_color(t.hairline)
            .text_size(t.small_size)
            .text_color(if open { t.accent } else { t.faint })
            .cursor_pointer()
            .hover(move |s| s.bg(hover).text_color(muted))
            .on_click(cx.listener(|view, _, window, cx| view.open_composer(window, cx)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(div().text_color(t.accent).child("+"))
                    .child("tag or link"),
            )
            .child(kbd(t, shortcut("T")).text_color(t.faint));

        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(MARGIN_W))
            .h_full()
            .bg(t.sidebar)
            .border_l_1()
            .border_color(t.hairline)
            .child(header)
            .child(
                div()
                    .id("slip-margin")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .gap(px(14.0))
                    .px(px(MARGIN_PAD))
                    .pb(px(10.0))
                    .overflow_y_scroll()
                    .track_scroll(&self.margin_scroll)
                    .children(active_group)
                    .children(tags_group)
                    .children(ghosts_group)
                    .children(links_group)
                    .children(plates_group)
                    .children(empty_note),
            )
            .child(trigger)
    }
}

impl Render for CaptureView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.needs_initial_focus {
            self.needs_initial_focus = false;
            self.focus_body(window, cx);
        }

        let t = SetonTheme::get(cx).clone();
        let capture = self.capture.read(cx);
        let saving = capture.is_saving(cx);
        let status = capture.status().clone();
        let sticky = capture.is_sticky();
        let draft = capture.draft().read(cx);
        let active_suggestion = draft.active_suggestion_index();
        let body_empty = draft.body().trim().is_empty();
        let model = SlipModel {
            contexts: draft.contexts().to_vec(),
            inline_tags: draft.inline_prose_tags(),
            ghosts: draft
                .ghost_tags()
                .iter()
                .take(GHOST_SLOTS)
                .cloned()
                .collect(),
            prose_urls: draft.unattached_prose_urls(),
            clip_url: draft.clipboard_url(cx),
            active_context: capture.active_context().cloned(),
            sticky,
            armed_last: draft.is_last_chip_armed(),
            jev: draft.is_jev_configured(cx).then(|| draft.is_jev_thinking()),
        };

        let body_focused = self.body_input.read(cx).focus_handle(cx).is_focused(window);
        let context_focused = self
            .context_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        // An empty composer that lost focus folds itself away.
        if self.composer_open && !context_focused && self.context_input.read(cx).value().is_empty()
        {
            self.composer_open = false;
        }

        self.prune_pasted_images(&model.contexts);

        // ── the writing slip: serif prose with an ink spine lit on focus ──
        let body = self
            .body_slot()
            .relative()
            .flex_1()
            .min_h(px(64.0))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top(px(20.0))
                    .bottom(px(12.0))
                    .w(px(3.0))
                    .bg(if body_focused { t.accent } else { t.hairline }),
            )
            .child(
                div()
                    .absolute()
                    .top(px(16.0))
                    .bottom(px(8.0))
                    .left_0()
                    .right(px(18.0))
                    .font_family(t.prose_font.clone())
                    .child(self.body.clone()),
            );

        let composer = self.composer_open.then(|| {
            let (belt, ghost) = if context_focused {
                (self.suggestion_belt(cx), self.ghost_completion(cx))
            } else {
                (Vec::new(), None)
            };
            self.render_composer(&t, belt, active_suggestion, ghost, cx)
        });

        // ── footer: hints or live status, and the save affordance ──
        let (fg, hover) = (t.fg, t.hover);
        let save = div()
            .id("capture-save")
            .flex()
            .flex_none()
            .items_center()
            .gap(px(7.0))
            .h(px(22.0))
            .px(px(8.0))
            .rounded(t.radius_sm)
            .text_size(t.small_size)
            .text_color(if body_empty { t.muted } else { t.fg })
            .cursor_pointer()
            .hover(move |s| s.bg(hover).text_color(fg))
            .when(saving, |el| el.opacity(0.5))
            .on_click(cx.listener(|view, _, window, cx| {
                view.on_save(&CaptureSave, window, cx);
            }))
            .child("Save")
            .child(kbd(&t, format!("{}↵", mod_key())));
        let footer = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .h(px(30.0))
            .pl(px(20.0))
            .pr(px(8.0))
            .border_t_1()
            .border_color(t.hairline)
            .child(self.render_status(&t, saving, status, context_focused, &model))
            .child(save);

        let slip = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(body)
            .children(composer)
            .child(footer);
        let margin = self.render_margin(&t, &model, cx);

        self.wire_root(div().id("quick-capture-root"), cx)
            .size_full()
            .flex()
            .overflow_hidden()
            .bg(t.raised)
            .text_color(t.fg)
            .font_family(t.ui_font.clone())
            .border_1()
            .border_color(t.rule)
            .child(slip)
            .child(margin)
    }
}
