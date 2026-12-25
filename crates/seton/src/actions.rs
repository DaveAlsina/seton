use std::rc::Rc;

use gpui::{Action, App, KeyBinding, KeyBindingContextPredicate, actions};

actions!(
    seton,
    [
        NewNote,
        SaveNote,
        SaveNoteInPlace,
        EnterEditMode,
        DeleteNote,
        FocusSearch,
        FocusEditor,
        FocusContextInput,
        ExportSelection,
        ToggleGraph,
        ToggleCalendar,
        CalendarPrevDay,
        CalendarNextDay,
        CalendarPrevWeek,
        CalendarNextWeek,
        CalendarPrevMonth,
        CalendarNextMonth,
        CalendarToday,
        CalendarOpenDay,
        ToggleSettings,
        ToggleSidebar,
        ToggleMargin,
        SuggestMarginalia,
        TogglePreview,
        CloseOverlay,
        AcceptSuggestion,
        NextSuggestion,
        PrevSuggestion,
        ComposerBackspace,
        ToggleStickyContexts,
        ClearContexts,
        UndoContextRemoval,
        RailNext,
        RailPrev,
        SearchEscape,
        PasteImage,
        AttachImage,
        AttachClipboardUrl,
        AttachActiveContext,
        ClearSelection,
        RefreshFailedUrlTitles,
        RefreshAllUrlTitles,
        CaptureSave,
        CaptureDismiss,
        CaptureToggleSticky,
        ToggleBold,
        ToggleItalic,
        ToggleStrikethrough,
        ToggleUnderline,
        ToggleQuote,
        ToggleBulletList,
        ToggleNumberedList,
        SelectBack,
        SelectForward,
    ]
);

/// Opens the rail row bound to `digit` (`1`–`9` are rows 1–9, `0` is row 10).
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = seton, no_json)]
pub struct OpenRailSlot {
    pub digit: u8,
}

/// Promotes the Living Margin ghost tag at 1-based `slot` (`1`–`5`) to a solid
/// attached tag without moving keyboard focus out of the prose editor.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = seton, no_json)]
pub struct PromoteGhostTag {
    pub slot: u8,
}

/// Default keybindings.
///
/// Key contexts (outermost first): `Workspace` (root) → `Editor` / `Search` /
/// `ContextInput` / `Settings` / `Calendar` wrappers → gpui-component's own `Input`.
///
/// Bindings that must beat gpui-component's `Input` bindings (Tab, Up/Down,
/// Ctrl+Enter, Ctrl+V) are scoped as `"<Wrapper> > Input"` so they match at the
/// same depth; they are registered after `gpui_component::init`, so they win
/// the tie. Handlers that don't apply call `cx.propagate()` to fall through to
/// the input's default behaviour.
fn bind<A: Action>(keystrokes: &str, action: A, context: Option<&str>, cx: &App) -> KeyBinding {
    let predicate = context.map(|ctx| Rc::new(KeyBindingContextPredicate::parse(ctx).unwrap()));
    KeyBinding::load(keystrokes, Box::new(action), predicate, false, None, cx).unwrap()
}

pub fn bind_default_keys(cx: &mut App) {
    // Quick-open the first ten rail rows: secondary-1 … secondary-9, secondary-0.
    let rail_bindings: Vec<KeyBinding> = (0..=9u8)
        .flat_map(|digit| {
            let keys = format!("secondary-{digit}");
            [
                bind(&keys, OpenRailSlot { digit }, Some("Workspace"), cx),
                bind(&keys, OpenRailSlot { digit }, Some("Workspace > Input"), cx),
            ]
        })
        .collect();
    cx.bind_keys(rail_bindings);

    // Promote Living Margin ghost tags without leaving prose: alt-1 … alt-5.
    let ghost_bindings: Vec<KeyBinding> = (1..=5u8)
        .flat_map(|slot| {
            let keys = format!("alt-{slot}");
            [
                bind(&keys, PromoteGhostTag { slot }, Some("Workspace"), cx),
                bind(
                    &keys,
                    PromoteGhostTag { slot },
                    Some("Workspace > Input"),
                    cx,
                ),
                bind(&keys, PromoteGhostTag { slot }, Some("QuickCapture"), cx),
                bind(
                    &keys,
                    PromoteGhostTag { slot },
                    Some("QuickCapture > Input"),
                    cx,
                ),
            ]
        })
        .collect();
    cx.bind_keys(ghost_bindings);

    let bindings = [
        // Global (anywhere inside the window).
        bind("secondary-enter", SaveNote, Some("Workspace"), cx),
        bind("secondary-enter", SaveNote, Some("Workspace > Input"), cx),
        bind("secondary-s", SaveNoteInPlace, Some("Workspace"), cx),
        bind("secondary-s", SaveNoteInPlace, Some("Workspace > Input"), cx),
        bind("enter", EnterEditMode, Some("Workspace"), cx),
        bind("secondary-n", NewNote, Some("Workspace"), cx),
        bind("secondary-k", FocusSearch, Some("Workspace"), cx),
        bind("secondary-k", FocusSearch, Some("Workspace > Input"), cx),
        bind("secondary-t", FocusContextInput, Some("Workspace"), cx),
        bind(
            "secondary-t",
            FocusContextInput,
            Some("Workspace > Input"),
            cx,
        ),
        bind("down", NextSuggestion, Some("TagPalette > Input"), cx),
        bind("up", PrevSuggestion, Some("TagPalette > Input"), cx),
        bind("escape", CloseOverlay, Some("TagPalette > Input"), cx),
        bind("secondary-p", ToggleStickyContexts, Some("Workspace"), cx),
        bind(
            "secondary-p",
            ToggleStickyContexts,
            Some("Workspace > Input"),
            cx,
        ),
        bind("secondary-g", ToggleGraph, Some("Workspace"), cx),
        bind("secondary-d", ToggleCalendar, Some("Workspace"), cx),
        bind("secondary-,", ToggleSettings, Some("Workspace"), cx),
        bind("secondary-\\", ToggleSidebar, Some("Workspace"), cx),
        bind("secondary-b", ToggleSidebar, Some("Workspace"), cx),
        bind("secondary-m", ToggleMargin, Some("Workspace"), cx),
        bind("secondary-m", ToggleMargin, Some("Workspace > Input"), cx),
        bind("secondary-e", TogglePreview, Some("Workspace"), cx),
        bind("secondary-e", TogglePreview, Some("Workspace > Input"), cx),
        bind("secondary-b", ToggleSidebar, Some("Workspace > Input"), cx),
        bind("secondary-shift-e", ExportSelection, Some("Workspace"), cx),
        bind(
            "secondary-shift-e",
            ExportSelection,
            Some("Workspace > Input"),
            cx,
        ),
        bind("secondary-shift-i", AttachImage, Some("Workspace"), cx),
        bind("alt-l", AttachClipboardUrl, Some("Workspace"), cx),
        bind("alt-l", AttachClipboardUrl, Some("Workspace > Input"), cx),
        bind("alt-s", SuggestMarginalia, Some("Workspace"), cx),
        bind("alt-s", SuggestMarginalia, Some("Workspace > Input"), cx),
        bind("escape", CloseOverlay, Some("Workspace"), cx),
        // Editor: paste an image from the clipboard if there is one, else text.
        bind("secondary-v", PasteImage, Some("Editor > Input"), cx),
        bind("secondary-v", PasteImage, Some("ContextInput > Input"), cx),
        // Calendar month grid (focused while the calendar pane is open).
        bind("left", CalendarPrevDay, Some("Calendar"), cx),
        bind("right", CalendarNextDay, Some("Calendar"), cx),
        bind("up", CalendarPrevWeek, Some("Calendar"), cx),
        bind("down", CalendarNextWeek, Some("Calendar"), cx),
        bind("pageup", CalendarPrevMonth, Some("Calendar"), cx),
        bind("pagedown", CalendarNextMonth, Some("Calendar"), cx),
        bind("t", CalendarToday, Some("Calendar"), cx),
        bind("enter", CalendarOpenDay, Some("Calendar"), cx),
        // Search field: ↑/↓ walk whichever list the rail shows; Esc clears
        // the query first, then returns to writing.
        bind("down", RailNext, Some("Search > Input"), cx),
        bind("up", RailPrev, Some("Search > Input"), cx),
        bind("escape", SearchEscape, Some("Search > Input"), cx),
        // Tag / URL composer.
        bind("tab", AcceptSuggestion, Some("ContextInput > Input"), cx),
        bind(
            "shift-tab",
            PrevSuggestion,
            Some("ContextInput > Input"),
            cx,
        ),
        bind("down", NextSuggestion, Some("ContextInput > Input"), cx),
        bind("up", PrevSuggestion, Some("ContextInput > Input"), cx),
        bind(
            "backspace",
            ComposerBackspace,
            Some("ContextInput > Input"),
            cx,
        ),
        bind("escape", FocusEditor, Some("ContextInput"), cx),
        // Floating quick-capture overlay bar.
        bind("secondary-enter", CaptureSave, Some("QuickCapture"), cx),
        bind(
            "secondary-enter",
            CaptureSave,
            Some("QuickCapture > Input"),
            cx,
        ),
        bind("escape", CaptureDismiss, Some("QuickCapture"), cx),
        bind("escape", CaptureDismiss, Some("QuickCapture > Input"), cx),
        bind("secondary-t", FocusContextInput, Some("QuickCapture"), cx),
        bind(
            "secondary-t",
            FocusContextInput,
            Some("QuickCapture > Input"),
            cx,
        ),
        bind("secondary-p", CaptureToggleSticky, Some("QuickCapture"), cx),
        bind(
            "secondary-p",
            CaptureToggleSticky,
            Some("QuickCapture > Input"),
            cx,
        ),
        bind("secondary-shift-i", AttachImage, Some("QuickCapture"), cx),
        bind(
            "secondary-shift-i",
            AttachImage,
            Some("QuickCapture > Input"),
            cx,
        ),
        bind("alt-l", AttachClipboardUrl, Some("QuickCapture"), cx),
        bind(
            "alt-l",
            AttachClipboardUrl,
            Some("QuickCapture > Input"),
            cx,
        ),
        bind("alt-s", SuggestMarginalia, Some("QuickCapture"), cx),
        bind("alt-s", SuggestMarginalia, Some("QuickCapture > Input"), cx),
        bind("alt-c", AttachActiveContext, Some("QuickCapture"), cx),
        bind(
            "alt-c",
            AttachActiveContext,
            Some("QuickCapture > Input"),
            cx,
        ),
        bind(
            "secondary-v",
            PasteImage,
            Some("QuickCapture > CaptureBody > Input"),
            cx,
        ),
        bind(
            "secondary-v",
            PasteImage,
            Some("QuickCapture > CaptureContextInput > Input"),
            cx,
        ),
        bind(
            "tab",
            AcceptSuggestion,
            Some("QuickCapture > CaptureContextInput > Input"),
            cx,
        ),
        bind(
            "shift-tab",
            PrevSuggestion,
            Some("QuickCapture > CaptureContextInput > Input"),
            cx,
        ),
        bind(
            "down",
            NextSuggestion,
            Some("QuickCapture > CaptureContextInput > Input"),
            cx,
        ),
        bind(
            "up",
            PrevSuggestion,
            Some("QuickCapture > CaptureContextInput > Input"),
            cx,
        ),
        bind(
            "backspace",
            ComposerBackspace,
            Some("QuickCapture > CaptureContextInput > Input"),
            cx,
        ),
    ];
    cx.bind_keys(bindings);

    // Markdown formatting, only while writing in a note body. Registered last
    // so Ctrl+B wins over the sidebar toggle there. Letters rather than
    // Shift+digits: those arrive as a different symbol on each keyboard layout.
    let formatting: Vec<KeyBinding> = ["Editor > Input", "QuickCapture > CaptureBody > Input"]
        .into_iter()
        .flat_map(|body| {
            let body = Some(body);
            [
                bind("secondary-b", ToggleBold, body, cx),
                bind("secondary-i", ToggleItalic, body, cx),
                bind("secondary-u", ToggleUnderline, body, cx),
                bind("secondary-shift-x", ToggleStrikethrough, body, cx),
                bind("secondary-shift-b", ToggleQuote, body, cx),
                bind("secondary-shift-l", ToggleBulletList, body, cx),
                bind("secondary-shift-o", ToggleNumberedList, body, cx),
                bind("shift-left", SelectBack, body, cx),
                bind("shift-right", SelectForward, body, cx),
            ]
        })
        .collect();
    cx.bind_keys(formatting);
}
