//! Markdown formatting shortcuts: toggling inline styles and block prefixes
//! on a selection.
//!
//! Everything here is a pure function from `(body, selection)` to one
//! [`MarkupEdit`], so the UI applies a single replacement and undo takes a
//! single step. Offsets are UTF-8 byte offsets.
//!
//! Styles are located with a Markdown parser, the same one [`super::live`]
//! shows the note with, so "already bold" means what looks bold.

use std::ops::Range;

use markdown::{
    ParseOptions,
    mdast::{AlignKind, Node},
};

use super::math::{inline_tex, math_spans};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InlineStyle {
    Bold,
    Italic,
    Strikethrough,
    /// Markdown has no underline, so this is written as `<u>…</u>`.
    Underline,
}

impl InlineStyle {
    pub(super) fn open(self) -> &'static str {
        match self {
            Self::Bold => "**",
            Self::Italic => "*",
            Self::Strikethrough => "~~",
            Self::Underline => "<u>",
        }
    }

    pub(super) fn close(self) -> &'static str {
        match self {
            Self::Underline => "</u>",
            _ => self.open(),
        }
    }

    /// Whether `text` starts (`close`) or ends (`open`) with this style's own
    /// marker. A run of asterisks is read as bold pairs plus an odd italic.
    fn marks(self, stars: usize, literal: bool) -> bool {
        match self {
            Self::Bold => stars >= 2,
            Self::Italic => stars % 2 == 1,
            _ => literal,
        }
    }

    fn from_tag(name: &str) -> Option<Self> {
        Some(match name {
            "b" | "strong" => Self::Bold,
            "i" | "em" => Self::Italic,
            "s" | "del" | "strike" => Self::Strikethrough,
            "u" | "ins" => Self::Underline,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockStyle {
    Quote,
    Bullets,
    Numbers,
}

/// Replace `range` with `text`, then select `selection` (offsets in the new
/// body). When only the caret moves, `range` and `text` are both empty.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkupEdit {
    pub range: Range<usize>,
    pub text: String,
    pub selection: Range<usize>,
}

impl MarkupEdit {
    fn move_caret(to: usize) -> Self {
        Self {
            range: to..to,
            text: String::new(),
            selection: to..to,
        }
    }

    /// The smallest edit that turns `old` into `new`.
    pub(super) fn between(old: &str, new: &str, selection: Range<usize>) -> Self {
        let mut start = old
            .bytes()
            .zip(new.bytes())
            .take_while(|(a, b)| a == b)
            .count();
        while !old.is_char_boundary(start) || !new.is_char_boundary(start) {
            start -= 1;
        }
        let mut tail = old[start..]
            .bytes()
            .rev()
            .zip(new[start..].bytes().rev())
            .take_while(|(a, b)| a == b)
            .count();
        while !old.is_char_boundary(old.len() - tail) || !new.is_char_boundary(new.len() - tail) {
            tail -= 1;
        }
        Self {
            range: start..old.len() - tail,
            text: new[start..new.len() - tail].to_string(),
            selection,
        }
    }

    /// `body` with this edit made.
    pub fn applied(&self, body: &str) -> String {
        let mut new = body.to_string();
        new.replace_range(self.range.clone(), &self.text);
        new
    }

    pub fn changes_text(&self) -> bool {
        !self.range.is_empty() || !self.text.is_empty()
    }
}

// ── edits ───────────────────────────────────────────────────────────────

/// One replacement in the old body. `push` says whether a caret sitting
/// exactly where text is inserted ends up after it.
#[derive(Clone, Debug)]
struct Edit {
    range: Range<usize>,
    text: String,
    push: bool,
}

impl Edit {
    fn insert(at: usize, text: impl Into<String>, push: bool) -> Self {
        Self {
            range: at..at,
            text: text.into(),
            push,
        }
    }

    fn delete(range: Range<usize>) -> Self {
        Self {
            range,
            text: String::new(),
            push: true,
        }
    }
}

fn sort_edits(edits: &mut [Edit]) {
    // Stable: insertions at one offset keep the order they were planned in,
    // ahead of a deletion that starts there.
    edits.sort_by_key(|e| (e.range.start, !e.range.is_empty()));
}

fn apply(body: &str, edits: &[Edit]) -> String {
    let mut out = String::with_capacity(body.len() + 16);
    let mut at = 0;
    for e in edits {
        out.push_str(&body[at..e.range.start]);
        out.push_str(&e.text);
        at = e.range.end;
    }
    out.push_str(&body[at..]);
    out
}

fn map_offset(edits: &[Edit], offset: usize) -> usize {
    let mut delta = 0isize;
    for e in edits {
        if e.range.start > offset {
            break;
        }
        if e.range.is_empty() {
            if e.range.start < offset || e.push {
                delta += e.text.len() as isize;
            }
        } else if e.range.end <= offset {
            delta += e.text.len() as isize - e.range.len() as isize;
        } else if e.range.start < offset || !e.text.is_empty() {
            // Inside replaced text: land right after the replacement.
            delta += e.text.len() as isize - (offset - e.range.start) as isize;
        }
    }
    (offset as isize + delta) as usize
}

fn finish(body: &str, mut edits: Vec<Edit>, selection: Range<usize>) -> Option<MarkupEdit> {
    if edits.is_empty() {
        return None;
    }
    sort_edits(&mut edits);
    let start = edits.iter().map(|e| e.range.start).min()?;
    let end = edits.iter().map(|e| e.range.end).max()?;
    let new_body = apply(body, &edits);
    let tail = body.len() - end;
    let from = map_offset(&edits, selection.start);
    let to = map_offset(&edits, selection.end).max(from);
    Some(MarkupEdit {
        range: start..end,
        text: new_body[start..new_body.len() - tail].to_string(),
        selection: from..to,
    })
}

// ── reading the document ────────────────────────────────────────────────

/// An inline construct. `style: None` is one that must stay whole (code,
/// links, images, math).
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Span {
    pub(super) style: Option<InlineStyle>,
    pub(super) outer: Range<usize>,
    pub(super) inner: Range<usize>,
}

impl Span {
    pub(super) fn opener(&self) -> Range<usize> {
        self.outer.start..self.inner.start
    }

    pub(super) fn closer(&self) -> Range<usize> {
        self.inner.end..self.outer.end
    }
}

/// An inline construct drawn as a unit, or a link around its label.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Atom {
    pub(super) outer: Range<usize>,
    /// A link's label; empty for the rest.
    pub(super) inner: Range<usize>,
    pub(super) kind: AtomKind,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum AtomKind {
    Link(String),
    Code(String),
    Math(String),
    Image(String),
    /// A backslash before punctuation; `inner` is the punctuation.
    Escape,
}

/// A block that looks nothing like its source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    Heading(u8),
    Code {
        lang: String,
        /// Whether the last line is the closing fence.
        closed: bool,
    },
    Math(String),
    /// The source of every cell, the header row first.
    Table {
        align: Vec<Align>,
        rows: Vec<Vec<Range<usize>>>,
    },
    Rule,
    Image {
        url: String,
        alt: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Default)]
pub(super) struct Doc {
    pub(super) spans: Vec<Span>,
    /// Inline content of each paragraph, heading and table cell.
    pub(super) leaves: Vec<Range<usize>>,
    /// Links, code, images and equations.
    pub(super) atoms: Vec<Atom>,
    /// Blocks the editor can draw finished, with their source.
    pub(super) blocks: Vec<(Range<usize>, Block)>,
    /// Blocks where Markdown has no effect.
    pub(super) verbatim: Vec<Range<usize>>,
}

fn span_of(node: &Node) -> Range<usize> {
    node.position()
        .map(|p| p.start.offset..p.end.offset)
        .unwrap_or_default()
}

fn children_range(children: &[Node]) -> Option<Range<usize>> {
    Some(span_of(children.first()?).start..span_of(children.last()?).end)
}

/// `(is_closing, name)` of a raw inline tag such as `<u>` or `</u>`.
fn tag_of(node: &Node) -> Option<(bool, String)> {
    let Node::Html(html) = node else { return None };
    let tag = html.value.strip_prefix('<')?.strip_suffix('>')?;
    let (closing, tag) = match tag.strip_prefix('/') {
        Some(rest) => (true, rest),
        None => (false, tag),
    };
    let name = tag.split(|c: char| c.is_whitespace()).next()?;
    Some((closing, name.to_ascii_lowercase()))
}

impl Doc {
    pub(super) fn parse(body: &str) -> Self {
        let mut doc = Self::default();
        // Equations go by Seton's own rules, which know amounts from TeX: the
        // Markdown parser sees them as plain words of the same length.
        let math = math_spans(body);
        let mut masked = std::borrow::Cow::Borrowed(body);
        for span in &math {
            let blank: String = body[span.range.clone()]
                .bytes()
                .map(|b| if b == b'\n' { '\n' } else { 'x' })
                .collect();
            masked.to_mut().replace_range(span.range.clone(), &blank);
            if span.display && fills_lines(body, &span.range) {
                doc.verbatim.push(span.range.clone());
                doc.blocks
                    .push((span.range.clone(), Block::Math(span.tex.clone())));
            } else {
                doc.spans.push(Span {
                    style: None,
                    outer: span.range.clone(),
                    inner: span.range.start..span.range.start,
                });
                if let Some(text) = inline_tex(&span.tex) {
                    doc.push_atom(span.range.clone(), None, AtomKind::Math(text));
                }
            }
        }
        // Parsing only fails for MDX, which is off.
        if let Ok(root) = markdown::to_mdast(&masked, &ParseOptions::gfm()) {
            doc.walk(&masked, &root);
        }
        doc.atoms.sort_by_key(|a| a.outer.start);
        doc
    }

    fn push_atom(&mut self, outer: Range<usize>, inner: Option<Range<usize>>, kind: AtomKind) {
        self.atoms.push(Atom {
            inner: inner.unwrap_or(outer.start..outer.start),
            outer,
            kind,
        });
    }

    fn walk(&mut self, body: &str, node: &Node) {
        let outer = span_of(node);
        let mut push = |style, inner| {
            self.spans.push(Span {
                style,
                outer: outer.clone(),
                inner,
            })
        };
        match node {
            Node::Paragraph(_) | Node::Heading(_) | Node::TableCell(_) => {
                if let Some(range) = node.children().and_then(|c| children_range(c)) {
                    self.leaves.push(range);
                }
            }
            Node::Code(code) => {
                self.verbatim.push(outer.clone());
                let source = &body[outer.clone()];
                let fence = source.trim_start().chars().next();
                if fills_lines(body, &outer) && matches!(fence, Some('`' | '~')) {
                    let last = source.lines().last().unwrap_or_default().trim();
                    let closed = source.contains('\n')
                        && last.len() >= 3
                        && last.chars().all(|c| Some(c) == fence);
                    let lang = code.lang.clone().unwrap_or_default();
                    self.blocks.push((outer, Block::Code { lang, closed }));
                }
                return;
            }
            Node::ThematicBreak(_) => {
                if fills_lines(body, &outer) {
                    self.blocks.push((outer, Block::Rule));
                }
                return;
            }
            Node::Table(table) if fills_lines(body, &outer) => {
                let align = table.align.iter().map(|a| match a {
                    AlignKind::Center => Align::Center,
                    AlignKind::Right => Align::Right,
                    AlignKind::Left | AlignKind::None => Align::Left,
                });
                let cell = |cell: &Node| {
                    let at = span_of(cell).start;
                    let content = cell.children().and_then(|c| children_range(c));
                    content.unwrap_or_else(|| {
                        let bar = usize::from(body[at..].starts_with('|'));
                        at + bar..at + bar
                    })
                };
                let row = |row: &Node| {
                    let cells = row.children().map(|c| c.as_slice()).unwrap_or_default();
                    cells.iter().map(cell).collect()
                };
                self.blocks.push((
                    outer.clone(),
                    Block::Table {
                        align: align.collect(),
                        rows: table.children.iter().map(row).collect(),
                    },
                ));
            }
            Node::Html(_) => {
                self.verbatim.push(outer);
                return;
            }
            Node::Strong(_) => push(Some(InlineStyle::Bold), outer.start + 2..outer.end - 2),
            Node::Emphasis(_) => push(Some(InlineStyle::Italic), outer.start + 1..outer.end - 1),
            Node::Delete(_) => {
                let n = if body[outer.clone()].starts_with("~~") {
                    2
                } else {
                    1
                };
                push(
                    Some(InlineStyle::Strikethrough),
                    outer.start + n..outer.end - n,
                );
            }
            Node::Text(_) => return self.find_escapes(body, outer),
            Node::Link(_) | Node::LinkReference(_) => {
                let inner = node
                    .children()
                    .and_then(|c| children_range(c))
                    .filter(|_| body[outer.clone()].starts_with('['))
                    .unwrap_or(outer.start..outer.start);
                push(None, inner.clone());
                if let Node::Link(link) = node {
                    // A bare address is its own label.
                    let label = match body.as_bytes()[outer.start] {
                        b'[' => inner,
                        b'<' => outer.start + 1..outer.end - 1,
                        _ => outer.clone(),
                    };
                    if !label.is_empty() {
                        self.push_atom(outer, Some(label), AtomKind::Link(link.url.clone()));
                    }
                }
            }
            Node::InlineCode(_)
            | Node::Image(_)
            | Node::ImageReference(_)
            | Node::FootnoteReference(_) => {
                push(None, outer.start..outer.start);
                let kind = match node {
                    Node::InlineCode(code) => AtomKind::Code(code.value.clone()),
                    Node::Image(image) => AtomKind::Image(image.alt.clone()),
                    _ => return,
                };
                self.push_atom(outer, None, kind);
                return;
            }
            _ => {}
        }
        if let Node::Paragraph(paragraph) = node
            && let [Node::Image(image)] = paragraph.children.as_slice()
            && fills_lines(body, &span_of(node))
        {
            let (url, alt) = (image.url.clone(), image.alt.clone());
            self.blocks.push((span_of(node), Block::Image { url, alt }));
        }

        let Some(children) = node.children() else {
            return;
        };
        let inline = !matches!(
            node,
            Node::Root(_) | Node::Blockquote(_) | Node::List(_) | Node::ListItem(_)
        );
        for (ix, child) in children.iter().enumerate() {
            if inline && matches!(child, Node::Html(_)) {
                self.pair_tag(children, ix);
            } else {
                self.walk(body, child);
            }
        }
    }

    fn find_escapes(&mut self, body: &str, text: Range<usize>) {
        let bytes = body[text.clone()].as_bytes();
        let mut ix = 0;
        while ix + 1 < bytes.len() {
            if bytes[ix] != b'\\' || !bytes[ix + 1].is_ascii_punctuation() {
                ix += 1;
                continue;
            }
            let at = text.start + ix;
            self.push_atom(at..at + 2, Some(at + 1..at + 2), AtomKind::Escape);
            ix += 2;
        }
    }

    /// Raw tags arrive as separate siblings; pair `<u>` with its `</u>`.
    fn pair_tag(&mut self, siblings: &[Node], ix: usize) {
        let Some((false, name)) = tag_of(&siblings[ix]) else {
            return;
        };
        let Some(style) = InlineStyle::from_tag(&name) else {
            return;
        };
        let mut depth = 1;
        for node in &siblings[ix + 1..] {
            match tag_of(node) {
                Some((closing, other)) if other == name => {
                    depth += if closing { -1 } else { 1 };
                }
                _ => {}
            }
            if depth == 0 {
                let (open, close) = (span_of(&siblings[ix]), span_of(node));
                self.spans.push(Span {
                    style: Some(style),
                    outer: open.start..close.end,
                    inner: open.end..close.start,
                });
                return;
            }
        }
    }

    fn styled(&self, style: InlineStyle) -> impl Iterator<Item = &Span> {
        self.spans.iter().filter(move |s| s.style == Some(style))
    }

    fn is_marker(&self, offset: usize) -> bool {
        self.spans
            .iter()
            .filter(|s| s.style.is_some())
            .any(|s| s.opener().contains(&offset) || s.closer().contains(&offset))
    }

    /// Offsets of the characters in `range` a reader sees, without spaces.
    fn visible<'a>(
        &'a self,
        body: &'a str,
        range: Range<usize>,
    ) -> impl Iterator<Item = usize> + 'a {
        let start = range.start;
        body.get(range)
            .unwrap_or("")
            .char_indices()
            .filter(|(_, c)| !c.is_whitespace())
            .map(move |(ix, _)| start + ix)
            .filter(|at| !self.is_marker(*at))
    }

    fn has_visible(&self, body: &str, range: Range<usize>) -> bool {
        range.start < range.end && self.visible(body, range).next().is_some()
    }

    /// Whether everything visible in `range` already has `style`.
    fn is_styled(&self, body: &str, range: Range<usize>, style: InlineStyle) -> bool {
        self.has_visible(body, range.clone())
            && self
                .visible(body, range)
                .all(|at| self.styled(style).any(|s| s.inner.contains(&at)))
    }

    fn is_verbatim(&self, offset: usize) -> bool {
        self.verbatim
            .iter()
            .any(|r| r.start <= offset && offset <= r.end)
            || self.spans.iter().any(|s| {
                s.style.is_none()
                    && s.inner.is_empty()
                    && s.outer.start < offset
                    && offset < s.outer.end
            })
    }
}

/// Whether `range` is whole lines with nothing before or after it.
fn fills_lines(body: &str, range: &Range<usize>) -> bool {
    let before = body[..range.start].rsplit('\n').next().unwrap_or("");
    let after = body[range.end..].split('\n').next().unwrap_or("");
    before.trim().is_empty() && after.trim().is_empty()
}

fn trim(body: &str, range: Range<usize>) -> Range<usize> {
    let text = &body[range.clone()];
    let start = range.start + (text.len() - text.trim_start().len());
    let end = start + text.trim().len();
    start..end
}

/// Markdown ignores a marker with a letter on its outer side and punctuation
/// on its inner side ("foo**(bar)**"). Leave the punctuation at both ends out
/// then ("foo(**bar**)").
fn trim_punctuation(body: &str, doc: &Doc, range: Range<usize>) -> Range<usize> {
    let is_letter = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    let is_punctuation = |(at, c): (usize, char)| {
        !c.is_alphanumeric() && !c.is_whitespace() && !doc.is_marker(range.start + at)
    };
    let text = &body[range.clone()];
    let glued_start = is_letter(body[..range.start].chars().next_back())
        && text.char_indices().next().is_some_and(is_punctuation);
    let glued_end = is_letter(body[range.end..].chars().next())
        && text.char_indices().next_back().is_some_and(is_punctuation);
    if !glued_start && !glued_end {
        return range;
    }
    let mut kept = text.char_indices().filter(|c| !is_punctuation(*c));
    let Some((start, first)) = kept.next() else {
        return range.start..range.start;
    };
    let (last_at, last) = kept.next_back().unwrap_or((start, first));
    trim(
        body,
        range.start + start..range.start + last_at + last.len_utf8(),
    )
}

fn clip(a: &Range<usize>, b: &Range<usize>) -> Range<usize> {
    let start = a.start.max(b.start);
    start..a.end.min(b.end).max(start)
}

fn contains(outer: &Range<usize>, inner: &Range<usize>) -> bool {
    outer.start <= inner.start && inner.end <= outer.end
}

fn overlaps(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}

// ── inline styles ───────────────────────────────────────────────────────

/// Toggles `style` on the selection, or on the word at the caret when nothing
/// is selected. With no word there, inserts an empty pair to type into.
pub fn toggle_inline(
    body: &str,
    selection: Range<usize>,
    style: InlineStyle,
) -> Option<MarkupEdit> {
    body.get(selection.clone())?;
    let doc = Doc::parse(body);
    if selection.is_empty() {
        return toggle_at_caret(body, &doc, selection.start, style);
    }

    // Markers can't span blocks, so each paragraph gets its own pair.
    let targets: Vec<Range<usize>> = doc
        .leaves
        .iter()
        .map(|leaf| {
            let target = trim(body, clip(leaf, &selection));
            match style {
                InlineStyle::Underline => target,
                _ => trim_punctuation(body, &doc, target),
            }
        })
        .filter(|t| doc.has_visible(body, t.clone()))
        .collect();
    let (first, last) = (targets.first()?, targets.last()?);
    let selection = first.start..last.end;

    let mut edits = Vec::new();
    if targets
        .iter()
        .all(|t| doc.is_styled(body, t.clone(), style))
    {
        for target in &targets {
            remove_style(body, &doc, target, style, &mut edits);
        }
    } else {
        for target in &targets {
            if !doc.is_styled(body, target.clone(), style) {
                add_style(&doc, target.clone(), style, false, &mut edits);
            }
        }
    }
    finish_style(body, &doc, edits, selection)
}

/// Drops the edit if Markdown would show its markers as plain text, as when
/// the styled text is glued to something else ("word`code`").
fn finish_style(
    body: &str,
    doc: &Doc,
    edits: Vec<Edit>,
    selection: Range<usize>,
) -> Option<MarkupEdit> {
    let edit = finish(body, edits, selection)?;
    let mut new_body = body.to_string();
    new_body.replace_range(edit.range.clone(), &edit.text);
    let new_doc = Doc::parse(&new_body);
    (visible_text(body, doc) == visible_text(&new_body, &new_doc)).then_some(edit)
}

fn add_style(
    doc: &Doc,
    mut target: Range<usize>,
    style: InlineStyle,
    caret: bool,
    edits: &mut Vec<Edit>,
) {
    // Grow until no other construct is cut in half, and touching runs of the
    // same style are merged into this one.
    loop {
        let before = target.clone();
        for span in &doc.spans {
            let same = span.style == Some(style);
            let touches = overlaps(&span.outer, &target)
                || (same && (span.outer.end == target.start || span.outer.start == target.end));
            if touches
                && !contains(&target, &span.outer)
                && (same || !contains(&span.inner, &target))
            {
                target = target.start.min(span.outer.start)..target.end.max(span.outer.end);
            }
        }
        if target == before {
            break;
        }
    }
    edits.push(Edit::insert(target.start, style.open(), true));
    for span in doc.styled(style).filter(|s| contains(&target, &s.outer)) {
        edits.push(Edit::delete(span.opener()));
        edits.push(Edit::delete(span.closer()));
    }
    edits.push(Edit::insert(target.end, style.close(), caret));
}

fn remove_style(
    body: &str,
    doc: &Doc,
    target: &Range<usize>,
    style: InlineStyle,
    edits: &mut Vec<Edit>,
) {
    for span in doc.styled(style) {
        let part = clip(target, &span.inner);
        if !doc.has_visible(body, part.clone()) {
            continue;
        }
        match split_span(body, doc, span, &part, style) {
            Some(split) => edits.extend(split),
            None => {
                edits.push(Edit::delete(span.opener()));
                edits.push(Edit::delete(span.closer()));
            }
        }
    }
}

/// Edits that clear `style` from `part` and keep it on the rest of `span`.
/// `None` when nothing else is left in the span, or when the split would not
/// read back as Markdown; the whole span is then unwrapped instead.
fn split_span(
    body: &str,
    doc: &Doc,
    span: &Span,
    part: &Range<usize>,
    style: InlineStyle,
) -> Option<Vec<Edit>> {
    let left = trim(body, span.inner.start..part.start);
    let right = trim(body, part.end..span.inner.end);
    let keep_left = doc.has_visible(body, left.clone());
    let keep_right = doc.has_visible(body, right.clone());
    if !keep_left && !keep_right {
        return None;
    }
    let mut edits = Vec::new();
    if keep_left {
        edits.push(Edit::insert(left.end, style.close(), true));
    } else {
        edits.push(Edit::delete(span.opener()));
    }
    if keep_right {
        edits.push(Edit::insert(right.start, style.open(), false));
    } else {
        edits.push(Edit::delete(span.closer()));
    }

    let mut sorted = edits.clone();
    // Here offsets stand for characters, which always move with an insertion.
    sorted.iter_mut().for_each(|e| e.push = true);
    sort_edits(&mut sorted);
    let new_body = apply(body, &sorted);
    let new_doc = Doc::parse(&new_body);
    let ok = |range: &Range<usize>, styled: bool| {
        doc.visible(body, range.clone()).all(|old| {
            let new = map_offset(&sorted, old);
            !new_doc.is_marker(new)
                && new_doc.styled(style).any(|s| s.inner.contains(&new)) == styled
        })
    };
    let unchanged = visible_text(body, doc) == visible_text(&new_body, &new_doc);
    (unchanged && ok(part, false) && ok(&left, true) && ok(&right, true)).then_some(edits)
}

fn visible_text(body: &str, doc: &Doc) -> String {
    doc.visible(body, 0..body.len())
        .filter_map(|at| body[at..].chars().next())
        .collect()
}

pub(super) fn is_word_char(c: char) -> bool {
    // Combining accents belong to the letter before them.
    c.is_alphanumeric() || c == '_' || ('\u{300}'..='\u{36f}').contains(&c)
}

/// The word touching `caret`, keeping inner apostrophes ("don't").
fn word_at(body: &str, caret: usize) -> Range<usize> {
    let is_apostrophe = |c: char| c == '\'' || c == '’';
    let mut start = caret;
    let mut back = body[..caret].chars().rev().peekable();
    while let Some(c) = back.next() {
        let inner = is_apostrophe(c)
            && back.peek().is_some_and(|c| is_word_char(*c))
            && body[start..].chars().next().is_some_and(is_word_char);
        if !is_word_char(c) && !inner {
            break;
        }
        start -= c.len_utf8();
    }
    let mut end = caret;
    let mut ahead = body[caret..].chars().peekable();
    while let Some(c) = ahead.next() {
        let inner = is_apostrophe(c)
            && ahead.peek().is_some_and(|c| is_word_char(*c))
            && body[..end].chars().next_back().is_some_and(is_word_char);
        if !is_word_char(c) && !inner {
            break;
        }
        end += c.len_utf8();
    }
    start..end
}

fn toggle_at_caret(body: &str, doc: &Doc, caret: usize, style: InlineStyle) -> Option<MarkupEdit> {
    let (before, after) = body.split_at(caret);
    let (open, close) = (style.open(), style.close());
    let stars_before = before.len() - before.trim_end_matches('*').len();
    let stars_after = after.len() - after.trim_start_matches('*').len();

    if doc.is_verbatim(caret) && !(stars_before > 0 && stars_after > 0) {
        return None;
    }

    // An empty pair around the caret: the shortcut was pressed twice.
    if style.marks(
        stars_before.min(stars_after),
        before.ends_with(open) && after.starts_with(close),
    ) {
        return finish(
            body,
            vec![
                Edit::delete(caret - open.len()..caret),
                Edit::delete(caret..caret + close.len()),
            ],
            caret..caret,
        );
    }

    // Leaving a run with a space typed before its closing marker
    // ("**bold |**"), which Markdown would not read as bold: move the space
    // outside.
    let trimmed = before.trim_end_matches([' ', '\t']).len();
    if trimmed < caret && style.marks(stars_after, after.starts_with(close)) {
        let edits = vec![
            Edit::insert(trimmed, close, true),
            Edit::delete(caret..caret + close.len()),
        ];
        let fixed = Doc::parse(&apply(body, &edits));
        if fixed
            .styled(style)
            .any(|s| s.outer.end == trimmed + close.len())
        {
            return finish(body, edits, caret..caret);
        }
    }

    let word_before = before.chars().next_back().is_some_and(is_word_char);
    let word_after = after.chars().next().is_some_and(is_word_char);
    let around = doc
        .styled(style)
        .filter(|s| {
            (s.outer.start < caret || (s.outer.start == caret && !word_before))
                && (caret < s.outer.end || (s.outer.end == caret && !word_after))
        })
        .min_by_key(|s| s.outer.len());
    if let Some(span) = around {
        // Finished typing the styled words: step past the closing marker.
        let at_end = caret > span.inner.start
            && caret <= span.inner.end
            && (caret..span.inner.end).all(|at| doc.is_marker(at));
        if at_end {
            return Some(MarkupEdit::move_caret(span.outer.end));
        }
        return finish(
            body,
            vec![Edit::delete(span.opener()), Edit::delete(span.closer())],
            caret..caret,
        );
    }

    // Right after a styled word ("*word*|"), the word is still the target.
    let mut anchor = caret;
    if !word_after {
        while let Some(span) = doc
            .spans
            .iter()
            .find(|s| s.style.is_some() && s.outer.end == anchor && !s.inner.is_empty())
        {
            anchor = span.inner.end;
        }
    }
    let word = word_at(body, anchor);
    let mut edits = Vec::new();
    if doc.leaves.iter().any(|leaf| !clip(leaf, &word).is_empty()) {
        add_style(doc, word, style, true, &mut edits);
        return finish_style(body, doc, edits, caret..caret);
    }

    edits.push(Edit::insert(caret, open, true));
    edits.push(Edit::insert(caret, close, false));
    finish(body, edits, caret..caret)
}

// ── quotes and lists ────────────────────────────────────────────────────

#[derive(Clone, Debug)]
pub(super) struct Line {
    pub(super) range: Range<usize>,
    /// Every `>` prefix, e.g. `> > `. Empty when the line isn't quoted.
    pub(super) quote: Range<usize>,
    /// Just the outermost `> `.
    outer_quote: Range<usize>,
    /// List marker with its following space, after quote and indentation.
    pub(super) marker: Range<usize>,
    /// `Some` for numbered items.
    pub(super) number: Option<u64>,
    /// Indentation between the quote prefix and the text or marker.
    pub(super) indent: usize,
    pub(super) blank: bool,
}

impl Line {
    fn parse(body: &str, range: Range<usize>) -> Self {
        let text = &body[range.clone()];
        let mut at = 0;
        let mut outer = 0;
        loop {
            let rest = &text[at..];
            let pad = rest.len() - rest.trim_start_matches(' ').len();
            if pad > 3 || !rest[pad..].starts_with('>') {
                break;
            }
            at += pad + 1;
            if text[at..].starts_with(' ') {
                at += 1;
            }
            if outer == 0 {
                outer = at;
            }
        }
        let rest = &text[at..];
        let content = rest.trim_start_matches([' ', '\t']);
        let indent = rest.len() - content.len();
        let from = range.start + at + indent;
        let (len, number) = list_marker(content);
        Self {
            quote: range.start..range.start + at,
            outer_quote: range.start..range.start + outer,
            marker: from..from + len,
            number,
            indent,
            blank: content.is_empty(),
            range,
        }
    }

    pub(super) fn is_list(&self) -> bool {
        !self.marker.is_empty()
    }

    fn has(&self, style: BlockStyle) -> bool {
        match style {
            BlockStyle::Quote => !self.quote.is_empty(),
            BlockStyle::Bullets => self.is_list() && self.number.is_none(),
            BlockStyle::Numbers => self.number.is_some(),
        }
    }

    /// Ordinary text that Markdown would pull into a quote or list item
    /// ending on the line above.
    fn is_loose_text(&self, body: &str) -> bool {
        let text = &body[self.quote.end..self.range.end];
        !self.blank
            && !self.is_list()
            && self.indent == 0
            && !is_rule(text)
            && !["#", "```", "~~~", "$$"]
                .iter()
                .any(|p| text.starts_with(p))
    }
}

/// `---`, `* * *` and friends.
fn is_rule(text: &str) -> bool {
    let mut chars = text.chars().filter(|c| !c.is_whitespace());
    let Some(first @ ('-' | '*' | '_')) = chars.next() else {
        return false;
    };
    let rest: Vec<char> = chars.collect();
    rest.len() >= 2 && rest.iter().all(|c| *c == first)
}

fn list_marker(content: &str) -> (usize, Option<u64>) {
    if is_rule(content) {
        return (0, None);
    }
    let digits = content.bytes().take_while(u8::is_ascii_digit).count();
    let (len, number) = match (digits, content.as_bytes().get(digits)) {
        (0, Some(b'-' | b'*' | b'+')) => (1, None),
        (1..=9, Some(b'.' | b')')) => (digits + 1, content[..digits].parse().ok()),
        _ => return (0, None),
    };
    match content.as_bytes().get(len) {
        None => (len, number),
        Some(b' ' | b'\t') => (len + 1, number),
        Some(_) => (0, None),
    }
}

pub(super) fn lines(body: &str) -> Vec<Line> {
    let mut start = 0;
    body.split('\n')
        .map(|text| {
            let range = start..start + text.len();
            start = range.end + 1;
            Line::parse(body, range)
        })
        .collect()
}

/// Toggles a quote or list on every line the selection touches.
pub fn toggle_block(body: &str, selection: Range<usize>, style: BlockStyle) -> Option<MarkupEdit> {
    body.get(selection.clone())?;
    let all = lines(body);
    let line_of = |offset: usize| all.partition_point(|l| l.range.end < offset);
    let first = line_of(selection.start);
    let mut last = line_of(selection.end);
    // A selection ending at the very start of a line doesn't include it.
    if last > first && selection.end == all[last].range.start {
        last -= 1;
    }
    let touched = &all[first..=last];
    let only_blank = touched.iter().all(|l| l.blank);
    let counts = |l: &&Line| only_blank || !l.blank;

    let mut edits = Vec::new();
    let removing = touched.iter().filter(counts).all(|l| l.has(style));
    if removing {
        // Without a blank line, Markdown keeps the freed text in the quote or
        // item above it.
        if let Some(above) = first.checked_sub(1).map(|ix| &all[ix]) {
            let line = &all[first];
            let freed = match style {
                BlockStyle::Quote => !line.is_list() && above.has(style),
                _ => above.is_list() && above.quote.len() == line.quote.len(),
            };
            if freed {
                let prefix = match style {
                    BlockStyle::Quote => "",
                    _ => body[line.quote.clone()].trim_end(),
                };
                edits.push(Edit::insert(line.range.start, format!("{prefix}\n"), true));
            }
        }
        for line in touched {
            match style {
                BlockStyle::Quote if line.has(style) => {
                    edits.push(Edit::delete(line.outer_quote.clone()))
                }
                BlockStyle::Bullets | BlockStyle::Numbers if line.is_list() => {
                    edits.push(Edit::delete(line.marker.clone()))
                }
                _ => {}
            }
        }
    } else {
        match style {
            BlockStyle::Quote => {
                for line in touched.iter().filter(|l| !l.has(style)) {
                    let prefix = if line.blank && !only_blank { ">" } else { "> " };
                    edits.push(Edit::insert(line.range.start, prefix, true));
                }
            }
            BlockStyle::Bullets => {
                for line in touched.iter().filter(counts).filter(|l| !l.has(style)) {
                    edits.push(set_marker(line, "- ".into()));
                }
            }
            BlockStyle::Numbers => {
                // Continue the list right above; nested levels count alone.
                let mut levels: Vec<(usize, u64)> = first
                    .checked_sub(1)
                    .map(|ix| &all[ix])
                    .filter(|above| above.quote.len() == all[first].quote.len())
                    .and_then(|above| Some((above.indent, above.number?)))
                    .into_iter()
                    .collect();
                for line in touched.iter().filter(counts) {
                    levels.retain(|(indent, _)| *indent <= line.indent);
                    let n = match levels.last_mut() {
                        Some((indent, n)) if *indent == line.indent => {
                            *n += 1;
                            *n
                        }
                        _ => {
                            levels.push((line.indent, 1));
                            1
                        }
                    };
                    edits.push(set_marker(line, format!("{n}. ")));
                }
            }
        }
        if let Some(below) = all.get(last + 1).filter(|l| l.is_loose_text(body)) {
            let line = &all[last];
            let absorbed = match style {
                BlockStyle::Quote => below.quote.is_empty(),
                _ => !line.blank && below.quote.len() == line.quote.len(),
            };
            if absorbed {
                let prefix = body[below.quote.clone()].trim_end();
                edits.push(Edit::insert(line.range.end, format!("\n{prefix}"), false));
            }
        }
    }
    finish(body, edits, selection)
}

fn set_marker(line: &Line, marker: String) -> Edit {
    Edit {
        range: line.marker.clone(),
        text: marker,
        push: true,
    }
}

#[cfg(test)]
mod tests {
    use super::{BlockStyle::*, InlineStyle::*, *};

    /// Reads `|` marks as the caret (one) or selection (two).
    fn read(marked: &str) -> (String, Range<usize>) {
        let start = marked.find('|').expect("caret");
        let body = marked.replacen('|', "", 1);
        match body.find('|') {
            Some(end) => (body.replacen('|', "", 1), start..end),
            None => (body, start..start),
        }
    }

    fn show(body: &str, edit: Option<MarkupEdit>) -> String {
        let Some(edit) = edit else {
            return "no change".into();
        };
        let mut out = body.to_string();
        out.replace_range(edit.range, &edit.text);
        if !edit.selection.is_empty() {
            out.insert(edit.selection.end, '|');
        }
        out.insert(edit.selection.start, '|');
        out
    }

    fn inline(marked: &str, style: InlineStyle) -> String {
        let (body, sel) = read(marked);
        show(&body, toggle_inline(&body, sel, style))
    }

    fn block(marked: &str, style: BlockStyle) -> String {
        let (body, sel) = read(marked);
        show(&body, toggle_block(&body, sel, style))
    }

    #[test]
    fn wraps_and_unwraps_a_selection_in_each_style() {
        for (style, wrapped) in [
            (Bold, "un **|día|** más"),
            (Italic, "un *|día|* más"),
            (Strikethrough, "un ~~|día|~~ más"),
            (Underline, "un <u>|día|</u> más"),
        ] {
            assert_eq!(inline("un |día| más", style), wrapped);
            assert_eq!(inline(wrapped, style), "un |día| más");
        }
    }

    #[test]
    fn styles_combine_and_come_off_independently() {
        assert_eq!(inline("**|a b|**", Italic), "***|a b|***");
        assert_eq!(inline("***|a b|***", Bold), "*|a b|*");
        assert_eq!(inline("***|a b|***", Italic), "**|a b|**");
        assert_eq!(inline("**|a b|**", Underline), "**<u>|a b|</u>**");
        assert_eq!(inline("**<u>|a b|</u>**", Bold), "<u>|a b|</u>");
    }

    #[test]
    fn spaces_and_markers_at_the_edges_stay_outside() {
        assert_eq!(inline("a| big |b", Bold), "a **|big|** b");
        assert_eq!(inline("a |**big**| b", Bold), "a |big| b");
        assert_eq!(inline("a |   | b", Bold), "no change");
    }

    #[test]
    fn overlapping_runs_merge() {
        assert_eq!(inline("|a **b** c|", Bold), "**|a b c|**");
        assert_eq!(inline("a **b |c** d|", Bold), "a **b |c d|**");
        assert_eq!(inline("**a**|b|", Bold), "**a|b|**");
    }

    #[test]
    fn part_of_a_run_can_be_cleared() {
        assert_eq!(inline("**big |bad| wolf**", Bold), "**big** |bad| **wolf**");
        assert_eq!(inline("**|big| bad**", Bold), "|big| **bad**");
        // Cutting through nested italics isn't worth it: clear the whole run.
        assert_eq!(inline("**a *b |c* d|**", Bold), "a *b |c* d|");
    }

    #[test]
    fn never_cuts_other_constructs_in_half() {
        assert_eq!(inline("*a |b* c|", Bold), "***a |b* c|**");
        assert_eq!(inline("see `co|de` now|", Bold), "see **`co|de` now|**");
        assert_eq!(
            inline("[la|be|l](http://x.y)", Bold),
            "[la**|be|**l](http://x.y)"
        );
        assert_eq!(
            inline("[l](http://|x.y) z|", Bold),
            "**[l](http://|x.y) z|**"
        );
    }

    #[test]
    fn each_paragraph_gets_its_own_markers() {
        assert_eq!(
            inline("# |Uno\n\n- dos\n- tres\n\ncuatro|", Bold),
            "# **|Uno**\n\n- **dos**\n- **tres**\n\n**cuatro|**"
        );
        assert_eq!(inline("**|uno**\n\n**dos|**", Bold), "|uno\n\ndos|");
    }

    #[test]
    fn caret_formats_the_word_it_touches() {
        assert_eq!(inline("un d|ía más", Bold), "un **d|ía** más");
        assert_eq!(inline("un **d|ía** más", Bold), "un d|ía más");
        assert_eq!(inline("I don|'t", Italic), "I *don|'t*");
        // At the end of the word, typing goes on unformatted.
        assert_eq!(inline("un día|", Bold), "un **día**|");
        assert_eq!(inline("un **día**|", Bold), "un día|");
        assert_eq!(inline("un **día**|", Italic), "un ***día***|");
    }

    #[test]
    fn caret_without_a_word_opens_and_closes_a_pair() {
        assert_eq!(inline("a |", Bold), "a **|**");
        assert_eq!(inline("a **|**", Bold), "a |");
        assert_eq!(inline("a **|**", Italic), "a ***|***");
        assert_eq!(inline("a ***|***", Bold), "a *|*");
        assert_eq!(inline("|", Underline), "<u>|</u>");
        assert_eq!(inline("<u>|</u>", Underline), "|");
        // After typing inside it, the shortcut steps out.
        assert_eq!(inline("a **big|**", Bold), "a **big**|");
        assert_eq!(inline("a **big |**", Bold), "a **big** |");
        assert_eq!(inline("a <u>big |</u>", Underline), "a <u>big</u> |");
    }

    #[test]
    fn code_is_left_alone() {
        assert_eq!(inline("```\nlet |x| = 1;\n```", Bold), "no change");
        assert_eq!(inline("```\nlet |x = 1;\n```", Bold), "no change");
    }

    #[test]
    fn quotes_toggle_by_line() {
        assert_eq!(block("ho|la", Quote), "> ho|la");
        assert_eq!(block("> ho|la", Quote), "ho|la");
        assert_eq!(block("|", Quote), "> |");
        assert_eq!(block("> |", Quote), "|");
        assert_eq!(block("|a\n\nb|", Quote), "> |a\n>\n> b|");
        assert_eq!(block("> |a\n>\n> b|", Quote), "|a\n\nb|");
        assert_eq!(block("> |- a", Quote), "|- a");
    }

    #[test]
    fn lists_toggle_and_convert() {
        assert_eq!(block("|a\nb\n\nc|", Bullets), "- |a\n- b\n\n- c|");
        assert_eq!(block("- |a\n- b|", Bullets), "|a\nb|");
        assert_eq!(block("|a\nb|", Numbers), "1. |a\n2. b|");
        assert_eq!(block("- |a\n- b|", Numbers), "1. |a\n2. b|");
        assert_eq!(block("1. |a\n2. b|", Bullets), "- |a\n- b|");
        assert_eq!(
            block("|- a\n  - b\n  - c\n- d|", Numbers),
            "1. |a\n  1. b\n  2. c\n2. d|"
        );
        assert_eq!(block("> ho|la", Bullets), "> - ho|la");
        assert_eq!(block("|", Bullets), "- |");
    }

    #[test]
    fn numbering_continues_the_list_above() {
        assert_eq!(block("1. a\n2. b\nc|", Numbers), "1. a\n2. b\n3. c|");
        assert_eq!(block("9. a\n|", Numbers), "9. a\n10. |");
    }

    #[test]
    fn a_line_selected_up_to_the_next_one_counts_once() {
        assert_eq!(block("|a\n|b", Quote), "> |a\n\n|b");
    }

    #[test]
    fn neighbouring_text_does_not_get_absorbed() {
        assert_eq!(block("a|\nb", Quote), "> a|\n\nb");
        assert_eq!(block("a|\nb", Bullets), "- a|\n\nb");
        assert_eq!(block("- a\n- |", Bullets), "- a\n\n|");
        assert_eq!(block("> a\n> b|", Quote), "> a\n\nb|");
        // Lists, headings and rules already start a block of their own.
        assert_eq!(block("a|\n# b", Quote), "> a|\n# b");
        assert_eq!(block("a|\n---", Quote), "> a|\n---");
    }

    #[test]
    fn dashes_that_are_not_bullets_are_text() {
        assert_eq!(block("-5 gra|dos", Bullets), "- -5 gra|dos");
        assert_eq!(block("3.14 e|s pi", Numbers), "1. 3.14 e|s pi");
    }

    #[test]
    fn glued_text_is_not_littered_with_markers() {
        assert_eq!(inline("foo|(bar)|", Bold), "foo(**|bar|**)");
        assert_eq!(inline("foo(**|bar|**)", Bold), "foo(|bar|)");
        assert_eq!(inline("foo|`x y`|", Bold), "no change");
        assert_eq!(inline("foo|`x y`|", Underline), "foo<u>|`x y`|</u>");
    }

    /// Over many small notes: an inline shortcut never changes the words a
    /// reader sees, and it takes effect or does nothing.
    #[test]
    fn inline_toggles_keep_the_text_and_take_effect() {
        let parts = [
            "a ",
            "día",
            "big ",
            "word, ",
            "\n",
            "\n\n",
            "**big** ",
            "*it* ",
            "~~st~~ ",
            "<u>un</u> ",
            "**a *b* c** ",
            "***bi*** ",
            "<u>**ub** z</u> ",
            "\n> ",
            "\n- ",
            "\n1. ",
            "`c` ",
            "[l](u) ",
            "(par) ",
            "¿qué? ",
            "$x$ ",
            "\n# ",
            "🙂 ",
        ];
        let mut seed = 88172645463325252u64;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        for _ in 0..1500 {
            let mut body = String::new();
            let mut cuts = vec![0];
            for _ in 0..1 + next(8) {
                body.push_str(parts[next(parts.len())]);
                cuts.push(body.len());
            }
            let (a, b) = (cuts[next(cuts.len())], cuts[next(cuts.len())]);
            let selection = a.min(b)..a.max(b);
            if selection.is_empty() {
                continue;
            }
            for style in [Bold, Italic, Strikethrough, Underline] {
                let Some(edit) = toggle_inline(&body, selection.clone(), style) else {
                    continue;
                };
                let mut out = body.clone();
                out.replace_range(edit.range, &edit.text);
                let (old, new) = (Doc::parse(&body), Doc::parse(&out));
                let context = format!("{body:?} {selection:?} {style:?} -> {out:?}");
                assert_eq!(
                    visible_text(&body, &old),
                    visible_text(&out, &new),
                    "{context}"
                );
                let styled = |body: &str, doc: &Doc, range: &Range<usize>| {
                    doc.leaves
                        .iter()
                        .map(|leaf| trim(body, clip(leaf, range)))
                        .filter(|t| doc.has_visible(body, t.clone()))
                        .all(|t| doc.is_styled(body, t, style))
                };
                assert!(
                    !styled(&body, &old, &selection) || !styled(&out, &new, &edit.selection),
                    "not removed: {context}"
                );
                assert!(
                    styled(&body, &old, &selection) || styled(&out, &new, &edit.selection),
                    "not added: {context}"
                );
            }
        }
    }
}
