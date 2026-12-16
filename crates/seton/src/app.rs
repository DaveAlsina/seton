//! Application-level window controller for Seton.
//!
//! Owns the main window and floating quick-capture window handles, serializes
//! IPC commands onto the GPUI foreground thread, and coordinates clean process
//! shutdown when the last window closes.

use std::time::{Duration, Instant};

use gpui::{
    App, AppContext, Bounds, Entity, Global, Subscription, WindowBounds, WindowDecorations,
    WindowHandle, WindowKind, WindowOptions, px, size,
};
use gpui_component::Root;
use seton_core::{CapturePrefill, IpcCommand, IpcRequest};

use crate::bridge::CoreHandle;
use crate::shell::SetonShell;
use crate::shell::capture::{CAPTURE_SIZE, CaptureView};
use crate::state::capture::CaptureEvent;
use crate::state::workspace::Workspace;
use crate::theme::SetonTheme;

const MAIN_APP_ID: &str = "com.seton.thoughtinbox";
const CAPTURE_APP_ID: &str = "seton-capture";
/// Suppresses a toggle-reopen immediately after a WM hotkey causes blur-dismiss.
const BLUR_TOGGLE_DEBOUNCE: Duration = Duration::from_millis(250);

pub struct AppState {
    pub workspace: Entity<Workspace>,
    main_window: Option<WindowHandle<Root>>,
    capture_window: Option<WindowHandle<Root>>,
    last_blur_dismiss: Option<Instant>,
    _capture_sub: Subscription,
}

impl Global for AppState {}

impl AppState {
    pub fn init(workspace: Entity<Workspace>, cx: &mut App) {
        let capture = workspace.read(cx).capture.clone();
        let capture_sub = cx.subscribe(&capture, |_capture, event, cx| match event {
            CaptureEvent::DismissRequested { from_blur } => {
                if *from_blur {
                    cx.global_mut::<Self>().last_blur_dismiss = Some(Instant::now());
                }
                Self::close_capture(cx);
            }
            CaptureEvent::Saved { .. } | CaptureEvent::SaveFailed => {
                // If the last window already closed while a save was in flight,
                // finish quitting cleanly once the write settles.
                Self::maybe_quit(cx);
            }
            CaptureEvent::Opened => {}
        });

        cx.set_global(Self {
            workspace,
            main_window: None,
            capture_window: None,
            last_blur_dismiss: None,
            _capture_sub: capture_sub,
        });
    }

    pub fn handle_ipc_request(request: IpcRequest, cx: &mut App) {
        match request.cmd {
            IpcCommand::ShowMain => Self::show_main(cx),
            IpcCommand::Capture { toggle, prefill } => {
                Self::handle_capture(toggle, prefill, cx);
            }
        }
    }

    pub fn show_main(cx: &mut App) {
        // Ensure the background URL title worker is running once the full
        // workspace window is opened (in case this process started in cold
        // quick-capture mode).
        CoreHandle::get(cx).ensure_url_worker_started();

        let existing = cx.global::<Self>().main_window;
        if let Some(handle) = existing {
            if handle
                .update(cx, |_, window, _| {
                    window.activate_window();
                })
                .is_ok()
            {
                cx.activate(true);
                return;
            }
            cx.global_mut::<Self>().main_window = None;
        }

        let workspace = cx.global::<Self>().workspace.clone();
        let bounds = Bounds::centered(None, size(px(1180.0), px(780.0)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            app_id: Some(MAIN_APP_ID.into()),
            ..Default::default()
        };

        match cx.open_window(options, move |window, cx| {
            SetonTheme::install(window, cx);
            let shell = cx.new(|cx| SetonShell::new(workspace.clone(), window, cx));
            cx.new(|cx| Root::new(shell, window, cx))
        }) {
            Ok(handle) => {
                cx.global_mut::<Self>().main_window = Some(handle);
                cx.activate(true);
            }
            Err(err) => {
                log::error!("failed to open Seton main window: {err}");
            }
        }
    }

    pub fn handle_capture(toggle: bool, prefill: CapturePrefill, cx: &mut App) {
        let existing = cx.global::<Self>().capture_window;
        if let Some(handle) = existing {
            let is_active = handle
                .update(cx, |_, window, _| window.is_window_active())
                .unwrap_or(false);

            if toggle && is_active && prefill.is_empty() {
                let capture = cx.global::<Self>().workspace.read(cx).capture.clone();
                capture.update(cx, |c, cx| c.dismiss(cx));
                return;
            }

            let capture = cx.global::<Self>().workspace.read(cx).capture.clone();
            capture.update(cx, |c, cx| {
                c.prepare_open((!prefill.is_empty()).then_some(prefill.clone()), cx);
            });

            if handle
                .update(cx, |_, window, _| {
                    window.activate_window();
                })
                .is_ok()
            {
                if cfg!(not(target_os = "macos")) {
                    cx.activate(true);
                }
                return;
            }
            cx.global_mut::<Self>().capture_window = None;
        } else if toggle && prefill.is_empty() {
            // If a WM hotkey briefly took focus and triggered blur-dismiss just
            // milliseconds before this toggle arrived, stay closed instead of
            // flickering back open.
            let recently_blurred = cx
                .global::<Self>()
                .last_blur_dismiss
                .is_some_and(|at| at.elapsed() < BLUR_TOGGLE_DEBOUNCE);
            if recently_blurred {
                cx.global_mut::<Self>().last_blur_dismiss = None;
                return;
            }
        }

        Self::open_capture(prefill, cx);
    }

    fn open_capture(prefill: CapturePrefill, cx: &mut App) {
        let workspace = cx.global::<Self>().workspace.clone();
        let capture = workspace.read(cx).capture.clone();
        cx.global_mut::<Self>().last_blur_dismiss = None;

        capture.update(cx, |c, cx| {
            c.prepare_open((!prefill.is_empty()).then_some(prefill), cx);
        });

        let display_id = cx
            .active_window()
            .and_then(|handle| handle.update(cx, |_, window, cx| window.display(cx)).ok())
            .flatten()
            .map(|d| d.id());
        let bounds = Bounds::centered(display_id, CAPTURE_SIZE, cx);

        let kind = if cfg!(target_os = "macos") {
            // On macOS, PopUp creates a non-activating NSPanel across all
            // Spaces (Spotlight behavior), returning focus automatically on close.
            WindowKind::PopUp
        } else {
            WindowKind::Normal
        };

        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: None,
            focus: true,
            show: true,
            kind,
            is_movable: true,
            is_resizable: false,
            is_minimizable: false,
            display_id,
            window_decorations: Some(WindowDecorations::Client),
            app_id: Some(CAPTURE_APP_ID.into()),
            window_min_size: Some(CAPTURE_SIZE),
            ..Default::default()
        };

        match cx.open_window(options, move |window, cx| {
            SetonTheme::install(window, cx);
            let view = cx.new(|cx| CaptureView::new(workspace.clone(), window, cx));
            cx.new(|cx| Root::new(view, window, cx))
        }) {
            Ok(handle) => {
                cx.global_mut::<Self>().capture_window = Some(handle);
                let _ = handle.update(cx, |_, window, _| {
                    window.activate_window();
                });
                if cfg!(not(target_os = "macos")) {
                    cx.activate(true);
                }
            }
            Err(err) => {
                log::error!("failed to open Seton quick-capture window: {err}");
            }
        }
    }

    pub fn close_capture(cx: &mut App) {
        let handle = cx.global_mut::<Self>().capture_window.take();

        if let Some(handle) = handle {
            let _ = handle.update(cx, |_, window, _| {
                window.remove_window();
            });
        }

        Self::maybe_quit(cx);
    }

    pub fn on_window_closed(cx: &mut App) {
        let live: Vec<_> = cx.windows().into_iter().map(|w| w.window_id()).collect();
        let state = cx.global_mut::<Self>();
        if let Some(main) = state.main_window
            && !live.contains(&main.window_id())
        {
            state.main_window = None;
        }
        if let Some(cap) = state.capture_window
            && !live.contains(&cap.window_id())
        {
            state.capture_window = None;
        }
        Self::maybe_quit(cx);
    }

    pub fn persist_capture_on_quit(cx: &mut App) {
        if let Some(state) = cx.try_global::<Self>() {
            let capture = state.workspace.read(cx).capture.clone();
            capture.update(cx, |c, cx| c.persist_state(cx));
        }
    }

    pub fn maybe_quit(cx: &mut App) {
        if !cx.windows().is_empty() {
            return;
        }
        let saving = cx
            .try_global::<Self>()
            .map(|state| state.workspace.read(cx).capture.read(cx).is_saving(cx))
            .unwrap_or(false);
        if !saving {
            cx.quit();
        }
    }
}
