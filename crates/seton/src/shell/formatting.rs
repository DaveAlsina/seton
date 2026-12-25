//! Markdown formatting shortcuts for a note body. Keyboard only: the logic
//! lives in `seton_core::logic::markup`, the editor applies its edits.

use gpui::{Entity, InteractiveElement};
use seton_core::logic::markup::{BlockStyle, InlineStyle, toggle_block, toggle_inline};

use super::live::LiveEditor;
use crate::actions::{
    ToggleBold, ToggleBulletList, ToggleItalic, ToggleNumberedList, ToggleQuote,
    ToggleStrikethrough, ToggleUnderline,
};

/// Handles the formatting actions on `el`, editing `editor`.
pub(super) fn with_formatting<E: InteractiveElement>(el: E, editor: &Entity<LiveEditor>) -> E {
    macro_rules! on {
        ($el:expr, $action:ty, $toggle:ident, $style:expr) => {{
            let editor = editor.clone();
            $el.on_action(move |_: &$action, window, cx| {
                editor.update(cx, |editor, cx| {
                    editor.edit(window, cx, |doc, selection| {
                        $toggle(doc.body(), selection, $style)
                    });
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
