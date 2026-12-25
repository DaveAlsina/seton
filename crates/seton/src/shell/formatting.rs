//! Markdown formatting shortcuts for a note body. Keyboard only: the logic
//! lives in `seton_core::logic::markup`, this applies its edit to the input.

use std::ops::Range;

use gpui::{App, Entity, InteractiveElement, Window};
use gpui_component::input::TextareaState;
use seton_core::logic::markup::{BlockStyle, InlineStyle, MarkupEdit, toggle_block, toggle_inline};

use crate::actions::{
    ToggleBold, ToggleBulletList, ToggleItalic, ToggleNumberedList, ToggleQuote,
    ToggleStrikethrough, ToggleUnderline,
};

/// Handles the formatting actions on `el`, editing `input`.
pub(super) fn with_formatting<E: InteractiveElement>(el: E, input: &Entity<TextareaState>) -> E {
    macro_rules! on {
        ($el:expr, $action:ty, $toggle:ident, $style:expr) => {{
            let input = input.clone();
            $el.on_action(move |_: &$action, window, cx| {
                format(&input, window, cx, |body, selection| {
                    $toggle(body, selection, $style)
                })
            })
        }};
    }
    let el = on!(el, ToggleBold, toggle_inline, InlineStyle::Bold);
    let el = on!(el, ToggleItalic, toggle_inline, InlineStyle::Italic);
    let el = on!(
        el,
        ToggleStrikethrough,
        toggle_inline,
        InlineStyle::Strikethrough
    );
    let el = on!(el, ToggleUnderline, toggle_inline, InlineStyle::Underline);
    let el = on!(el, ToggleQuote, toggle_block, BlockStyle::Quote);
    let el = on!(el, ToggleBulletList, toggle_block, BlockStyle::Bullets);
    on!(el, ToggleNumberedList, toggle_block, BlockStyle::Numbers)
}

fn format(
    input: &Entity<TextareaState>,
    window: &mut Window,
    cx: &mut App,
    toggle: impl FnOnce(&str, Range<usize>) -> Option<MarkupEdit>,
) {
    input.update(cx, |input, cx| {
        // Mid-composition the text isn't final yet.
        if input.is_composing() {
            return;
        }
        let Some(edit) = toggle(&input.value(), input.selected_range()) else {
            return;
        };
        if edit.changes_text() {
            // One replacement, so one undo step.
            input.set_selected_range(edit.range, cx);
            input.replace(edit.text, window, cx);
        }
        input.set_selected_range(edit.selection, cx);
    });
}
