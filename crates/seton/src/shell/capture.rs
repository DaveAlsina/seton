//! The floating quick-capture bar: a single paper slip with a serif writing
//! area, a context dock (tags, links, image stamps and the composer), a
//! suggestion belt while composing, and a quiet footer for hints and status.
//!
//! Designer surface: visual layout, typography, spacing, and `CAPTURE_SIZE`
//! live in `render()` and `crate::theme::SetonTheme`. Behavioral wiring
//! (`wire_root`, `body_slot`, `context_slot`, subscriptions, and action
//! handlers) is kept separate so restyling `render()` cannot break keybindings
//! or capture persistence.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, Context, Div, Entity, FocusHandle, Focusable, Image, ImageFormat,
    ImageSource, InteractiveElement, IntoElement, ObjectFit, ParentElement, Pixels, Render,
    SharedString, Size, Stateful, StatefulInteractiveElement, Styled, StyledImage, Subscription,
    Window, div, img, px, relative, size,
};
use gpui_component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use seton_core::logic::contexts::{DraftCaptureContext, DraftImage};
use seton_core::logic::suggestions::SuggestionKind;

use crate::actions::{
    AcceptSuggestion, AttachImage, CaptureDismiss, CaptureSave, CaptureToggleSticky,
    FocusContextInput, NextSuggestion, PasteImage, PrevSuggestion,
};
use crate::shell::widgets::{kbd, meta, mod_key, pill, shortcut, url_host};
use crate::state::capture::{CaptureEvent, CaptureStatus, QuickCapture};
use crate::state::workspace::Workspace;
use crate::theme::SetonTheme;

/// Default window dimensions for the floating quick-capture overlay.
pub const CAPTURE_SIZE: Size<Pixels> = size(px(640.0), px(224.0));

/// Grace window after opening so compositor floating/repositioning cannot
/// accidentally trigger blur-dismiss.
const BLUR_DISMISS_GRACE: Duration = Duration::from_millis(300);

/// Most suggestions shown at once; the belt never wraps.
const BELT_LIMIT: usize = 6;

pub struct CaptureView {
    workspace: Entity<Workspace>,
    capture: Entity<QuickCapture>,
    body_input: Entity<TextareaState>,
    context_input: Entity<InputState>,
    focus_handle: FocusHandle,
    needs_initial_focus: bool,
    armed_blur_dismiss: bool,
    opened_at: Instant,
    /// Decoded clipboard images, keyed by their byte buffer's address.
    pasted_images: HashMap<usize, Arc<Image>>,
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
        // suppressed during the initial compositor-placement grace period and
        // while an OS file picker is open or a save is in flight.
        subscriptions.push(cx.observe_window_activation(window, |view, window, cx| {
            if window.is_window_active() {
                view.armed_blur_dismiss = true;
            } else if view.armed_blur_dismiss && view.opened_at.elapsed() >= BLUR_DISMISS_GRACE {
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
            opened_at: Instant::now(),
            pasted_images: HashMap::new(),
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
            .focus(window, cx);
    }

    fn on_paste_image(&mut self, _: &PasteImage, _window: &mut Window, cx: &mut Context<Self>) {
        let draft = self.capture.read(cx).draft().clone();
        let pasted = draft.update(cx, |d, cx| d.paste_clipboard_image(cx));
        if !pasted {
            cx.propagate();
        }
    }

    fn on_attach_image(&mut self, _: &AttachImage, _window: &mut Window, cx: &mut Context<Self>) {
        self.capture
            .update(cx, |c, cx| c.set_picking_image(true, cx));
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

// ── presentation ────────────────────────────────────────────────────────────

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

    /// One attached context as a tactile chip; clicking it removes it.
    fn render_chip(
        &mut self,
        t: &SetonTheme,
        ix: usize,
        item: &DraftCaptureContext,
        sticky: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let remove = cx.listener(move |view, _, _, cx| {
            cx.stop_propagation();
            let draft = view.capture.read(cx).draft().clone();
            draft.update(cx, |d, cx| d.remove_context(ix, cx));
        });
        let (fg, danger) = (t.fg, t.danger);
        let close = div().text_color(t.faint).child("×");
        let chip = pill(t, ("capture-chip", ix))
            .bg(t.raised)
            .cursor_pointer()
            .hover(move |s| s.text_color(fg).border_color(danger))
            .on_click(remove);

        match item {
            DraftCaptureContext::Text { label } => chip
                // Sticky tags travel to the next capture: tint them so it shows.
                .when(sticky, |el| el.bg(t.accent_soft).border_color(t.accent))
                .child(div().text_color(t.accent).child("#"))
                .child(label.clone())
                .child(close)
                .into_any_element(),
            DraftCaptureContext::Url {
                url,
                display_label,
                status,
            } => {
                let host = url_host(url);
                let title = display_label
                    .as_deref()
                    .filter(|l| !l.trim().is_empty())
                    .unwrap_or(&host)
                    .to_string();
                let pending =
                    display_label.is_none() && matches!(status.as_deref(), None | Some("pending"));
                chip.max_w(px(260.0))
                    .child(div().text_color(t.accent).child("↗"))
                    .child(div().min_w_0().truncate().child(title))
                    .when(pending, |el| {
                        el.child(meta(t).text_color(t.faint).child("…"))
                    })
                    .child(close)
                    .into_any_element()
            }
            DraftCaptureContext::Image(image) => {
                let name = image.display_name();
                let source: Option<ImageSource> = match image {
                    DraftImage::Pasted {
                        bytes, mime_type, ..
                    } => self.pasted_image(bytes, mime_type).map(Into::into),
                    other => other.preview_path().map(|p| PathBuf::from(p).into()),
                };
                let stamp = div()
                    .flex_none()
                    .size(px(18.0))
                    .rounded(px(3.0))
                    .overflow_hidden()
                    .bg(t.sidebar)
                    .border_1()
                    .border_color(t.hairline)
                    .when_some(source, |el, src| {
                        el.child(
                            img(src)
                                .size_full()
                                .object_fit(ObjectFit::Cover)
                                .with_fallback(|| div().into_any_element()),
                        )
                    });
                chip.max_w(px(200.0))
                    .pl(px(3.0))
                    .child(stamp)
                    .child(div().min_w_0().truncate().child(name))
                    .child(close)
                    .into_any_element()
            }
        }
    }

    fn render_sticky_toggle(
        &self,
        t: &SetonTheme,
        sticky: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (fg, rule) = (t.fg, t.rule);
        let dot = div().size(px(7.0)).rounded(px(999.0)).map(|el| {
            if sticky {
                el.bg(t.accent_fg)
            } else {
                el.border_1().border_color(t.muted)
            }
        });
        div()
            .id("capture-sticky-toggle")
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.0))
            .h(px(24.0))
            .px(px(10.0))
            .rounded(px(999.0))
            .border_1()
            .text_size(t.small_size)
            .cursor_pointer()
            .map(|el| {
                if sticky {
                    el.bg(t.accent)
                        .border_color(t.accent)
                        .text_color(t.accent_fg)
                } else {
                    el.border_color(t.hairline)
                        .text_color(t.muted)
                        .hover(move |s| s.text_color(fg).border_color(rule))
                }
            })
            .on_click(cx.listener(|view, _, _, cx| {
                view.capture.update(cx, |c, cx| c.toggle_sticky(cx));
            }))
            .child(dot)
            .child("Sticky tags")
    }

    fn render_belt(
        &self,
        t: &SetonTheme,
        belt: Vec<seton_core::logic::suggestions::Suggestion>,
        active: usize,
        cx: &mut Context<Self>,
    ) -> Div {
        // Keep the active suggestion visible even past the window's width.
        let start = active.saturating_sub(BELT_LIMIT - 1);
        let pills = belt
            .into_iter()
            .enumerate()
            .skip(start)
            .take(BELT_LIMIT)
            .map(|(ix, s)| {
                let is_active = ix == active;
                let label = s.label.clone();
                let hover = t.hover;
                let glyph_color = if is_active { t.bg } else { t.accent };
                pill(t, ("capture-suggestion", ix))
                    .cursor_pointer()
                    .map(|el| {
                        if is_active {
                            el.bg(t.fg).border_color(t.fg).text_color(t.bg)
                        } else {
                            el.border_color(t.hairline).hover(move |s| s.bg(hover))
                        }
                    })
                    .on_click(cx.listener(move |view, _, window, cx| {
                        let draft = view.capture.read(cx).draft().clone();
                        draft.update(cx, |d, cx| d.add_text_context(label.clone(), cx));
                        view.context_input
                            .update(cx, |i, cx| i.set_value("", window, cx));
                    }))
                    .map(|el| match s.kind {
                        SuggestionKind::Create => el
                            .child(div().text_color(glyph_color).child("+"))
                            .child(format!("Create “{}”", s.label)),
                        SuggestionKind::Existing => el
                            .child(div().text_color(glyph_color).child("#"))
                            .child(s.label.clone())
                            .when(s.use_count > 0, |el| {
                                el.child(
                                    meta(t)
                                        .text_color(if is_active { t.bg } else { t.faint })
                                        .when(is_active, |el| el.opacity(0.6))
                                        .child(s.use_count.to_string()),
                                )
                            }),
                    })
            });

        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(12.0))
            .px(px(20.0))
            .pb(px(10.0))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .gap(px(6.0))
                    .children(pills),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .gap(px(4.0))
                    .child(kbd(t, "↑↓"))
                    .child(kbd(t, "Tab")),
            )
    }

    fn render_status(
        &self,
        t: &SetonTheme,
        saving: bool,
        status: CaptureStatus,
        composing: bool,
    ) -> Div {
        let row = div().flex().items_center().gap(px(7.0)).min_w_0();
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
                .child(hint(t, "Esc", "clear")),
            CaptureStatus::Idle => row
                .gap(px(14.0))
                .child(hint(t, shortcut("T"), "tag"))
                .child(hint(t, shortcut("P"), "sticky"))
                .child(hint(t, attach_keys(), "image"))
                .child(hint(t, "Esc", "close")),
        }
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
        let draft = capture.draft().read(cx);
        let contexts: Vec<DraftCaptureContext> = draft.contexts().to_vec();
        let active_suggestion = draft.active_suggestion_index();
        let body_empty = draft.body().trim().is_empty();

        let body_focused = self.body_input.read(cx).focus_handle(cx).is_focused(window);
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

        self.prune_pasted_images(&contexts);
        let mut chips: Vec<AnyElement> = Vec::with_capacity(contexts.len());
        for (ix, item) in contexts.iter().enumerate() {
            chips.push(self.render_chip(&t, ix, item, sticky, cx));
        }

        // ── writing area: a serif slip with an ink spine that lights on focus ──
        let body = self
            .body_slot()
            .relative()
            .flex_1()
            .min_h(px(64.0))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top(px(18.0))
                    .bottom(px(10.0))
                    .w(px(3.0))
                    .bg(if body_focused { t.accent } else { t.hairline }),
            )
            .child(
                div()
                    .absolute()
                    .top(px(14.0))
                    .bottom(px(6.0))
                    .left(px(20.0))
                    .right(px(20.0))
                    .font_family(t.prose_font.clone())
                    .child(
                        Textarea::new(&self.body_input)
                            .appearance(false)
                            .h_full()
                            .text_size(px(17.0))
                            .line_height(relative(1.55))
                            .text_color(t.fg)
                            .p_0(),
                    ),
            );

        // ── context dock: chips, composer, sticky toggle ──
        let composer = div().flex_1().min_w(px(140.0)).child(
            Input::new(&self.context_input)
                .appearance(false)
                .prefix(
                    div()
                        .text_color(if context_focused { t.accent } else { t.faint })
                        .child("+"),
                )
                .text_size(t.small_size)
                .px_0(),
        );
        let dock = self
            .context_slot()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(12.0))
            .mx(px(20.0))
            .py(px(9.0))
            .border_t_1()
            .border_color(t.hairline)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.0))
                    .children(chips)
                    .child(composer),
            )
            .child(self.render_sticky_toggle(&t, sticky, cx));

        let belt_row =
            (!belt.is_empty()).then(|| self.render_belt(&t, belt, active_suggestion, cx));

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
            .h(px(32.0))
            .pl(px(20.0))
            .pr(px(12.0))
            .bg(t.sidebar)
            .border_t_1()
            .border_color(t.hairline)
            .child(self.render_status(&t, saving, status, context_focused))
            .child(save);

        self.wire_root(div().id("quick-capture-root"), cx)
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(t.raised)
            .text_color(t.fg)
            .font_family(t.ui_font.clone())
            .border_1()
            .border_color(t.rule)
            .child(body)
            .child(dock)
            .children(belt_row)
            .child(footer)
    }
}
