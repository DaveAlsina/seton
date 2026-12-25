//! Seton's desktop shell.
//!
//! Layout: a quiet index rail on the left (search + notes), and a single
//! centred writing column on the right. The concept map replaces the writing
//! column when toggled, as does the calendar; settings slide in as a drawer over everything.
//!
//! All state lives in `crate::state`; this module only renders it and routes
//! input/actions into the `Workspace` entities.

mod blocks;
mod calendar;
pub mod capture;
mod editor;
mod formatting;
pub(crate) mod live;
#[cfg(test)]
mod live_tests;
mod graph;
mod map;
mod preview;
mod settings;
mod sidebar;
mod tag_palette;
mod widgets;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::{
    Animation, AnimationExt, AnyElement, AppContext, ClipboardItem, Context, Entity, FocusHandle,
    Focusable, Image, ImageFormat, InteractiveElement, IntoElement, KeyDownEvent, Modifiers,
    ModifiersChangedEvent, ParentElement, Render, ScrollHandle, StatefulInteractiveElement, Styled,
    Subscription, Task, Window, div, ease_out_quint, px,
};
use gpui_component::input::{InputEvent, InputState, TextareaState};
use seton_core::logic::resonance::ResonantEcho;
use seton_core::logic::suggestions::{CommitTarget, GhostCompletion, Suggestion};

use crate::actions::{
    AcceptSuggestion, AttachClipboardUrl, AttachImage, CalendarNextDay, CalendarNextMonth,
    CalendarNextWeek, CalendarOpenDay, CalendarPrevDay, CalendarPrevMonth, CalendarPrevWeek,
    CalendarToday, ClearContexts, ClearSelection, CloseOverlay, ComposerBackspace, DeleteNote,
    EnterEditMode, ExportSelection, FocusContextInput, FocusEditor, FocusSearch, NewNote,
    NextSuggestion, OpenRailSlot, PasteImage, PrevSuggestion, PromoteGhostTag, RailNext, RailPrev,
    RefreshAllUrlTitles, RefreshFailedUrlTitles, SaveNote, SaveNoteInPlace, SearchEscape,
    SuggestMarginalia, ToggleCalendar, ToggleGraph, ToggleMargin, TogglePreview, ToggleSettings,
    ToggleSidebar, ToggleStickyContexts, UndoContextRemoval,
};
use crate::state::draft::DraftEvent;
use crate::state::workspace::{ActivePane, Workspace};
use crate::theme::SetonTheme;

/// Window width (px) below which the notes rail collapses into an overlay.
const RAIL_BREAKPOINT: f32 = 900.0;

/// Width (px) of the Living Margin column beside the prose.
pub(super) const MARGIN_WIDTH: f32 = 276.0;

/// Minimum main-column width (px) required to dock the Living Margin beside prose.
const MARGIN_MIN_MAIN_WIDTH: f32 = 660.0;

/// How long the primary modifier must be held alone before the rail shows its
/// `1`–`0` quick-open badges, so fast chords (`Ctrl+K`, `Ctrl+N`) never flash them.
const SLOT_HINT_DELAY: Duration = Duration::from_millis(220);

/// True when only the platform's primary modifier (Ctrl, or ⌘ on macOS) is down.
fn primary_modifier_alone(m: &Modifiers, cx: &gpui::App) -> bool {
    m.secondary(cx) && m.number_of_modifiers() == 1
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum SidebarTab {
    #[default]
    Notes,
    Tags,
}

#[derive(Clone, Debug)]
pub(super) struct PaletteItem {
    pub label: String,
    pub attached: bool,
    pub use_count: i64,
    pub is_create: bool,
    pub is_related: bool,
}

pub struct SetonShell {
    workspace: Entity<Workspace>,
    editor_input: Entity<TextareaState>,
    editor: Entity<live::LiveEditor>,
    context_input: Entity<InputState>,
    search_input: Entity<InputState>,
    rename_input: Entity<InputState>,
    pub(super) recall_input: Entity<InputState>,
    pub(super) compare_input: Entity<InputState>,
    pub(super) tag_palette_input: Entity<InputState>,
    pub(super) sidebar_tag_rename_input: Entity<InputState>,
    focus_handle: FocusHandle,
    settings_focus: FocusHandle,
    calendar_focus: FocusHandle,
    settings_open: bool,
    /// Docked rail on wide windows (user preference).
    sidebar_open: bool,
    /// Rail slid over the content on narrow windows.
    sidebar_peek: bool,
    /// Active tab in the left rail (`Notes` vs. `Tags` browser).
    pub(super) sidebar_tab: SidebarTab,
    /// Tag id currently being renamed inline in the sidebar Tags tab.
    pub(super) sidebar_tag_renaming: Option<String>,
    /// Tag id armed for deletion in the sidebar Tags tab (second click confirms).
    pub(super) sidebar_tag_pending_delete: Option<String>,
    /// Fast multi-tag checklist palette (`Ctrl+T`).
    pub(super) tag_palette_open: bool,
    pub(super) tag_palette_cursor: usize,
    pub(super) tag_palette_scroll: ScrollHandle,
    pub(super) sidebar_tags_scroll: ScrollHandle,
    /// Living Margin docked beside the writing column (user preference).
    pub(super) margin_open: bool,
    /// Note id currently expanded inline ("peeked") inside the Living Margin Echoes.
    pub(super) peeked_echo: Option<String>,
    /// Veiled past note id currently showing its inline Recall input.
    pub(super) active_recall_id: Option<String>,
    /// Past note currently open in the side-by-side Compare card (Conflict or Connection).
    pub(super) comparing_echo: Option<ResonantEcho>,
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
    /// Scroll position of the Living Margin column.
    margin_scroll: ScrollHandle,
    /// Narrow windows: the margin slides over the prose as a drawer.
    pub(super) margin_peek: bool,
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
        let prose_size = SetonTheme::get(cx).prose_size;
        let editor = live::live_editor(&editor_input, prose_size, gpui::relative(1.7), |t| t.bg, px(32.0), window, cx);
        let context_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Add a tag or paste a link"));
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder("Search notes"));
        let rename_input = cx.new(|cx| InputState::new(window, cx));
        let recall_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("What do you remember?"));
        let compare_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Write the distinction or shared takeaway…")
        });
        let tag_palette_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Filter or create a tag…"));
        let sidebar_tag_rename_input = cx.new(|cx| InputState::new(window, cx));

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
                    this.peeked_echo = None;
                    this.active_recall_id = None;
                    this.comparing_echo = None;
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
                        this.peeked_echo = None;
                        this.active_recall_id = None;
                        this.comparing_echo = None;
                        this.editor_input
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        this.context_input
                            .update(cx, |input, cx| input.set_value("", window, cx));
                    }
                    this.flash_saved(cx);
                }
                DraftEvent::Cleared => {
                    this.peeked_echo = None;
                    this.active_recall_id = None;
                    this.comparing_echo = None;
                    this.editor_input
                        .update(cx, |input, cx| input.set_value("", window, cx));
                    this.context_input
                        .update(cx, |input, cx| input.set_value("", window, cx));
                }
                DraftEvent::Deleted(id) => {
                    if this.pending_delete.as_deref() == Some(id.as_str()) {
                        this.pending_delete = None;
                    }
                    if this.peeked_echo.as_deref() == Some(id.as_str()) {
                        this.peeked_echo = None;
                    }
                }
                DraftEvent::ContextRemoved { .. }
                | DraftEvent::SynthesisSaved(_)
                | DraftEvent::Warning(_)
                | DraftEvent::Error(_)
                | DraftEvent::ImagePickFinished => {}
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

        // Inline Recall input in Marginalia.
        subs.push(
            cx.subscribe_in(&recall_input, window, |this, _input, event, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.submit_active_recall(window, cx);
                }
            }),
        );

        // Compare / Synthesis input.
        subs.push(
            cx.subscribe_in(&compare_input, window, |this, _input, event, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.submit_compare(window, cx);
                }
            }),
        );

        // Ctrl+T Tag Palette input.
        subs.push(cx.subscribe_in(
            &tag_palette_input,
            window,
            |this, _input, event, window, cx| match event {
                InputEvent::Change => {
                    this.tag_palette_cursor = 0;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    this.toggle_selected_palette_tag(window, cx);
                }
                _ => {}
            },
        ));

        // Sidebar inline tag rename/merge input.
        subs.push(cx.subscribe_in(
            &sidebar_tag_rename_input,
            window,
            |this, input, event, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    let next = input.read(cx).value().trim().to_string();
                    if let Some(id) = this.sidebar_tag_renaming.take()
                        && !next.is_empty()
                    {
                        this.library(cx)
                            .update(cx, |lib, cx| lib.rename_text_context(id, next, cx));
                    }
                    window.focus(&this.focus_handle, cx);
                    cx.notify();
                }
            },
        ));

        let shell = Self {
            workspace,
            editor_input,
            editor,
            context_input,
            search_input,
            rename_input,
            recall_input,
            compare_input,
            tag_palette_input,
            sidebar_tag_rename_input,
            focus_handle: cx.focus_handle(),
            settings_focus: cx.focus_handle(),
            calendar_focus: cx.focus_handle(),
            settings_open: false,
            sidebar_open: true,
            sidebar_peek: false,
            sidebar_tab: SidebarTab::Notes,
            sidebar_tag_renaming: None,
            sidebar_tag_pending_delete: None,
            tag_palette_open: false,
            tag_palette_cursor: 0,
            tag_palette_scroll: ScrollHandle::new(),
            sidebar_tags_scroll: ScrollHandle::new(),
            margin_open: true,
            peeked_echo: None,
            active_recall_id: None,
            comparing_echo: None,
            preview: false,
            renaming: None,
            pending_delete: None,
            just_saved: false,
            just_saved_task: None,
            pasted_images: HashMap::new(),
            math_cache: HashMap::new(),
            map: map::MapView::default(),
            rail_scroll: ScrollHandle::new(),
            margin_scroll: ScrollHandle::new(),
            margin_peek: false,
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

    /// True when the Living Margin is both toggled on and has enough horizontal
    /// room beside the prose column.
    pub(super) fn margin_docked(&self, t: &SetonTheme, window: &Window) -> bool {
        self.margin_open && self.margin_fits(t, window)
    }

    /// True when the window has room to dock the margin beside the prose.
    pub(super) fn margin_fits(&self, t: &SetonTheme, window: &Window) -> bool {
        let pads = gpui_component::window_paddings(window);
        let mut main = f32::from(window.viewport_size().width - pads.left - pads.right);
        if !Self::is_narrow(window) && self.sidebar_open {
            main -= f32::from(t.sidebar_width) + 1.0;
        }
        main >= MARGIN_MIN_MAIN_WIDTH
    }

    /// Width of the writing column's text, matching the editor layout:
    /// min(prose area, measure) minus the 32px side padding.
    fn prose_text_width(&self, t: &SetonTheme, window: &Window) -> f32 {
        let pads = gpui_component::window_paddings(window);
        let mut main = f32::from(window.viewport_size().width - pads.left - pads.right);
        if !Self::is_narrow(window) && self.sidebar_open {
            main -= f32::from(t.sidebar_width) + 1.0;
        }
        if self.margin_docked(t, window) {
            main -= MARGIN_WIDTH + 1.0;
        }
        (main.min(f32::from(t.measure)) - 64.0).max(120.0)
    }

    pub(super) fn request_draft_suggestions(&self, cx: &mut Context<Self>) {
        let (known, rels) = {
            let lib = self.library(cx);
            let l = lib.read(cx);
            (
                l.known_text_contexts().to_vec(),
                l.text_context_relationships().to_vec(),
            )
        };
        self.draft(cx)
            .update(cx, |d, cx| d.request_suggestions(known, rels, true, cx));
    }

    pub(super) fn on_suggest_marginalia(
        &mut self,
        _: &SuggestMarginalia,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = SetonTheme::get(cx).clone();
        if self.margin_fits(&t, window) {
            self.margin_open = true;
        } else {
            self.margin_peek = true;
        }
        self.request_draft_suggestions(cx);
        cx.notify();
    }

    pub(super) fn promote_ghost_slot(&mut self, slot: usize, cx: &mut Context<Self>) {
        let promoted = self
            .draft(cx)
            .update(cx, |d, cx| d.promote_ghost_slot(slot, cx));
        if let Some(label) = promoted {
            self.workspace
                .update(cx, |ws, cx| ws.show_toast(format!("Tagged #{label}"), cx));
        }
    }

    pub(super) fn dismiss_ghost(&mut self, label: String, cx: &mut Context<Self>) {
        self.draft(cx)
            .update(cx, |d, cx| d.dismiss_ghost(&label, cx));
    }

    pub(super) fn toggle_peek_echo(&mut self, note_id: String, cx: &mut Context<Self>) {
        if self.peeked_echo.as_deref() == Some(note_id.as_str()) {
            self.peeked_echo = None;
        } else {
            self.peeked_echo = Some(note_id);
        }
        cx.notify();
    }

    pub(super) fn start_recall(
        &mut self,
        note_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.active_recall_id = Some(note_id);
        self.recall_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.recall_input.update(cx, |i, cx| i.focus(window, cx));
        cx.notify();
    }

    pub(super) fn reveal_recall(
        &mut self,
        note_id: String,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_recall_id.as_deref() == Some(note_id.as_str()) {
            self.active_recall_id = None;
        }
        self.peeked_echo = Some(note_id.clone());
        self.draft(cx)
            .update(cx, |d, cx| d.submit_recall(note_id, String::new(), cx));
        cx.notify();
    }

    pub(super) fn submit_active_recall(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(note_id) = self.active_recall_id.take() else {
            return;
        };
        let attempt = self.recall_input.read(cx).value().trim().to_string();
        self.recall_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.peeked_echo = Some(note_id.clone());
        self.draft(cx)
            .update(cx, |d, cx| d.submit_recall(note_id, attempt, cx));
        self.editor_input.update(cx, |i, cx| i.focus(window, cx));
        cx.notify();
    }

    pub(super) fn open_compare(
        &mut self,
        echo: ResonantEcho,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.comparing_echo = Some(echo);
        self.compare_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.compare_input.update(cx, |i, cx| i.focus(window, cx));
        cx.notify();
    }

    pub(super) fn close_compare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.comparing_echo.take().is_some() {
            self.compare_input
                .update(cx, |i, cx| i.set_value("", window, cx));
            self.editor_input.update(cx, |i, cx| i.focus(window, cx));
            cx.notify();
        }
    }

    pub(super) fn submit_compare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(echo) = self.comparing_echo.clone() else {
            return;
        };
        let line = self.compare_input.read(cx).value().trim().to_string();
        if line.is_empty() {
            return;
        }
        self.comparing_echo = None;
        self.compare_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.draft(cx).update(cx, |d, cx| {
            d.save_synthesis(line, echo.id, echo.relation, echo.tags, cx);
        });
        self.editor_input.update(cx, |i, cx| i.focus(window, cx));
        cx.notify();
    }

    pub(super) fn on_promote_ghost_tag(
        &mut self,
        action: &PromoteGhostTag,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if action.slot == 0 {
            return;
        }
        let slot = (action.slot - 1) as usize;
        if slot < self.draft(cx).read(cx).ghost_tags().len() {
            self.promote_ghost_slot(slot, cx);
        } else {
            cx.propagate();
        }
    }

    pub(super) fn on_toggle_margin(
        &mut self,
        _: &ToggleMargin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = SetonTheme::get(cx).clone();
        if self.margin_fits(&t, window) {
            self.margin_open = !self.margin_open;
            self.margin_peek = false;
        } else {
            self.margin_peek = !self.margin_peek;
        }
        cx.notify();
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

    /// Commits the composer via `resolve_commit_target`:
    /// - URLs (explicit or schemeless) attach as URL chips.
    /// - Arrow-selected suggestions commit that exact row.
    /// - `Tab` (`accept_suggestion = true`) accepts the inline ghost completion
    ///   or the first suggestion (including a clipboard URL).
    /// - `Enter` without arrowing commits the exact typed tag without hijacking
    ///   novel prefixes into longer existing tags.
    pub(super) fn commit_composer(
        &mut self,
        accept_suggestion: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let target = {
            let ws = self.workspace.read(cx);
            let lib = ws.library.read(cx);
            let draft = ws.draft.read(cx);
            let clip_url = draft.clipboard_url(cx);
            draft.resolve_composer_commit(
                lib.known_text_contexts(),
                lib.text_context_relationships(),
                clip_url.as_deref(),
                accept_suggestion,
            )
        };

        let Some(target) = target else {
            return false;
        };

        let draft = self.draft(cx);
        match target {
            CommitTarget::Url(url) => {
                draft.update(cx, |d, cx| d.add_url_context(url, cx));
            }
            CommitTarget::Tag(label) => {
                draft.update(cx, |d, cx| d.add_text_context(label, cx));
            }
        }
        self.context_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        true
    }

    pub(super) fn commit_suggestion(
        &mut self,
        suggestion: &Suggestion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let draft = self.draft(cx);
        match suggestion.kind {
            seton_core::logic::suggestions::SuggestionKind::ClipboardUrl => {
                draft.update(cx, |d, cx| d.add_url_context(suggestion.label.clone(), cx));
            }
            seton_core::logic::suggestions::SuggestionKind::Existing
            | seton_core::logic::suggestions::SuggestionKind::Create => {
                draft.update(cx, |d, cx| d.add_text_context(suggestion.label.clone(), cx));
            }
        }
        self.context_input
            .update(cx, |i, cx| i.set_value("", window, cx));
    }

    pub(super) fn suggestion_belt(&self, cx: &App) -> Vec<Suggestion> {
        let ws = self.workspace.read(cx);
        let lib = ws.library.read(cx);
        let draft = ws.draft.read(cx);
        let clip_url = draft.clipboard_url(cx);
        draft.suggestions(
            lib.known_text_contexts(),
            lib.text_context_relationships(),
            clip_url.as_deref(),
        )
    }

    pub(super) fn ghost_completion(&self, cx: &App) -> Option<GhostCompletion> {
        let ws = self.workspace.read(cx);
        let lib = ws.library.read(cx);
        let draft = ws.draft.read(cx);
        let clip_url = draft.clipboard_url(cx);
        draft.ghost_completion(
            lib.known_text_contexts(),
            lib.text_context_relationships(),
            clip_url.as_deref(),
        )
    }

    pub(super) fn unattached_prose_urls(&self, cx: &App) -> Vec<String> {
        self.draft(cx).read(cx).unattached_prose_urls()
    }

    pub(super) fn attach_prose_url(&mut self, url: String, cx: &mut Context<Self>) {
        self.draft(cx)
            .update(cx, |d, cx| d.add_url_context(url, cx));
    }

    /// Opens an attached URL in the OS default browser.
    pub(super) fn open_url(&mut self, url: &str, cx: &mut Context<Self>) {
        cx.open_url(url);
    }

    /// Copies an attached URL to the OS clipboard and shows a confirmation toast.
    pub(super) fn copy_url(&mut self, url: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(url.to_string()));
        self.workspace
            .update(cx, |ws, cx| ws.show_toast("Link copied", cx));
    }

    /// Filters the sidebar rail by `label` (or clears the filter if `label` is
    /// already the sole active tag filter) and ensures the rail is visible.
    pub(super) fn filter_by_tag(
        &mut self,
        label: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let already_sole = {
            let lib = self.library(cx);
            let active = lib.read(cx).active_filter_labels();
            active.len() == 1 && active[0].eq_ignore_ascii_case(&label)
        };
        if already_sole {
            self.graph(cx).update(cx, |g, cx| g.clear_filter(cx));
            self.library(cx).update(cx, |lib, cx| lib.clear_filter(cx));
        } else {
            self.calendar(cx).update(cx, |cal, cx| cal.select(None, cx));
            self.library(cx)
                .update(cx, |lib, cx| lib.set_filter(vec![label], cx));
            self.show_rail(window);
        }
        cx.notify();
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

    /// Settles half-typed formatting and hands the text to the draft now: the
    /// editor's own change event would arrive after the save.
    fn finish_editing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |e, cx| e.finish(window, cx));
        let body = self.editor_input.read(cx).value().to_string();
        if self.draft(cx).read(cx).body() != body {
            self.draft(cx).update(cx, |d, cx| d.set_body(body, cx));
        }
    }

    // ── action handlers ─────────────────────────────────────────────────

    fn on_save(&mut self, _: &SaveNote, window: &mut Window, cx: &mut Context<Self>) {
        if !self.context_input.read(cx).value().trim().is_empty() {
            self.commit_composer(false, window, cx);
        }
        self.finish_editing(window, cx);
        self.draft(cx).update(cx, |d, cx| d.save(cx));
    }

    fn on_save_in_place(
        &mut self,
        _: &SaveNoteInPlace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.context_input.read(cx).value().trim().is_empty() {
            self.commit_composer(false, window, cx);
        }
        self.finish_editing(window, cx);
        let already_clean = self.draft(cx).update(cx, |d, cx| d.save_in_place(cx));
        if already_clean {
            self.flash_saved(cx);
        }
    }

    fn on_enter_edit_mode(
        &mut self,
        _: &EnterEditMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.preview
            || self.workspace.read(cx).active_pane != ActivePane::Editor
            || self.settings_open
            || self.tag_palette_open
            || self.comparing_echo.is_some()
            || self.active_recall_id.is_some()
            || self.sidebar_tag_renaming.is_some()
            || self.search_input.focus_handle(cx).is_focused(window)
            || self.context_input.focus_handle(cx).is_focused(window)
        {
            cx.propagate();
            return;
        }
        self.set_preview(false, window, cx);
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

    pub(super) fn toggle_filter_tag(
        &mut self,
        label: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.calendar(cx).update(cx, |cal, cx| cal.select(None, cx));
        self.library(cx)
            .update(cx, |lib, cx| lib.toggle_filter_label(label, cx));
        self.show_rail(window);
        cx.notify();
    }

    pub(super) fn start_sidebar_tag_rename(
        &mut self,
        id: String,
        current_label: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sidebar_tag_pending_delete = None;
        self.sidebar_tag_renaming = Some(id);
        self.sidebar_tag_rename_input
            .update(cx, |i, cx| i.set_value(current_label, window, cx));
        self.sidebar_tag_rename_input
            .update(cx, |i, cx| i.focus(window, cx));
        cx.notify();
    }

    pub(super) fn arm_or_delete_sidebar_tag(&mut self, id: String, cx: &mut Context<Self>) {
        if self.sidebar_tag_pending_delete.as_deref() == Some(id.as_str()) {
            self.sidebar_tag_pending_delete = None;
            self.library(cx)
                .update(cx, |lib, cx| lib.delete_text_context(id, cx));
        } else {
            self.sidebar_tag_pending_delete = Some(id);
        }
        cx.notify();
    }

    pub(super) fn open_tag_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_open = false;
        self.workspace
            .update(cx, |ws, cx| ws.set_active_pane(ActivePane::Editor, cx));
        self.tag_palette_open = true;
        self.tag_palette_cursor = 0;
        self.tag_palette_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.tag_palette_input
            .update(cx, |i, cx| i.focus(window, cx));
        cx.notify();
    }

    pub(super) fn close_tag_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tag_palette_open {
            self.tag_palette_open = false;
            self.tag_palette_cursor = 0;
            self.tag_palette_input
                .update(cx, |i, cx| i.set_value("", window, cx));
            if self.preview {
                window.focus(&self.focus_handle, cx);
            } else {
                self.editor_input.update(cx, |i, cx| i.focus(window, cx));
            }
            cx.notify();
        }
    }

    /// Computes the full filtered checklist for the `Ctrl+T` Tag Palette:
    /// attached tags first (or matching query), then related tags, then all
    /// remaining vault tags by usage, plus a `+ Create` row for novel queries.
    pub(super) fn tag_palette_items(&self, cx: &App) -> Vec<PaletteItem> {
        let query = self.tag_palette_input.read(cx).value().trim().to_string();
        let query_lower = query.to_lowercase();
        let ws = self.workspace.read(cx);
        let lib = ws.library.read(cx);
        let draft = ws.draft.read(cx);

        let attached_labels: Vec<String> = draft
            .contexts()
            .iter()
            .filter_map(|c| c.text_label().map(str::to_string))
            .collect();
        let attached_set: std::collections::HashSet<String> =
            attached_labels.iter().map(|l| l.to_lowercase()).collect();

        // Compute co-occurring neighbors of currently attached tags.
        let mut related_set = std::collections::HashSet::new();
        for rel in lib.text_context_relationships() {
            let l = rel.left.trim().to_lowercase();
            let r = rel.right.trim().to_lowercase();
            if attached_set.contains(&l) && !attached_set.contains(&r) {
                related_set.insert(r);
            } else if attached_set.contains(&r) && !attached_set.contains(&l) {
                related_set.insert(l);
            }
        }

        let mut items: Vec<PaletteItem> = Vec::new();
        let mut seen = std::collections::HashSet::new();

        for ctx in lib.known_text_contexts() {
            let matches = query_lower.is_empty() || ctx.normalized_label.contains(&query_lower);
            if !matches {
                continue;
            }
            seen.insert(ctx.normalized_label.clone());
            items.push(PaletteItem {
                label: ctx.label.clone(),
                attached: attached_set.contains(&ctx.normalized_label),
                use_count: ctx.use_count,
                is_create: false,
                is_related: related_set.contains(&ctx.normalized_label),
            });
        }

        // Include newly added tags on this draft that aren't in known_contexts yet.
        for label in &attached_labels {
            let norm = label.to_lowercase();
            if !seen.contains(&norm) && (query_lower.is_empty() || norm.contains(&query_lower)) {
                seen.insert(norm);
                items.push(PaletteItem {
                    label: label.clone(),
                    attached: true,
                    use_count: 0,
                    is_create: false,
                    is_related: false,
                });
            }
        }

        items.sort_by(|a, b| {
            // When query is empty: attached first, then related, then by usage.
            if query_lower.is_empty() {
                b.attached
                    .cmp(&a.attached)
                    .then_with(|| b.is_related.cmp(&a.is_related))
                    .then_with(|| b.use_count.cmp(&a.use_count))
                    .then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase()))
            } else {
                let a_prefix = a.label.to_lowercase().starts_with(&query_lower);
                let b_prefix = b.label.to_lowercase().starts_with(&query_lower);
                b_prefix
                    .cmp(&a_prefix)
                    .then_with(|| b.attached.cmp(&a.attached))
                    .then_with(|| b.use_count.cmp(&a.use_count))
                    .then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase()))
            }
        });

        if !query.is_empty() && !seen.contains(&query_lower) {
            items.push(PaletteItem {
                label: query,
                attached: false,
                use_count: 0,
                is_create: true,
                is_related: false,
            });
        }

        items
    }

    pub(super) fn toggle_palette_item(
        &mut self,
        item: &PaletteItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if item.is_create {
            if seton_core::logic::contexts::is_url(&item.label) {
                self.draft(cx)
                    .update(cx, |d, cx| d.add_url_context(item.label.clone(), cx));
            } else {
                self.draft(cx)
                    .update(cx, |d, cx| d.add_text_context(item.label.clone(), cx));
            }
            self.tag_palette_input
                .update(cx, |i, cx| i.set_value("", window, cx));
            self.tag_palette_cursor = 0;
        } else {
            self.draft(cx)
                .update(cx, |d, cx| d.toggle_text_context(item.label.clone(), cx));
        }
        self.tag_palette_input
            .update(cx, |i, cx| i.focus(window, cx));
        cx.notify();
    }

    pub(super) fn toggle_selected_palette_tag(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = self.tag_palette_items(cx);
        if items.is_empty() {
            return;
        }
        let ix = self.tag_palette_cursor.min(items.len() - 1);
        let item = items[ix].clone();
        self.toggle_palette_item(&item, window, cx);
    }

    fn on_focus_composer(
        &mut self,
        _: &FocusContextInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tag_palette_open {
            self.close_tag_palette(window, cx);
        } else {
            self.draft(cx).update(cx, |d, cx| d.refresh_clipboard_url(cx));
            self.open_tag_palette(window, cx);
        }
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
        if self.tag_palette_open {
            self.close_tag_palette(window, cx);
        } else if self.sidebar_tag_renaming.is_some() {
            self.sidebar_tag_renaming = None;
            window.focus(&self.focus_handle, cx);
            cx.notify();
        } else if self.comparing_echo.is_some() {
            self.close_compare(window, cx);
        } else if self.active_recall_id.is_some() {
            self.active_recall_id = None;
            self.editor_input.update(cx, |i, cx| i.focus(window, cx));
            cx.notify();
        } else if self.renaming.is_some() {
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

    fn on_paste_image(&mut self, _: &PasteImage, window: &mut Window, cx: &mut Context<Self>) {
        let has_image = cx.read_from_clipboard().is_some_and(|item| {
            item.entries()
                .iter()
                .any(|e| matches!(e, gpui::ClipboardEntry::Image(_)))
        });
        if has_image {
            self.draft(cx).update(cx, |d, cx| {
                d.paste_clipboard_image(cx);
            });
            return;
        }

        // In the context composer, pasting a URL auto-commits it as a URL chip.
        let composer_focused = self
            .context_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        if composer_focused {
            let pasted_url = self.draft(cx).update(cx, |d, cx| d.paste_clipboard_url(cx));
            if pasted_url {
                self.context_input
                    .update(cx, |i, cx| i.set_value("", window, cx));
                return;
            }
        }

        // Plain text: let the focused input handle its own paste.
        cx.propagate();
    }

    fn on_attach_image(&mut self, _: &AttachImage, _: &mut Window, cx: &mut Context<Self>) {
        self.draft(cx).update(cx, |d, cx| d.pick_image_file(cx));
    }

    fn on_attach_clipboard_url(
        &mut self,
        _: &AttachClipboardUrl,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let attached = self.draft(cx).update(cx, |d, cx| d.paste_clipboard_url(cx));
        if attached {
            self.workspace.update(cx, |ws, cx| {
                ws.show_toast("Attached link from clipboard", cx)
            });
        } else {
            cx.propagate();
        }
    }

    fn on_accept_suggestion(
        &mut self,
        _: &AcceptSuggestion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.commit_composer(true, window, cx) {
            cx.propagate();
        }
    }

    fn on_next_suggestion(&mut self, _: &NextSuggestion, _: &mut Window, cx: &mut Context<Self>) {
        if self.tag_palette_open {
            let len = self.tag_palette_items(cx).len();
            if len > 0 {
                self.tag_palette_cursor = (self.tag_palette_cursor + 1) % len;
                self.tag_palette_scroll
                    .scroll_to_item(self.tag_palette_cursor);
                cx.notify();
            }
            return;
        }
        let len = self.suggestion_belt(cx).len();
        if len == 0 {
            cx.propagate();
            return;
        }
        self.draft(cx)
            .update(cx, |d, cx| d.next_suggestion(len, cx));
    }

    fn on_prev_suggestion(&mut self, _: &PrevSuggestion, _: &mut Window, cx: &mut Context<Self>) {
        if self.tag_palette_open {
            let len = self.tag_palette_items(cx).len();
            if len > 0 {
                self.tag_palette_cursor = (self.tag_palette_cursor + len - 1) % len;
                self.tag_palette_scroll
                    .scroll_to_item(self.tag_palette_cursor);
                cx.notify();
            }
            return;
        }
        let len = self.suggestion_belt(cx).len();
        if len == 0 {
            cx.propagate();
            return;
        }
        self.draft(cx)
            .update(cx, |d, cx| d.prev_suggestion(len, cx));
    }

    fn on_composer_backspace(
        &mut self,
        _: &ComposerBackspace,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.context_input.read(cx).value().is_empty() {
            cx.propagate();
            return;
        }
        let handled = self
            .draft(cx)
            .update(cx, |d, cx| d.handle_empty_backspace(cx));
        if !handled {
            cx.propagate();
        }
    }

    pub(super) fn on_toggle_sticky(
        &mut self,
        _: &ToggleStickyContexts,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sticky = self.draft(cx).update(cx, |d, cx| {
            d.toggle_sticky_contexts(cx);
            d.sticky_contexts()
        });
        let msg = if sticky {
            "Sticky tags on — tags stay after saving"
        } else {
            "Sticky tags off"
        };
        self.workspace.update(cx, |ws, cx| ws.show_toast(msg, cx));
    }

    pub(super) fn on_clear_contexts(
        &mut self,
        _: &ClearContexts,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.draft(cx).update(cx, |d, cx| {
            d.clear_contexts(cx);
        });
    }

    fn on_undo_context_removal(
        &mut self,
        _: &UndoContextRemoval,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.draft(cx).update(cx, |d, cx| {
            d.undo_remove_context(cx);
        });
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

    fn render_toast(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let t = SetonTheme::get(cx);
        let toast = self.workspace.read(cx).toast.clone()?;
        let message = toast.message.clone();
        let action_label = toast.action_label.clone();
        let (accent, bg) = (t.accent, t.bg);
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
                        .id("toast")
                        .occlude()
                        .flex()
                        .items_center()
                        .h(px(34.0))
                        .pl(px(14.0))
                        .pr(px(if action_label.is_some() { 4.0 } else { 14.0 }))
                        .gap(px(10.0))
                        .rounded(t.radius)
                        .bg(t.fg)
                        .text_color(t.bg)
                        .text_size(t.small_size)
                        .shadow_lg()
                        .child(message.clone())
                        .when_some(action_label, |el, label| {
                            el.child(div().w(px(1.0)).h(px(16.0)).bg(bg).opacity(0.18))
                                .child(
                                    div()
                                        .id("toast-action")
                                        .flex()
                                        .items_center()
                                        .h(px(26.0))
                                        .px(px(10.0))
                                        .rounded(t.radius_sm)
                                        .cursor_pointer()
                                        .text_color(accent)
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .hover(move |s| s.bg(accent).text_color(bg))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.workspace
                                                .update(cx, |ws, cx| ws.trigger_toast_action(cx));
                                        }))
                                        .child(label),
                                )
                        })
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
            .on_action(cx.listener(Self::on_save_in_place))
            .on_action(cx.listener(Self::on_enter_edit_mode))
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
            .on_action(cx.listener(Self::on_toggle_margin))
            .on_action(cx.listener(Self::on_suggest_marginalia))
            .on_action(cx.listener(Self::on_promote_ghost_tag))
            .on_action(cx.listener(Self::on_toggle_preview))
            .on_action(cx.listener(Self::on_close_overlay))
            .on_action(cx.listener(Self::on_paste_image))
            .on_action(cx.listener(Self::on_attach_image))
            .on_action(cx.listener(Self::on_attach_clipboard_url))
            .on_action(cx.listener(Self::on_accept_suggestion))
            .on_action(cx.listener(Self::on_next_suggestion))
            .on_action(cx.listener(Self::on_prev_suggestion))
            .on_action(cx.listener(Self::on_composer_backspace))
            .on_action(cx.listener(Self::on_toggle_sticky))
            .on_action(cx.listener(Self::on_clear_contexts))
            .on_action(cx.listener(Self::on_undo_context_removal))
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
            .when(self.tag_palette_open, |el| {
                el.child(self.render_tag_palette(window, cx))
            })
            .children(self.render_toast(cx))
    }
}
