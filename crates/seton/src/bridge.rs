use gpui::{App, Entity, Global};
use seton_core::{Core, CoreEvent, IncomingIpcRequest};
use tokio::sync::mpsc;

use crate::app::AppState;
use crate::state::workspace::Workspace;

/// GPUI `Global` wrapping `seton_core::Core` so any entity or view can invoke
/// async backend operations without threading handles through every constructor.
#[derive(Clone)]
pub struct CoreHandle(pub Core);

impl Global for CoreHandle {}

impl CoreHandle {
    pub fn get(cx: &App) -> Core {
        cx.global::<CoreHandle>().0.clone()
    }
}

/// Spawns a single foreground GPUI task that receives pushed `CoreEvent`s from
/// the background Tokio URL worker and dispatches them into `Workspace`.
/// Replaces the Tauri frontend's 250ms polling loop.
pub fn spawn_core_event_pump(
    mut rx: mpsc::UnboundedReceiver<CoreEvent>,
    workspace: Entity<Workspace>,
    cx: &mut App,
) {
    cx.spawn(async move |cx| {
        while let Some(event) = rx.recv().await {
            workspace.update(cx, |ws, cx| {
                ws.handle_core_event(event, cx);
            });
        }
    })
    .detach();
}

/// Drains incoming single-instance IPC commands onto GPUI's foreground thread.
pub fn spawn_ipc_pump(mut rx: mpsc::UnboundedReceiver<IncomingIpcRequest>, cx: &mut App) {
    cx.spawn(async move |cx| {
        while let Some(incoming) = rx.recv().await {
            let (request, ack) = incoming.into_parts();
            cx.update(|cx| {
                AppState::handle_ipc_request(request, cx);
            });
            if let Some(ack) = ack {
                let _ = ack.send(());
            }
        }
    })
    .detach();
}
