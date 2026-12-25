# Seton GPUI Architecture & UI Contract

Seton is a Cargo workspace with two crates:

- `crates/seton-core` — pure Rust backend & domain logic (SQLite + FTS5, migrations `0001..0005`, URL title worker, image storage, export, draft dirty-checking, suggestion ranking, cross-view selection, concept graph model). Zero GPUI dependency.
- `crates/seton` — GPUI desktop binary (`gpui = "=0.3.0"`, `gpui_platform = "=0.3.0"`, `gpui-component = "=1.0.0"`).

## Crate & Module Boundary for UI Work

When redesigning the UI, **primarily replace `crates/seton/src/shell/` and `crates/seton/src/theme.rs`** (and extend/rebind `crates/seton/src/actions.rs` as needed). You do not need to touch SQLite, `sqlx`, or Tokio.

### Async & State Bridge (`crates/seton/src/bridge.rs`)

- `CoreHandle(Core)` is registered as a GPUI `Global`.
- Every `Core` async method spawns onto its internal Tokio runtime and awaits the `JoinHandle`, so entities call `core.some_method(...).await` inside `cx.spawn(...)` directly.
- Storing the returned GPUI `Task` in a field cancels stale UI continuations on drop, combined with monotonic `generation: u64` counters on `Draft` and `Library`.
- `spawn_core_event_pump` pushes `CoreEvent::UrlTitleUpdated` directly into `Workspace` (no UI polling).

### State Entities (`crates/seton/src/state/`)

`Workspace` owns five focused GPUI `Entity`s, a single-slot `toast: Option<String>`, and wires all cross-entity reactions:

1. **`Draft` (`state/draft.rs`)**
   - Read: `editing_note_id()`, `body()`, `contexts()`, `context_input_draft()`, `active_suggestion_index()`, `is_dirty()`, `is_saving()`, `request_analysis_after_save()`, `suggestions(known, rels)`
   - Mutate: `set_body`, `set_context_input_draft`, `add_context`, `add_raw_context`, `add_text_context`, `remove_context`, `paste_clipboard_image`, `pick_image_file`, `save`, `new_note`, `open(id)`, `delete(id)`, `set_request_analysis_after_save`, `next_suggestion`, `prev_suggestion`
   - Events (`DraftEvent`): `Saved { note, reset_editor }`, `Deleted(String)`, `Opened(NoteDetail)`, `Cleared`, `Warning(String)`, `Error(String)`. Only clear the editor input on `Saved` when `reset_editor == true` (guards against wiping edits typed while an async save was in flight).
   - **Sticky-context & save rule:** after saving, contexts stay attached for the next note; pressing Save with an empty body clears sticky text/URL contexts, OR emits `Warning` if an image context is attached without body text.

2. **`Library` (`state/library.rs`)**
   - Read: `recent()`, `query()`, `search_results()`, `active_search_index()`, `active_filter_labels()`, `filtered_notes()`, `is_filter_loading()`, `day_filter()`, `day_notes()`, `day_total()`, `is_day_loading()`, `known_text_contexts()`, `text_context_relationships()`, `editable_text_contexts()`, `url_label(url)`
   - Mutate: `set_query`, `move_search_selection`, `set_filter`, `clear_filter`, `set_day_filter`, `refresh_metadata`, `rename_text_context`, `refresh_failed_url_titles`, `refresh_all_url_titles`
   - Events (`LibraryEvent`): `MetadataChanged` (rebuilds `Graph`), `ResultsChanged`, `ContextRenamed`, `UrlRefreshQueued`, `Error(String)`.
   - Search results return `HighlightedText { text, highlights: Vec<Range<usize>> }` (UTF-8 char-boundary byte ranges ready for `gpui::StyledText::with_highlights`, zero HTML).

3. **`Selection` (`state/selection.rs`)**
   - Read: `is_note_selected(id)`, `selected_note_ids()`, `selected_note_count()`, `is_empty()`
   - Mutate: `toggle_note`, `remove_note`, `toggle_text_context`, `clear`, `export_selected` (opens native save dialog defaulting to `seton-notes-export.md`)
   - Cross-view rule: selection is export-only and never mutated by focus or filtering.

4. **`Graph` (`state/graph.rs`)**
   - Read: `snapshot()` (`ConceptGraphSnapshot { nodes, edges, degree_map }`), `focus()`, `and_filter()`
   - Mutate: `focus_node`, `focus_edge`, `toggle_filter_label`, `set_filter_labels`, `clear_filter` (use `Graph` as the single mutator for tag AND-filtering; `Workspace` propagates `GraphEvent::FilterRequested` to `Library`).

5. **`Calendar` (`state/calendar.rs`)**
   - Read: `month()`, `cursor()`, `selected()`, `today()`, `grid()` (42-cell `MonthGrid`, Monday-start)
   - Mutate: `refresh` (reloads today + visible month counts), `shift_month`, `jump_to_today`, `step(DayStep)` (moves and selects), `select(Option<NaiveDate>)`, `toggle(date)`
   - Events (`CalendarEvent`): `DaySelected(Option<NaiveDate>)`, `Error(String)`. `Calendar` is the single mutator of the day filter; `Workspace` forwards `DaySelected` to `Library::set_day_filter`. Tag and day filters are mutually exclusive (selecting one clears the other). Counts are refreshed on every `DraftEvent::Saved` / `Deleted`; `Library` re-runs the day filter when a saved note's local `created_at` date matches it.

### Actions & Key Contexts (`crates/seton/src/actions.rs`)
- Key contexts: `"Workspace"` (root), `"Editor"` (prose input), `"Search"` (search input), `"ContextInput"` (tag/URL composer), `"Settings"` (drawer), `"Calendar"` (month grid: arrows move days, PgUp/PgDn months, `T` today). Bindings that must beat gpui-component's own `Input` bindings (Tab, Up/Down, Ctrl+Enter, Ctrl+V) are scoped `"<Wrapper> > Input"` and registered after `gpui_component::init`, so they win the same-depth tie; handlers that don't apply call `cx.propagate()` to fall through.
- Actions: `NewNote`, `SaveNote`, `DeleteNote`, `FocusSearch`, `FocusEditor`, `FocusContextInput`, `ExportSelection`, `ToggleGraph`, `ToggleCalendar` (Ctrl/⌘+D), `CalendarPrevDay`, `CalendarNextDay`, `CalendarPrevWeek`, `CalendarNextWeek`, `CalendarPrevMonth`, `CalendarNextMonth`, `CalendarToday`, `ToggleSettings`, `ToggleSidebar`, `CloseOverlay`, `AcceptSuggestion`, `NextSuggestion`, `PrevSuggestion`, `SearchNext`, `SearchPrev`, `PasteImage`, `AttachImage`, `ClearSelection`, `RefreshFailedUrlTitles`, `RefreshAllUrlTitles`.

### Shell (`crates/seton/src/shell/`)
- `mod.rs` — `SetonShell` root view: input buffers, state subscriptions, action handlers, toast.
- `sidebar.rs` — index rail: wordmark, search, recent / tag-filtered / day-filtered / FTS results, selection + export.
- `editor.rs` — writing column, status line, context dock (tags, links, image thumbnails, suggestion belt).
- `live.rs` — `LiveEditor`, the note editor used by the main window and quick capture. One `Textarea` holds the Markdown source; after every change `LiveEditor::sync` asks `seton-core/src/logic/live.rs` how the note looks and applies it (hidden symbols and inline code as tokens, styles as decorations, list markers and quote bars in the gutter). It captures the text box's own editing actions so that Backspace, Enter, arrows, copy… act on what is visible. Change the note's text through `LiveEditor::edit`, not on the `TextareaState` directly.
- `blocks.rs` — blocks painted over their source lines: headings and code (edited in place, with their own caret), equations, tables, rules and images (source shown while the caret is inside).
- `formatting.rs` — keyboard-only Markdown formatting (bold, lists, quotes…); the text logic is `seton-core/src/logic/markup.rs`.
- `live_tests.rs` — types into the real window to test all of the above together.
- `graph.rs` — concept map (ringed co-occurrence layout on a canvas) + explorer panel driving the AND-filter.
- `calendar.rs` — month grid (ink-dot density per day, prev/next/Today) driving the rail's day filter.
- `settings.rs` — settings drawer (analysis toggle, URL title refresh, tag rename, shortcuts, vault path).
- `widgets.rs` — shared presentational pieces. Tokens live in `crate::theme::SetonTheme` (light/dark follows the window appearance; fonts are resolved against installed families).

### Vault Compatibility
- Data dir: `dirs::data_dir()/com.seton.thoughtinbox` (override via `SETON_DATA_DIR`).
- DB: `seton.sqlite` (WAL, FK on, 5s busy timeout, migrations `0001..0005` byte-identical to Tauri).
- Managed images: `capture-contexts/images/<uuid>.<ext>` (loadable directly via GPUI `img(path)`).

### Quick-Capture Overlay & Single-Instance IPC
- **CLI (`crates/seton/src/cli.rs`):** `seton` opens/focuses the main window; `seton capture [--toggle|--open] [--tag T]... [--url U]... [--text S] [--sticky|--no-sticky]` summons the floating quick-capture overlay bar.
- **Single-instance IPC (`crates/seton-core/src/ipc.rs`):** One Seton process owns each vault via an OS file lock (`data_dir/seton.instance`) and a private Unix domain socket (`$XDG_RUNTIME_DIR/seton/<hash16>.sock`, or `$TMPDIR`/`/tmp` fallback). Warm summons forward a newline-delimited JSON request to the running process and exit immediately; cold `seton capture` launches with `CoreOptions { start_url_worker: false }` and starts the worker on demand if the main window opens.
- **Window controller (`crates/seton/src/app.rs`):** `AppState` (GPUI `Global`) owns the main window and capture window (`app_id = "seton-capture"`, `WindowKind::LayerShell` `Layer::Overlay` anchored `Anchor::TOP` with exclusive keyboard focus on Wayland compositors with automatic `WindowKind::Normal` fallback on X11/GNOME, and `WindowKind::PopUp` on macOS) and keeps the process alive until all windows close and any in-flight capture save finishes.
- **State entity (`crates/seton/src/state/capture.rs`):** `Workspace.capture: Entity<QuickCapture>` owns its own independent `Entity<Draft>`, persists sticky tags and unsaved body to `data_dir/capture-state.json` (`seton-core/src/capture_state.rs`), and routes saves through `Workspace::on_note_saved` so the main window stays in sync automatically.
- **Designer boundary for quick-capture (`crates/seton/src/shell/capture.rs`):**
  - **Designer owns:** `CaptureView::render()`, layout/visual styling, theme tokens, and `CAPTURE_SIZE`.
  - **Required wiring to keep in `render()`:** wrap the root with `self.wire_root(...)` (`QuickCapture` key context + focus + action handlers), wrap the body input with `self.body_slot()` (`CaptureBody`), and wrap the tag/URL input with `self.context_slot()` (`CaptureContextInput`).
  - **Do not modify in UI-only work:** `actions.rs` action names & key contexts, `state/capture.rs`, `app.rs`, `cli.rs`, or `seton-core/src/ipc.rs`.
