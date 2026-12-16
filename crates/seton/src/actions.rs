use gpui::{App, KeyBinding, actions};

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
        ToggleSettings,
        ToggleSidebar,
        TogglePreview,
        CloseOverlay,
        AcceptSuggestion,
        NextSuggestion,
        PrevSuggestion,
        SearchNext,
        SearchPrev,
        PasteImage,
        AttachImage,
        ClearSelection,
        RefreshFailedUrlTitles,
        RefreshAllUrlTitles,
    ]
);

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
        // Search field.
        KeyBinding::new("down", SearchNext, Some("Search > Input")),
        KeyBinding::new("up", SearchPrev, Some("Search > Input")),
        KeyBinding::new("escape", FocusEditor, Some("Search")),
        // Tag / URL composer.
        KeyBinding::new("tab", AcceptSuggestion, Some("ContextInput > Input")),
        KeyBinding::new("shift-tab", PrevSuggestion, Some("ContextInput > Input")),
        KeyBinding::new("down", NextSuggestion, Some("ContextInput > Input")),
        KeyBinding::new("up", PrevSuggestion, Some("ContextInput > Input")),
        KeyBinding::new("escape", FocusEditor, Some("ContextInput")),
    ]);
}
