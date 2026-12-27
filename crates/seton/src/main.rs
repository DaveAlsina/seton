mod actions;
mod app;
mod bridge;
mod cli;
mod shell;
mod state;
mod theme;

use gpui::{AppContext, QuitMode};
use seton_core::{
    Acquired, AppPaths, Core, CoreOptions, IpcRequest, SendOutcome, acquire_instance,
    detect_active_context,
};

use crate::actions::bind_default_keys;
use crate::app::AppState;
use crate::bridge::{CoreHandle, spawn_core_event_pump, spawn_ipc_pump};
use crate::cli::{Command, parse_args, usage_text, version_text};
use crate::state::workspace::Workspace;

fn main() {
    let command = match parse_args(std::env::args_os()) {
        Ok(Command::Help) => {
            println!("{}", usage_text());
            return;
        }
        Ok(Command::Version) => {
            println!("{}", version_text());
            return;
        }
        Ok(Command::NativeHost) => {
            if let Err(err) = seton_core::live_source::run_native_host() {
                eprintln!("seton native host: {err}");
                std::process::exit(1);
            }
            return;
        }
        Ok(cmd) => cmd,
        Err(err) => {
            eprintln!("error: {err}\n\n{}", usage_text());
            std::process::exit(2);
        }
    };

    let paths = AppPaths::resolve_default().unwrap_or_else(|err| {
        eprintln!("failed to resolve Seton vault path: {err}");
        std::process::exit(1);
    });

    if matches!(command, Command::CloseCapture) {
        match acquire_instance(&paths) {
            Ok(Acquired::Client(client)) => {
                if let Err(err) = client.close_or_kill() {
                    eprintln!("{err}");
                    std::process::exit(1);
                }
            }
            Ok(Acquired::Primary(primary)) => {
                // No running instance to close; exit cleanly without starting GUI.
                drop(primary);
            }
            Err(err) => {
                eprintln!("failed to access Seton instance lock: {err}");
                std::process::exit(1);
            }
        }
        return;
    }

    let initial_request = match &command {
        Command::Main => IpcRequest::show_main(),
        Command::Capture { toggle, prefill } => {
            let mut prefill = prefill.clone();
            if prefill.active_context.is_none() {
                prefill.active_context = detect_active_context();
            }
            IpcRequest::capture(*toggle, prefill)
        }
        Command::CloseCapture | Command::Help | Command::Version | Command::NativeHost => {
            unreachable!()
        }
    };

    // Acquire primary ownership or forward to the running primary. If the
    // previous primary exited while we were connecting, retry acquisition once.
    let (ipc_guard, ipc_rx) = {
        let mut acquired_primary = None;
        for _ in 0..2 {
            match acquire_instance(&paths) {
                Ok(Acquired::Client(client)) => match client.send(&initial_request) {
                    Ok(SendOutcome::Delivered) => return,
                    Ok(SendOutcome::PrimaryGone) => continue,
                    Err(err) => {
                        eprintln!("{err}");
                        std::process::exit(1);
                    }
                },
                Ok(Acquired::Primary(primary)) => {
                    acquired_primary = Some(primary.into_parts());
                    break;
                }
                Err(err) => {
                    eprintln!("failed to acquire Seton instance lock: {err}");
                    std::process::exit(1);
                }
            }
        }
        acquired_primary.unwrap_or_else(|| {
            eprintln!("failed to connect to or start Seton instance");
            std::process::exit(1);
        })
    };

    let ipc_stop = ipc_guard.stop_handle();
    let start_url_worker = matches!(command, Command::Main);
    let (core, event_rx) = Core::start_with_options(paths, CoreOptions { start_url_worker })
        .unwrap_or_else(|err| {
            eprintln!("failed to initialize Seton core: {err}");
            std::process::exit(1);
        });
    let shutdown_core = core.clone();

    let app = gpui_platform::application().with_quit_mode(QuitMode::Explicit);
    app.on_reopen(|cx| {
        AppState::show_main(cx);
    });
    app.run(move |cx| {
        gpui_component::init(cx);
        bind_default_keys(cx);
        cx.set_global(CoreHandle(core.clone()));

        let workspace = cx.new(Workspace::new);
        AppState::init(workspace.clone(), cx);
        spawn_core_event_pump(event_rx, workspace, cx);
        spawn_ipc_pump(ipc_rx, cx);

        cx.on_window_closed(|cx, _window_id| {
            AppState::on_window_closed(cx);
        })
        .detach();

        let quit_core = core.clone();
        let quit_ipc_stop = ipc_stop.clone();
        cx.on_app_quit(move |cx| {
            // Stop accepting new IPC requests before Core::shutdown so no
            // summon is acknowledged and lost during teardown.
            quit_ipc_stop.stop_accepting();
            AppState::persist_capture_on_quit(cx);
            quit_core.shutdown();
            async {}
        })
        .detach();

        AppState::handle_ipc_request(initial_request, cx);
    });

    ipc_guard.stop_accepting();
    shutdown_core.shutdown();
    drop(ipc_guard);
}
