use gpui::{Action, App, KeyBinding, actions};

actions!(
    seton,
    [
        NewNote,
        SaveNote,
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
        TogglePreview,
        CloseOverlay,
        AcceptSuggestion,
        NextSuggestion,
        PrevSuggestion,
        RailNext,
        RailPrev,
        SearchEscape,
        PasteImage,
        AttachImage,
        ClearSelection,
        RefreshFailedUrlTitles,
        RefreshAllUrlTitles,
        CaptureSave,
        CaptureDismiss,
        CaptureToggleSticky,
    ]
);

/// Opens the rail row bound to `digit` (`1`–`9` are rows 1–9, `0` is row 10).
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = seton, no_json)]
pub struct OpenRailSlot {
    pub digit: u8,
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
pub fn bind_default_keys(cx: &mut App) {
    // Quick-open the first ten rail rows: secondary-1 … secondary-9, secondary-0.
    const RAIL_KEYS: [(u8, &str); 10] = [
        (0, "secondary-0"),
        (1, "secondary-1"),
        (2, "secondary-2"),
        (3, "secondary-3"),
        (4, "secondary-4"),
        (5, "secondary-5"),
        (6, "secondary-6"),
        (7, "secondary-7"),
        (8, "secondary-8"),
        (9, "secondary-9"),
    ];
    cx.bind_keys(RAIL_KEYS.into_iter().flat_map(|(digit, keys)| {
        [
            KeyBinding::new(keys, OpenRailSlot { digit }, Some("Workspace")),
            KeyBinding::new(keys, OpenRailSlot { digit }, Some("Workspace > Input")),
        ]
    }));
    cx.bind_keys([
        // Global (anywhere inside the window).
        KeyBinding::new("secondary-enter", SaveNote, Some("Workspace")),
        KeyBinding::new("secondary-enter", SaveNote, Some("Workspace > Input")),
        KeyBinding::new("secondary-n", NewNote, Some("Workspace")),
        KeyBinding::new("secondary-k", FocusSearch, Some("Workspace")),
        KeyBinding::new("secondary-k", FocusSearch, Some("Workspace > Input")),
        KeyBinding::new("secondary-t", FocusContextInput, Some("Workspace")),
        KeyBinding::new("secondary-g", ToggleGraph, Some("Workspace")),
        KeyBinding::new("secondary-d", ToggleCalendar, Some("Workspace")),
        KeyBinding::new("secondary-,", ToggleSettings, Some("Workspace")),
        KeyBinding::new("secondary-\\", ToggleSidebar, Some("Workspace")),
        KeyBinding::new("secondary-b", ToggleSidebar, Some("Workspace")),
        KeyBinding::new("secondary-e", TogglePreview, Some("Workspace")),
        KeyBinding::new("secondary-e", TogglePreview, Some("Workspace > Input")),
        KeyBinding::new("secondary-b", ToggleSidebar, Some("Workspace > Input")),
        KeyBinding::new("secondary-shift-e", ExportSelection, Some("Workspace")),
        KeyBinding::new(
            "secondary-shift-e",
            ExportSelection,
            Some("Workspace > Input"),
        ),
        KeyBinding::new("secondary-shift-i", AttachImage, Some("Workspace")),
        KeyBinding::new("escape", CloseOverlay, Some("Workspace")),
        // Editor: paste an image from the clipboard if there is one, else text.
        KeyBinding::new("secondary-v", PasteImage, Some("Editor > Input")),
        KeyBinding::new("secondary-v", PasteImage, Some("ContextInput > Input")),
        // Calendar month grid (focused while the calendar pane is open).
        KeyBinding::new("left", CalendarPrevDay, Some("Calendar")),
        KeyBinding::new("right", CalendarNextDay, Some("Calendar")),
        KeyBinding::new("up", CalendarPrevWeek, Some("Calendar")),
        KeyBinding::new("down", CalendarNextWeek, Some("Calendar")),
        KeyBinding::new("pageup", CalendarPrevMonth, Some("Calendar")),
        KeyBinding::new("pagedown", CalendarNextMonth, Some("Calendar")),
        KeyBinding::new("t", CalendarToday, Some("Calendar")),
        KeyBinding::new("enter", CalendarOpenDay, Some("Calendar")),
        // Search field.
        // Search field: ↑/↓ walk whichever list the rail shows; Esc clears
        // the query first, then returns to writing.
        KeyBinding::new("down", RailNext, Some("Search > Input")),
        KeyBinding::new("up", RailPrev, Some("Search > Input")),
        KeyBinding::new("escape", SearchEscape, Some("Search > Input")),
        // Tag / URL composer.
        KeyBinding::new("tab", AcceptSuggestion, Some("ContextInput > Input")),
        KeyBinding::new("shift-tab", PrevSuggestion, Some("ContextInput > Input")),
        KeyBinding::new("down", NextSuggestion, Some("ContextInput > Input")),
        KeyBinding::new("up", PrevSuggestion, Some("ContextInput > Input")),
        KeyBinding::new("escape", FocusEditor, Some("ContextInput")),
        // Floating quick-capture overlay bar.
        KeyBinding::new("secondary-enter", CaptureSave, Some("QuickCapture")),
        KeyBinding::new("secondary-enter", CaptureSave, Some("QuickCapture > Input")),
        KeyBinding::new("escape", CaptureDismiss, Some("QuickCapture")),
        KeyBinding::new("escape", CaptureDismiss, Some("QuickCapture > Input")),
        KeyBinding::new("secondary-t", FocusContextInput, Some("QuickCapture")),
        KeyBinding::new(
            "secondary-t",
            FocusContextInput,
            Some("QuickCapture > Input"),
        ),
        KeyBinding::new("secondary-p", CaptureToggleSticky, Some("QuickCapture")),
        KeyBinding::new(
            "secondary-p",
            CaptureToggleSticky,
            Some("QuickCapture > Input"),
        ),
        KeyBinding::new("secondary-shift-i", AttachImage, Some("QuickCapture")),
        KeyBinding::new(
            "secondary-shift-i",
            AttachImage,
            Some("QuickCapture > Input"),
        ),
        KeyBinding::new(
            "secondary-v",
            PasteImage,
            Some("QuickCapture > CaptureBody > Input"),
        ),
        KeyBinding::new(
            "secondary-v",
            PasteImage,
            Some("QuickCapture > CaptureContextInput > Input"),
        ),
        KeyBinding::new(
            "tab",
            AcceptSuggestion,
            Some("QuickCapture > CaptureContextInput > Input"),
        ),
        KeyBinding::new(
            "shift-tab",
            PrevSuggestion,
            Some("QuickCapture > CaptureContextInput > Input"),
        ),
        KeyBinding::new(
            "down",
            NextSuggestion,
            Some("QuickCapture > CaptureContextInput > Input"),
        ),
        KeyBinding::new(
            "up",
            PrevSuggestion,
            Some("QuickCapture > CaptureContextInput > Input"),
        ),
    ]);
}
