//! Application-level window controller for Seton.
//!
//! Owns the main window and floating quick-capture window handles, serializes
//! IPC commands onto the GPUI foreground thread, and coordinates clean process
//! shutdown when the last window closes.

use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use gpui::layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions};
use gpui::{
    App, AppContext, Bounds, Entity, Global, Subscription, WindowBackgroundAppearance,
    WindowBounds, WindowDecorations, WindowHandle, WindowKind, WindowOptions, px, size,
};
use gpui_component::Root;
use seton_core::{CapturePrefill, IpcCommand, IpcRequest, detect_active_context};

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

enum MainSlot {
    Closed,
    Opening,
    Open(WindowHandle<Root>),
}

enum CaptureSlot {
    Closed,
    Opening { cancelled: bool },
    Open(WindowHandle<Root>),
}

pub struct AppState {
    pub workspace: Entity<Workspace>,
    main_window: MainSlot,
    capture_window: CaptureSlot,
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
            CaptureEvent::ImagePickStarted => {
                // Close the exclusive layer-shell capture overlay while the OS
                // file picker is open so the picker can receive keyboard input.
                Self::close_capture(cx);
            }
            CaptureEvent::ImagePickFinished => {
                // Reopen capture with the draft (and newly picked image) intact.
                Self::open_capture(CapturePrefill::default(), cx);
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
            main_window: MainSlot::Closed,
            capture_window: CaptureSlot::Closed,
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
            IpcCommand::CloseCapture => {
                let capture = cx.global::<Self>().workspace.read(cx).capture.clone();
                capture.update(cx, |c, cx| c.dismiss(cx));
                Self::close_capture(cx);
            }
        }
    }

    pub fn show_main(cx: &mut App) {
        // Ensure the background URL title worker is running once the full
        // workspace window is opened (in case this process started in cold
        // quick-capture mode).
        CoreHandle::get(cx).ensure_url_worker_started();

        match cx.global::<Self>().main_window {
            MainSlot::Open(handle) => {
                if handle
                    .update(cx, |_, window, _| {
                        window.activate_window();
                    })
                    .is_ok()
                {
                    cx.activate(true);
                    return;
                }
                cx.global_mut::<Self>().main_window = MainSlot::Closed;
            }
            MainSlot::Opening => return,
            MainSlot::Closed => {}
        }

        cx.global_mut::<Self>().main_window = MainSlot::Opening;
        let workspace = cx.global::<Self>().workspace.clone();
        let bounds = Bounds::centered(None, size(px(1180.0), px(780.0)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            app_id: Some(MAIN_APP_ID.into()),
            ..Default::default()
        };

        cx.spawn(async move |cx| {
            let result = cx
                .open_window(options, move |window, cx| {
                    SetonTheme::install(window, cx);
                    let shell = cx.new(|cx| SetonShell::new(workspace.clone(), window, cx));
                    cx.new(|cx| Root::new(shell, window, cx))
                })
                .await;
            cx.update(|cx| match result {
                Ok(handle) => {
                    cx.global_mut::<Self>().main_window = MainSlot::Open(handle);
                    cx.activate(true);
                }
                Err(err) => {
                    cx.global_mut::<Self>().main_window = MainSlot::Closed;
                    log::error!("failed to open Seton main window: {err}");
                    Self::maybe_quit(cx);
                }
            });
        })
        .detach();
    }

    pub fn handle_capture(toggle: bool, mut prefill: CapturePrefill, cx: &mut App) {
        match &mut cx.global_mut::<Self>().capture_window {
            CaptureSlot::Opening { cancelled } => {
                if toggle && !prefill.has_explicit_prefill() {
                    *cancelled = true;
                } else {
                    *cancelled = false;
                    let capture = cx.global::<Self>().workspace.read(cx).capture.clone();
                    capture.update(cx, |c, cx| {
                        c.prepare_open((!prefill.is_empty()).then_some(prefill), cx);
                    });
                }
                return;
            }
            CaptureSlot::Open(handle) => {
                let handle = *handle;
                let is_active = handle
                    .update(cx, |_, window, _| window.is_window_active())
                    .unwrap_or(false);

                if toggle && is_active && !prefill.has_explicit_prefill() {
                    let capture = cx.global::<Self>().workspace.read(cx).capture.clone();
                    capture.update(cx, |c, cx| c.dismiss(cx));
                    return;
                }

                if prefill.active_context.is_none() {
                    prefill.active_context = detect_active_context();
                }

                if handle
                    .update(cx, |_, window, _| {
                        window.activate_window();
                    })
                    .is_ok()
                {
                    let capture = cx.global::<Self>().workspace.read(cx).capture.clone();
                    capture.update(cx, |c, cx| {
                        c.prepare_open((!prefill.is_empty()).then_some(prefill), cx);
                    });
                    if cfg!(not(target_os = "macos")) {
                        cx.activate(true);
                    }
                    return;
                }
                cx.global_mut::<Self>().capture_window = CaptureSlot::Closed;
            }
            CaptureSlot::Closed => {
                if toggle && !prefill.has_explicit_prefill() {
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
            }
        }

        Self::open_capture(prefill, cx);
    }

    fn open_capture(mut prefill: CapturePrefill, cx: &mut App) {
        if !matches!(cx.global::<Self>().capture_window, CaptureSlot::Closed) {
            return;
        }
        // Mark the slot as opening BEFORE spawning so a second summon during
        // `open_window().await` can never create an orphaned duplicate window.
        cx.global_mut::<Self>().capture_window = CaptureSlot::Opening { cancelled: false };

        // Detect the currently focused window in the primary instance as well,
        // so even an older `seton capture` client binary (e.g. from a Hyprland
        // keybind) still gets active-window context before QuickCapture steals focus.
        if prefill.active_context.is_none() {
            prefill.active_context = detect_active_context();
        }
        let workspace = cx.global::<Self>().workspace.clone();
        let capture = workspace.read(cx).capture.clone();
        cx.global_mut::<Self>().last_blur_dismiss = None;

        capture.update(cx, |c, cx| {
            c.begin_session(cx);
            c.prepare_open((!prefill.is_empty()).then_some(prefill), cx);
        });

        let display_id = cx
            .active_window()
            .and_then(|handle| handle.update(cx, |_, window, cx| window.display(cx)).ok())
            .flatten()
            .map(|d| d.id());
        let bounds = Bounds::centered(display_id, CAPTURE_SIZE, cx);

        let make_options = move |kind: WindowKind| WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: None,
            focus: true,
            show: true,
            kind,
            is_movable: true,
            is_resizable: false,
            is_minimizable: false,
            display_id,
            window_background: WindowBackgroundAppearance::Transparent,
            window_decorations: Some(WindowDecorations::Client),
            app_id: Some(CAPTURE_APP_ID.into()),
            window_min_size: Some(CAPTURE_SIZE),
            ..Default::default()
        };

        cx.spawn(async move |cx| {
            #[cfg(target_os = "linux")]
            let result = {
                let layer_kind = WindowKind::LayerShell(LayerShellOptions {
                    namespace: CAPTURE_APP_ID.into(),
                    layer: Layer::Overlay,
                    anchor: Anchor::TOP,
                    exclusive_zone: None,
                    exclusive_edge: None,
                    margin: Some((px(48.0), px(0.0), px(0.0), px(0.0))),
                    keyboard_interactivity: KeyboardInteractivity::Exclusive,
                });
                let ws_layer = workspace.clone();
                let first = cx
                    .open_window(make_options(layer_kind), move |window, cx| {
                        SetonTheme::install(window, cx);
                        let view = cx.new(|cx| CaptureView::new(ws_layer.clone(), window, cx));
                        cx.new(|cx| Root::new(view, window, cx))
                    })
                    .await;
                match first {
                    Ok(handle) => Ok(handle),
                    Err(layer_err) => {
                        eprintln!("layer-shell open_window failed ({layer_err:#}), falling back to normal window");
                        let ws_fallback = workspace.clone();
                        cx.open_window(make_options(WindowKind::Normal), move |window, cx| {
                            SetonTheme::install(window, cx);
                            let view =
                                cx.new(|cx| CaptureView::new(ws_fallback.clone(), window, cx));
                            cx.new(|cx| Root::new(view, window, cx))
                        })
                        .await
                    }
                }
            };

            #[cfg(target_os = "macos")]
            let result = {
                let ws = workspace.clone();
                cx.open_window(make_options(WindowKind::PopUp), move |window, cx| {
                    SetonTheme::install(window, cx);
                    let view = cx.new(|cx| CaptureView::new(ws.clone(), window, cx));
                    cx.new(|cx| Root::new(view, window, cx))
                })
                .await
            };

            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
            let result = {
                let ws = workspace.clone();
                cx.open_window(make_options(WindowKind::Normal), move |window, cx| {
                    SetonTheme::install(window, cx);
                    let view = cx.new(|cx| CaptureView::new(ws.clone(), window, cx));
                    cx.new(|cx| Root::new(view, window, cx))
                })
                .await
            };

            cx.update(|cx| match result {
                Ok(handle) => {
                    let keep = matches!(
                        cx.global::<Self>().capture_window,
                        CaptureSlot::Opening { cancelled: false }
                    );
                    if keep {
                        cx.global_mut::<Self>().capture_window = CaptureSlot::Open(handle);
                        let _ = handle.update(cx, |_, window, _| {
                            window.activate_window();
                        });
                        if cfg!(not(target_os = "macos")) {
                            cx.activate(true);
                        }
                    } else {
                        if matches!(
                            cx.global::<Self>().capture_window,
                            CaptureSlot::Opening { .. }
                        ) {
                            cx.global_mut::<Self>().capture_window = CaptureSlot::Closed;
                        }
                        let _ = handle.update(cx, |_, window, _| {
                            window.remove_window();
                        });
                        Self::maybe_quit(cx);
                    }
                }
                Err(err) => {
                    if matches!(
                        cx.global::<Self>().capture_window,
                        CaptureSlot::Opening { .. }
                    ) {
                        cx.global_mut::<Self>().capture_window = CaptureSlot::Closed;
                    }
                    eprintln!("failed to open Seton quick-capture window: {err:#}");
                    log::error!("failed to open Seton quick-capture window: {err:#}");
                    Self::maybe_quit(cx);
                }
            });
        })
        .detach();
    }

    pub fn close_capture(cx: &mut App) {
        let prev = std::mem::replace(&mut cx.global_mut::<Self>().capture_window, CaptureSlot::Closed);
        match prev {
            CaptureSlot::Open(handle) => {
                let _ = handle.update(cx, |_, window, _| {
                    window.remove_window();
                });
            }
            CaptureSlot::Opening { .. } => {
                cx.global_mut::<Self>().capture_window = CaptureSlot::Opening { cancelled: true };
            }
            CaptureSlot::Closed => {}
        }

        Self::maybe_quit(cx);
    }

    pub fn on_window_closed(cx: &mut App) {
        let live: Vec<_> = cx.windows().into_iter().map(|w| w.window_id()).collect();
        let state = cx.global_mut::<Self>();
        if let MainSlot::Open(main) = state.main_window
            && !live.contains(&main.window_id())
        {
            state.main_window = MainSlot::Closed;
        }
        if let CaptureSlot::Open(cap) = state.capture_window
            && !live.contains(&cap.window_id())
        {
            state.capture_window = CaptureSlot::Closed;
            // The compositor may have closed it without going through dismiss.
            let capture = state.workspace.clone().read(cx).capture.clone();
            capture.update(cx, |c, cx| c.settle_session(cx));
        }
        Self::maybe_quit(cx);
    }

    pub fn persist_capture_on_quit(cx: &mut App) {
        if let Some(state) = cx.try_global::<Self>() {
            let capture = state.workspace.read(cx).capture.clone();
            capture.update(cx, |c, cx| {
                c.settle_session(cx);
                c.persist_state(cx);
            });
        }
    }

    pub fn maybe_quit(cx: &mut App) {
        if !cx.windows().is_empty() {
            return;
        }
        let keep_alive = cx
            .try_global::<Self>()
            .map(|state| {
                let opening_main = matches!(state.main_window, MainSlot::Opening);
                let opening_capture = matches!(
                    state.capture_window,
                    CaptureSlot::Opening { cancelled: false }
                );
                let cap = state.workspace.read(cx).capture.read(cx);
                opening_main || opening_capture || cap.is_saving(cx) || cap.is_picking_image()
            })
            .unwrap_or(false);
        if !keep_alive {
            cx.quit();
        }
    }
}
