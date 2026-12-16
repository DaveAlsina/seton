//! Minimal functional quick-capture overlay view.
//!
//! Designer surface: visual layout, typography, spacing, and `CAPTURE_SIZE`
//! live in `render()` and `crate::theme::SetonTheme`. Behavioral wiring
//! (`wire_root`, `body_slot`, `context_slot`, subscriptions, and action
//! handlers) is kept separate so restyling `render()` cannot break keybindings
//! or capture persistence.

use gpui::{
    App, AppContext, Context, Div, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement,
    ParentElement, Pixels, Render, SharedString, Size, Stateful, StatefulInteractiveElement,
    Styled, Subscription, Window, div, px, size,
};
use gpui_component::input::{Input, InputEvent, InputState};
use seton_core::logic::contexts::{DraftCaptureContext, DraftImage};
use seton_core::logic::suggestions::SuggestionKind;

use crate::actions::{
    AcceptSuggestion, AttachImage, CaptureDismiss, CaptureSave, CaptureToggleSticky,
    FocusContextInput, NextSuggestion, PasteImage, PrevSuggestion,
};
use crate::state::capture::{CaptureEvent, CaptureStatus, QuickCapture};
use crate::state::workspace::Workspace;
use crate::theme::SetonTheme;

/// Default window dimensions for the floating quick-capture overlay.
pub const CAPTURE_SIZE: Size<Pixels> = size(px(620.0), px(220.0));

pub struct CaptureView {
    workspace: Entity<Workspace>,
    capture: Entity<QuickCapture>,
    body_input: Entity<InputState>,
    context_input: Entity<InputState>,
    focus_handle: FocusHandle,
    needs_initial_focus: bool,
    armed_blur_dismiss: bool,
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
            let mut state = InputState::new(window, cx)
                .multi_line(true)
                .soft_wrap(true)
                .placeholder("Capture a thought…");
            if !initial_body.is_empty() {
                state.set_value(&initial_body, window, cx);
            }
            state
        });
        let context_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Add tag or URL…"));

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
                CaptureEvent::SaveFailed | CaptureEvent::DismissRequested { .. } => {}
            },
        ));

        // Wofi-style dismiss on blur: armed after the window first activates,
        // suppressed while an OS file picker is open or a save is in flight.
        subscriptions.push(cx.observe_window_activation(window, |view, window, cx| {
            if window.is_window_active() {
                view.armed_blur_dismiss = true;
            } else if view.armed_blur_dismiss {
                let cap = view.capture.read(cx);
                if !cap.is_picking_image() && !cap.is_saving(cx) {
                    view.capture.update(cx, |c, cx| c.dismiss_from_blur(cx));
                }
            }
        }));

        Self {
            workspace,
            capture,
            body_input,
            context_input,
            focus_handle: cx.focus_handle(),
            needs_initial_focus: true,
            armed_blur_dismiss: false,
            _subscriptions: subscriptions,
        }
    }

    pub fn focus_body(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.body_input
            .read(cx)
            .focus_handle(cx)
            .focus(window);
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
            .on_action(cx.listener(Self::on_accept_suggestion))
            .on_action(cx.listener(Self::on_next_suggestion))
            .on_action(cx.listener(Self::on_prev_suggestion))
    }

    /// Required key-context wrapper for the body input (`CaptureBody`).
    fn body_slot(&self) -> Div {
        div().key_context("CaptureBody")
    }

    /// Required key-context wrapper for the tag/URL composer (`CaptureContextInput`).
    fn context_slot(&self) -> Div {
        div().key_context("CaptureContextInput")
    }

    fn suggestion_belt(&self, cx: &App) -> Vec<seton_core::logic::suggestions::Suggestion> {
        let lib = self.workspace.read(cx).library.read(cx);
        let draft = self.capture.read(cx).draft().read(cx);
        draft.suggestions(lib.known_text_contexts(), lib.text_context_relationships())
    }

    fn commit_context_input(
        &mut self,
        force_suggestion: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let raw = self.context_input.read(cx).value().to_string();
        let trimmed = raw.trim();
        let draft = self.capture.read(cx).draft().clone();

        if seton_core::logic::contexts::is_url(trimmed) {
            draft.update(cx, |d, cx| d.add_raw_context(trimmed, cx));
            self.context_input
                .update(cx, |i, cx| i.set_value("", window, cx));
            return true;
        }
        if trimmed.is_empty() && !force_suggestion {
            return false;
        }

        let belt = self.suggestion_belt(cx);
        let active = draft.read(cx).active_suggestion_index();
        let label = belt
            .get(active)
            .or(belt.first())
            .map(|s| s.label.clone())
            .or_else(|| (!trimmed.is_empty()).then(|| trimmed.to_string()));

        if let Some(label) = label {
            draft.update(cx, |d, cx| d.add_text_context(label, cx));
            self.context_input
                .update(cx, |i, cx| i.set_value("", window, cx));
            true
        } else {
            false
        }
    }

    fn on_save(&mut self, _: &CaptureSave, window: &mut Window, cx: &mut Context<Self>) {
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
        if context_focused && !self.context_input.read(cx).value().is_empty() {
            self.context_input
                .update(cx, |i, cx| i.set_value("", window, cx));
            let draft = self.capture.read(cx).draft().clone();
            draft.update(cx, |d, cx| d.set_context_input_draft("", cx));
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
        self.context_input
            .read(cx)
            .focus_handle(cx)
            .focus(window);
    }

    fn on_paste_image(&mut self, _: &PasteImage, _window: &mut Window, cx: &mut Context<Self>) {
        let draft = self.capture.read(cx).draft().clone();
        let pasted = draft.update(cx, |d, cx| d.paste_clipboard_image(cx));
        if !pasted {
            cx.propagate();
        }
    }

    fn on_attach_image(&mut self, _: &AttachImage, _window: &mut Window, cx: &mut Context<Self>) {
        self.capture.update(cx, |c, cx| c.set_picking_image(true, cx));
        let draft = self.capture.read(cx).draft().clone();
        draft.update(cx, |d, cx| d.pick_image_file(cx));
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
}

impl Render for CaptureView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.needs_initial_focus {
            self.needs_initial_focus = false;
            self.focus_body(window, cx);
        }

        let t = SetonTheme::get(cx).clone();
        let capture = self.capture.read(cx);
        let sticky = capture.is_sticky();
        let saving = capture.is_saving(cx);
        let status = capture.status().clone();
        let draft = capture.draft().clone();
        let contexts: Vec<DraftCaptureContext> = draft.read(cx).contexts().to_vec();
        let active_suggestion = draft.read(cx).active_suggestion_index();

        let context_focused = self
            .context_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let belt = if context_focused {
            self.suggestion_belt(cx)
        } else {
            Vec::new()
        };

        let status_label: Option<(String, bool)> = if saving {
            Some(("Saving…".into(), false))
        } else {
            match status {
                CaptureStatus::Idle => None,
                CaptureStatus::Warning(msg) => Some((msg, true)),
                CaptureStatus::Error(msg) => Some((msg, true)),
            }
        };

        self.wire_root(div().id("quick-capture-root"), cx)
            .size_full()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .p(px(14.0))
            .bg(t.bg)
            .text_color(t.fg)
            .border_1()
            .border_color(t.rule)
            .child(
                self.body_slot()
                    .flex_1()
                    .min_h(px(72.0))
                    .child(Input::new(&self.body_input).appearance(false).h_full()),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.0))
                    .children(contexts.into_iter().enumerate().map(|(idx, ctx)| {
                        let label: SharedString = match ctx {
                            DraftCaptureContext::Text { label } => format!("#{label}").into(),
                            DraftCaptureContext::Url {
                                display_label, url, ..
                            } => display_label.unwrap_or(url).into(),
                            DraftCaptureContext::Image(DraftImage::Pasted { file_name, .. }) => {
                                file_name.unwrap_or_else(|| "image".into()).into()
                            }
                            DraftCaptureContext::Image(DraftImage::File { source_path }) => {
                                source_path.into()
                            }
                            DraftCaptureContext::Image(DraftImage::Managed {
                                managed_path, ..
                            }) => managed_path.into(),
                        };
                        let draft = draft.clone();
                        div()
                            .id(("capture-chip", idx))
                            .px(px(8.0))
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .bg(t.raised)
                            .border_1()
                            .border_color(t.rule)
                            .text_xs()
                            .cursor_pointer()
                            .on_click(move |_, _, cx| {
                                draft.update(cx, |d, cx| d.remove_context(idx, cx));
                            })
                            .child(format!("{label} ×"))
                    })),
            )
            .child(
                self.context_slot()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(div().flex_1().child(Input::new(&self.context_input).appearance(false)))
                    .child(
                        div()
                            .id("capture-sticky-toggle")
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded(px(4.0))
                            .border_1()
                            .border_color(t.rule)
                            .text_xs()
                            .cursor_pointer()
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.capture.update(cx, |c, cx| c.toggle_sticky(cx));
                            }))
                            .child(if sticky { "Sticky: On" } else { "Sticky: Off" }),
                    ),
            )
            .children((!belt.is_empty()).then(|| {
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.0))
                    .children(belt.into_iter().enumerate().map(|(idx, suggestion)| {
                        let is_active = idx == active_suggestion;
                        let label = suggestion.label.clone();
                        let display = match suggestion.kind {
                            SuggestionKind::Existing => format!("#{}", suggestion.label),
                            SuggestionKind::Create => format!("+ #{}", suggestion.label),
                        };
                        div()
                            .id(("capture-suggestion", idx))
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .border_1()
                            .border_color(if is_active { t.fg } else { t.rule })
                            .text_xs()
                            .cursor_pointer()
                            .on_click(cx.listener(move |view, _, window, cx| {
                                let draft = view.capture.read(cx).draft().clone();
                                draft.update(cx, |d, cx| d.add_text_context(label.clone(), cx));
                                view.context_input
                                    .update(cx, |i, cx| i.set_value("", window, cx));
                            }))
                            .child(display)
                    }))
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_xs()
                    .text_color(t.ink_soft)
                    .child(match status_label {
                        Some((msg, _)) => msg,
                        None => "Ctrl/Cmd+Enter save · Ctrl/Cmd+T tag · Esc dismiss".into(),
                    }),
            )
    }
}
