//! The note editor: a plain Markdown text box that shows the note formatted.
//!
//! One text box holds the note's source, so undo, selection, scrolling and
//! input methods are the library's own. After every change [`LiveEditor::sync`]
//! asks `seton_core::logic::live` how the note should look and passes it on:
//! hidden symbols and list markers as inline tokens, styles as decorations.
//! Keys that act on text next to a hidden symbol go through the edit rules in
//! the same module first.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder;
use gpui::{
    Action, App, AppContext, Bounds, Context, DefiniteLength, Entity, EntityInputHandler,
    Focusable, FontStyle, FontWeight, HighlightStyle, Hsla, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, PaintQuad, ParentElement, Pixels,
    Point, Render, ShapedLine, StrikethroughStyle, Styled, Subscription, TextAlign, TextRun,
    UnderlineStyle, Window, canvas, div, fill, point, px, size,
};
use gpui_component::input::{
    Backspace, Copy, Cut, Delete, DeleteToBeginningOfLine, DeleteToEndOfLine, DeleteToNextWordEnd,
    DeleteToPreviousWordStart, Enter, IndentInline, InlineToken, InlineTokenContext,
    InlineTokenError, InlineTokenSpan, InputContent, InputEvent, MoveLeft, MoveRight,
    MoveToPreviousWord, OutdentInline, Paste, RopeExt, TextDecoration, Textarea, TextareaState,
};
use seton_core::logic::live::{Direction, LiveDoc, Style, Token, View};
use seton_core::logic::markup::{InlineStyle, MarkupEdit};

use super::blocks::{Equation, Hit, Layer, Page, render_equation};
use crate::actions::{SelectBack, SelectForward};
use crate::theme::SetonTheme;

/// What each space of indentation adds, and the gap between a list marker and
/// its text. Markers hang left of the text, so wrapped lines stay aligned.
const INDENT_WIDTH: f32 = 10.0;
const MARKER_GAP: f32 = 8.0;
const CHECKBOX: f32 = 14.0;
/// Quote bars hang too.
const QUOTE_GAP: f32 = 14.0;
const QUOTE_STEP: f32 = 6.0;
/// Half a caret blink, as the text box does it.
const BLINK: Duration = Duration::from_millis(500);

pub(crate) struct LiveEditor {
    input: Entity<TextareaState>,
    text_size: Pixels,
    line_height: DefiniteLength,
    doc: LiveDoc,
    /// The selection as of the last [`Self::sync`], to tell moves from edits.
    selection: Range<usize>,
    focused: bool,
    shown: View,
    /// The colour the note is written on, to paint blocks over their source.
    paper: fn(&SetonTheme) -> Hsla,
    /// Room left of the text for list markers and quote bars.
    gutter: Pixels,
    /// Checkboxes drawn last frame, with their source.
    checkboxes: Vec<(Bounds<Pixels>, Range<usize>)>,
    /// Blocks drawn last frame, for the mouse.
    hits: Rc<RefCell<Vec<Hit>>>,
    /// Where a mouse selection that began on a block started.
    drag: Option<usize>,
    /// The last edit or move: the caret in a block blinks from here.
    active_at: Instant,
    equations: RefCell<HashMap<String, Equation>>,
    equation_color: Hsla,
    _subscriptions: Vec<Subscription>,
}

impl LiveEditor {
    pub(crate) fn new(
        input: &Entity<TextareaState>,
        text_size: Pixels,
        line_height: impl Into<DefiniteLength>,
        paper: fn(&SetonTheme) -> Hsla,
        gutter: Pixels,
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
            paper,
            gutter,
            checkboxes: Vec::new(),
            hits: Rc::default(),
            drag: None,
            active_at: Instant::now(),
            equations: RefCell::default(),
            equation_color: Hsla::default(),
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
            // The text box also reports its caret blinking; ours keeps time.
            if focused && self.shown.blocks.iter().any(|b| b.open) {
                cx.notify();
            }
            return;
        }
        self.active_at = Instant::now();
        self.selection = selection.clone();
        self.focused = focused;

        if edited {
            let doc = LiveDoc::parse(&text, caret);
            let fix = caret.and_then(|caret| self.doc.after_typing(&doc, caret));
            self.doc = doc;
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
        self.show(edited, window, cx);
    }

    /// Makes an edit and shows the result.
    fn apply(&mut self, edit: MarkupEdit, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| {
            // The text box widens an edit, and a selection, to whole tokens.
            let cuts = |at: usize| {
                let ix = input.tokens().partition_point(|t| t.range().end <= at);
                input.tokens().get(ix).is_some_and(|t| t.range().start < at)
            };
            let after = edit.range.start + edit.text.len();
            let selection_cuts = |at: usize| {
                if at <= edit.range.start {
                    cuts(at)
                } else {
                    at >= after && cuts(at - after + edit.range.end)
                }
            };
            if cuts(edit.range.start)
                || cuts(edit.range.end)
                || selection_cuts(edit.selection.start)
                || selection_cuts(edit.selection.end)
            {
                let _ = input.set_tokens(InputContent::new(input.value()), cx);
            }
            if edit.changes_text() {
                let range = input.text().offset_to_offset_utf16(edit.range.start)
                    ..input.text().offset_to_offset_utf16(edit.range.end);
                input.replace_text_in_range(Some(range), &edit.text, window, cx);
            }
            input.set_selected_range(edit.selection.clone(), cx);
        });
        let caret = edit.selection.is_empty().then_some(edit.selection.start);
        self.selection = edit.selection;
        self.active_at = Instant::now();
        self.doc = LiveDoc::parse(&self.input.read(cx).value(), caret);
        self.show(true, window, cx);
    }

    /// The text box wraps a line with hidden symbols as if all of it were in
    /// the box's own font, and bold is wider. So with any bold in the note the
    /// box itself is bold and [`Self::show`] marks the rest as regular: such a
    /// line may wrap a little early, but never runs off the edge.
    fn has_bold(&self) -> bool {
        self.shown
            .styles
            .iter()
            .any(|(_, style)| *style == Style::Inline(InlineStyle::Bold))
    }

    fn show(&mut self, edited: bool, window: &mut Window, cx: &mut Context<Self>) {
        let view = self.doc.view(self.selection.clone(), self.focused);
        let selection_split = self.input.read(cx).tokens().len() != view.tokens.len();
        if !edited && !selection_split && view == self.shown {
            // Blocks draw their own caret and selection.
            cx.notify();
            return;
        }
        let body = self.doc.body();
        let content = (!shows(self.input.read(cx).tokens(), body, &view))
            .then(|| tokens(body, &view, window, cx));
        let t = SetonTheme::get(cx);
        let mut styles: Vec<TextDecoration> = view
            .styles
            .iter()
            // Headings are drawn over their source at their own size.
            .filter(|(_, style)| !matches!(style, Style::Heading(_)))
            .map(|(range, style)| TextDecoration::new(range.clone(), highlight(t, *style)))
            .collect();
        styles.extend(regular_text(&view, body.len()).into_iter().map(|range| {
            let regular = HighlightStyle {
                font_weight: Some(FontWeight::NORMAL),
                ..HighlightStyle::default()
            };
            TextDecoration::new(range, regular)
        }));
        self.input.update(cx, |input, cx| {
            if let Some(content) = content
                && let Err(err) = input.set_tokens(content, cx)
            {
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

    /// The source offset under the mouse, and whether a block drew it.
    fn offset_at(&self, position: Point<Pixels>, cx: &Context<Self>) -> (usize, bool) {
        let hits = self.hits.borrow();
        match hits.iter().find_map(|hit| hit.offset_at(position)) {
            Some(offset) => (offset.min(self.doc.body().len()), true),
            None => (
                self.input.read(cx).index_for_mouse_position(position).0,
                false,
            ),
        }
    }

    /// Ctrl/⌘+click follows a link; a plain click edits it. Clicks on a block
    /// go where its text says, not the source under it.
    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let checkbox = self
            .checkboxes
            .iter()
            .find(|(bounds, _)| bounds.contains(&event.position));
        if let Some((_, range)) = checkbox.filter(|_| event.button == MouseButton::Left) {
            let range = range.clone();
            self.toggle_todo(range, window, cx);
            cx.stop_propagation();
            window.prevent_default();
            return;
        }
        let input = self.input.read(cx);
        let text = input.input_bounds();
        if event.button != MouseButton::Left
            || !(text.top()..text.bottom()).contains(&event.position.y)
            || event.position.x > text.right()
        {
            return;
        }
        // Beside the text, a click goes to the start of its line.
        let beside = event.position.x < text.left();
        let position = point(event.position.x.max(text.left()), event.position.y);
        let selection = input.selected_range();
        let (offset, on_block) = self.offset_at(position, cx);
        if event.modifiers.secondary(cx) {
            if let Some(url) = self.doc.link_at(offset) {
                cx.open_url(url);
                cx.stop_propagation();
            }
            return;
        }
        if !on_block && !beside {
            return;
        }
        cx.stop_propagation();
        window.prevent_default();
        self.input.update(cx, |input, cx| input.focus(window, cx));
        let range = match event.click_count {
            _ if event.modifiers.shift => selection.start.min(offset)..selection.end.max(offset),
            1 => offset..offset,
            2 => self.doc.word_at(offset),
            _ => self.doc.line_range(self.doc.line_index(offset)),
        };
        self.drag = (event.click_count == 1).then_some(offset);
        self.input
            .update(cx, |input, cx| input.set_selected_range(range, cx));
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(anchor) = self.drag else { return };
        if event.pressed_button != Some(MouseButton::Left) {
            self.drag = None;
            return;
        }
        let (head, _) = self.offset_at(event.position, cx);
        self.input.update(cx, |input, cx| {
            input.set_selected_range_with_direction(
                anchor.min(head)..anchor.max(head),
                head < anchor,
                cx,
            )
        });
    }

    /// Lays out quote bars and list markers beside this frame's text.
    fn margin(&mut self, window: &mut Window, cx: &mut App) -> Margin {
        let t = SetonTheme::get(cx).clone();
        let input = self.input.read(cx);
        let mut margin = Margin::default();
        self.checkboxes.clear();
        let Some(line_height) = input.line_height() else {
            return margin;
        };
        for (line, depth) in &self.shown.quotes {
            let Some(rows) = input.row_bounds(*line) else {
                continue;
            };
            for level in 0..*depth {
                let x = rows.left() - px(QUOTE_GAP + QUOTE_STEP * level as f32);
                let bar = Bounds::new(point(x, rows.top()), size(px(2.0), rows.size.height));
                margin.boxes.push(fill(bar, t.muted));
            }
        }
        for (line, source, token) in &self.shown.markers {
            let Some(rows) = input.row_bounds(*line) else {
                continue;
            };
            let end = |indent: usize| rows.left() + px(indent as f32 * INDENT_WIDTH - MARKER_GAP);
            let (label, right) = match token {
                Token::Bullet { indent } => ("•".to_string(), end(*indent)),
                Token::Number { indent, number } => (format!("{number}."), end(*indent)),
                Token::Todo { indent, done } => {
                    let side = px(CHECKBOX);
                    let bounds = Bounds::new(
                        point(end(*indent) - side, rows.top() + (line_height - side) / 2.0),
                        size(side, side),
                    );
                    let (inside, edge) = if *done {
                        (t.accent, t.accent)
                    } else {
                        (gpui::transparent_black(), t.muted)
                    };
                    margin.boxes.push(
                        fill(bounds, inside)
                            .corner_radii(px(3.0))
                            .border_widths(px(1.0))
                            .border_color(edge),
                    );
                    self.checkboxes
                        .push((bounds.dilate(px(4.0)), source.clone()));
                    if !done {
                        continue;
                    }
                    ("✓".to_string(), bounds.right() - px(2.0))
                }
                _ => continue,
            };
            let check = matches!(token, Token::Todo { .. });
            let run = TextRun {
                len: label.len(),
                font: gpui::font(if check { &t.ui_font } else { &t.prose_font }.clone()),
                color: if check { t.accent_fg } else { t.ink_soft },
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let text_size = if check { px(11.0) } else { self.text_size };
            let shaped = window
                .text_system()
                .shape_line(label.into(), text_size, &[run], None);
            let origin = point(right - shaped.width(), rows.top());
            margin.labels.push((shaped, origin, line_height));
        }
        margin
    }

    /// Lays out the blocks over this frame's text.
    fn blocks(&mut self, window: &mut Window, cx: &mut App) -> Layer {
        if self.shown.blocks.is_empty() || self.input.read(cx).value() != self.doc.body() {
            self.hits.borrow_mut().clear();
            return Layer::default();
        }
        let t = SetonTheme::get(cx);
        let (paper, color) = ((self.paper)(t), t.fg);
        if self.equation_color != color {
            self.equation_color = color;
            self.equations.borrow_mut().clear();
        }
        let beats = self.active_at.elapsed().as_millis() / BLINK.as_millis();
        let blink = beats.is_multiple_of(2);
        let input = self.input.clone();
        let layer = input.update(cx, |input, cx| {
            let equations = |tex: &str| {
                self.equations
                    .borrow_mut()
                    .entry(tex.to_string())
                    .or_insert_with(|| render_equation(tex, self.text_size, color))
                    .clone()
            };
            let page = Page {
                input,
                doc: &self.doc,
                view: &self.shown,
                text_size: self.text_size,
                paper,
                caret: (self.focused && self.selection.is_empty() && blink)
                    .then_some(self.selection.start),
                selection: self.selection.clone(),
                equations: &equations,
            };
            Layer::new(&page, window, cx)
        });
        let mut layer = layer;
        *self.hits.borrow_mut() = std::mem::take(&mut layer.hits);
        layer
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

/// How much text [`tokens`] checks at a time.
const TOKEN_CHUNK: usize = 2048;

fn inline_token(body: &str, range: &Range<usize>, token: &Token) -> InlineToken {
    InlineToken::new(token_id(token), body[range.clone()].to_string())
        .with_label(token_label(token))
}

/// The view's tokens for the text box.
///
/// Adding a token makes the library walk the text from its start up to that
/// token, which in a long note adds up to seconds. So a long note is put
/// together from its end in a text box of its own, chunk by chunk: each new
/// chunk goes in front, where its tokens are cheap to add, and pushes the
/// finished ones along.
fn tokens(body: &str, view: &View, window: &mut Window, cx: &mut App) -> InputContent {
    let (mut end, mut last) = (body.len(), view.tokens.len());
    if end <= TOKEN_CHUNK || last == 0 {
        return with_tokens(InputContent::new(body.to_string()), body, 0, &view.tokens);
    }
    let bench = cx.new(|cx| TextareaState::new(window, cx));
    while end > 0 {
        let (start, first) = chunk_start(body, view, end);
        let chunk = &view.tokens[first..last];
        bench.update(cx, |bench, cx| {
            bench.replace_text_in_range(Some(0..0), &body[start..end], window, cx);
            bench.set_selected_range(0..0, cx);
            let content = with_tokens(bench.content(), body, start, chunk);
            if let Err(err) = bench.set_tokens(content, cx) {
                log::debug!("live view: {err:?}");
            }
        });
        (end, last) = (start, first);
    }
    bench.read(cx).content()
}

/// Where the chunk that ends at `end` starts, and its first token: at a line
/// start that no token runs across.
fn chunk_start(body: &str, view: &View, end: usize) -> (usize, usize) {
    let mut at = body.floor_char_boundary(end.saturating_sub(TOKEN_CHUNK));
    loop {
        at = body[..at].rfind('\n').map_or(0, |newline| newline + 1);
        let first = view.tokens.partition_point(|(range, _)| range.end <= at);
        match view.tokens.get(first) {
            Some((range, _)) if range.start < at => at = range.start,
            _ => return (at, first),
        }
    }
}

/// Adds tokens to `content`, which holds `body` from `start` on. One the text
/// box can't draw as a unit stays as source, which takes trying them one by one.
fn with_tokens(
    content: InputContent,
    body: &str,
    start: usize,
    tokens: &[(Range<usize>, Token)],
) -> InputContent {
    let add = |content: InputContent, (range, token): &(Range<usize>, Token)| {
        content.with_token(
            range.start - start..range.end - start,
            inline_token(body, range, token),
        )
    };
    tokens
        .iter()
        .try_fold(content.clone(), add)
        .unwrap_or_else(|_: InlineTokenError| {
            tokens.iter().fold(content, |content, token| {
                add(content.clone(), token).unwrap_or(content)
            })
        })
}

/// Whether the text box shows these tokens already: it moves them along with
/// the text, so most typing changes nothing.
fn shows(shown: &[InlineTokenSpan], body: &str, view: &View) -> bool {
    shown.len() == view.tokens.len()
        && shown
            .iter()
            .zip(&view.tokens)
            .all(|(span, (range, token))| {
                span.range() == *range && *span.token() == inline_token(body, range, token)
            })
}

/// Everything but the bold text, if there is any (see [`LiveEditor::has_bold`]).
fn regular_text(view: &View, len: usize) -> Vec<Range<usize>> {
    let mut bold: Vec<Range<usize>> = view
        .styles
        .iter()
        .filter(|(_, style)| *style == Style::Inline(InlineStyle::Bold))
        .map(|(range, _)| range.clone())
        .collect();
    if bold.is_empty() {
        return bold;
    }
    bold.sort_by_key(|range| range.start);
    let mut regular = Vec::with_capacity(bold.len() + 1);
    let mut at = 0;
    for range in bold.into_iter().chain(std::iter::once(len..len)) {
        if at < range.start {
            regular.push(at..range.start);
        }
        at = at.max(range.end);
    }
    regular
}

/// What hangs left of the text.
#[derive(Default)]
struct Margin {
    boxes: Vec<PaintQuad>,
    labels: Vec<(ShapedLine, Point<Pixels>, Pixels)>,
}

impl Margin {
    fn paint(self, window: &mut Window, cx: &mut App) {
        for quad in self.boxes {
            window.paint_quad(quad);
        }
        for (label, origin, line_height) in &self.labels {
            let _ = label.paint(*origin, *line_height, TextAlign::Left, None, window, cx);
        }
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
    let line = token.line_height();
    let el = div().flex().items_center().h(line).flex_none();
    let label = token.token().label().clone();
    match kind.as_str() {
        "code" => el.child(
            div()
                .px(px(4.0))
                .mx(px(1.0))
                .rounded(px(4.0))
                .bg(t.hover)
                .font_family(t.mono_font.clone())
                .text_size(gpui::rems(0.95))
                .child(label),
        ),
        "math" => el.italic().child(label),
        "image" => el.child(
            div()
                .px(px(6.0))
                .rounded(px(4.0))
                .border_1()
                .border_color(t.hairline)
                .text_color(t.ink_soft)
                .text_size(t.small_size)
                .child(label),
        ),
        // Markers are painted in the margin.
        _ => el.w(px(indent * INDENT_WIDTH)),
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
        let (editor, fg) = (cx.entity(), t.fg);
        let mut el = div().size_full().pl(self.gutter);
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
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .capture_any_mouse_up(cx.listener(|this, _, _, _| this.drag = None))
            .child(
                div()
                    .relative()
                    .size_full()
                    .child(
                        Textarea::new(&self.input)
                            .appearance(false)
                            .h_full()
                            .text_size(self.text_size)
                            .line_height(self.line_height)
                            .text_color(fg)
                            .p_0()
                            .when(self.has_bold(), |el| el.font_weight(FontWeight::BOLD))
                            .token(move |token, _, _| render_token(&t, token))
                            .on_token_click(move |event, _, cx| {
                                let range = event.range();
                                let id = event.token().id().clone();
                                editor.update(cx, |this, cx| {
                                    if matches!(id.as_ref(), "code" | "math" | "image") {
                                        // Open it for editing, not to be typed over.
                                        this.input.update(cx, |input, cx| {
                                            input.set_selected_range(range.end..range.end, cx)
                                        });
                                    }
                                });
                            }),
                    )
                    // After the text box, whose layout this frame they read.
                    .child(
                        canvas(
                            {
                                let editor = cx.entity();
                                move |_, window, cx| {
                                    editor.update(cx, |this, cx| this.margin(window, cx))
                                }
                            },
                            |_, margin, window, cx| margin.paint(window, cx),
                        )
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                    )
                    .child(
                        canvas(
                            {
                                let editor = cx.entity();
                                move |_, window, cx| {
                                    editor.update(cx, |this, cx| this.blocks(window, cx))
                                }
                            },
                            |bounds, layer, window, cx| layer.paint(bounds, window, cx),
                        )
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                    ),
            )
    }
}

/// The editor for `input`, for a view to keep and render.
pub(crate) fn live_editor<V: 'static>(
    input: &Entity<TextareaState>,
    text_size: Pixels,
    line_height: impl Into<DefiniteLength>,
    paper: fn(&SetonTheme) -> Hsla,
    gutter: Pixels,
    window: &mut Window,
    cx: &mut Context<V>,
) -> Entity<LiveEditor> {
    cx.new(|cx| LiveEditor::new(input, text_size, line_height, paper, gutter, window, cx))
}
