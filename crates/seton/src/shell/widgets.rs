//! Small presentational building blocks shared by the shell views.

use std::ops::Range;
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::{
    Animation, AnimationExt, AnyElement, Div, ElementId, InteractiveElement, IntoElement,
    ParentElement, SharedString, Stateful, Styled, div, pulsating_between, px, relative,
};
use seton_core::logic::suggestions::{Suggestion, SuggestionKind, SuggestionSection};

use crate::theme::SetonTheme;

/// The platform's primary modifier, as printed in hints.
pub fn mod_key() -> &'static str {
    if cfg!(target_os = "macos") {
        "⌘"
    } else {
        "Ctrl"
    }
}

/// `Ctrl+K` / `⌘K` style shortcut label.
pub fn shortcut(key: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("⌘{key}")
    } else {
        format!("Ctrl+{key}")
    }
}

/// Bare host of a URL (`https://www.a.com/x` → `a.com`) for compact chips.
pub fn url_host(url: &str) -> String {
    let rest = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    host.trim_start_matches("www.").to_string()
}

/// A passage lifted from a source: set in the prose face behind a thin rule.
pub fn quote_block(t: &SetonTheme, quote: &str, lines: usize) -> Div {
    div()
        .mt(px(3.0))
        .pl(px(8.0))
        .border_l_2()
        .border_color(t.accent)
        .font_family(t.prose_font.clone())
        .italic()
        .text_size(t.small_size)
        .line_height(relative(1.45))
        .text_color(t.ink_soft)
        .line_clamp(lines)
        .child(quote.to_string())
}

/// Monospaced metadata text (dates, counts, hints).
pub fn meta(t: &SetonTheme) -> Div {
    div()
        .font_family(t.mono_font.clone())
        .text_size(t.meta_size)
        .text_color(t.muted)
}

/// Small section label: mono, muted, sentence case.
pub fn eyebrow(t: &SetonTheme, text: impl Into<SharedString>) -> Div {
    meta(t).text_color(t.muted).child(text.into())
}

/// A key-cap style hint.
pub fn kbd(t: &SetonTheme, text: impl Into<SharedString>) -> Div {
    div()
        .flex_none()
        .px(px(5.0))
        .py(px(1.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(t.hairline)
        .font_family(t.mono_font.clone())
        .text_size(px(10.5))
        .text_color(t.muted)
        .child(text.into())
}

/// Quiet text button: no chrome until hovered.
pub fn ghost_button(
    t: &SetonTheme,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
) -> Stateful<Div> {
    let hover = t.hover;
    let fg = t.fg;
    div()
        .id(id.into())
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.0))
        .px(px(8.0))
        .py(px(4.0))
        .rounded(t.radius_sm)
        .text_size(t.small_size)
        .text_color(t.ink_soft)
        .cursor_pointer()
        .hover(move |s| s.bg(hover).text_color(fg))
        .child(label.into())
}

/// Solid primary button (used once per view, at most).
pub fn primary_button(
    t: &SetonTheme,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
) -> Stateful<Div> {
    let accent = t.accent;
    div()
        .id(id.into())
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.0))
        .px(px(12.0))
        .py(px(5.0))
        .rounded(t.radius_sm)
        .bg(t.fg)
        .text_color(t.bg)
        .text_size(t.small_size)
        .cursor_pointer()
        .hover(move |s| s.bg(accent))
        .child(label.into())
}

/// Outline pill used for tags and suggestions.
pub fn pill(t: &SetonTheme, id: impl Into<ElementId>) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex()
        .flex_none()
        .items_center()
        .gap(px(5.0))
        .h(px(24.0))
        .px(px(9.0))
        .rounded(px(999.0))
        .border_1()
        .border_color(t.rule)
        .text_size(t.small_size)
        .text_color(t.ink_soft)
}

/// A square checkbox drawn with plain boxes.
pub fn check_box(t: &SetonTheme, checked: bool) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(14.0))
        .rounded(px(3.5))
        .border_1()
        .border_color(if checked { t.accent } else { t.rule })
        .when(checked, |el| {
            el.bg(t.accent)
                .text_color(t.accent_fg)
                .text_size(px(10.0))
                .child("✓")
        })
}

/// A pill-shaped on/off switch.
pub fn switch(t: &SetonTheme, on: bool) -> impl IntoElement {
    div()
        .flex()
        .flex_none()
        .items_center()
        .w(px(30.0))
        .h(px(18.0))
        .px(px(2.0))
        .rounded(px(999.0))
        .bg(if on { t.accent } else { t.rule })
        .map(|el| {
            if on {
                el.justify_end()
            } else {
                el.justify_start()
            }
        })
        .child(
            div()
                .size(px(14.0))
                .rounded(px(999.0))
                .bg(t.raised)
                .shadow_sm(),
        )
}

/// Thin horizontal rule.
pub fn rule(t: &SetonTheme) -> Div {
    div().h(px(1.0)).w_full().bg(t.hairline)
}

// ── context chips ───────────────────────────────────────────────────────────
//
// A chip is a split pill: a clickable body (open the link / filter by the tag)
// and, past a hairline, small round action buttons. Removing is always its own
// target so a click meant to *use* a context can never delete it.

/// Visual state of an attached-context chip.
#[derive(Clone, Copy, Default)]
pub struct ChipLook {
    /// Last chip, armed by one Backspace: the next one deletes it.
    pub armed: bool,
    /// Sticky tag: it will travel to the next note.
    pub sticky: bool,
    /// Tag currently filtering the rail.
    pub filtered: bool,
}

/// The chip's outer frame. Children: [`chip_body`], then [`chip_button`]s.
pub fn context_chip(
    t: &SetonTheme,
    id: impl Into<ElementId>,
    group: impl Into<SharedString>,
    look: ChipLook,
) -> Stateful<Div> {
    div()
        .id(id.into())
        .group(group.into())
        .flex()
        .flex_none()
        .items_center()
        .h(px(24.0))
        .rounded(px(999.0))
        .border_1()
        .border_color(t.rule)
        .bg(t.raised)
        .text_size(t.small_size)
        .text_color(t.ink_soft)
        .overflow_hidden()
        .when(look.sticky, |el| el.bg(t.accent_soft))
        .when(look.filtered, |el| {
            el.border_color(t.accent).text_color(t.fg)
        })
        .when(look.armed, |el| {
            el.border_color(t.danger)
                .bg(t.danger_soft)
                .text_color(t.danger)
        })
}

/// The chip's primary target: glyph + label. `clickable` adds pointer/hover.
pub fn chip_body(t: &SetonTheme, id: impl Into<ElementId>, clickable: bool) -> Stateful<Div> {
    let fg = t.fg;
    div()
        .id(id.into())
        .flex()
        .min_w_0()
        .items_center()
        .gap(px(5.0))
        .h_full()
        .pl(px(9.0))
        .pr(px(7.0))
        .when(clickable, |el| {
            el.cursor_pointer().hover(move |s| s.text_color(fg))
        })
}

/// Hairline between a chip's body and its actions.
pub fn chip_divider(t: &SetonTheme) -> Div {
    div().flex_none().w(px(1.0)).h(px(12.0)).bg(t.hairline)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ChipAction {
    /// Revealed on hover; copies the chip's URL.
    Copy,
    /// Always visible; removes the chip.
    Remove,
}

/// A round action button inside a chip. Copy only appears on chip hover.
pub fn chip_button(
    t: &SetonTheme,
    id: impl Into<ElementId>,
    group: impl Into<SharedString>,
    action: ChipAction,
) -> Stateful<Div> {
    let (hover, fg, danger, danger_soft) = (t.hover, t.fg, t.danger, t.danger_soft);
    div()
        .id(id.into())
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(18.0))
        .mx(px(3.0))
        .rounded(px(999.0))
        .text_size(px(11.5))
        .text_color(t.faint)
        .cursor_pointer()
        .map(|el| match action {
            ChipAction::Copy => el
                .opacity(0.0)
                .group_hover(group, |s| s.opacity(1.0))
                .hover(move |s| s.bg(hover).text_color(fg))
                .child("⧉"),
            ChipAction::Remove => el
                .hover(move |s| s.bg(danger_soft).text_color(danger))
                .child("×"),
        })
}

// ── suggestion popover ──────────────────────────────────────────────────────
//
// A vertical list anchored above the composer, so ↑/↓ move the way the eye
// reads. Rows keep their belt index; sections only add headers between them.

/// Header text for a suggestion section; `Create` rows stand alone.
pub fn section_label(section: &SuggestionSection) -> Option<&'static str> {
    match section {
        SuggestionSection::Clipboard => Some("From clipboard"),
        SuggestionSection::Related => Some("Related"),
        SuggestionSection::Frequent => Some("Frequent"),
        SuggestionSection::Create => None,
    }
}

/// The slice of `len` rows to show so `active` stays in view.
pub fn visible_rows(len: usize, active: Option<usize>, limit: usize) -> Range<usize> {
    let start = active
        .unwrap_or(0)
        .saturating_sub(limit.saturating_sub(1))
        .min(len.saturating_sub(limit));
    start..len.min(start + limit)
}

pub struct PopoverOptions {
    /// Most rows visible at once.
    pub limit: usize,
    /// Compact: sections as a right-aligned aside, no cue footer.
    pub compact: bool,
    /// Row that `Tab` would accept (ghost completion or top suggestion).
    pub tab_ix: Option<usize>,
    /// Whether the composer has typed text that `Enter` would keep.
    pub has_typed: bool,
}

/// Renders the popover. `wire` attaches each row's click handler by index.
pub fn suggestion_popover(
    t: &SetonTheme,
    belt: &[Suggestion],
    active: Option<usize>,
    opts: PopoverOptions,
    mut wire: impl FnMut(usize, Stateful<Div>) -> Stateful<Div>,
) -> Div {
    let rows = visible_rows(belt.len(), active, opts.limit);
    let mut list = div().flex().flex_col().py(px(4.0));
    let mut last_section: Option<&SuggestionSection> = None;

    for ix in rows {
        let s = &belt[ix];
        let new_section = last_section != Some(&s.section);
        last_section = Some(&s.section);
        let label = section_label(&s.section);

        if new_section && !opts.compact {
            match label {
                Some(text) => {
                    list = list.child(
                        meta(t)
                            .text_color(t.faint)
                            .px(px(12.0))
                            .pt(px(6.0))
                            .pb(px(2.0))
                            .child(text),
                    )
                }
                None => {
                    list = list.child(div().mx(px(10.0)).my(px(4.0)).child(rule(t)));
                }
            }
        }

        let aside = (new_section && opts.compact).then_some(label).flatten();
        let row = suggestion_row(
            t,
            ix,
            s,
            active == Some(ix),
            opts.tab_ix == Some(ix),
            aside,
            opts.compact,
        );
        list = list.child(wire(ix, row));
    }

    let cues = (!opts.compact).then(|| {
        let cue = |keys: &'static str, verb: &'static str| {
            div()
                .flex()
                .items_center()
                .gap(px(5.0))
                .child(kbd(t, keys))
                .child(meta(t).text_color(t.faint).child(verb))
        };
        div()
            .flex()
            .items_center()
            .gap(px(14.0))
            .px(px(12.0))
            .py(px(6.0))
            .border_t_1()
            .border_color(t.hairline)
            .bg(t.sidebar)
            .map(|el| {
                if active.is_some() {
                    el.child(cue("↵", "add selected"))
                        .child(cue("↑↓", "move"))
                        .child(cue("Esc", "clear"))
                } else {
                    el.when(opts.has_typed, |el| el.child(cue("↵", "add as typed")))
                        .when(opts.tab_ix.is_some(), |el| el.child(cue("Tab", "accept")))
                        .child(cue("↑↓", "choose"))
                }
            })
    });

    div()
        .flex()
        .flex_col()
        .w(px(if opts.compact { 300.0 } else { 340.0 }))
        .rounded(t.radius)
        .border_1()
        .border_color(t.rule)
        .bg(t.raised)
        .shadow_md()
        .overflow_hidden()
        .child(list)
        .children(cues)
}

/// Anchors `content` just above its (relative) parent's top-left corner.
pub fn above(content: impl IntoElement) -> Div {
    div()
        .absolute()
        .left_0()
        .bottom(relative(1.0))
        .pb(px(6.0))
        .occlude()
        .child(content)
}

fn suggestion_row(
    t: &SetonTheme,
    ix: usize,
    s: &Suggestion,
    active: bool,
    tab_target: bool,
    aside: Option<&'static str>,
    compact: bool,
) -> Stateful<Div> {
    let hover = t.hover;
    let (glyph, text) = match s.kind {
        SuggestionKind::ClipboardUrl => ("↗", format!("Paste {}", url_host(&s.label))),
        SuggestionKind::Create => ("+", format!("Create “{}”", s.label)),
        SuggestionKind::Existing => ("#", s.label.clone()),
    };
    let trailing: Option<Div> = if active {
        Some(kbd(t, "↵").text_color(t.accent).border_color(t.accent))
    } else if tab_target {
        Some(kbd(t, "Tab"))
    } else if let Some(aside) = aside {
        Some(meta(t).text_color(t.faint).child(aside))
    } else if s.kind == SuggestionKind::Existing && s.use_count > 0 {
        Some(meta(t).text_color(t.faint).child(s.use_count.to_string()))
    } else {
        None
    };

    div()
        .id(("suggestion-row", ix))
        .relative()
        .flex()
        .items_center()
        .gap(px(8.0))
        .h(px(if compact { 24.0 } else { 26.0 }))
        .px(px(12.0))
        .text_size(t.small_size)
        .cursor_pointer()
        .map(|el| {
            if active {
                el.bg(t.accent_soft).text_color(t.fg).child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px(5.0))
                        .bottom(px(5.0))
                        .w(px(2.0))
                        .rounded(px(1.0))
                        .bg(t.accent),
                )
            } else {
                el.text_color(t.ink_soft).hover(move |s| s.bg(hover))
            }
        })
        .child(
            div()
                .flex_none()
                .w(px(10.0))
                .text_color(if active { t.accent } else { t.muted })
                .child(glyph),
        )
        .child(div().flex_1().min_w_0().truncate().child(text))
        .children(trailing)
}

// ── living margin ───────────────────────────────────────────────────────────

/// `Alt+1` / `⌥1` label for a ghost-tag promotion slot (1-based).
pub fn alt_key(slot: usize) -> String {
    if cfg!(target_os = "macos") {
        format!("⌥{slot}")
    } else {
        format!("Alt {slot}")
    }
}

/// Ink weight (0.45–0.7) for an inferred tag of `strength` 1..=100: ghosts
/// condense out of the paper as the prose resonates more strongly.
pub fn ghost_ink(strength: u8) -> f32 {
    0.45 + f32::from(strength.min(100)) / 100.0 * 0.25
}

/// An inferred, not-yet-attached tag: dashed outline, soft italic ink that
/// firms up on hover. Click promotes it to a real tag.
pub fn ghost_tag_pill(
    t: &SetonTheme,
    id: impl Into<ElementId>,
    label: &str,
    strength: u8,
) -> Stateful<Div> {
    let (fg, rule, raised) = (t.fg, t.rule, t.raised);
    let ink = t.fg.opacity(ghost_ink(strength));
    div()
        .id(id.into())
        .flex()
        .flex_none()
        .min_w_0()
        .items_center()
        .gap(px(2.0))
        .h(px(22.0))
        .px(px(8.0))
        .rounded(px(999.0))
        .border_1()
        .border_dashed()
        .border_color(t.rule)
        .text_size(t.small_size)
        .italic()
        .text_color(ink)
        .cursor_pointer()
        .hover(move |s| s.text_color(fg).border_color(rule).bg(raised))
        .child(div().text_color(t.faint).child("#"))
        .child(div().min_w_0().truncate().child(label.to_string()))
}

// ── semantic resonance (Jev) ────────────────────────────────────────────────

/// The four-pointed star that marks anything Jev inferred.
pub const JEV_STAR: &str = "✦";

/// A whisper-quiet `✦ 92%` cue: Jev's calibrated relevance, set in mono at
/// the faintest ink so it annotates without competing.
pub fn semantic_cue(t: &SetonTheme, pct: u8) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(3.0))
        .font_family(t.mono_font.clone())
        .text_size(px(10.0))
        .text_color(t.faint)
        .child(div().text_color(t.accent).opacity(0.55).child(JEV_STAR))
        .child(format!("{}%", pct.min(100)))
}

/// Header status for the semantic layer: `✦ Jev` resting, `✦ sensing…`
/// breathing slowly while a request is in flight.
pub fn jev_status(t: &SetonTheme, id: impl Into<ElementId>, thinking: bool) -> AnyElement {
    let label = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(4.0))
        .font_family(t.mono_font.clone())
        .text_size(px(10.0))
        .text_color(t.faint)
        .child(div().text_color(t.accent).child(JEV_STAR))
        .child(if thinking { "sensing…" } else { "Jev" });
    if thinking {
        label
            .with_animation(
                id.into(),
                Animation::new(Duration::from_millis(1400))
                    .repeat()
                    .with_easing(pulsating_between(0.35, 0.95)),
                |el, delta| el.opacity(delta),
            )
            .into_any_element()
    } else {
        label.opacity(0.7).into_any_element()
    }
}
