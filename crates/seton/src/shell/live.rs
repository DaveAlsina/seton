//! The note editor: a plain Markdown text box that shows the note formatted.
//!
//! One text box holds the note's source, so undo, selection, scrolling and
//! input methods are the library's own. After every change [`LiveEditor::sync`]
//! asks `seton_core::logic::live` how the note should look and passes it on:
//! hidden symbols and list markers as inline tokens, styles as decorations.
//! Keys that act on text next to a hidden symbol go through the edit rules in
//! the same module first.

use std::ops::Range;

use gpui::prelude::FluentBuilder;
use gpui::{
    Action, AppContext, Bounds, Context, DefiniteLength, Entity, EntityInputHandler, Focusable,
    FontStyle, FontWeight, HighlightStyle, InteractiveElement, IntoElement, KeyDownEvent,
    MouseButton, MouseDownEvent, ParentElement, Pixels, Render, StrikethroughStyle, Styled,
    Subscription, UnderlineStyle, Window, canvas, div, fill, point, px, size,
};
use gpui_component::input::{
    Backspace, Copy, Cut, Delete, DeleteToBeginningOfLine, DeleteToEndOfLine, DeleteToNextWordEnd,
    DeleteToPreviousWordStart, Enter, IndentInline, InlineToken, InlineTokenContext, InputContent,
    InputEvent, MoveLeft, MoveRight, MoveToPreviousWord, OutdentInline, Paste, RopeExt,
    TextDecoration, Textarea, TextareaState,
};
use seton_core::logic::live::{Direction, LiveDoc, Style, Token, View};
use seton_core::logic::markup::{InlineStyle, MarkupEdit};

use crate::actions::{SelectBack, SelectForward};
use crate::theme::SetonTheme;

/// Room for a list marker, and what each space of indentation adds.
const MARKER_WIDTH: f32 = 24.0;
const INDENT_WIDTH: f32 = 10.0;
/// Quote bars hang left of the text, so wrapped lines stay aligned.
const QUOTE_GAP: f32 = 14.0;
const QUOTE_STEP: f32 = 6.0;

pub(crate) struct LiveEditor {
    input: Entity<TextareaState>,
    text_size: Pixels,
    line_height: DefiniteLength,
    doc: LiveDoc,
    /// The selection as of the last [`Self::sync`], to tell moves from edits.
    selection: Range<usize>,
    focused: bool,
    shown: View,
    _subscriptions: Vec<Subscription>,
}

impl LiveEditor {
    pub(crate) fn new(
        input: &Entity<TextareaState>,
        text_size: Pixels,
        line_height: impl Into<DefiniteLength>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscriptions = vec![
            cx.observe_in(input, window, |this, _, window, cx| this.sync(window, cx)),
            cx.subscribe_in(input, window, |this, _, event, window, cx| {
                if matches!(event, InputEvent::Focus | InputEvent::Blur) {
                    this.sync(window, cx);
                }
            }),
        ];
        let mut this = Self {
            input: input.clone(),
            text_size,
            line_height: line_height.into(),
            doc: LiveDoc::parse("", None),
            selection: 0..0,
            focused: false,
            shown: View::default(),
            _subscriptions: subscriptions,
        };
        this.sync(window, cx);
        this
    }

    // ── text → screen ───────────────────────────────────────────────────

    /// Brings the screen up to date after an edit or a caret move.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.input.read(cx);
        // Accents and other composed input settle first.
        if input.is_composing() {
            return;
        }
        let text = input.value();
        let selection = input.selected_range();
        let focused = input.focus_handle(cx).is_focused(window);
        let caret = (focused && selection.is_empty() && input.selections().len() == 1)
            .then_some(selection.start);
        let edited = text.as_ref() != self.doc.body();
        let moved = selection != self.selection || focused != self.focused;
        if !edited && !moved {
            return;
        }
        self.selection = selection.clone();
        self.focused = focused;

        if edited {
            let fix = caret.and_then(|caret| self.doc.after_typing(&text, caret));
            self.doc = LiveDoc::parse(&text, caret);
            if let Some(fix) = fix {
                return self.apply(fix, window, cx);
            }
        } else {
            if let Some(tidy) = self.doc.tidy(selection.start) {
                self.doc = LiveDoc::parse(&text, None);
                return self.apply(tidy, window, cx);
            }
            if let Some(caret) = caret {
                let settled = self.doc.settle(caret);
                if settled != caret {
                    self.selection = settled..settled;
                    self.input.update(cx, |input, cx| {
                        input.set_selected_range(settled..settled, cx)
                    });
                }
            }
            if self.doc.is_pending() || LiveDoc::holds_style(&text, caret) {
                self.doc = LiveDoc::parse(&text, caret);
            }
        }
        self.show(edited, cx);
    }

    /// Makes an edit and shows the result.
    fn apply(&mut self, edit: MarkupEdit, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| {
            // Edits may split what is drawn as one token.
            let _ = input.set_tokens(InputContent::new(input.value()), cx);
            if edit.changes_text() {
                let range = input.text().offset_to_offset_utf16(edit.range.start)
                    ..input.text().offset_to_offset_utf16(edit.range.end);
                input.replace_text_in_range(Some(range), &edit.text, window, cx);
            }
            input.set_selected_range(edit.selection.clone(), cx);
        });
        let caret = edit.selection.is_empty().then_some(edit.selection.start);
        self.selection = edit.selection;
        self.doc = LiveDoc::parse(&self.input.read(cx).value(), caret);
        self.show(true, cx);
    }

    fn show(&mut self, edited: bool, cx: &mut Context<Self>) {
        let view = self.doc.view(self.selection.clone(), self.focused);
        let selection_split = self.input.read(cx).tokens().len() != view.tokens.len();
        if !edited && !selection_split && view == self.shown {
            return;
        }
        let body = self.doc.body();
        let mut content = InputContent::new(body.to_string());
        for (range, token) in &view.tokens {
            let token = InlineToken::new(token_id(token), body[range.clone()].to_string())
                .with_label(token_label(token));
            // A range the text box can't draw as one unit stays as source.
            if let Ok(with) = content.clone().with_token(range.clone(), token) {
                content = with;
            }
        }
        let t = SetonTheme::get(cx);
        let styles = view
            .styles
            .iter()
            .map(|(range, style)| TextDecoration::new(range.clone(), highlight(t, *style)))
            .collect();
        self.input.update(cx, |input, cx| {
            if let Err(err) = input.set_tokens(content, cx) {
                log::debug!("live view: {err:?}");
            }
            input.set_decorations(styles, cx);
        });
        self.shown = view;
        cx.notify();
    }

    // ── edit rules ──────────────────────────────────────────────────────

    /// Runs a rule on the note and selection. `false` leaves the key to the
    /// text box.
    pub(super) fn edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        rule: impl FnOnce(&LiveDoc, Range<usize>) -> Option<MarkupEdit>,
    ) -> bool {
        let input = self.input.read(cx);
        if input.is_composing() || input.selections().len() > 1 || !input.is_editable() {
            return false;
        }
        if input.value().as_ref() != self.doc.body() {
            self.sync(window, cx);
        }
        let selection = self.input.read(cx).selected_range();
        let Some(edit) = rule(&self.doc, selection) else {
            return false;
        };
        self.apply(edit, window, cx);
        true
    }

    /// Puts unfinished styles in order, before the note is saved.
    pub(crate) fn finish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.edit(window, cx, |doc, selection| doc.tidy(selection.start));
    }

    fn select(&mut self, direction: Direction, cx: &mut Context<Self>) {
        let input = self.input.read(cx);
        let (range, reversed) = (input.selected_range(), input.is_selection_reversed());
        let (anchor, head) = if reversed {
            (range.end, range.start)
        } else {
            (range.start, range.end)
        };
        let head = self.doc.step(head, direction);
        self.input.update(cx, |input, cx| {
            input.set_selected_range_with_direction(
                anchor.min(head)..anchor.max(head),
                head < anchor,
                cx,
            )
        });
    }

    fn step(&mut self, direction: Direction, cx: &mut Context<Self>) -> bool {
        let input = self.input.read(cx);
        let selection = input.selected_range();
        if !selection.is_empty() || input.selections().len() > 1 {
            return false;
        }
        let to = self.doc.step(selection.start, direction);
        self.input
            .update(cx, |input, cx| input.set_selected_range(to..to, cx));
        true
    }

    /// Replaces the selection with the clipboard's text. At a caret the text
    /// box does that well by itself.
    fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.input.read(cx).selected_range().is_empty() {
            return false;
        }
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return false;
        };
        let text = text.replace("\r\n", "\n");
        self.edit(window, cx, |doc, selection| {
            Some(doc.replace(selection, &text))
        })
    }

    fn copy(&mut self, cx: &mut Context<Self>) -> bool {
        let selection = self.input.read(cx).selected_range();
        if selection.is_empty() {
            return false;
        }
        let text = self.doc.copy(selection);
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        true
    }

    /// Typing over a selection: the hidden symbols in it need the rules too.
    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keys = &event.keystroke;
        let modifiers = &keys.modifiers;
        if modifiers.control || modifiers.platform || modifiers.alt || modifiers.function {
            return;
        }
        let Some(text) = keys
            .key_char
            .clone()
            .filter(|t| !t.contains(char::is_control))
        else {
            return;
        };
        if !self.input.read(cx).focus_handle(cx).is_focused(window)
            || self.input.read(cx).selected_range().is_empty()
        {
            return;
        }
        if self.edit(window, cx, |doc, selection| {
            Some(doc.replace(selection, &text))
        }) {
            cx.stop_propagation();
        }
    }

    /// Ctrl/⌘+click follows a link; a plain click edits it.
    fn on_mouse_down(&mut self, event: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !event.modifiers.secondary(cx) || event.button != MouseButton::Left {
            return;
        }
        let input = self.input.read(cx);
        if !input.input_bounds().contains(&event.position) {
            return;
        }
        let (offset, _) = input.index_for_mouse_position(event.position);
        if let Some(url) = self.doc.link_at(offset) {
            cx.open_url(url);
            cx.stop_propagation();
        }
    }

    fn toggle_todo(&mut self, range: Range<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let body = self.doc.body();
        let Some(at) = body[range.clone()]
            .rfind('[')
            .map(|ix| range.start + ix + 1)
        else {
            return;
        };
        let done = &body[at..at + 1] != " ";
        self.apply(
            MarkupEdit {
                range: at..at + 1,
                text: if done { " " } else { "x" }.into(),
                selection: range.end..range.end,
            },
            window,
            cx,
        );
    }
}

fn token_id(token: &Token) -> String {
    match token {
        Token::Hidden => "hidden".into(),
        Token::Bullet { indent } => format!("bullet:{indent}"),
        Token::Number { indent, .. } => format!("number:{indent}"),
        Token::Todo { indent, done } => format!("todo:{indent}:{done}"),
        Token::Code(_) => "code".into(),
        Token::Math(_) => "math".into(),
        Token::Image(_) => "image".into(),
    }
}

/// What a token says, on screen and to a screen reader.
fn token_label(token: &Token) -> String {
    match token {
        Token::Hidden => "\u{200b}".into(),
        Token::Bullet { .. } => "•".into(),
        Token::Number { number, .. } => format!("{number}."),
        Token::Todo { done: true, .. } => "Done".into(),
        Token::Todo { .. } => "To do".into(),
        Token::Code(text) | Token::Math(text) if !text.is_empty() => text.clone(),
        Token::Image(alt) if !alt.is_empty() => alt.clone(),
        Token::Code(_) | Token::Math(_) => " ".into(),
        Token::Image(_) => "Image".into(),
    }
}

fn render_token(t: &SetonTheme, token: &InlineTokenContext) -> impl IntoElement + use<> {
    let mut id = token.token().id().split(':');
    let kind = id.next().unwrap_or_default().to_string();
    let indent: f32 = id.next().and_then(|n| n.parse().ok()).unwrap_or(0.0);
    let done = id.next() == Some("true");
    let line = token.line_height();
    let mut el = div().flex().items_center().h(line).flex_none();
    if kind == "hidden" {
        return el.w(px(0.0));
    }
    let label = token.token().label().clone();
    match kind.as_str() {
        "code" => {
            return el.child(
                div()
                    .px(px(4.0))
                    .mx(px(1.0))
                    .rounded(px(4.0))
                    .bg(t.hover)
                    .font_family(t.mono_font.clone())
                    .text_size(gpui::rems(0.95))
                    .child(label),
            );
        }
        "math" => return el.italic().child(label),
        "image" => {
            return el.child(
                div()
                    .px(px(6.0))
                    .rounded(px(4.0))
                    .border_1()
                    .border_color(t.hairline)
                    .text_color(t.ink_soft)
                    .text_size(t.small_size)
                    .child(label),
            );
        }
        _ => {}
    }
    el = el
        .pl(px(indent * INDENT_WIDTH + 4.0))
        .min_w(px(indent * INDENT_WIDTH + MARKER_WIDTH));
    match kind.as_str() {
        "todo" => el.child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .size(px(14.0))
                .rounded(px(3.0))
                .border_1()
                .border_color(t.muted)
                .text_size(px(11.0))
                .when(done, |el| {
                    el.bg(t.accent)
                        .border_color(t.accent)
                        .text_color(t.accent_fg)
                        .child("✓")
                }),
        ),
        _ => el.pr(px(6.0)).text_color(t.ink_soft).child(label),
    }
}

fn highlight(t: &SetonTheme, style: Style) -> HighlightStyle {
    let mut look = HighlightStyle::default();
    match style {
        Style::Link => {
            look.color = Some(t.accent);
            look.underline = Some(UnderlineStyle {
                thickness: px(1.0),
                color: None,
                wavy: false,
            });
        }
        Style::Code => look.color = Some(t.ink_soft),
        Style::Symbol => look.color = Some(t.muted),
        Style::Heading(_) | Style::Inline(InlineStyle::Bold) => {
            look.font_weight = Some(FontWeight::BOLD);
        }
        Style::Inline(InlineStyle::Italic) => look.font_style = Some(FontStyle::Italic),
        Style::Inline(InlineStyle::Strikethrough) => {
            look.strikethrough = Some(StrikethroughStyle {
                thickness: px(1.0),
                color: None,
            });
        }
        Style::Inline(InlineStyle::Underline) => {
            look.underline = Some(UnderlineStyle {
                thickness: px(1.0),
                color: None,
                wavy: false,
            });
        }
    }
    look
}

/// Adds a rule for one of the text box's own actions, ahead of the text box.
fn on<A: Action>(
    el: gpui::Div,
    cx: &mut Context<LiveEditor>,
    handle: impl Fn(&mut LiveEditor, &A, &mut Window, &mut Context<LiveEditor>) -> bool + 'static,
) -> gpui::Div {
    el.capture_action(cx.listener(move |this, action: &A, window, cx| {
        if handle(this, action, window, cx) {
            cx.stop_propagation();
        }
    }))
}

impl Render for LiveEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use Direction::{Back, Forward};
        let t = SetonTheme::get(cx).clone();
        let editor = cx.entity();
        let input = self.input.clone();
        let quotes = self.shown.quotes.clone();
        let bar = t.muted;

        let mut el = div().relative().size_full();
        el = on(el, cx, |this, _: &Backspace, window, cx| {
            this.edit(window, cx, |doc, sel| doc.delete(sel, Back, false))
        });
        el = on(el, cx, |this, _: &Delete, window, cx| {
            this.edit(window, cx, |doc, sel| doc.delete(sel, Forward, false))
        });
        el = on(el, cx, |this, _: &DeleteToPreviousWordStart, window, cx| {
            this.edit(window, cx, |doc, sel| doc.delete(sel, Back, true))
        });
        el = on(el, cx, |this, _: &DeleteToNextWordEnd, window, cx| {
            this.edit(window, cx, |doc, sel| doc.delete(sel, Forward, true))
        });
        el = on(el, cx, |this, _: &DeleteToBeginningOfLine, window, cx| {
            this.edit(window, cx, |doc, sel| doc.delete_line(sel, Back))
        });
        el = on(el, cx, |this, _: &DeleteToEndOfLine, window, cx| {
            this.edit(window, cx, |doc, sel| doc.delete_line(sel, Forward))
        });
        el = on(el, cx, |this, enter: &Enter, window, cx| {
            !enter.secondary && !enter.shift && this.edit(window, cx, |doc, sel| doc.enter(sel))
        });
        el = on(el, cx, |this, _: &IndentInline, window, cx| {
            this.edit(window, cx, |doc, sel| doc.indent(sel, Forward))
        });
        el = on(el, cx, |this, _: &OutdentInline, window, cx| {
            this.edit(window, cx, |doc, sel| doc.indent(sel, Back))
        });
        el = on(el, cx, |this, _: &MoveLeft, _, cx| this.step(Back, cx));
        el = on(el, cx, |this, _: &MoveRight, _, cx| this.step(Forward, cx));
        el = on(el, cx, |this, _: &MoveToPreviousWord, _, cx| {
            // From the start of an item the marker would swallow the move.
            this.doc.is_line_start(this.selection.start) && this.step(Back, cx)
        });
        el = on(el, cx, |this, _: &Copy, _, cx| this.copy(cx));
        el = on(el, cx, |this, _: &Cut, window, cx| {
            this.copy(cx) && this.edit(window, cx, |doc, sel| Some(doc.replace(sel, "")))
        });
        el = on(el, cx, |this, _: &Paste, window, cx| this.paste(window, cx));

        el.on_action(cx.listener(|this, _: &SelectBack, _, cx| this.select(Back, cx)))
            .on_action(cx.listener(|this, _: &SelectForward, _, cx| this.select(Forward, cx)))
            .capture_key_down(cx.listener(Self::on_key_down))
            .capture_any_mouse_down(cx.listener(Self::on_mouse_down))
            .child(
                Textarea::new(&self.input)
                    .appearance(false)
                    .h_full()
                    .text_size(self.text_size)
                    .line_height(self.line_height)
                    .text_color(t.fg)
                    .p_0()
                    .token({
                        let t = t.clone();
                        move |token, _, _| render_token(&t, token)
                    })
                    .on_token_click(move |event, window, cx| {
                        let range = event.range();
                        let id = event.token().id().clone();
                        editor.update(cx, |this, cx| {
                            if id.starts_with("todo") {
                                this.toggle_todo(range, window, cx);
                            } else if matches!(id.as_ref(), "code" | "math" | "image") {
                                // Open it for editing, not to be typed over.
                                this.input.update(cx, |input, cx| {
                                    input.set_selected_range(range.end..range.end, cx)
                                });
                            }
                        });
                    }),
            )
            // After the text box, whose layout this frame it reads.
            .child(
                canvas(
                    move |_, _, cx| {
                        let input = input.read(cx);
                        quotes
                            .iter()
                            .filter_map(|(row, depth)| Some((input.row_bounds(*row)?, *depth)))
                            .collect::<Vec<_>>()
                    },
                    move |_, rows, window, _| {
                        for (row, depth) in rows {
                            for level in 0..depth {
                                let x = row.left() - px(QUOTE_GAP + QUOTE_STEP * level as f32);
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(x, row.top()),
                                        size(px(2.0), row.size.height),
                                    ),
                                    bar,
                                ));
                            }
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
    }
}

/// The editor for `input`, for a view to keep and render.
pub(crate) fn live_editor<V: 'static>(
    input: &Entity<TextareaState>,
    text_size: Pixels,
    line_height: impl Into<DefiniteLength>,
    window: &mut Window,
    cx: &mut Context<V>,
) -> Entity<LiveEditor> {
    cx.new(|cx| LiveEditor::new(input, text_size, line_height, window, cx))
}
