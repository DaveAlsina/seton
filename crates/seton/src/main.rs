mod actions;
mod bridge;
mod shell;
mod state;
mod theme;

use gpui::{AppContext, Application, Bounds, WindowBounds, WindowOptions, px, size};
use gpui_component::Root;
use seton_core::Core;

use crate::actions::bind_default_keys;
use crate::bridge::{CoreHandle, spawn_core_event_pump};
use crate::shell::SetonShell;
use crate::state::workspace::Workspace;
use crate::theme::SetonTheme;

fn main() {
    let (core, event_rx) = Core::start_default().unwrap_or_else(|err| {
        eprintln!("failed to initialize Seton core: {err}");
        std::process::exit(1);
    });
    let shutdown_core = core.clone();

    Application::new().run(move |cx| {
        gpui_component::init(cx);
        bind_default_keys(cx);
        cx.set_global(CoreHandle(core.clone()));

        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let quit_core = core.clone();
        cx.on_app_quit(move |_| {
            quit_core.shutdown();
            async {}
        })
        .detach();

        let workspace = cx.new(Workspace::new);
        spawn_core_event_pump(event_rx, workspace.clone(), cx);

        let bounds = Bounds::centered(None, size(px(1180.0), px(780.0)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            ..Default::default()
        };

        cx.open_window(options, move |window, cx| {
            SetonTheme::install(window, cx);
            let shell = cx.new(|cx| SetonShell::new(workspace.clone(), window, cx));
            cx.new(|cx| Root::new(shell, window, cx))
        })
        .expect("failed to open Seton window");

        cx.activate(true);
    });

    shutdown_core.shutdown();
}
