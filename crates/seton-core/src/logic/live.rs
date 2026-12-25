//! Live editing: showing a note formatted while it is being typed.
//!
//! The note stays plain Markdown. [`LiveDoc::view`] says which parts of it the
//! editor draws as something else (a hidden `**`, a bullet for `- `) and which
//! it styles. The other methods are the edit rules: hidden symbols can't be
//! seen, so deleting, moving and copying must act on what the writer sees and
//! keep the symbols paired behind it.
//!
//! Everything is a pure function of the text and the selection, in UTF-8 byte
//! offsets. A rule returns `None` when the editor's own behaviour is right.

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

use super::markup::{
    Atom, AtomKind, Block, BlockStyle, Doc, InlineStyle, Line, MarkupEdit, Span, is_word_char,
    lines, toggle_block,
};

/// What a stretch of source is drawn as.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Token {
    /// Nothing: a symbol whose effect is visible instead.
    Hidden,
    Bullet {
        indent: usize,
    },
    Number {
        indent: usize,
        number: u64,
    },
    Todo {
        indent: usize,
        done: bool,
    },
    /// Inline code, an equation or an image, by its content.
    Code(String),
    Math(String),
    Image(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    Inline(InlineStyle),
    Heading(u8),
    Link,
    /// Code too long to draw as one unit.
    Code,
    /// Source shown while the caret is in it: `](https://…)`.
    Symbol,
}

/// Longer code could not wrap as a unit.
const MAX_UNIT: usize = 48;

/// How the note looks right now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct View {
    /// In order, without overlaps.
    pub tokens: Vec<(Range<usize>, Token)>,
    pub styles: Vec<(Range<usize>, Style)>,
    /// `(line, depth)` of every quoted line.
    pub quotes: Vec<(usize, usize)>,
    /// List markers with their line: they hang left of the text.
    pub markers: Vec<(usize, Range<usize>, Token)>,
    pub blocks: Vec<PlacedBlock>,
}

/// A block with the source lines it is drawn over.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlacedBlock {
    pub block: Block,
    pub range: Range<usize>,
    pub lines: Range<usize>,
    /// The caret is in it.
    pub open: bool,
    /// Whether the lines right above and below are empty, for a block that
    /// needs more room than its source.
    pub room: (bool, bool),
}

/// Visible text drawn by the editor itself instead of the text box, with the
/// way back to the source.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Drawn {
    pub text: String,
    /// Styles over `text`.
    pub styles: Vec<(Range<usize>, Style)>,
    /// `(source, text)` for each piece, in order.
    pieces: Vec<(Range<usize>, Range<usize>)>,
    end: usize,
}

impl Drawn {
    /// Where a source offset is in `text`.
    pub fn from_source(&self, offset: usize) -> usize {
        for (source, text) in &self.pieces {
            if offset <= source.start {
                return text.start;
            }
            if offset < source.end {
                let literal = source.len() == text.len();
                return if literal {
                    text.start + offset - source.start
                } else {
                    text.end
                };
            }
        }
        self.text.len()
    }

    /// The source offset for a place in `text`.
    pub fn to_source(&self, at: usize) -> usize {
        for (source, text) in &self.pieces {
            if at < text.end || (at == text.end && at > text.start) {
                let literal = source.len() == text.len();
                return if literal {
                    source.start + (at - text.start.min(at))
                } else if at <= text.start {
                    source.start
                } else {
                    source.end
                };
            }
        }
        self.end
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Prefix {
    Quote,
    Bullet,
    Number(u64),
    Todo(bool),
    Heading(u8),
}

struct LiveLine {
    line: Line,
    /// Quote, list and heading symbols before the text, in order.
    prefixes: Vec<(Range<usize>, Prefix)>,
    /// Where the text starts.
    content: usize,
}

pub struct LiveDoc {
    body: String,
    doc: Doc,
    lines: Vec<LiveLine>,
    /// Hidden inline symbols, in order.
    hidden: Vec<Range<usize>>,
    /// An empty pair around the caret, waiting for text: `**|**`.
    empty_pair: Option<Range<usize>>,
    /// Whether some style only holds while the caret is here (see [`Self::tidy`]).
    pending: bool,
}

/// Which way to move or delete.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Back,
    Forward,
}

/// The run of style symbols around `caret` with nothing between them.
fn empty_pair_at(body: &str, caret: usize) -> Option<Range<usize>> {
    let (mut start, mut end) = (caret, caret);
    loop {
        let (before, after) = (&body[..start], &body[end..]);
        let layer = [("<u>", "</u>"), ("~~", "~~"), ("**", "**"), ("*", "*")]
            .into_iter()
            .find(|(open, close)| before.ends_with(open) && after.starts_with(close));
        let Some((open, close)) = layer else { break };
        start -= open.len();
        end += close.len();
    }
    (start < caret).then_some(start..end)
}

/// Markdown doesn't read `**bold **` as bold, but that is what a bold phrase
/// looks like between two words. Stand-ins for spaces between the caret and a
/// symbol keep the style on while typing.
fn bridge_spaces(body: &str, caret: usize) -> Option<String> {
    let is_symbol = |c: Option<char>| matches!(c, Some('*' | '~'));
    let (before, after) = body.split_at(caret);
    let mut range = caret..caret;
    if is_symbol(after.chars().next()) {
        range.start = before.trim_end_matches(' ').len();
    }
    if is_symbol(before.chars().next_back()) {
        range.end = caret + (after.len() - after.trim_start_matches(' ').len());
    }
    (!range.is_empty()).then(|| {
        let mut bridged = body.to_string();
        bridged.replace_range(range.clone(), &"x".repeat(range.len()));
        bridged
    })
}

impl LiveDoc {
    /// Reads `body`. `caret` is where the writer is typing, if anywhere.
    pub fn parse(body: &str, caret: Option<usize>) -> Self {
        let caret = caret.filter(|c| body.is_char_boundary(*c));
        let bridged = caret.and_then(|c| bridge_spaces(body, c));
        let doc = Doc::parse(bridged.as_deref().unwrap_or(body));

        let empty_pair = caret
            .filter(|c| !doc.verbatim.iter().any(|v| v.contains(c)))
            .and_then(|c| empty_pair_at(body, c))
            // Not the end of one run touching the start of another.
            .filter(|pair| !doc.spans.iter().any(|s| touches(&s.outer, pair)));

        let lines: Vec<LiveLine> = lines(body)
            .into_iter()
            .map(|line| {
                let verbatim = doc
                    .verbatim
                    .iter()
                    .any(|v| v.start < line.range.end && line.quote.end < v.end);
                LiveLine::new(body, line, verbatim)
            })
            .collect();

        let mut hidden: Vec<Range<usize>> = doc
            .spans
            .iter()
            .filter(|s| s.style.is_some())
            .flat_map(|s| [s.opener(), s.closer()])
            .collect();
        if let (Some(pair), Some(caret)) = (&empty_pair, caret) {
            hidden.push(pair.start..caret);
            hidden.push(caret..pair.end);
        }
        hidden.sort_by_key(|r| r.start);

        Self {
            pending: empty_pair.is_some() || bridged.is_some(),
            body: body.to_string(),
            doc,
            lines,
            hidden,
            empty_pair,
        }
    }

    /// Whether a caret here changes how `body` reads (see [`Self::tidy`]).
    pub fn holds_style(body: &str, caret: Option<usize>) -> bool {
        caret
            .filter(|c| body.is_char_boundary(*c))
            .is_some_and(|c| bridge_spaces(body, c).is_some() || empty_pair_at(body, c).is_some())
    }

    pub fn body(&self) -> &str {
        &self.body
    }

    /// Whether the text needs [`Self::tidy`] once the caret leaves.
    pub fn is_pending(&self) -> bool {
        self.pending
    }

    /// `selection` splits what is drawn, so the caret can always stand where
    /// it is. With `focused`, links, code and equations it touches show their
    /// source, to be edited.
    pub fn view(&self, selection: Range<usize>, focused: bool) -> View {
        let mut view = View::default();
        for atom in &self.doc.atoms {
            self.view_atom(atom, &selection, focused, &mut view);
        }
        for range in &self.hidden {
            view.tokens.push((range.clone(), Token::Hidden));
        }
        // Number items by position, as Markdown does.
        let mut levels: Vec<(usize, usize, u64)> = Vec::new();
        for (ix, live) in self.lines.iter().enumerate() {
            let (quote, level) = (live.line.quote.len(), live.line.indent);
            // Clear of the quote's bar.
            let indent = level + if quote > 0 { 2 } else { 0 };
            if !live.line.is_list() && !live.line.blank && level == 0 {
                levels.clear();
            }
            let depth = live
                .prefixes
                .iter()
                .filter(|(_, p)| *p == Prefix::Quote)
                .count();
            if depth > 0 {
                view.quotes.push((ix, depth));
            }
            for (range, prefix) in &live.prefixes {
                let token = match *prefix {
                    Prefix::Quote | Prefix::Heading(_) => Token::Hidden,
                    Prefix::Bullet => {
                        levels.retain(|l| (l.0, l.1) < (quote, level));
                        Token::Bullet { indent }
                    }
                    Prefix::Todo(done) => {
                        levels.retain(|l| (l.0, l.1) < (quote, level));
                        Token::Todo { indent, done }
                    }
                    Prefix::Number(written) => {
                        levels.retain(|l| (l.0, l.1) <= (quote, level));
                        let number = match levels.last_mut() {
                            Some(l) if (l.0, l.1) == (quote, level) => {
                                l.2 += 1;
                                l.2
                            }
                            _ => {
                                levels.push((quote, level, written));
                                written
                            }
                        };
                        Token::Number { indent, number }
                    }
                };
                if token != Token::Hidden {
                    view.markers.push((ix, range.clone(), token.clone()));
                }
                view.tokens.push((range.clone(), token));
                if let Prefix::Heading(level) = *prefix {
                    view.styles
                        .push((live.content..live.line.range.end, Style::Heading(level)));
                }
            }
        }
        for span in &self.doc.spans {
            if let Some(style) = span.style {
                view.styles.push((span.inner.clone(), Style::Inline(style)));
            }
        }
        let blank = |ix: Option<usize>| {
            ix.and_then(|ix| self.lines.get(ix))
                .is_some_and(|l| l.line.range.is_empty())
        };
        let mut place = |range: Range<usize>, block: Block| {
            let line_of = |at: usize| self.lines.partition_point(|l| l.line.range.end < at);
            let lines = line_of(range.start)..line_of(range.end) + 1;
            view.blocks.push(PlacedBlock {
                open: is_open(&range, &selection, focused),
                room: (blank(lines.start.checked_sub(1)), blank(Some(lines.end))),
                block,
                range,
                lines,
            });
        };
        for (range, block) in &self.doc.blocks {
            place(range.clone(), block.clone());
        }
        for live in &self.lines {
            if let Some((_, Prefix::Heading(level))) = live.prefixes.last() {
                place(live.line.range.clone(), Block::Heading(*level));
            }
        }
        view.blocks.sort_by_key(|b| b.range.start);
        view.tokens.sort_by_key(|(range, _)| range.start);
        view.tokens = join_hidden(view.tokens, &selection);
        view
    }

    /// The text of `range` as `view` shows it, with styles.
    pub fn drawn(&self, view: &View, range: Range<usize>) -> Drawn {
        let mut out = Drawn {
            end: range.end,
            ..Drawn::default()
        };
        let mut at = range.start;
        let literal = |out: &mut Drawn, source: Range<usize>| {
            if source.start < source.end {
                let start = out.text.len();
                out.text.push_str(&self.body[source.clone()]);
                out.pieces.push((source, start..out.text.len()));
            }
        };
        for (token_range, token) in &view.tokens {
            if token_range.end <= range.start || token_range.start >= range.end {
                continue;
            }
            literal(&mut out, at..token_range.start);
            at = token_range.end;
            let (text, style) = match token {
                Token::Code(text) => (text.as_str(), Some(Style::Code)),
                Token::Math(text) => (text.as_str(), Some(Style::Inline(InlineStyle::Italic))),
                Token::Image(text) => (text.as_str(), Some(Style::Symbol)),
                _ => ("", None),
            };
            if let Some(style) = style {
                let start = out.text.len();
                out.text.push_str(text);
                out.pieces
                    .push((token_range.clone(), start..out.text.len()));
                out.styles.push((start..out.text.len(), style));
            }
        }
        literal(&mut out, at..range.end);
        for (source, style) in &view.styles {
            if touches(source, &range) {
                let text = out.from_source(source.start)..out.from_source(source.end);
                if !text.is_empty() {
                    out.styles.push((text, *style));
                }
            }
        }
        out
    }

    fn view_atom(&self, atom: &Atom, selection: &Range<usize>, focused: bool, view: &mut View) {
        let (outer, inner) = (&atom.outer, &atom.inner);
        let open = is_open(outer, selection, focused);
        let edges = [outer.start..inner.start, inner.end..outer.end];
        match &atom.kind {
            AtomKind::Link(_) | AtomKind::Escape => {
                if matches!(atom.kind, AtomKind::Link(_)) {
                    view.styles.push((inner.clone(), Style::Link));
                }
                for edge in edges.into_iter().filter(|e| !e.is_empty()) {
                    if open {
                        view.styles.push((edge, Style::Symbol));
                    } else {
                        view.tokens.push((edge, Token::Hidden));
                    }
                }
            }
            AtomKind::Code(code) if code.chars().count() > MAX_UNIT || code.contains('\n') => {
                view.styles.push((outer.clone(), Style::Code));
            }
            AtomKind::Code(_) if open => view.styles.push((outer.clone(), Style::Code)),
            AtomKind::Math(_) | AtomKind::Image(_) if open => {
                view.styles.push((outer.clone(), Style::Symbol))
            }
            AtomKind::Code(code) => view.tokens.push((outer.clone(), Token::Code(code.clone()))),
            AtomKind::Math(text) => view.tokens.push((outer.clone(), Token::Math(text.clone()))),
            AtomKind::Image(alt) => view.tokens.push((outer.clone(), Token::Image(alt.clone()))),
        }
    }

    /// The address of the link at `offset`.
    pub fn link_at(&self, offset: usize) -> Option<&str> {
        self.doc.atoms.iter().find_map(|atom| match &atom.kind {
            AtomKind::Link(url) if atom.outer.contains(&offset) => Some(url.as_str()),
            _ => None,
        })
    }

    // ── positions ───────────────────────────────────────────────────────

    fn line_at(&self, offset: usize) -> &LiveLine {
        &self.lines[self.line_index(offset)]
    }

    pub fn line_index(&self, offset: usize) -> usize {
        self.lines
            .partition_point(|l| l.line.range.end < offset)
            .min(self.lines.len() - 1)
    }

    pub fn line_range(&self, line: usize) -> Range<usize> {
        self.lines[line].line.range.clone()
    }

    /// Where the text of the line at `offset` starts, past its markers.
    pub fn content_start(&self, offset: usize) -> usize {
        self.line_at(offset).content
    }

    /// Where to start editing the source of a block: its first full line.
    pub fn block_entry(&self, range: &Range<usize>) -> usize {
        let line = self.line_index(range.start);
        match self.lines.get(line + 1) {
            Some(next) if next.line.range.end < range.end => next.line.range.end,
            _ => range.end,
        }
    }

    /// The word at `offset`, for a double click.
    pub fn word_at(&self, offset: usize) -> Range<usize> {
        let line = self.line_range(self.line_index(offset));
        let start = self.body[line.start..offset]
            .char_indices()
            .rev()
            .take_while(|(_, c)| is_word_char(*c))
            .last()
            .map_or(offset, |(ix, _)| line.start + ix);
        let len: usize = self.body[offset..line.end]
            .chars()
            .take_while(|c| is_word_char(*c))
            .map(char::len_utf8)
            .sum();
        start..offset + len
    }

    /// The start of the hidden symbols ending at `offset`.
    fn before_hidden(&self, mut offset: usize) -> usize {
        while let Some(range) = self
            .hidden
            .iter()
            .find(|r| r.start < offset && offset <= r.end)
        {
            offset = range.start;
        }
        offset
    }

    /// The end of the hidden symbols starting at `offset`.
    fn after_hidden(&self, mut offset: usize) -> usize {
        while let Some(range) = self
            .hidden
            .iter()
            .find(|r| r.start <= offset && offset < r.end)
        {
            offset = range.end;
        }
        offset
    }

    /// Hidden symbols leave several offsets at one place on screen. This picks
    /// the one where typing goes on in the style of the character before it,
    /// or after it at the start of a line.
    pub fn settle(&self, offset: usize) -> usize {
        let line = self.line_at(offset);
        if offset <= line.content {
            return self.after_hidden(line.content).min(line.line.range.end);
        }
        let start = self.before_hidden(offset);
        if start <= line.content {
            self.after_hidden(line.content).min(line.line.range.end)
        } else {
            start
        }
    }

    /// The next caret position a writer can see, one character away.
    pub fn step(&self, from: usize, direction: Direction) -> usize {
        match self.next_visible(from, direction) {
            Some(range) => self.settle(match direction {
                Direction::Back => range.start,
                Direction::Forward => range.end,
            }),
            None => self.settle(from),
        }
    }

    /// The visible character next to `from`: a grapheme, or a line break
    /// together with the symbols that start the line after it.
    fn next_visible(&self, from: usize, direction: Direction) -> Option<Range<usize>> {
        let line = self.line_at(from);
        match direction {
            Direction::Back => {
                let at = self.before_hidden(from.max(line.content));
                if at <= line.content {
                    let start = line.line.range.start;
                    return (start > 0).then(|| start - 1..line.content);
                }
                let grapheme = self.body[line.content..at].graphemes(true).next_back()?;
                Some(at - grapheme.len()..at)
            }
            Direction::Forward => {
                let at = self.after_hidden(from.max(line.content));
                if at >= line.line.range.end {
                    let next = line.line.range.end + 1;
                    return (next <= self.body.len())
                        .then(|| next - 1..self.line_at(next).content.max(next));
                }
                let grapheme = self.body[at..line.line.range.end].graphemes(true).next()?;
                Some(at..at + grapheme.len())
            }
        }
    }

    /// From `from` to the edge of the word beside it, as Ctrl+Backspace and
    /// Ctrl+Delete remove it.
    fn next_word(&self, from: usize, direction: Direction) -> Option<Range<usize>> {
        let first = self.next_visible(from, direction)?;
        if self.body[first.clone()].starts_with('\n') {
            return Some(first);
        }
        let kind = |range: &Range<usize>| {
            let c = self.body[range.clone()].chars().next().unwrap_or(' ');
            (c.is_whitespace(), is_word_char(c))
        };
        let mut covered = first.clone();
        let mut current = kind(&first);
        loop {
            let edge = match direction {
                Direction::Back => covered.start,
                Direction::Forward => covered.end,
            };
            let Some(next) = self.next_visible(edge, direction) else {
                break;
            };
            let next_kind = kind(&next);
            // Spaces go with the word they lead to.
            if self.body[next.clone()].starts_with('\n') || (next_kind != current && !current.0) {
                break;
            }
            current = next_kind;
            covered = covered.start.min(next.start)..covered.end.max(next.end);
        }
        Some(covered)
    }

    // ── edit rules ──────────────────────────────────────────────────────

    /// Replaces what is visible in `range` with `text`. Symbols stay with the
    /// text they still format and go when nothing is left of it.
    pub fn replace(&self, range: Range<usize>, text: &str) -> MarkupEdit {
        let mut cut: Vec<Range<usize>> = Vec::new();
        let mut at = range.start;
        for hidden in &self.hidden {
            if hidden.end <= at || hidden.start >= range.end {
                continue;
            }
            if at < hidden.start {
                cut.push(at..hidden.start);
            }
            at = hidden.end;
        }
        if at < range.end {
            cut.push(at..range.end);
        }
        // Joining two lines drops the second one's bullet, quote or heading.
        for line in &self.lines {
            let start = line.line.range.start;
            if range.start < start && start <= range.end && range.end < line.content {
                cut.push(range.end..line.content);
            }
        }
        let is_cut = |r: &Range<usize>| cut.iter().any(|c| c.start <= r.start && r.end <= c.end);
        let left = |span: &Span| {
            self.body[span.inner.clone()]
                .char_indices()
                .map(|(ix, c)| span.inner.start + ix..span.inner.start + ix + c.len_utf8())
                .any(|c| !self.is_hidden(c.start) && !is_cut(&c))
        };
        let first = cut
            .iter()
            .find(|c| c.start < c.end)
            .map_or(range.start, |c| c.start);
        let visible_cut = |inside: &Range<usize>| {
            cut.iter()
                .all(|c| inside.start <= c.start && c.end <= inside.end)
        };
        let emptied: Vec<&Span> = self
            .doc
            .spans
            .iter()
            .filter(|s| s.style.is_some() && overlaps_or_inside(&s.inner, &cut) && !left(s))
            // Typing over a whole bold word keeps it bold.
            .filter(|s| text.trim().is_empty() || !visible_cut(&s.inner))
            .collect();
        for span in emptied {
            cut.push(span.opener());
            cut.push(span.closer());
        }
        if let Some(pair) = &self.empty_pair
            && text.is_empty()
        {
            cut.push(pair.clone());
        }

        cut.sort_by_key(|r| (r.start, r.end));
        let mut new = String::with_capacity(self.body.len() + text.len());
        let (mut at, mut caret) = (0, None);
        for c in &cut {
            if caret.is_none() && c.start >= first {
                new.push_str(&self.body[at.min(first)..first.max(at)]);
                at = at.max(first);
                new.push_str(text);
                caret = Some(new.len());
            }
            if c.start > at {
                new.push_str(&self.body[at..c.start]);
            }
            at = at.max(c.end);
        }
        if caret.is_none() {
            new.push_str(&self.body[at..first.max(at)]);
            at = at.max(first);
            new.push_str(text);
            caret = Some(new.len());
        }
        new.push_str(&self.body[at..]);
        let caret = caret.unwrap_or(new.len());
        let (new, caret) = self.repair(range, text, new, caret);
        MarkupEdit::between(&self.body, &new, caret..caret)
    }

    /// Some neighbours can't be written side by side: `**a** *b*` without its
    /// space is `**a***b*`, which reads as something else. When the edited
    /// line no longer looks as it should, writes its symbols anew.
    fn repair(
        &self,
        range: Range<usize>,
        text: &str,
        new: String,
        caret: usize,
    ) -> (String, usize) {
        if text.contains('\n') {
            return (new, caret);
        }
        let (first, last) = (self.line_at(range.start), self.line_at(range.end));
        let mut expected = self.look(first.content.min(range.start)..range.start);
        // New text looks like what it replaces, or like where it was typed.
        let flags = match self.look(range.clone()).first() {
            Some((_, flags)) => *flags,
            None => self
                .doc
                .spans
                .iter()
                .filter(|s| s.inner.start <= range.start && range.start <= s.inner.end)
                .filter_map(|s| s.style.map(style_bit))
                .fold(0, |all, bit| all | bit),
        };
        expected.extend(text.chars().map(|c| (c, flags)));
        let before = expected.len();
        expected.extend(self.look(range.end.max(last.content)..last.line.range.end));

        let doc = Self::parse(&new, Some(caret));
        let line = doc.line_at(caret);
        if line.line.range.is_empty()
            || same_look(&expected, &doc.look(line.content..line.line.range.end))
        {
            return (new, caret);
        }
        for tags in [false, true] {
            let (written, at) = write_styled(&expected, before, tags);
            let mut fixed = new.clone();
            fixed.replace_range(line.content..line.line.range.end, &written);
            let at = line.content + at;
            let doc = Self::parse(&fixed, Some(at));
            let line = doc.line_at(at);
            if same_look(&expected, &doc.look(line.content..line.line.range.end)) {
                return (fixed, at);
            }
        }
        (new, caret)
    }

    /// After the editor itself inserted text, ending at `caret` in `doc`:
    /// the edit that puts right symbols the new text broke, as a letter typed
    /// right after `**end.**` does.
    pub fn after_typing(&self, doc: &Self, caret: usize) -> Option<MarkupEdit> {
        let new = doc.body();
        let len = new.len().checked_sub(self.body.len()).filter(|n| *n > 0)?;
        let start = caret.checked_sub(len)?;
        let text = new.get(start..caret)?;
        let is_symbol = |c: char| matches!(c, '*' | '~' | '<' | '>' | '`' | '\\' | '_' | '\n');
        if self.hidden.is_empty()
            || text.contains(is_symbol)
            || self.body.get(..start) != new.get(..start)
            || self.body.get(start..) != new.get(caret..)
        {
            return None;
        }
        let shown = |doc: &Self, at: usize| {
            let line = doc.line_at(at);
            let look = doc.look(line.content..line.line.range.end);
            look.len()
        };
        if shown(doc, caret) <= shown(self, start) + text.chars().count() {
            return None;
        }
        let (fixed, at) = self.repair(start..start, text, new.to_string(), caret);
        (fixed != new).then(|| MarkupEdit::between(new, &fixed, at..at))
    }

    /// The visible characters in `range` with their styles.
    fn look(&self, range: Range<usize>) -> Vec<(char, u8)> {
        let spans: Vec<(&Span, u8)> = self
            .doc
            .spans
            .iter()
            .filter(|s| touches(&s.outer, &range))
            .filter_map(|s| Some((s, style_bit(s.style?))))
            .collect();
        let pair = self.empty_pair.clone().unwrap_or_default();
        let start = range.start;
        self.body[range]
            .char_indices()
            .map(|(ix, c)| (start + ix, c))
            .filter(|(at, _)| !pair.contains(at))
            .filter_map(|(at, c)| {
                let mut flags = 0;
                for (span, bit) in &spans {
                    if span.inner.contains(&at) {
                        flags |= bit;
                    } else if span.outer.contains(&at) {
                        return None;
                    }
                }
                Some((c, flags))
            })
            .collect()
    }

    fn is_hidden(&self, offset: usize) -> bool {
        self.hidden.iter().any(|r| r.contains(&offset))
    }

    /// Backspace, Delete and their word versions.
    pub fn delete(
        &self,
        selection: Range<usize>,
        direction: Direction,
        word: bool,
    ) -> Option<MarkupEdit> {
        if !selection.is_empty() {
            return Some(self.replace(selection, ""));
        }
        let caret = selection.start;
        let line = self.line_at(caret);
        if direction == Direction::Back
            && line.content > line.line.range.start
            && self.before_hidden(caret) <= line.content
        {
            return Some(self.drop_prefix(line));
        }
        let range = if word {
            self.next_word(caret, direction)
        } else {
            self.next_visible(caret, direction)
        };
        match range {
            Some(range) => {
                // The line break alone: `replace` takes the symbols after it.
                let range = if self.body[range.clone()].starts_with('\n') {
                    range.start..range.start + 1
                } else {
                    range
                };
                // Deleting forward leaves the caret, and its style, in place,
                // unless it is the start of a style that gets deleted.
                let enters = self
                    .doc
                    .spans
                    .iter()
                    .any(|s| (caret..range.start).contains(&s.outer.start));
                let mut edit = self.replace(range, "");
                if direction == Direction::Forward && !enters && edit.range.start >= caret {
                    edit.selection = caret..caret;
                }
                Some(edit)
            }
            // Nothing to delete, but don't leave an empty pair behind.
            None => self
                .empty_pair
                .as_ref()
                .map(|_| self.replace(caret..caret, "")),
        }
    }

    /// Deletes from the caret to an edge of its line.
    pub fn delete_line(&self, selection: Range<usize>, direction: Direction) -> Option<MarkupEdit> {
        let line = self.line_at(selection.start);
        let range = match direction {
            _ if !selection.is_empty() => selection.clone(),
            Direction::Back => line.content.min(selection.start)..selection.start,
            Direction::Forward => selection.start..line.line.range.end,
        };
        if self.look(range.clone()).is_empty() {
            return self.delete(selection, direction, false);
        }
        Some(self.replace(range, ""))
    }

    /// Whether nothing visible stands before `offset` on its line.
    pub fn is_line_start(&self, offset: usize) -> bool {
        self.before_hidden(offset) <= self.line_at(offset).content
    }

    /// Backspace at the start of an item's text: one indent back, then no
    /// bullet; in a heading or quote, plain text.
    fn drop_prefix(&self, line: &LiveLine) -> MarkupEdit {
        let mut cut = line.prefixes[line.prefixes.len() - 1].0.clone();
        if line.line.is_list() && line.line.indent > 0 {
            let start = line.line.quote.end;
            cut = start..start + line.line.indent.min(2);
        }
        let mut new = self.body.clone();
        let len = cut.len();
        new.replace_range(cut, "");
        let caret = self.after_hidden(line.content) - len;
        MarkupEdit::between(&self.body, &new, caret..caret)
    }

    /// Tab and Shift+Tab on list items. The start of the line is hidden, so
    /// there is no other way to indent one.
    pub fn indent(&self, selection: Range<usize>, direction: Direction) -> Option<MarkupEdit> {
        let touched: Vec<&LiveLine> = self
            .lines
            .iter()
            .filter(|l| l.line.range.start <= selection.end && selection.start <= l.line.range.end)
            .collect();
        if !touched.iter().any(|l| l.line.is_list()) {
            return None;
        }
        let mut new = self.body.clone();
        let (mut from, mut to) = (selection.start, selection.end);
        for line in touched.iter().rev().filter(|l| l.line.is_list()) {
            // Under a number, two spaces aren't enough to nest.
            let width = if line.line.number.is_some() { 3 } else { 2 };
            let at = line.line.quote.end;
            let mut shift = |f: &dyn Fn(usize) -> usize| {
                for end in [&mut from, &mut to] {
                    if *end >= at {
                        *end = f(*end);
                    }
                }
            };
            match direction {
                Direction::Forward => {
                    new.insert_str(at, &" ".repeat(width));
                    shift(&|x| x + width);
                }
                Direction::Back => {
                    let width = line.line.indent.min(width);
                    new.replace_range(at..at + width, "");
                    shift(&|x| x.saturating_sub(width).max(at));
                }
            }
        }
        Some(MarkupEdit::between(&self.body, &new, from..to))
    }

    /// Enter: continues a list or quote, leaves it from an empty item, and
    /// closes and reopens the styles the line break falls in.
    pub fn enter(&self, selection: Range<usize>) -> Option<MarkupEdit> {
        if !selection.is_empty() {
            let edit = self.replace(selection, "");
            let body = edit.applied(&self.body);
            let caret = edit.selection.start;
            let doc = Self::parse(&body, Some(caret));
            let edit = doc.enter(caret..caret).unwrap_or_else(|| {
                let mut new = body.clone();
                new.insert(caret, '\n');
                MarkupEdit::between(&body, &new, caret + 1..caret + 1)
            });
            let new = edit.applied(&body);
            return Some(MarkupEdit::between(&self.body, &new, edit.selection));
        }
        let caret = selection.start;
        if self
            .doc
            .verbatim
            .iter()
            .any(|v| v.start < caret && caret < v.end)
        {
            return None;
        }
        if self.pending {
            let tidy = self.tidy(caret)?;
            let body = tidy.applied(&self.body);
            let caret = tidy.selection.start;
            let edit = Self::parse(&body, None).enter(caret..caret);
            let (new, selection) = match edit {
                Some(edit) => (edit.applied(&body), edit.selection),
                None => {
                    let mut new = body.clone();
                    new.insert(caret, '\n');
                    (new, caret + 1..caret + 1)
                }
            };
            return Some(MarkupEdit::between(&self.body, &new, selection));
        }

        let line = self.line_at(caret);
        let last = line.prefixes.last().map(|(_, p)| *p);
        let empty = self.body[line.content..line.line.range.end]
            .trim()
            .is_empty();
        if empty && line.content > line.line.range.start {
            let style = match last {
                Some(Prefix::Quote) => Some(BlockStyle::Quote),
                Some(Prefix::Number(_)) => Some(BlockStyle::Numbers),
                Some(Prefix::Bullet) => Some(BlockStyle::Bullets),
                _ => None,
            };
            if line.line.is_list() && (line.line.indent > 0 || style.is_none()) {
                return Some(self.drop_prefix(line));
            }
            let at = line.line.range.end;
            return style.and_then(|s| toggle_block(&self.body, at..at, s));
        }

        let mut open: Vec<&Span> = self
            .doc
            .spans
            .iter()
            .filter(|s| s.style.is_some() && s.outer.start < caret && caret < s.outer.end)
            .collect();
        open.sort_by_key(|s| s.outer.start);
        // At the edge of a style there is nothing to split.
        let mut at = caret;
        let (before, after) = (self.before_hidden(caret), self.after_hidden(caret));
        if open.iter().any(|s| s.inner.end <= after) {
            at = after;
        } else if open.iter().any(|s| before <= s.outer.start) {
            at = before;
        }
        open.retain(|s| s.outer.start < at && at < s.outer.end);

        let mut next = String::from("\n");
        for (range, prefix) in &line.prefixes {
            // Before the text of a line, the break moves the whole item down.
            if at < line.content {
                break;
            }
            match prefix {
                Prefix::Heading(_) => {}
                Prefix::Number(_) => {
                    let marker = &self.body[line.line.marker.clone()];
                    let digits = marker.bytes().take_while(u8::is_ascii_digit).count();
                    let number = line.line.number.unwrap_or(0) + 1;
                    next.push_str(&self.body[range.start..line.line.marker.start]);
                    next.push_str(&format!("{number}{}", &marker[digits..]));
                }
                Prefix::Todo(_) => {
                    next.push_str(&self.body[range.start..line.line.marker.end]);
                    next.push_str("[ ] ");
                }
                Prefix::Quote | Prefix::Bullet => next.push_str(&self.body[range.clone()]),
            }
        }
        if open.is_empty() && at == caret && next == "\n" {
            return None;
        }

        let split = if open.is_empty() {
            at
        } else {
            self.body[..at].trim_end_matches(' ').len()
        };
        let mut new = self.body[..split].to_string();
        for span in open.iter().rev() {
            new.push_str(&self.body[span.closer()]);
        }
        new.push_str(&next);
        for span in &open {
            new.push_str(&self.body[span.opener()]);
        }
        let caret = new.len();
        let rest = &self.body[at..];
        new.push_str(if open.is_empty() {
            rest
        } else {
            rest.trim_start_matches(' ')
        });
        Some(MarkupEdit::between(&self.body, &new, caret..caret))
    }

    /// Once the caret has left: moves spaces out of a style and removes a pair
    /// nothing was typed into, so the text is valid Markdown again. `caret` is
    /// where the caret is now.
    pub fn tidy(&self, caret: usize) -> Option<MarkupEdit> {
        if !self.pending {
            return None;
        }
        let mut cuts: Vec<(Range<usize>, String)> = Vec::new();
        if let Some(pair) = &self.empty_pair {
            cuts.push((pair.clone(), String::new()));
        }
        // Each style's edge spaces, seen from the innermost out.
        let spaces = |mut at: usize, back: bool| {
            let from = if back {
                self.before_hidden(at)
            } else {
                self.after_hidden(at)
            };
            at = from;
            if back {
                self.body[..at].trim_end_matches(' ').len()..at
            } else {
                at..at + (self.body[at..].len() - self.body[at..].trim_start_matches(' ').len())
            }
        };
        for span in self.doc.spans.iter().filter(|s| s.style.is_some()) {
            if matches!(span.style, Some(InlineStyle::Underline)) {
                continue;
            }
            let tail = spaces(span.inner.end, true);
            let head = spaces(span.inner.start, false);
            let outermost = !self.doc.spans.iter().any(|s| {
                s.style.is_some() && s.outer != span.outer && s.closer().start == span.outer.end
            });
            if !tail.is_empty() && tail.start > span.inner.start && outermost {
                let closers = self.body[tail.end..span.outer.end].to_string();
                let gap = self.body[tail.clone()].to_string();
                cuts.push((tail.start..span.outer.end, closers + &gap));
            }
            let outermost = !self.doc.spans.iter().any(|s| {
                s.style.is_some() && s.outer != span.outer && s.opener().end == span.outer.start
            });
            if !head.is_empty() && head.end < span.inner.end && outermost {
                let openers = self.body[span.outer.start..head.start].to_string();
                let gap = self.body[head.clone()].to_string();
                cuts.push((span.outer.start..head.end, gap + &openers));
            }
        }
        cuts.sort_by_key(|(r, _)| r.start);
        cuts.dedup_by(|b, a| b.0.start < a.0.end);
        if cuts.is_empty() {
            return None;
        }
        let mut new = String::with_capacity(self.body.len());
        let (mut at, mut to) = (0, caret);
        for (range, text) in &cuts {
            new.push_str(&self.body[at..range.start]);
            new.push_str(text);
            at = range.end;
            if caret >= range.end {
                to = to + text.len() - range.len();
            } else if caret > range.start {
                to = new.len();
            }
        }
        new.push_str(&self.body[at..]);
        (new != self.body).then(|| MarkupEdit::between(&self.body, &new, to..to))
    }

    /// The Markdown for a selection, with symbols only in pairs.
    pub fn copy(&self, selection: Range<usize>) -> String {
        let covers = |span: &Span| {
            self.body[span.inner.clone()]
                .char_indices()
                .map(|(ix, _)| span.inner.start + ix)
                .filter(|at| !self.is_hidden(*at))
                .all(|at| selection.contains(&at))
        };
        let mut from = selection.start;
        let mut keep: Vec<Range<usize>> = Vec::new();
        for span in self.doc.spans.iter().filter(|s| s.style.is_some()) {
            if covers(span) {
                keep.push(span.opener());
                keep.push(span.closer());
                from = from.min(span.outer.start);
            }
        }
        // Several lines from the start of an item: its bullet comes along.
        let line = self.line_at(selection.start);
        if from <= line.content && selection.end > line.line.range.end {
            from = line.line.range.start;
        }
        let end = keep.iter().map(|r| r.end).fold(selection.end, usize::max);
        let mut out = String::new();
        let mut at = from;
        for hidden in &self.hidden {
            if hidden.end <= from || hidden.start >= end {
                continue;
            }
            out.push_str(&self.body[at.min(hidden.start)..hidden.start]);
            if keep.contains(hidden) {
                out.push_str(&self.body[hidden.clone()]);
            }
            at = hidden.end;
        }
        out.push_str(&self.body[at.min(end)..end]);
        out
    }
}

const STYLES: [InlineStyle; 4] = [
    InlineStyle::Underline,
    InlineStyle::Strikethrough,
    InlineStyle::Bold,
    InlineStyle::Italic,
];

fn style_bit(style: InlineStyle) -> u8 {
    match style {
        InlineStyle::Bold => 1,
        InlineStyle::Italic => 2,
        InlineStyle::Strikethrough => 4,
        InlineStyle::Underline => 8,
    }
}

/// Whether two lines look the same. Bold spaces look like spaces.
fn same_look(a: &[(char, u8)], b: &[(char, u8)]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(a, b)| a.0 == b.0 && (a.1 == b.1 || a.0.is_whitespace()))
}

/// Writes styled characters as Markdown, or with tags (`<b>`) where symbols
/// would run together. Also returns the offset after the first `count`
/// characters.
fn write_styled(chars: &[(char, u8)], count: usize, tags: bool) -> (String, usize) {
    // A style can't start or end with a space.
    let mut chars = chars.to_vec();
    for bit in STYLES.map(style_bit) {
        for ix in 0..chars.len() {
            let edge = ix == 0 || chars[ix - 1].1 & bit == 0;
            if chars[ix].0.is_whitespace() && edge {
                chars[ix].1 &= !bit;
            }
        }
        for ix in (0..chars.len()).rev() {
            let edge = ix + 1 == chars.len() || chars[ix + 1].1 & bit == 0;
            if chars[ix].0.is_whitespace() && edge {
                chars[ix].1 &= !bit;
            }
        }
    }
    let symbol = |style: InlineStyle, open: bool| match (style, tags, open) {
        (InlineStyle::Bold, true, true) => "<b>",
        (InlineStyle::Bold, true, false) => "</b>",
        (InlineStyle::Italic, true, true) => "<i>",
        (InlineStyle::Italic, true, false) => "</i>",
        (_, _, true) => style.open(),
        (_, _, false) => style.close(),
    };
    let reach = |from: usize, style: InlineStyle| {
        chars[from..]
            .iter()
            .take_while(|c| c.1 & style_bit(style) != 0)
            .count()
    };
    let mut out = String::new();
    let mut open: Vec<InlineStyle> = Vec::new();
    let mut offset = None;
    for ix in 0..=chars.len() {
        if ix == count && ix > 0 {
            offset = Some(out.len());
        }
        let flags = chars.get(ix).map_or(0, |c| c.1);
        // Close down to the outermost style that ends here.
        if let Some(keep) = open.iter().position(|s| flags & style_bit(*s) == 0) {
            for style in open.drain(keep..).rev().collect::<Vec<_>>() {
                out.push_str(symbol(style, false));
            }
        }
        // Whatever lasts longest goes on the outside.
        let mut start: Vec<InlineStyle> = STYLES
            .into_iter()
            .filter(|s| flags & style_bit(*s) != 0 && !open.contains(s))
            .collect();
        start.sort_by_key(|s| std::cmp::Reverse(reach(ix, *s)));
        for style in start {
            out.push_str(symbol(style, true));
            open.push(style);
        }
        if ix == count && offset.is_none() {
            offset = Some(out.len());
        }
        if let Some((c, _)) = chars.get(ix) {
            out.push(*c);
        }
    }
    let end = out.len();
    (out, offset.unwrap_or(end))
}

/// Whether the writer is in `range`: at a caret touching it, or with one end
/// of a selection inside. A selection around it leaves it whole.
fn is_open(range: &Range<usize>, selection: &Range<usize>, focused: bool) -> bool {
    let within = |at: usize| range.start < at && at < range.end;
    (focused
        && selection.is_empty()
        && range.start <= selection.start
        && selection.start <= range.end)
        || within(selection.start)
        || within(selection.end)
}

fn touches(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}

fn overlaps_or_inside(inner: &Range<usize>, cut: &[Range<usize>]) -> bool {
    cut.iter().any(|c| touches(c, inner)) || inner.is_empty()
}

/// Neighbouring hidden symbols become one, except where the selection ends.
fn join_hidden(
    tokens: Vec<(Range<usize>, Token)>,
    selection: &Range<usize>,
) -> Vec<(Range<usize>, Token)> {
    let is_stop = |at: usize| selection.start == at || selection.end == at;
    let mut out: Vec<(Range<usize>, Token)> = Vec::with_capacity(tokens.len());
    for (range, token) in tokens {
        match out.last_mut() {
            Some((last, Token::Hidden))
                if token == Token::Hidden && last.end == range.start && !is_stop(range.start) =>
            {
                last.end = range.end;
            }
            // Never overlap, whatever the parser reported.
            Some((last, _)) if range.start < last.end => {}
            _ => out.push((range, token)),
        }
    }
    out
}

impl LiveLine {
    fn new(body: &str, line: Line, verbatim: bool) -> Self {
        let mut prefixes = Vec::new();
        let mut content = line.range.start;
        if !verbatim {
            // One entry per `>`, up to the next one.
            let quote = &body[line.quote.clone()];
            let mut starts: Vec<usize> = quote.match_indices('>').map(|(ix, _)| ix).collect();
            if let Some(first) = starts.first_mut() {
                *first = 0;
            }
            for (n, start) in starts.iter().enumerate() {
                let end = starts.get(n + 1).copied().unwrap_or(quote.len());
                let range = line.range.start + start..line.range.start + end;
                prefixes.push((range, Prefix::Quote));
            }
            content = line.quote.end;

            let text = &body[content..line.range.end];
            if line.is_list() {
                let after = &body[line.marker.end..line.range.end];
                let (len, kind) = match (line.number, after.get(..4)) {
                    (Some(n), _) => (0, Prefix::Number(n)),
                    (None, Some("[ ] ")) => (4, Prefix::Todo(false)),
                    (None, Some("[x] " | "[X] ")) => (4, Prefix::Todo(true)),
                    _ => (0, Prefix::Bullet),
                };
                // A bare `-` isn't a list yet: it could become `---`.
                if body[line.marker.clone()].ends_with(' ') {
                    // Control characters can't be drawn as a token.
                    let start = if text[..line.indent].contains('\t') {
                        line.marker.start
                    } else {
                        content
                    };
                    content = line.marker.end + len;
                    prefixes.push((start..content, kind));
                }
            } else {
                let level = text.bytes().take_while(|b| *b == b'#').count();
                let rest = &text[level..];
                if (1..=6).contains(&level) && rest.starts_with(' ') && !rest.trim().is_empty() {
                    let end = content + level + (rest.len() - rest.trim_start_matches(' ').len());
                    prefixes.push((content..end, Prefix::Heading(level as u8)));
                    content = end;
                }
            }
        }
        Self {
            line,
            prefixes,
            content,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Direction::*, *};

    /// Reads `|` marks as the caret (one) or selection (two).
    fn read(marked: &str) -> (LiveDoc, Range<usize>) {
        let start = marked.find('|').expect("caret");
        let body = marked.replacen('|', "", 1);
        let (body, selection) = match body.find('|') {
            Some(end) => (body.replacen('|', "", 1), start..end),
            None => (body, start..start),
        };
        let caret = selection.is_empty().then_some(start);
        (LiveDoc::parse(&body, caret), selection)
    }

    fn show(doc: &LiveDoc, edit: Option<MarkupEdit>) -> String {
        let Some(edit) = edit else {
            return "native".into();
        };
        let mut out = edit.applied(doc.body());
        if !edit.selection.is_empty() {
            out.insert(edit.selection.end, '|');
        }
        out.insert(edit.selection.start, '|');
        out
    }

    fn back(marked: &str) -> String {
        let (doc, sel) = read(marked);
        show(&doc, doc.delete(sel, Back, false))
    }

    fn del(marked: &str) -> String {
        let (doc, sel) = read(marked);
        show(&doc, doc.delete(sel, Forward, false))
    }

    fn enter(marked: &str) -> String {
        let (doc, sel) = read(marked);
        show(&doc, doc.enter(sel))
    }

    fn typed(marked: &str, text: &str) -> String {
        let (doc, sel) = read(marked);
        show(&doc, Some(doc.replace(sel, text)))
    }

    fn step(marked: &str, direction: Direction) -> String {
        let (doc, sel) = read(marked);
        let doc = LiveDoc::parse(doc.body(), None);
        let mut out = doc.body().to_string();
        out.insert(doc.step(sel.start, direction), '|');
        out
    }

    /// What the reader sees: hidden symbols gone, markers as signs.
    fn seen(marked: &str) -> String {
        let (doc, sel) = if marked.contains('|') {
            read(marked)
        } else {
            (LiveDoc::parse(marked, None), 0..0)
        };
        let mut out = String::new();
        let mut at = 0;
        for (range, token) in doc.view(sel, marked.contains('|')).tokens {
            out.push_str(&doc.body()[at..range.start]);
            match token {
                Token::Hidden => {}
                Token::Bullet { indent } => out.push_str(&format!("{}• ", " ".repeat(indent))),
                Token::Number { indent, number } => {
                    out.push_str(&format!("{}{number}) ", " ".repeat(indent)))
                }
                Token::Todo { done, .. } => out.push_str(if done { "☑ " } else { "☐ " }),
                Token::Code(text) => out.push_str(&format!("⟨{text}⟩")),
                Token::Math(text) => out.push_str(&format!("∫{text}∫")),
                Token::Image(text) => out.push_str(&format!("▣{text}")),
            }
            at = range.end;
        }
        out + &doc.body()[at..]
    }

    #[test]
    fn symbols_are_hidden_and_markers_drawn() {
        assert_eq!(seen("a **b** *c* ~~d~~ <u>e</u> ***f***"), "a b c d e f");
        assert_eq!(seen("# Uno\n## Dos **x**"), "Uno\nDos x");
        assert_eq!(seen("- a\n  - b\n1. c\n1. d"), "• a\n  • b\n1) c\n2) d");
        assert_eq!(seen("- [ ] a\n- [x] b"), "☐ a\n☑ b");
        assert_eq!(seen("> a\n> > - b"), "a\n  • b");
        assert_eq!(seen("```\n# no\n- **no**\n```"), "```\n# no\n- **no**\n```");
        assert_eq!(seen("-\n# \n#tag"), "-\n# \n#tag");
    }

    #[test]
    fn styles_hold_while_typing() {
        assert_eq!(seen("a **|** b"), "a  b");
        assert_eq!(seen("a **b |**"), "a b ");
        assert_eq!(seen("a ***b |***"), "a b ");
        assert_eq!(seen("a **| b**"), "a  b");
    }

    #[test]
    fn links_code_and_equations_open_under_the_caret() {
        assert_eq!(seen("ve [la **web**](http://x.y) ya"), "ve la web ya");
        assert_eq!(seen("ve [la w|eb](http://x.y)"), "ve [la web](http://x.y)");
        assert_eq!(
            seen("ve [la web](http://x.y)| ya"),
            "ve [la web](http://x.y) ya"
        );
        assert_eq!(seen("| ve [la web](http://x.y)"), " ve la web");
        assert_eq!(seen("usa `let x` ya"), "usa ⟨let x⟩ ya");
        assert_eq!(seen("usa `let| x` ya"), "usa `let x` ya");
        assert_eq!(seen("sea $x^2$ y \\(\\alpha\\)"), "sea ∫x²∫ y ∫α∫");
        assert_eq!(seen("$a*b*c$ **d**"), "∫a∗b∗c∫ d");
        assert_eq!(seen("de $5 a **$6** o $7"), "de $5 a $6 o $7");
        assert_eq!(seen("![mapa](m.png)"), "▣mapa");
        assert_eq!(seen("2 \\* 3 \\* 4"), "2 * 3 * 4");
        assert_eq!(seen("<https://x.y> https://z.w"), "https://x.y https://z.w");
        let doc = LiveDoc::parse("ve [la web](http://x.y)", None);
        assert_eq!((doc.link_at(1), doc.link_at(6)), (None, Some("http://x.y")));
    }

    #[test]
    fn blocks_know_their_lines_and_whether_the_caret_is_in_them() {
        let blocks = |marked: &str| {
            let (doc, sel) = read(marked);
            doc.view(sel, true).blocks
        };
        let found = blocks("# Uno|\n\n```rust\na\n```\n\n$$\nx\n$$\n\n---\n\n![a](b.png)");
        let list: Vec<_> = found
            .iter()
            .map(|b| (b.block.clone(), b.lines.clone(), b.open))
            .collect();
        let lang = "rust".to_string();
        assert_eq!(
            list,
            [
                (Block::Heading(1), 0..1, true),
                (Block::Code { lang, closed: true }, 2..5, false),
                (Block::Math("x".into()), 6..9, false),
                (Block::Rule, 10..11, false),
                (
                    Block::Image {
                        url: "b.png".into(),
                        alt: "a".into()
                    },
                    12..13,
                    false
                ),
            ]
        );
        assert_eq!(found[2].room, (true, true));
        // Unfinished or inside something else: left as source.
        assert!(matches!(
            &blocks("```\na|")[0].block,
            Block::Code { closed: false, .. }
        ));
        assert_eq!(blocks("- ```\n  a\n  ```\n|"), []);
        assert_eq!(blocks("sea $$x$$ aqui|"), []);
    }

    #[test]
    fn table_cells_point_at_their_source() {
        let body = "| a | **b** |\n|---|:-:|\n| 1 |  |\n\nfin";
        let doc = LiveDoc::parse(body, None);
        let view = doc.view(body.len()..body.len(), true);
        let Block::Table { align, rows } = &view.blocks[0].block else {
            panic!("no table");
        };
        assert_eq!(align.len(), 2);
        let text = |r: &Range<usize>| doc.drawn(&view, r.clone()).text;
        assert_eq!([text(&rows[0][0]), text(&rows[0][1])], ["a", "b"]);
        assert_eq!([text(&rows[1][0]), text(&rows[1][1])], ["1", ""]);
    }

    #[test]
    fn drawn_text_maps_both_ways() {
        let body = "# un **gran** `x` [d](u)";
        let doc = LiveDoc::parse(body, None);
        let drawn = doc.drawn(&doc.view(0..0, false), 2..body.len());
        assert_eq!(drawn.text, "un gran x d");
        for (at, source) in [(0, 2), (4, 8), (7, 11), (9, 17), (11, 20)] {
            assert_eq!(drawn.to_source(at), source, "at {at}");
        }
        for (source, at) in [(2, 0), (7, 3), (8, 4), (11, 7), (13, 7), (20, 11)] {
            assert_eq!(drawn.from_source(source), at, "source {source}");
        }
    }

    #[test]
    fn numbers_follow_the_list() {
        assert_eq!(seen("3. a\n3. b\n\n7. c"), "3) a\n4) b\n\n5) c");
        assert_eq!(
            seen("1. a\n   1. x\n   1. y\n1. b"),
            "1) a\n   1) x\n   2) y\n2) b"
        );
        assert_eq!(seen("1. a\n\ntexto\n\n1. b"), "1) a\n\ntexto\n\n1) b");
    }

    #[test]
    fn backspace_deletes_what_is_seen() {
        assert_eq!(back("ab **cd**|"), "ab **c|**");
        assert_eq!(back("ab **cd|**"), "ab **c|**");
        assert_eq!(back("ab **cd** |e"), "ab **cd**|e");
        assert_eq!(back("ab **|cd**"), "ab|**cd**");
        assert_eq!(back("ab **c|**"), "ab |");
        assert_eq!(back("ab ***c|***"), "ab |");
        assert_eq!(back("ab **|**"), "ab|");
        assert_eq!(back("<u>día</u>|"), "<u>dí|</u>");
        assert_eq!(back("a 👩‍🌾|"), "a |");
        assert_eq!(back("|a"), "native");
    }

    #[test]
    fn delete_forward_mirrors_it() {
        assert_eq!(del("ab |**cd**"), "ab **|d**");
        assert_eq!(del("**ab|** c"), "**ab|**c");
        assert_eq!(del("a|\n- b"), "a|b");
        assert_eq!(del("a|"), "native");
    }

    #[test]
    fn backspace_at_the_start_of_a_line_clears_its_marker_first() {
        assert_eq!(back("- |uno"), "|uno");
        assert_eq!(back("- **|uno**"), "**|uno**");
        assert_eq!(back("  - |uno"), "- |uno");
        assert_eq!(back("# |uno"), "|uno");
        assert_eq!(back("> - |uno"), "> |uno");
        assert_eq!(back("> |uno"), "|uno");
        assert_eq!(back("a\n|uno"), "a|uno");
    }

    #[test]
    fn deleting_a_selection_keeps_symbols_paired() {
        assert_eq!(back("ab **|cd|** ef"), "ab | ef");
        assert_eq!(back("ab |**cd|** ef"), "ab | ef");
        assert_eq!(back("a|b **c|d** ef"), "a**|d** ef".replace("**|", "|**"));
        assert_eq!(back("**a|b** c|d"), "**a|**d");
        assert_eq!(back("- a|b\n- c|d"), "- a|d");
        assert_eq!(back("|- ab\n# c|"), "|");
    }

    #[test]
    fn typing_over_a_styled_word_keeps_its_style() {
        assert_eq!(typed("ab **|cd|** ef", "x"), "ab **x|** ef");
        assert_eq!(typed("ab |**cd|** ef", "x"), "ab **x|** ef");
        assert_eq!(typed("a|b **c|d** ef", "x"), "ax|**d** ef");
        assert_eq!(typed("|a **b** c|", "x"), "x|");
    }

    #[test]
    fn words_are_deleted_whole() {
        let word = |marked: &str, direction| {
            let (doc, sel) = read(marked);
            show(&doc, doc.delete(sel, direction, true))
        };
        assert_eq!(word("uno **dos tres**|", Back), "uno **dos |**");
        assert_eq!(word("uno **dos**|", Back), "uno |");
        assert_eq!(word("uno **dos** |", Back), "uno |");
        assert_eq!(word("uno| **dos** x", Forward), "uno| x");
        assert_eq!(word("- |a", Back), "|a");
    }

    #[test]
    fn arrows_never_stop_twice_in_one_place() {
        assert_eq!(step("ab **cd** |ef", Back), "ab **cd|** ef");
        assert_eq!(step("ab **cd|** ef", Back), "ab **c|d** ef");
        assert_eq!(step("ab **c|d** ef", Back), "ab |**cd** ef");
        assert_eq!(step("ab |**cd** ef", Back), "ab| **cd** ef");
        assert_eq!(step("ab |**cd** ef", Forward), "ab **c|d** ef");
        assert_eq!(step("ab **cd|** ef", Forward), "ab **cd** |ef");
        assert_eq!(step("a\n- |b", Back), "a|\n- b");
        assert_eq!(step("a|\n- b", Forward), "a\n- |b");
        assert_eq!(step("a|\n**b**", Forward), "a\n**|b**");
        assert_eq!(step("|a", Back), "|a");
    }

    #[test]
    fn carets_settle_inside_the_line() {
        let settle = |marked: &str| {
            let (doc, sel) = read(marked);
            let doc = LiveDoc::parse(doc.body(), None);
            let mut out = doc.body().to_string();
            out.insert(doc.settle(sel.start), '|');
            out
        };
        assert_eq!(settle("|- uno"), "- |uno");
        assert_eq!(settle("|**uno**"), "**|uno**");
        assert_eq!(settle("**uno**|"), "**uno|**");
        assert_eq!(settle("a |**uno**"), "a |**uno**");
        assert_eq!(settle("a **|uno**"), "a |**uno**");
    }

    #[test]
    fn enter_continues_lists_and_quotes() {
        assert_eq!(enter("- uno|"), "- uno\n- |");
        assert_eq!(enter("- u|no"), "- u\n- |no");
        assert_eq!(enter("9. uno|"), "9. uno\n10. |");
        assert_eq!(enter("  * uno|"), "  * uno\n  * |");
        assert_eq!(enter("- [x] uno|"), "- [x] uno\n- [ ] |");
        assert_eq!(enter("> uno|"), "> uno\n> |");
        assert_eq!(enter("> 1. uno|"), "> 1. uno\n> 2. |");
        assert_eq!(enter("# uno|"), "native");
        assert_eq!(enter("uno|"), "native");
        assert_eq!(enter("```\n- a|\n```"), "native");
    }

    #[test]
    fn enter_on_an_empty_item_leaves_the_list() {
        assert_eq!(enter("- uno\n- |"), "- uno\n\n|");
        assert_eq!(enter("- uno\n  - |"), "- uno\n- |");
        assert_eq!(enter("> uno\n> |"), "> uno\n\n|");
        assert_eq!(enter("- [ ] uno\n- [ ] |"), "- [ ] uno\n|");
    }

    #[test]
    fn enter_inside_a_style_closes_and_reopens_it() {
        assert_eq!(enter("**uno |dos**"), "**uno**\n**|dos**");
        assert_eq!(enter("- ***uno |dos***"), "- ***uno***\n- ***|dos***");
        assert_eq!(enter("**uno|**"), "**uno**\n|");
        assert_eq!(enter("a |**uno**"), "native");
        assert_eq!(enter("**uno**|"), "native");
        assert_eq!(enter("- *uno*|"), "- *uno*\n- |");
        assert_eq!(enter("- **|uno**"), "- \n- |**uno**");
        assert_eq!(enter("**uno |**"), "**uno** \n|");
        assert_eq!(enter("a **|**"), "a \n|");
        assert_eq!(enter("a|b **c|d**"), "a\n|**d**");
    }

    #[test]
    fn leaving_tidies_unfinished_styles() {
        let tidy = |marked: &str| {
            let (doc, sel) = read(marked);
            show(&doc, doc.tidy(sel.start))
        };
        assert_eq!(tidy("a **b |** c"), "a **b** | c");
        assert_eq!(tidy("a ***b |***"), "a ***b*** |");
        assert_eq!(tidy("a **|** c"), "a | c");
        assert_eq!(tidy("a **b|** c"), "native");
    }

    #[test]
    fn copies_carry_whole_pairs_only() {
        let copy = |marked: &str| {
            let (doc, sel) = read(marked);
            doc.copy(sel)
        };
        assert_eq!(copy("a |**cd|** e"), "**cd**");
        assert_eq!(copy("a **|cd|** e"), "**cd**");
        assert_eq!(copy("a **c|d** e|"), "d e");
        assert_eq!(copy("- |a\n- b|"), "- a\n- b");
        assert_eq!(copy("- |a|\n- b"), "a");
        assert_eq!(copy("|a **b** c|"), "a **b** c");
    }

    #[test]
    fn tab_nests_list_items() {
        let tab = |marked: &str, direction| {
            let (doc, sel) = read(marked);
            show(&doc, doc.indent(sel, direction))
        };
        assert_eq!(tab("- a\n- |b", Forward), "- a\n  - |b");
        assert_eq!(tab("- a\n  - |b", Back), "- a\n- |b");
        assert_eq!(tab("1. |a", Forward), "   1. |a");
        assert_eq!(tab("|- a\n- b|", Forward), "  |- a\n  - b|");
        assert_eq!(tab("a|", Forward), "native");
    }

    #[test]
    fn neighbours_that_would_run_together_are_rewritten() {
        assert_eq!(back("***bi*** |*it*"), "***bi|**it*");
        assert_eq!(back("**a** |*b*"), "**a**|*b*");
        assert_eq!(back("**a** |b"), "**a**|b");
        let after = |old: &str, marked: &str| {
            let caret = marked.find('|').unwrap();
            let new = marked.replacen('|', "", 1);
            let edit =
                LiveDoc::parse(old, None).after_typing(&LiveDoc::parse(&new, Some(caret)), caret);
            edit.map(|e| {
                let mut out = e.applied(&new);
                out.insert(e.selection.start, '|');
                out
            })
        };
        assert_eq!(
            after("**a.** c", "**a.**b| c").as_deref(),
            Some("<b>a.</b>b| c")
        );
        assert_eq!(after("**a** c", "**a**b| c"), None);
        assert_eq!(after("**a** *b", "**a** *b*|"), None);
    }

    /// Over many small notes, with the caret anywhere: edits leave valid
    /// offsets, and one character's worth of deletion never shows a symbol
    /// that was hidden or hides one that was visible.
    #[test]
    fn deleting_never_uncovers_symbols() {
        let parts = [
            "a",
            "día ",
            "big",
            " ",
            ", ",
            "\n",
            "\n\n",
            "**big wolf** ",
            "*it* ",
            "~~st~~ ",
            "<u>un</u> ",
            "**a *b* c** ",
            "***bi*** ",
            "\n> ",
            "\n- ",
            "\n1. ",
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
        let symbols = |body: &str, caret: usize| {
            let doc = LiveDoc::parse(body, Some(caret));
            let mut left = String::new();
            let mut at = 0;
            for (range, _) in doc.view(0..0, false).tokens {
                left.push_str(&body[at..range.start]);
                at = range.end;
            }
            left.push_str(&body[at..]);
            left.matches(['*', '~', '<']).count()
        };
        for _ in 0..1000 {
            let body: String = (0..1 + next(7)).map(|_| parts[next(parts.len())]).collect();
            let doc = LiveDoc::parse(&body, None);
            let mut caret = doc.settle(0);
            for _ in 0..next(20) {
                caret = doc.step(caret, Direction::Forward);
            }
            let before = symbols(&body, caret);
            for direction in [Back, Forward] {
                let doc = LiveDoc::parse(&body, Some(caret));
                let Some(edit) = doc.delete(caret..caret, direction, false) else {
                    continue;
                };
                let new = edit.applied(&body);
                assert!(new.is_char_boundary(edit.selection.start), "{body:?}");
                assert_eq!(
                    symbols(&new, edit.selection.start),
                    before,
                    "{body:?} at {caret} {direction:?} -> {new:?} at {:?}",
                    edit.selection
                );
            }
            if let Some(edit) = LiveDoc::parse(&body, Some(caret)).enter(caret..caret) {
                let new = edit.applied(&body);
                assert_eq!(
                    symbols(&new, edit.selection.start),
                    before,
                    "{body:?} at {caret} enter -> {new:?} at {:?}",
                    edit.selection
                );
            }
        }
    }
}
