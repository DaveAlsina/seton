//! Blocks that look nothing like their source, painted over it: headings at
//! their size, code in monospace, tables, equations, rules and images.
//!
//! The text box underneath gives every line of source its place; a block is
//! drawn within the lines it comes from, so nothing moves when the caret goes
//! in or out. Headings and code are edited as they look: their text is shaped
//! here, with its own caret and selection. The others show their source while
//! the caret is in them.

use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyElement, App, Bounds, ContentMask, Font, FontStyle, FontWeight, Hsla, Image, ImageFormat,
    IntoElement, ObjectFit, ParentElement, Pixels, Point, SharedString, StrikethroughStyle, Styled,
    StyledImage, TextAlign, TextRun, UnderlineStyle, Window, WrappedLine, div, fill, img, point,
    px, quad, size,
};
use gpui_component::ActiveTheme;
use gpui_component::input::TextareaState;
use seton_core::logic::live::{Drawn, LiveDoc, PlacedBlock, Style, View};
use seton_core::logic::markup::{Align, Block, InlineStyle};
use seton_core::logic::math::{MathSvgOptions, render_display_math_svg};

use crate::theme::SetonTheme;

const CODE_PADDING: f32 = 12.0;
const CELL_PADDING: f32 = 12.0;

/// A rendered equation and its size, or why it can't be drawn.
pub(super) type Equation = Result<(Arc<Image>, f32, f32), SharedString>;

/// What the blocks are drawn from.
pub(super) struct Page<'a> {
    pub input: &'a TextareaState,
    pub doc: &'a LiveDoc,
    pub view: &'a View,
    pub text_size: Pixels,
    pub paper: Hsla,
    pub caret: Option<usize>,
    pub selection: Range<usize>,
    pub equations: &'a dyn Fn(&str) -> Equation,
}

/// Where a click on a block leads.
pub(super) enum Hit {
    Text(Box<TextLine>),
    /// Straight to a source offset.
    Source(Bounds<Pixels>, usize),
}

/// One line of source with its text shaped here.
#[derive(Clone)]
pub(super) struct TextLine {
    /// The full width of its rows.
    bounds: Bounds<Pixels>,
    origin: Point<Pixels>,
    line_height: Pixels,
    shaped: Rc<WrappedLine>,
    drawn: Drawn,
}

impl TextLine {
    /// The source offset nearest to `position`.
    fn offset_at(&self, position: Point<Pixels>) -> usize {
        let local = position - self.origin;
        let local = point(local.x, local.y.max(px(0.0)));
        let at = self
            .shaped
            .closest_index_for_position(local, self.line_height)
            .unwrap_or_else(|nearest| nearest);
        self.drawn.to_source(at.min(self.drawn.text.len()))
    }

    fn position(&self, offset: usize) -> Point<Pixels> {
        let at = self.drawn.from_source(offset);
        self.origin
            + self
                .shaped
                .position_for_index(at, self.line_height)
                .unwrap_or_default()
    }

    /// The parts of its rows between two source offsets.
    fn selected(&self, range: &Range<usize>, past_end: bool) -> Vec<Bounds<Pixels>> {
        let (mut from, to) = (self.position(range.start), self.position(range.end));
        // At a wrap, the first character is on the next row already.
        let at = self.drawn.from_source(range.start);
        if let Some(c) = self.drawn.text[at..].chars().next() {
            let next = self
                .shaped
                .position_for_index(at + c.len_utf8(), self.line_height);
            if let Some(next) = next.filter(|p| self.origin.y + p.y > from.y && !range.is_empty()) {
                from = point(self.origin.x, self.origin.y + next.y);
            }
        }
        let width = self.shaped.size(self.line_height).width;
        let mut rows = Vec::new();
        let mut y = from.y;
        while y <= to.y {
            let left = if y == from.y { from.x } else { self.origin.x };
            let mut right = if y == to.y {
                to.x
            } else {
                self.origin.x + width
            };
            if past_end && y == to.y {
                right += px(6.0);
            }
            rows.push(Bounds::from_corners(
                point(left, y),
                point(right, y + self.line_height),
            ));
            y += self.line_height;
        }
        rows
    }
}

impl Hit {
    pub(super) fn offset_at(&self, position: Point<Pixels>) -> Option<usize> {
        match self {
            Self::Text(line) => line
                .bounds
                .contains(&position)
                .then(|| line.offset_at(position)),
            Self::Source(bounds, offset) => bounds.contains(&position).then_some(*offset),
        }
    }
}

/// Text that isn't edited in place.
struct Label {
    text: WrappedLine,
    origin: Point<Pixels>,
    line_height: Pixels,
    align: Align,
    /// Where it is cut off.
    cell: Bounds<Pixels>,
}

/// Everything to paint, bottom to top.
#[derive(Default)]
pub(super) struct Layer {
    boxes: Vec<(Bounds<Pixels>, Pixels, Hsla)>,
    lines: Vec<TextLine>,
    labels: Vec<Label>,
    selection: Vec<Bounds<Pixels>>,
    caret: Option<Bounds<Pixels>>,
    elements: Vec<AnyElement>,
    pub(super) hits: Vec<Hit>,
}

impl Layer {
    pub(super) fn new(page: &Page, window: &mut Window, cx: &mut App) -> Self {
        let mut layer = Self::default();
        let t = SetonTheme::get(cx).clone();
        for block in &page.view.blocks {
            let Some(rows) = rows_of(page.input, &block.lines) else {
                continue;
            };
            match &block.block {
                Block::Heading(level) => layer.heading(page, &t, block, *level, rows, window),
                Block::Code { lang, closed } => {
                    layer.code(page, &t, block, lang, *closed, rows, window)
                }
                // Being edited: the source shows.
                _ if block.open => {}
                Block::Math(tex) => layer.equation(page, &t, block, tex, rows, window, cx),
                Block::Table { align, rows: cells } => {
                    layer.table(page, &t, block, align, cells, rows, window)
                }
                Block::Rule => {
                    layer.paper(rows, page.paper);
                    let line = Bounds::new(
                        point(rows.left(), rows.center().y),
                        size(rows.size.width, px(1.0)),
                    );
                    layer.boxes.push((line, px(0.0), t.rule));
                    layer.hits.push(Hit::Source(rows, block.range.end));
                }
                Block::Image { url, .. } => layer.image(page, block, url, rows, window, cx),
            }
            let selected =
                page.selection.start < block.range.end && block.range.start < page.selection.end;
            let editable = matches!(block.block, Block::Heading(_) | Block::Code { .. });
            if selected && !editable && !block.open {
                layer.selection.push(rows);
            }
        }
        layer.mark_selection(page);
        layer
    }

    fn paper(&mut self, bounds: Bounds<Pixels>, color: Hsla) {
        // The text box paints its caret a little left of the text.
        let bounds = Bounds::from_corners(
            bounds.origin - point(px(2.0), px(0.0)),
            bounds.bottom_right(),
        );
        self.boxes.push((bounds, px(0.0), color));
    }

    fn heading(
        &mut self,
        page: &Page,
        t: &SetonTheme,
        block: &PlacedBlock,
        level: u8,
        rows: Bounds<Pixels>,
        window: &mut Window,
    ) {
        let line_height = line_height(page.input);
        let start = page.doc.content_start(block.range.start);
        let drawn = page.doc.drawn(page.view, start..block.range.end);
        let font = base_font(t, FontWeight::BOLD);
        let runs = runs(t, &drawn, &font, t.fg);
        let scale: f32 = match level {
            1 => 1.6,
            2 => 1.3,
            3 => 1.12,
            _ => 1.0,
        };
        // A long heading may use the empty line below, then shrinks.
        let below = block.lines.end;
        let free = block.room.1 && page.caret.is_none_or(|c| page.doc.line_index(c) != below);
        let tall = rows.size.height + if free { line_height } else { px(0.0) };
        let fits = |shaped: &WrappedLine| shaped.size(line_height).height <= tall + px(1.0);
        let mut shaped = None;
        for scale in [scale, 1.3, 1.12, 1.0] {
            let line = shape(
                window,
                &drawn.text,
                page.text_size * scale,
                &runs,
                rows.size.width,
            );
            let done = line.as_ref().is_none_or(&fits);
            shaped = line;
            if done {
                break;
            }
        }
        let Some(shaped) = shaped else { return };
        let height = shaped.size(line_height).height.max(rows.size.height);
        let bounds = Bounds::new(rows.origin, size(rows.size.width, height));
        self.paper(bounds, page.paper);
        self.text_line(TextLine {
            bounds,
            origin: rows.origin,
            line_height,
            shaped: Rc::new(shaped),
            drawn,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn code(
        &mut self,
        page: &Page,
        t: &SetonTheme,
        block: &PlacedBlock,
        lang: &str,
        closed: bool,
        rows: Bounds<Pixels>,
        window: &mut Window,
    ) {
        self.paper(rows, page.paper);
        self.boxes.push((rows, px(6.0), t.hover));
        let line_height = line_height(page.input);
        let font = Font {
            family: t.mono_font.clone(),
            ..gpui::font(t.mono_font.clone())
        };
        let last = block.lines.end - 1;
        for line in block.lines.clone() {
            let Some(rows) = page.input.row_bounds(line) else {
                continue;
            };
            let range = page.doc.line_range(line);
            let fence = line == block.lines.start || (closed && line == last);
            let mut drawn = page.doc.drawn(page.view, range.clone());
            let mut color = t.fg;
            if fence {
                color = t.muted;
                if !block.open {
                    // Clicking the language leads to the code.
                    let to = if line == last {
                        range.start - 1
                    } else {
                        range.end + 1
                    };
                    self.hits
                        .push(Hit::Source(rows, to.min(page.doc.body().len())));
                    let label = if line == last { "" } else { lang };
                    let label_font = base_font(t, FontWeight::NORMAL);
                    let run = run(
                        label.len(),
                        Font {
                            family: t.ui_font.clone(),
                            ..label_font
                        },
                        color,
                    );
                    if let Some(label) = shape(window, label, t.small_size, &[run], rows.size.width)
                    {
                        let x = rows.left() + px(CODE_PADDING);
                        self.labels.push(Label {
                            text: label,
                            origin: point(x, rows.top()),
                            line_height,
                            align: Align::Left,
                            cell: rows,
                        });
                    }
                    continue;
                }
            }
            // Source styles mean nothing in code.
            drawn.styles.clear();
            let run = run(drawn.text.len(), font.clone(), color);
            let width = rows.size.width - px(2.0 * CODE_PADDING);
            let mut shaped = None;
            for scale in [0.86, 0.8, 0.72] {
                let line = shape(
                    window,
                    &drawn.text,
                    page.text_size * scale,
                    std::slice::from_ref(&run),
                    width,
                );
                let done = line
                    .as_ref()
                    .is_none_or(|l| l.size(line_height).height <= rows.size.height + px(1.0));
                shaped = line;
                if done {
                    break;
                }
            }
            if let Some(shaped) = shaped {
                self.text_line(TextLine {
                    bounds: rows,
                    origin: rows.origin + point(px(CODE_PADDING), px(0.0)),
                    line_height,
                    shaped: Rc::new(shaped),
                    drawn,
                });
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn equation(
        &mut self,
        page: &Page,
        t: &SetonTheme,
        block: &PlacedBlock,
        tex: &str,
        rows: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.paper(rows, page.paper);
        self.hits
            .push(Hit::Source(rows, page.doc.block_entry(&block.range)));
        match (page.equations)(tex) {
            Ok((image, width, height)) => {
                let area = with_room(page.input, block, rows);
                let scale = (f32::from(area.size.height - px(6.0)) / height)
                    .min(f32::from(area.size.width) / width)
                    .min(1.0);
                let (width, height) = (px(width * scale), px(height * scale));
                let origin = point(
                    rows.center().x - width / 2.0,
                    rows.center().y - height / 2.0,
                );
                let element = img(image).w(width).h(height).into_any_element();
                self.element(
                    element,
                    Bounds::new(origin, size(width, height)),
                    window,
                    cx,
                );
            }
            // TeX that can't be drawn stays readable as source.
            Err(error) => {
                let text = SharedString::from(format!("{} — {error}", tex.replace('\n', " ")));
                let element = div()
                    .font_family(t.mono_font.clone())
                    .text_size(t.small_size)
                    .text_color(t.danger)
                    .w_full()
                    .child(text)
                    .into_any_element();
                self.element(element, rows, window, cx);
            }
        }
    }

    fn image(
        &mut self,
        page: &Page,
        block: &PlacedBlock,
        url: &str,
        rows: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let remote = url.starts_with("https://") || url.starts_with("http://");
        if !remote {
            return;
        }
        self.paper(rows, page.paper);
        self.hits.push(Hit::Source(rows, block.range.end));
        let area = with_room(page.input, block, rows);
        let element = img(SharedString::from(url.to_string()))
            .size_full()
            .object_fit(ObjectFit::Contain)
            .into_any_element();
        self.element(element, area, window, cx);
    }

    #[allow(clippy::too_many_arguments)]
    fn table(
        &mut self,
        page: &Page,
        t: &SetonTheme,
        block: &PlacedBlock,
        align: &[Align],
        cells: &[Vec<Range<usize>>],
        rows: Bounds<Pixels>,
        window: &mut Window,
    ) {
        self.paper(rows, page.paper);
        let line = line_height(page.input);
        let columns = align.len().max(1);
        let drawn: Vec<Vec<(Drawn, Vec<TextRun>)>> = cells
            .iter()
            .enumerate()
            .map(|(row, cells)| {
                let weight = if row == 0 {
                    FontWeight::BOLD
                } else {
                    FontWeight::NORMAL
                };
                let font = base_font(t, weight);
                cells
                    .iter()
                    .take(columns)
                    .map(|cell| {
                        let drawn = page.doc.drawn(page.view, cell.clone());
                        let runs = runs(t, &drawn, &font, t.fg);
                        (drawn, runs)
                    })
                    .collect()
            })
            .collect();

        // Natural widths, squeezed evenly when they don't fit.
        let text_size = page.text_size * 0.94;
        let mut widths = vec![px(48.0); columns];
        for row in &drawn {
            for (column, (cell, runs)) in row.iter().enumerate() {
                if let Some(shaped) = shape(window, &cell.text, text_size, runs, Pixels::MAX) {
                    let width = shaped.size(line).width + px(2.0 * CELL_PADDING);
                    widths[column] = widths[column].max(width);
                }
            }
        }
        let total: Pixels = widths.iter().copied().sum();
        let fit = (rows.size.width / total).min(1.0);
        widths.iter_mut().for_each(|w| *w *= fit);
        let width = total * fit;

        // Each row takes its source's height; the `|---|` line is shared out.
        let map = page.input.display_map();
        let source_rows = |row: usize| {
            let line = block.lines.start + if row == 0 { 0 } else { row + 1 };
            map.buffer_line_to_display_row_range(line)
                .map_or(1, |r| r.len().max(1))
        };
        let extra = {
            let used: usize = (0..cells.len()).map(source_rows).sum();
            (rows.size.height - line * used as f32) / cells.len().max(1) as f32
        };
        let mut y = rows.top();
        for (row, cells_drawn) in drawn.into_iter().enumerate() {
            let height = line * source_rows(row) as f32 + extra;
            let mut x = rows.left();
            for (column, (cell, runs)) in cells_drawn.into_iter().enumerate() {
                let bounds = Bounds::new(point(x, y), size(widths[column], height));
                self.hits.push(Hit::Source(bounds, cells[row][column].end));
                let inner = widths[column] - px(2.0 * CELL_PADDING);
                if let Some(shaped) = shape(window, &cell.text, text_size, &runs, inner) {
                    let text = shaped.size(line).height.min(height);
                    let origin = point(x + px(CELL_PADDING), y + (height - text) / 2.0);
                    self.labels.push(Label {
                        text: shaped,
                        origin,
                        line_height: line,
                        align: align[column],
                        cell: bounds,
                    });
                }
                x += widths[column];
            }
            y += height;
            let (weight, color) = if row == 0 {
                (px(1.0), t.muted)
            } else {
                (px(1.0), t.hairline)
            };
            let rule = Bounds::new(point(rows.left(), y - weight), size(width, weight));
            self.boxes.push((rule, px(0.0), color));
        }
        self.hits.push(Hit::Source(rows, block.range.end));
    }

    fn element(
        &mut self,
        mut element: AnyElement,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.layout_as_root(bounds.size.into(), window, cx);
        element.prepaint_at(bounds.origin, window, cx);
        self.elements.push(element);
    }

    fn text_line(&mut self, line: TextLine) {
        self.hits.push(Hit::Text(Box::new(line.clone())));
        self.lines.push(line);
    }

    /// The caret and selection within text shaped here.
    fn mark_selection(&mut self, page: &Page) {
        for line in &self.lines {
            let source = line.drawn.to_source(0)..line.drawn.to_source(line.drawn.text.len());
            let start = page.doc.line_range(page.doc.line_index(source.start)).start;
            let end = page.doc.line_range(page.doc.line_index(source.start)).end;
            if let Some(caret) = page.caret.filter(|c| (start..=end).contains(c)) {
                let at = line.position(caret);
                let height = (line.shaped.font_size() * 1.25).min(line.line_height);
                self.caret = Some(Bounds::new(
                    point(at.x, at.y + (line.line_height - height) / 2.0),
                    size(px(1.5), height),
                ));
            }
            let selected = page.selection.start.max(start)..page.selection.end.min(end);
            if page.selection.start <= end
                && start < page.selection.end
                && !page.selection.is_empty()
                && selected.start <= selected.end
            {
                let past_end = page.selection.end > end;
                self.selection.extend(line.selected(&selected, past_end));
            }
        }
    }

    pub(super) fn paint(mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let t = SetonTheme::get(cx);
        let (selection, caret) = (t.selection, cx.theme().caret);
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for (bounds, radius, color) in &self.boxes {
                window.paint_quad(fill(*bounds, *color).corner_radii(*radius));
            }
            for line in &self.lines {
                let _ = line.shaped.paint_background(
                    line.origin,
                    line.line_height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            }
            for bounds in &self.selection {
                window.paint_quad(fill(*bounds, selection));
            }
            for line in &self.lines {
                let _ = line.shaped.paint(
                    line.origin,
                    line.line_height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            }
            for label in &self.labels {
                let Label { origin, cell, .. } = label;
                let line_height = label.line_height;
                let align = match label.align {
                    Align::Left => TextAlign::Left,
                    Align::Center => TextAlign::Center,
                    Align::Right => TextAlign::Right,
                };
                let width = cell.right() - origin.x - px(CELL_PADDING);
                window.with_content_mask(Some(ContentMask { bounds: *cell }), |window| {
                    let _ = label.text.paint(
                        *origin,
                        line_height,
                        align,
                        Some(Bounds::new(*origin, size(width, line_height))),
                        window,
                        cx,
                    );
                });
            }
            for element in &mut self.elements {
                element.paint(window, cx);
            }
            if let Some(bounds) = self.caret {
                window.paint_quad(quad(
                    bounds,
                    px(0.0),
                    caret,
                    px(0.0),
                    gpui::transparent_black(),
                    Default::default(),
                ));
            }
        });
    }
}

fn line_height(input: &TextareaState) -> Pixels {
    input.line_height().unwrap_or(px(24.0))
}

/// The rows `lines` take on screen, also when they start above or end below
/// what is visible. `None` when none of them is.
fn rows_of(input: &TextareaState, lines: &Range<usize>) -> Option<Bounds<Pixels>> {
    let map = input.display_map();
    let first = map.buffer_line_to_display_row_range(lines.start)?.start;
    let last = map.buffer_line_to_display_row_range(lines.end - 1)?.end;
    let (line, visible) = lines
        .clone()
        .find_map(|line| Some((line, input.row_bounds(line)?)))?;
    let above = map.buffer_line_to_display_row_range(line)?.start - first;
    let height = line_height(input);
    Some(Bounds::new(
        point(visible.left(), visible.top() - height * above as f32),
        size(visible.size.width, height * (last - first) as f32),
    ))
}

/// `rows` plus most of the empty lines around them.
fn with_room(input: &TextareaState, block: &PlacedBlock, rows: Bounds<Pixels>) -> Bounds<Pixels> {
    let extra = line_height(input) * 0.9;
    // Stay centred: only as much as both sides have.
    let extra = if block.room == (true, true) {
        extra
    } else {
        px(0.0)
    };
    Bounds::from_corners(
        rows.origin - point(px(0.0), extra),
        rows.bottom_right() + point(px(0.0), extra),
    )
}

fn base_font(t: &SetonTheme, weight: FontWeight) -> Font {
    Font {
        weight,
        ..gpui::font(t.prose_font.clone())
    }
}

fn run(len: usize, font: Font, color: Hsla) -> TextRun {
    TextRun {
        len,
        font,
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}

/// Styled runs covering all of `drawn`.
fn runs(t: &SetonTheme, drawn: &Drawn, base: &Font, color: Hsla) -> Vec<TextRun> {
    let mut edges: Vec<usize> = drawn
        .styles
        .iter()
        .flat_map(|(r, _)| [r.start, r.end])
        .chain([0, drawn.text.len()])
        .collect();
    edges.sort_unstable();
    edges.dedup();
    edges
        .windows(2)
        .map(|edge| {
            let mut run = run(edge[1] - edge[0], base.clone(), color);
            let line = || UnderlineStyle {
                thickness: px(1.0),
                color: None,
                wavy: false,
            };
            for (range, style) in &drawn.styles {
                if range.start > edge[0] || edge[0] >= range.end {
                    continue;
                }
                match style {
                    Style::Heading(_) | Style::Inline(InlineStyle::Bold) => {
                        run.font.weight = FontWeight::BOLD
                    }
                    Style::Inline(InlineStyle::Italic) => run.font.style = FontStyle::Italic,
                    Style::Inline(InlineStyle::Underline) => run.underline = Some(line()),
                    Style::Inline(InlineStyle::Strikethrough) => {
                        run.strikethrough = Some(StrikethroughStyle {
                            thickness: px(1.0),
                            color: None,
                        })
                    }
                    Style::Link => {
                        run.color = t.accent;
                        run.underline = Some(line());
                    }
                    Style::Code => {
                        run.font.family = t.mono_font.clone();
                        run.background_color = Some(t.hover);
                    }
                    Style::Symbol => run.color = t.muted,
                }
            }
            run
        })
        .collect()
}

fn shape(
    window: &Window,
    text: &str,
    text_size: Pixels,
    runs: &[TextRun],
    width: Pixels,
) -> Option<WrappedLine> {
    let width = (width < Pixels::MAX).then_some(width.max(px(1.0)));
    let text = SharedString::from(text.replace('\n', " "));
    window
        .text_system()
        .shape_text(text, text_size, runs, width, None)
        .ok()?
        .into_iter()
        .next()
}

pub(super) fn render_equation(tex: &str, text_size: Pixels, color: Hsla) -> Equation {
    let c = gpui::Rgba::from(color);
    let channel = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    let options = MathSvgOptions {
        font_size_px: f32::from(text_size) * 1.15,
        color_rgb: (channel(c.r) << 16) | (channel(c.g) << 8) | channel(c.b),
    };
    let svg = render_display_math_svg(tex, &options)
        .map_err(|err| SharedString::from(err.to_string()))?;
    let head = String::from_utf8_lossy(&svg[..svg.len().min(400)]).into_owned();
    let side = |name: &str| -> Option<f32> {
        let value = head.split(&format!(" {name}=\"")).nth(1)?;
        value.split('"').next()?.trim_end_matches("px").parse().ok()
    };
    let (width, height) = side("width")
        .zip(side("height"))
        .filter(|(w, h)| *w > 0.0 && *h > 0.0)
        .ok_or_else(|| SharedString::from("the equation has no size"))?;
    let image = Arc::new(Image::from_bytes(ImageFormat::Svg, svg));
    Ok((image, width, height))
}
