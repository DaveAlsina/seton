//! Seton's desktop shell.
//!
//! Layout: a quiet index rail on the left (search + notes), and a single
//! centred writing column on the right. The concept map replaces the writing
//! column when toggled, as does the calendar; settings slide in as a drawer over everything.
//!
//! All state lives in `crate::state`; this module only renders it and routes
//! input/actions into the `Workspace` entities.

mod calendar;
pub mod capture;
mod editor;
mod graph;
mod map;
mod preview;
mod settings;
mod sidebar;
mod widgets;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::{
    Animation, AnimationExt, AnyElement, AppContext, Context, Entity, FocusHandle, Focusable,
    Image, ImageFormat, InteractiveElement, IntoElement, KeyDownEvent, Modifiers,
    ModifiersChangedEvent, ParentElement, Render, ScrollHandle, StatefulInteractiveElement, Styled,
    Subscription, Task, Window, div, ease_out_quint, px,
};
use gpui_component::input::{InputEvent, InputState, TextareaState};

use crate::actions::{
    AcceptSuggestion, AttachImage, CalendarNextDay, CalendarNextMonth, CalendarNextWeek,
    CalendarOpenDay, CalendarPrevDay, CalendarPrevMonth, CalendarPrevWeek, CalendarToday,
    ClearSelection, CloseOverlay, DeleteNote, ExportSelection, FocusContextInput, FocusEditor,
    FocusSearch, NewNote, NextSuggestion, OpenRailSlot, PasteImage, PrevSuggestion, RailNext,
    RailPrev, RefreshAllUrlTitles, RefreshFailedUrlTitles, SaveNote, SearchEscape, ToggleCalendar,
    ToggleGraph, TogglePreview, ToggleSettings, ToggleSidebar,
};
use crate::state::draft::DraftEvent;
use crate::state::workspace::{ActivePane, Workspace};
use crate::theme::SetonTheme;

/// Window width (px) below which the notes rail collapses into an overlay.
const RAIL_BREAKPOINT: f32 = 900.0;

/// How long the primary modifier must be held alone before the rail shows its
/// `1`–`0` quick-open badges, so fast chords (`Ctrl+K`, `Ctrl+N`) never flash them.
const SLOT_HINT_DELAY: Duration = Duration::from_millis(220);

/// True when only the platform's primary modifier (Ctrl, or ⌘ on macOS) is down.
fn primary_modifier_alone(m: &Modifiers, cx: &gpui::App) -> bool {
    m.secondary(cx) && m.number_of_modifiers() == 1
}

pub struct SetonShell {
    workspace: Entity<Workspace>,
    editor_input: Entity<TextareaState>,
    context_input: Entity<InputState>,
    search_input: Entity<InputState>,
    rename_input: Entity<InputState>,
    focus_handle: FocusHandle,
    settings_focus: FocusHandle,
    calendar_focus: FocusHandle,
    settings_open: bool,
    /// Docked rail on wide windows (user preference).
    sidebar_open: bool,
    /// Rail slid over the content on narrow windows.
    sidebar_peek: bool,
    /// Read mode: render the body as Markdown instead of editing it.
    preview: bool,
    /// Text-context id currently being renamed in the settings drawer.
    renaming: Option<String>,
    /// Note id armed for deletion (second click confirms).
    pending_delete: Option<String>,
    /// Brief "saved" acknowledgement in the editor status line.
    just_saved: bool,
    just_saved_task: Option<Task<()>>,
    /// Decoded clipboard images keyed by their byte buffer address.
    pasted_images: HashMap<usize, Arc<Image>>,
    /// Rendered display equations keyed by (TeX, ink colour).
    math_cache: HashMap<(String, u32), Result<Arc<Image>, String>>,
    /// Pan/zoom and node positions of the concept map.
    map: map::MapView,
    /// Scroll position of the notes rail, driven by the keyboard cursor.
    rail_scroll: ScrollHandle,
    /// Quick-open badges are visible on the first ten rail rows.
    slot_hints: bool,
    slot_hints_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for SetonShell {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl SetonShell {
    pub fn new(workspace: Entity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let editor_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .soft_wrap(true)
                .placeholder("Start writing…")
        });
        let context_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Add a tag or paste a link"));
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder("Search notes"));
        let rename_input = cx.new(|cx| InputState::new(window, cx));

        let (draft, library, selection, graph, calendar) = {
            let ws = workspace.read(cx);
            (
                ws.draft.clone(),
                ws.library.clone(),
                ws.selection.clone(),
                ws.graph.clone(),
                ws.calendar.clone(),
            )
        };

        let mut subs = vec![
            cx.observe(&workspace, |_, _, cx| cx.notify()),
            cx.observe(&draft, |_, _, cx| cx.notify()),
            cx.observe(&library, |_, _, cx| cx.notify()),
            cx.observe(&selection, |_, _, cx| cx.notify()),
            cx.observe(&graph, |_, _, cx| cx.notify()),
            cx.observe(&calendar, |_, _, cx| cx.notify()),
            cx.observe_window_appearance(window, |_, window, cx| {
                SetonTheme::install(window, cx);
                cx.notify();
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                if !window.is_window_active() {
                    this.hide_slot_hints(cx);
                }
            }),
        ];

        // Draft → editor buffers.
        subs.push(
            cx.subscribe_in(&draft, window, |this, _, event, window, cx| match event {
                DraftEvent::Opened(detail) => {
                    let body = detail.body.clone();
                    this.editor_input
                        .update(cx, |input, cx| input.set_value(body, window, cx));
                    this.context_input
                        .update(cx, |input, cx| input.set_value("", window, cx));
                    this.focus_editor(window, cx);
                    // Saved notes open for reading (rendered Markdown and
                    // math); double-click or Ctrl+E switches to editing.
                    if !detail.body.trim().is_empty() {
                        this.set_preview(true, window, cx);
                    }
                }
                DraftEvent::Saved { reset_editor, .. } => {
                    if *reset_editor {
                        this.editor_input
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        this.context_input
                            .update(cx, |input, cx| input.set_value("", window, cx));
                    }
                    this.flash_saved(cx);
                }
                DraftEvent::Cleared => {
                    this.editor_input
                        .update(cx, |input, cx| input.set_value("", window, cx));
                    this.context_input
                        .update(cx, |input, cx| input.set_value("", window, cx));
                }
                DraftEvent::Deleted(id) => {
                    if this.pending_delete.as_deref() == Some(id.as_str()) {
                        this.pending_delete = None;
                    }
                }
                DraftEvent::Warning(_) | DraftEvent::Error(_) | DraftEvent::ImagePickFinished => {}
            }),
        );

        // Editor buffer → Draft.
        subs.push(
            cx.subscribe_in(&editor_input, window, |this, input, event, _, cx| {
                if let InputEvent::Change = event {
                    let value = input.read(cx).value().to_string();
                    this.draft(cx).update(cx, |d, cx| d.set_body(value, cx));
                }
            }),
        );

        // Composer buffer → Draft.
        subs.push(
            cx.subscribe_in(
                &context_input,
                window,
                |this, input, event, window, cx| match event {
                    InputEvent::Change => {
                        let value = input.read(cx).value().to_string();
                        this.draft(cx)
                            .update(cx, |d, cx| d.set_context_input_draft(value, cx));
                    }
                    InputEvent::PressEnter {
                        secondary: false, ..
                    } => {
                        this.commit_composer(false, window, cx);
                    }
                    _ => {}
                },
            ),
        );

        // Search buffer → Library.
        subs.push(
            cx.subscribe_in(
                &search_input,
                window,
                |this, input, event, window, cx| match event {
                    InputEvent::Change => {
                        let query = input.read(cx).value().to_string();
                        this.library(cx)
                            .update(cx, |lib, cx| lib.set_query(query, cx));
                    }
                    InputEvent::PressEnter { .. } => {
                        let id = this.library(cx).read(cx).rail_highlight_note_id();
                        if let Some(id) = id {
                            this.open_note(id, window, cx);
                        }
                    }
                    _ => {}
                },
            ),
        );

        // Rename field (settings drawer).
        subs.push(
            cx.subscribe_in(&rename_input, window, |this, input, event, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    let next = input.read(cx).value().trim().to_string();
                    if let Some(id) = this.renaming.take()
                        && !next.is_empty()
                    {
                        this.library(cx)
                            .update(cx, |lib, cx| lib.rename_text_context(id, next, cx));
                    }
                    window.focus(&this.settings_focus, cx);
                    cx.notify();
                }
            }),
        );

        let shell = Self {
            workspace,
            editor_input,
            context_input,
            search_input,
            rename_input,
            focus_handle: cx.focus_handle(),
            settings_focus: cx.focus_handle(),
            calendar_focus: cx.focus_handle(),
            settings_open: false,
            sidebar_open: true,
            sidebar_peek: false,
            preview: false,
            renaming: None,
            pending_delete: None,
            just_saved: false,
            just_saved_task: None,
            pasted_images: HashMap::new(),
            math_cache: HashMap::new(),
            map: map::MapView::default(),
            rail_scroll: ScrollHandle::new(),
            slot_hints: false,
            slot_hints_task: None,
            _subscriptions: subs,
        };
        shell.editor_input.update(cx, |i, cx| i.focus(window, cx));
        shell
    }

    // ── entity accessors ────────────────────────────────────────────────

    fn draft(&self, cx: &App) -> Entity<crate::state::draft::Draft> {
        self.workspace.read(cx).draft.clone()
    }

    fn library(&self, cx: &App) -> Entity<crate::state::library::Library> {
        self.workspace.read(cx).library.clone()
    }

    fn selection(&self, cx: &App) -> Entity<crate::state::selection::Selection> {
        self.workspace.read(cx).selection.clone()
    }

    fn graph(&self, cx: &App) -> Entity<crate::state::graph::Graph> {
        self.workspace.read(cx).graph.clone()
    }

    fn calendar(&self, cx: &App) -> Entity<crate::state::calendar::Calendar> {
        self.workspace.read(cx).calendar.clone()
    }

    // ── shared behaviours ───────────────────────────────────────────────

    fn focus_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_open = false;
        self.preview = false;
        self.renaming = None;
        self.workspace
            .update(cx, |ws, cx| ws.set_active_pane(ActivePane::Editor, cx));
        self.editor_input.update(cx, |i, cx| i.focus(window, cx));
        cx.notify();
    }

    /// Below this width the rail stops docking and slides over the content.
    fn is_narrow(window: &Window) -> bool {
        window.viewport_size().width < px(RAIL_BREAKPOINT)
    }

    /// Width of the writing column's text, matching the editor layout:
    /// min(main area, measure) minus the 32px side padding.
    fn prose_text_width(&self, t: &SetonTheme, window: &Window) -> f32 {
        let pads = gpui_component::window_paddings(window);
        let mut main = f32::from(window.viewport_size().width - pads.left - pads.right);
        if !Self::is_narrow(window) && self.sidebar_open {
            main -= f32::from(t.sidebar_width) + 1.0;
        }
        (main.min(f32::from(t.measure)) - 64.0).max(120.0)
    }

    fn rail_visible(&self, window: &Window) -> bool {
        if Self::is_narrow(window) {
            self.sidebar_peek
        } else {
            self.sidebar_open
        }
    }

    fn show_rail(&mut self, window: &Window) {
        if Self::is_narrow(window) {
            self.sidebar_peek = true;
        } else {
            self.sidebar_open = true;
        }
    }

    /// "Show notes" button for the view headers, only while the rail is hidden.
    fn render_rail_toggle(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.rail_visible(window) {
            return None;
        }
        let t = SetonTheme::get(cx);
        Some(
            widgets::ghost_button(t, "show-rail", "☰ Notes")
                .ml(px(-8.0))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.on_toggle_sidebar(&ToggleSidebar, window, cx);
                }))
                .into_any_element(),
        )
    }

    fn set_preview(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.preview = on;
        if on {
            window.focus(&self.focus_handle, cx);
        } else {
            self.editor_input.update(cx, |i, cx| i.focus(window, cx));
        }
        cx.notify();
    }

    fn on_toggle_preview(
        &mut self,
        _: &TogglePreview,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workspace
            .update(cx, |ws, cx| ws.set_active_pane(ActivePane::Editor, cx));
        self.set_preview(!self.preview, window, cx);
    }

    fn open_note(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_delete = None;
        self.sidebar_peek = false;
        self.draft(cx).update(cx, |d, cx| d.open(id, cx));
        // Keep keyboard focus in the window (not the list) while it loads.
        window.focus(&self.focus_handle, cx);
    }

    // ── rail keyboard: quick-open slots, cursor, hold-to-reveal badges ──

    fn on_open_rail_slot(
        &mut self,
        action: &OpenRailSlot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hide_slot_hints(cx);
        let library = self.library(cx);
        let (id, index) = {
            let lib = library.read(cx);
            let ids = lib.rail_note_ids();
            let Some(id) = seton_core::resolve_slot(&ids, action.digit) else {
                return;
            };
            (id.to_string(), seton_core::slot_index(action.digit))
        };
        // Arrow keys in the search field continue from the opened row.
        library.update(cx, |l, cx| l.set_rail_cursor(index, cx));
        self.settings_open = false;
        self.renaming = None;
        self.open_note(id, window, cx);
        cx.notify();
    }

    fn move_rail_cursor(&mut self, delta: isize, cx: &mut Context<Self>) {
        let index = self
            .library(cx)
            .update(cx, |l, cx| l.move_rail_cursor(delta, cx));
        if let Some(ix) = index {
            self.rail_scroll.scroll_to_item(ix);
        }
    }

    fn on_rail_next(&mut self, _: &RailNext, _: &mut Window, cx: &mut Context<Self>) {
        self.move_rail_cursor(1, cx);
    }

    fn on_rail_prev(&mut self, _: &RailPrev, _: &mut Window, cx: &mut Context<Self>) {
        self.move_rail_cursor(-1, cx);
    }

    /// Esc in the search field: clear a typed query first, then go write.
    fn on_search_escape(&mut self, _: &SearchEscape, window: &mut Window, cx: &mut Context<Self>) {
        if self.search_input.read(cx).value().is_empty() {
            self.focus_editor(window, cx);
        } else {
            self.search_input
                .update(cx, |i, cx| i.set_value("", window, cx));
            self.library(cx)
                .update(cx, |l, cx| l.set_query(String::new(), cx));
        }
    }

    fn on_modifiers_changed(
        &mut self,
        event: &ModifiersChangedEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !primary_modifier_alone(&event.modifiers, cx) {
            self.hide_slot_hints(cx);
        } else if !self.slot_hints && self.slot_hints_task.is_none() {
            self.slot_hints_task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(SLOT_HINT_DELAY).await;
                let _ = this.update(cx, |this, cx| {
                    this.slot_hints_task = None;
                    this.slot_hints = true;
                    cx.notify();
                });
            }));
        }
    }

    /// Any key press (a chord in progress) dismisses the badges at once.
    fn on_any_key_down(&mut self, _: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.hide_slot_hints(cx);
    }

    fn hide_slot_hints(&mut self, cx: &mut Context<Self>) {
        self.slot_hints_task = None;
        if self.slot_hints {
            self.slot_hints = false;
            cx.notify();
        }
    }

    fn arm_or_delete(&mut self, id: String, cx: &mut Context<Self>) {
        if self.pending_delete.as_deref() == Some(id.as_str()) {
            self.pending_delete = None;
            self.draft(cx).update(cx, |d, cx| d.delete(id, cx));
        } else {
            self.pending_delete = Some(id);
        }
        cx.notify();
    }

    fn flash_saved(&mut self, cx: &mut Context<Self>) {
        self.just_saved = true;
        self.just_saved_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1600))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.just_saved = false;
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Commits the composer: a URL is attached as-is; otherwise the active
    /// suggestion (an existing tag, or the "create" entry) is accepted.
    /// `force_suggestion` lets Tab accept a suggestion even with an empty query.
    fn commit_composer(
        &mut self,
        force_suggestion: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let raw = self.context_input.read(cx).value().to_string();
        let trimmed = raw.trim();
        let draft = self.draft(cx);

        if seton_core::logic::contexts::is_url(trimmed) {
            draft.update(cx, |d, cx| d.add_raw_context(trimmed, cx));
            self.context_input
                .update(cx, |i, cx| i.set_value("", window, cx));
            return;
        }
        if trimmed.is_empty() && !force_suggestion {
            return;
        }

        let belt = self.suggestion_belt(cx);
        let active = draft.read(cx).active_suggestion_index();
        let label = belt
            .get(active)
            .or(belt.first())
            .map(|s| s.label.clone())
            .or_else(|| (!trimmed.is_empty()).then(|| trimmed.to_string()));

        if let Some(label) = label {
            draft.update(cx, |d, cx| d.add_text_context(label, cx));
            self.context_input
                .update(cx, |i, cx| i.set_value("", window, cx));
        }
    }

    fn suggestion_belt(&self, cx: &App) -> Vec<seton_core::logic::suggestions::Suggestion> {
        let ws = self.workspace.read(cx);
        let lib = ws.library.read(cx);
        ws.draft
            .read(cx)
            .suggestions(lib.known_text_contexts(), lib.text_context_relationships())
    }

    fn pasted_image(&mut self, bytes: &Arc<[u8]>, mime: &str) -> Option<Arc<Image>> {
        let key = Arc::as_ptr(bytes) as *const u8 as usize;
        if let Some(img) = self.pasted_images.get(&key) {
            return Some(img.clone());
        }
        let format = ImageFormat::from_mime_type(mime)?;
        let img = Arc::new(Image::from_bytes(format, bytes.to_vec()));
        self.pasted_images.insert(key, img.clone());
        Some(img)
    }

    fn prune_pasted_images(&mut self, cx: &App) {
        if self.pasted_images.is_empty() {
            return;
        }
        let live: Vec<usize> = self
            .draft(cx)
            .read(cx)
            .contexts()
            .iter()
            .filter_map(|c| match c {
                seton_core::logic::contexts::DraftCaptureContext::Image(
                    seton_core::logic::contexts::DraftImage::Pasted { bytes, .. },
                ) => Some(Arc::as_ptr(bytes) as *const u8 as usize),
                _ => None,
            })
            .collect();
        self.pasted_images.retain(|k, _| live.contains(k));
    }

    // ── action handlers ─────────────────────────────────────────────────

    fn on_save(&mut self, _: &SaveNote, _: &mut Window, cx: &mut Context<Self>) {
        self.draft(cx).update(cx, |d, cx| d.save(cx));
    }

    fn on_new(&mut self, _: &NewNote, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_delete = None;
        self.draft(cx).update(cx, |d, cx| d.new_note(cx));
        self.focus_editor(window, cx);
    }

    fn on_delete(&mut self, _: &DeleteNote, _: &mut Window, cx: &mut Context<Self>) {
        let id = self
            .draft(cx)
            .read(cx)
            .editing_note_id()
            .map(str::to_string);
        if let Some(id) = id {
            self.arm_or_delete(id, cx);
        }
    }

    fn on_focus_search(&mut self, _: &FocusSearch, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_open = false;
        self.show_rail(window);
        self.search_input.update(cx, |i, cx| i.focus(window, cx));
        cx.notify();
    }

    fn on_focus_editor(&mut self, _: &FocusEditor, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_editor(window, cx);
    }

    fn on_focus_composer(
        &mut self,
        _: &FocusContextInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings_open = false;
        self.workspace
            .update(cx, |ws, cx| ws.set_active_pane(ActivePane::Editor, cx));
        self.context_input.update(cx, |i, cx| i.focus(window, cx));
        cx.notify();
    }

    fn on_toggle_graph(&mut self, _: &ToggleGraph, window: &mut Window, cx: &mut Context<Self>) {
        let showing = self.workspace.read(cx).active_pane == ActivePane::Graph;
        if showing {
            self.focus_editor(window, cx);
        } else {
            self.settings_open = false;
            self.workspace
                .update(cx, |ws, cx| ws.set_active_pane(ActivePane::Graph, cx));
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    fn on_toggle_calendar(
        &mut self,
        _: &ToggleCalendar,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let showing = self.workspace.read(cx).active_pane == ActivePane::Calendar;
        if showing {
            self.focus_editor(window, cx);
        } else {
            self.settings_open = false;
            self.workspace
                .update(cx, |ws, cx| ws.set_active_pane(ActivePane::Calendar, cx));
            self.calendar(cx).update(cx, |c, cx| c.refresh(cx));
            window.focus(&self.calendar_focus, cx);
            cx.notify();
        }
    }

    /// A day filter is pointless with the rail tucked away on a wide window.
    fn reveal_rail_for_day(&mut self, window: &Window, cx: &mut Context<Self>) {
        let filtering = self.calendar(cx).read(cx).selected().is_some();
        if filtering && !Self::is_narrow(window) && !self.sidebar_open {
            self.sidebar_open = true;
            cx.notify();
        }
    }

    fn calendar_step(
        &mut self,
        step: seton_core::DayStep,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.calendar(cx).update(cx, |c, cx| c.step(step, cx));
        self.reveal_rail_for_day(window, cx);
    }

    fn on_calendar_prev_day(
        &mut self,
        _: &CalendarPrevDay,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.calendar_step(seton_core::DayStep::Left, w, cx);
    }

    fn on_calendar_next_day(
        &mut self,
        _: &CalendarNextDay,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.calendar_step(seton_core::DayStep::Right, w, cx);
    }

    fn on_calendar_prev_week(
        &mut self,
        _: &CalendarPrevWeek,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.calendar_step(seton_core::DayStep::Up, w, cx);
    }

    fn on_calendar_next_week(
        &mut self,
        _: &CalendarNextWeek,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.calendar_step(seton_core::DayStep::Down, w, cx);
    }

    fn on_calendar_prev_month(
        &mut self,
        _: &CalendarPrevMonth,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.calendar(cx).update(cx, |c, cx| c.shift_month(-1, cx));
    }

    fn on_calendar_next_month(
        &mut self,
        _: &CalendarNextMonth,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.calendar(cx).update(cx, |c, cx| c.shift_month(1, cx));
    }

    fn on_calendar_today(&mut self, _: &CalendarToday, _: &mut Window, cx: &mut Context<Self>) {
        self.calendar(cx).update(cx, |c, cx| c.jump_to_today(cx));
    }

    /// Enter on the calendar: pick the day under the cursor; on the day that
    /// is already picked, step into its notes (rail search field, ↑/↓, ↵).
    fn on_calendar_open_day(
        &mut self,
        _: &CalendarOpenDay,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let calendar = self.calendar(cx);
        let (cursor, selected) = {
            let c = calendar.read(cx);
            (c.cursor(), c.selected())
        };
        if selected != Some(cursor) {
            calendar.update(cx, |c, cx| c.select(Some(cursor), cx));
            self.reveal_rail_for_day(window, cx);
            return;
        }
        self.show_rail(window);
        self.library(cx)
            .update(cx, |l, cx| l.set_rail_cursor(Some(0), cx));
        self.rail_scroll.scroll_to_item(0);
        self.search_input.update(cx, |i, cx| i.focus(window, cx));
        cx.notify();
    }

    fn on_toggle_settings(
        &mut self,
        _: &ToggleSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings_open {
            self.close_settings(window, cx);
        } else {
            self.settings_open = true;
            window.focus(&self.settings_focus, cx);
            cx.notify();
        }
    }

    fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_open = false;
        self.renaming = None;
        if self.workspace.read(cx).active_pane == ActivePane::Editor {
            self.editor_input.update(cx, |i, cx| i.focus(window, cx));
        } else {
            window.focus(&self.focus_handle, cx);
        }
        cx.notify();
    }

    fn on_toggle_sidebar(
        &mut self,
        _: &ToggleSidebar,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if Self::is_narrow(window) {
            self.sidebar_peek = !self.sidebar_peek;
        } else {
            self.sidebar_open = !self.sidebar_open;
            self.sidebar_peek = false;
        }
        // Hiding the rail must not strand keyboard focus in the search field.
        if !self.rail_visible(window) {
            let writing = !self.preview
                && !self.settings_open
                && self.workspace.read(cx).active_pane == ActivePane::Editor;
            if writing {
                self.editor_input.update(cx, |i, cx| i.focus(window, cx));
            } else {
                window.focus(&self.focus_handle, cx);
            }
        }
        cx.notify();
    }

    fn on_close_overlay(&mut self, _: &CloseOverlay, window: &mut Window, cx: &mut Context<Self>) {
        if self.renaming.is_some() {
            self.renaming = None;
            window.focus(&self.settings_focus, cx);
            cx.notify();
        } else if self.settings_open {
            self.close_settings(window, cx);
        } else if self.preview {
            self.set_preview(false, window, cx);
        } else if self.sidebar_peek && Self::is_narrow(window) {
            self.sidebar_peek = false;
            cx.notify();
        } else if self.pending_delete.is_some() {
            self.pending_delete = None;
            cx.notify();
        } else if matches!(
            self.workspace.read(cx).active_pane,
            ActivePane::Graph | ActivePane::Calendar
        ) {
            self.focus_editor(window, cx);
        } else if self.library(cx).read(cx).day_filter().is_some() {
            // Unwind rail narrowing: the day first, then the tag filter.
            self.calendar(cx).update(cx, |c, cx| c.select(None, cx));
        } else if !self.library(cx).read(cx).active_filter_labels().is_empty() {
            self.graph(cx).update(cx, |g, cx| g.clear_filter(cx));
        } else {
            cx.propagate();
        }
    }

    fn on_paste_image(&mut self, _: &PasteImage, _: &mut Window, cx: &mut Context<Self>) {
        let has_image = cx.read_from_clipboard().is_some_and(|item| {
            item.entries()
                .iter()
                .any(|e| matches!(e, gpui::ClipboardEntry::Image(_)))
        });
        if has_image {
            self.draft(cx).update(cx, |d, cx| {
                d.paste_clipboard_image(cx);
            });
        } else {
            // Plain text: let the focused input handle its own paste.
            cx.propagate();
        }
    }

    fn on_attach_image(&mut self, _: &AttachImage, _: &mut Window, cx: &mut Context<Self>) {
        self.draft(cx).update(cx, |d, cx| d.pick_image_file(cx));
    }

    fn on_accept_suggestion(
        &mut self,
        _: &AcceptSuggestion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commit_composer(true, window, cx);
    }

    fn on_next_suggestion(&mut self, _: &NextSuggestion, _: &mut Window, cx: &mut Context<Self>) {
        let len = self.suggestion_belt(cx).len();
        self.draft(cx)
            .update(cx, |d, cx| d.next_suggestion(len, cx));
    }

    fn on_prev_suggestion(&mut self, _: &PrevSuggestion, _: &mut Window, cx: &mut Context<Self>) {
        let len = self.suggestion_belt(cx).len();
        self.draft(cx)
            .update(cx, |d, cx| d.prev_suggestion(len, cx));
    }

    fn on_export(&mut self, _: &ExportSelection, _: &mut Window, cx: &mut Context<Self>) {
        self.selection(cx).update(cx, |s, cx| s.export_selected(cx));
    }

    fn on_clear_selection(&mut self, _: &ClearSelection, _: &mut Window, cx: &mut Context<Self>) {
        self.selection(cx).update(cx, |s, cx| s.clear(cx));
    }

    fn on_refresh_failed(
        &mut self,
        _: &RefreshFailedUrlTitles,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.library(cx)
            .update(cx, |l, cx| l.refresh_failed_url_titles(cx));
    }

    fn on_refresh_all(&mut self, _: &RefreshAllUrlTitles, _: &mut Window, cx: &mut Context<Self>) {
        self.library(cx)
            .update(cx, |l, cx| l.refresh_all_url_titles(cx));
    }

    fn render_toast(&self, cx: &App) -> Option<impl IntoElement> {
        let t = SetonTheme::get(cx);
        let message = self.workspace.read(cx).toast.clone()?;
        Some(
            div()
                .absolute()
                .bottom(px(22.0))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .px(px(14.0))
                        .py(px(7.0))
                        .rounded(px(999.0))
                        .bg(t.fg)
                        .text_color(t.bg)
                        .font_family(t.mono_font.clone())
                        .text_size(t.meta_size)
                        .shadow_md()
                        .child(message.clone())
                        .with_animation(
                            gpui::ElementId::Name(format!("toast-{message}").into()),
                            Animation::new(Duration::from_millis(220))
                                .with_easing(ease_out_quint()),
                            |el, delta| el.opacity(delta).mt(px(8.0 * (1.0 - delta))),
                        ),
                ),
        )
    }
}

use gpui::App;

impl Render for SetonShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.prune_pasted_images(cx);
        let t = SetonTheme::get(cx).clone();
        let pane = self.workspace.read(cx).active_pane;
        let narrow = Self::is_narrow(window);
        // Safety net: if the focused element disappeared (hidden rail, closed
        // drawer, deleted row), keep shortcuts alive by focusing the shell.
        if window.focused(cx).is_none() {
            window.focus(&self.focus_handle, cx);
        }

        let main = match pane {
            ActivePane::Graph => self.render_graph(window, cx).into_any_element(),
            ActivePane::Calendar => self.render_calendar(window, cx).into_any_element(),
            _ => self.render_editor(window, cx).into_any_element(),
        };

        div()
            .key_context("Workspace")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_save))
            .on_action(cx.listener(Self::on_new))
            .on_action(cx.listener(Self::on_delete))
            .on_action(cx.listener(Self::on_focus_search))
            .on_action(cx.listener(Self::on_focus_editor))
            .on_action(cx.listener(Self::on_focus_composer))
            .on_action(cx.listener(Self::on_toggle_graph))
            .on_action(cx.listener(Self::on_toggle_calendar))
            .on_action(cx.listener(Self::on_calendar_prev_day))
            .on_action(cx.listener(Self::on_calendar_next_day))
            .on_action(cx.listener(Self::on_calendar_prev_week))
            .on_action(cx.listener(Self::on_calendar_next_week))
            .on_action(cx.listener(Self::on_calendar_prev_month))
            .on_action(cx.listener(Self::on_calendar_next_month))
            .on_action(cx.listener(Self::on_calendar_today))
            .on_action(cx.listener(Self::on_calendar_open_day))
            .on_action(cx.listener(Self::on_open_rail_slot))
            .on_action(cx.listener(Self::on_rail_next))
            .on_action(cx.listener(Self::on_rail_prev))
            .on_action(cx.listener(Self::on_search_escape))
            .on_modifiers_changed(cx.listener(Self::on_modifiers_changed))
            .capture_key_down(cx.listener(Self::on_any_key_down))
            .on_action(cx.listener(Self::on_toggle_settings))
            .on_action(cx.listener(Self::on_toggle_sidebar))
            .on_action(cx.listener(Self::on_toggle_preview))
            .on_action(cx.listener(Self::on_close_overlay))
            .on_action(cx.listener(Self::on_paste_image))
            .on_action(cx.listener(Self::on_attach_image))
            .on_action(cx.listener(Self::on_accept_suggestion))
            .on_action(cx.listener(Self::on_next_suggestion))
            .on_action(cx.listener(Self::on_prev_suggestion))
            .on_action(cx.listener(Self::on_export))
            .on_action(cx.listener(Self::on_clear_selection))
            .on_action(cx.listener(Self::on_refresh_failed))
            .on_action(cx.listener(Self::on_refresh_all))
            .relative()
            .size_full()
            .flex()
            .flex_row()
            .bg(t.bg)
            .text_color(t.fg)
            .font_family(t.ui_font.clone())
            .text_size(t.ui_size)
            .when(!narrow && self.sidebar_open, |el| {
                el.child(self.render_sidebar(window, cx))
            })
            .child(div().flex_1().min_w_0().h_full().child(main))
            .when(narrow && self.sidebar_peek, |el| {
                el.child(
                    div()
                        .absolute()
                        .inset_0()
                        .child(
                            div()
                                .id("rail-scrim")
                                .absolute()
                                .inset_0()
                                .bg(t.scrim)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.sidebar_peek = false;
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .id("rail-overlay")
                                .occlude()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .left_0()
                                .shadow_lg()
                                .child(self.render_sidebar(window, cx)),
                        ),
                )
            })
            .when(self.settings_open, |el| {
                el.child(self.render_settings(window, cx))
            })
            .children(self.render_toast(cx))
    }
}
