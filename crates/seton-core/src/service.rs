use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::runtime::{Builder, Runtime};
use tokio::sync::{Notify, mpsc, watch};

use crate::db::repository::{NoteRepository, SaveNoteInput};
use crate::db::schema::connect;
use crate::domain::note::{
    EditableTextContext, NoteDetail, NoteSearchResult, RecentNote, TextContextSuggestionData,
    UrlLabelLookup, WorkspaceBootstrap,
};
use crate::error::{CoreError, CoreResult};
use crate::paths::AppPaths;

pub const DEFAULT_RECENT_LIMIT: i64 = 12;
pub const DEFAULT_SEARCH_LIMIT: i64 = 24;
pub const DEFAULT_GRAPH_FILTER_LIMIT: i64 = 48;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CoreEvent {
    UrlTitleUpdated {
        url: String,
        display_label: Option<String>,
        status: String,
    },
}

struct CoreInner {
    rt: Mutex<Option<Runtime>>,
    handle: tokio::runtime::Handle,
    paths: AppPaths,
    repository: NoteRepository,
    url_worker_wake: Arc<Notify>,
    shutdown_tx: watch::Sender<bool>,
}

/// Thread-safe, `Clone` facade over Seton's Tokio runtime, SQLite repository,
/// and background URL title worker.
///
/// Every async method spawns onto the internal Tokio runtime and awaits the
/// `JoinHandle`, so callers on GPUI's foreground executor (or any other async
/// runtime) can `.await` it directly without `block_on` or runtime adapters.
#[derive(Clone)]
pub struct Core {
    inner: Arc<CoreInner>,
}

impl Core {
    pub fn start_default() -> CoreResult<(Self, mpsc::UnboundedReceiver<CoreEvent>)> {
        let paths = AppPaths::resolve_default()?;
        Self::start_with_paths(paths)
    }

    pub fn start_with_paths(
        paths: AppPaths,
    ) -> CoreResult<(Self, mpsc::UnboundedReceiver<CoreEvent>)> {
        paths.ensure_dirs()?;

        let rt = Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("seton-core")
            .enable_all()
            .build()
            .map_err(|err| CoreError::Runtime(format!("failed to start tokio runtime: {err}")))?;

        let handle = rt.handle().clone();
        let pool = rt.block_on(connect(&paths))?;
        let repository = NoteRepository::new(pool, paths.clone());

        if let Err(err) = rt.block_on(repository.recover_stuck_url_title_jobs()) {
            log::error!("failed to recover stuck url title jobs: {err}");
        }

        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let url_worker_wake = Arc::new(Notify::new());
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        spawn_url_title_worker(
            &handle,
            repository.clone(),
            Arc::clone(&url_worker_wake),
            shutdown_rx,
            event_tx,
        );

        let core = Self {
            inner: Arc::new(CoreInner {
                rt: Mutex::new(Some(rt)),
                handle,
                paths,
                repository,
                url_worker_wake,
                shutdown_tx,
            }),
        };

        Ok((core, event_rx))
    }

    pub fn paths(&self) -> &AppPaths {
        &self.inner.paths
    }

    /// Gracefully stops the background worker, closes the SQLite pool, and shuts
    /// down the Tokio runtime.
    pub fn shutdown(&self) {
        let _ = self.inner.shutdown_tx.send(true);
        let rt = self.inner.rt.lock().ok().and_then(|mut guard| guard.take());
        if let Some(rt) = rt {
            rt.block_on(self.inner.repository.pool().close());
            rt.shutdown_timeout(Duration::from_secs(1));
        }
    }

    async fn run_on_tokio<F, T>(&self, fut: F) -> CoreResult<T>
    where
        F: std::future::Future<Output = CoreResult<T>> + Send + 'static,
        T: Send + 'static,
    {
        self.inner
            .handle
            .spawn(fut)
            .await
            .map_err(|err| CoreError::Runtime(format!("core task join error: {err}")))?
    }

    pub async fn bootstrap_workspace(&self) -> CoreResult<WorkspaceBootstrap> {
        let repo = self.inner.repository.clone();
        self.run_on_tokio(async move {
            let history = repo.list_recent_notes(DEFAULT_RECENT_LIMIT).await?;
            let suggestions = repo.list_text_context_suggestion_data().await?;
            let editable_text_contexts = repo.list_editable_text_contexts().await?;

            Ok(WorkspaceBootstrap {
                history,
                known_text_contexts: suggestions.known_text_contexts,
                text_context_relationships: suggestions.text_context_relationships,
                editable_text_contexts,
            })
        })
        .await
    }

    pub async fn save_note(&self, input: SaveNoteInput) -> CoreResult<NoteDetail> {
        let repo = self.inner.repository.clone();
        let wake = Arc::clone(&self.inner.url_worker_wake);
        self.run_on_tokio(async move {
            let saved = repo.save_note(input).await?;
            wake.notify_one();
            Ok(saved)
        })
        .await
    }

    pub async fn open_note(&self, note_id: String) -> CoreResult<NoteDetail> {
        let repo = self.inner.repository.clone();
        self.run_on_tokio(async move { repo.open_note(&note_id).await })
            .await
    }

    pub async fn delete_note(&self, note_id: String) -> CoreResult<()> {
        let repo = self.inner.repository.clone();
        self.run_on_tokio(async move { repo.delete_note(&note_id).await })
            .await
    }

    pub async fn search_notes(&self, query: String) -> CoreResult<Vec<NoteSearchResult>> {
        let repo = self.inner.repository.clone();
        self.run_on_tokio(async move { repo.search_notes(&query, DEFAULT_SEARCH_LIMIT).await })
            .await
    }

    pub async fn filter_notes_by_text_contexts(
        &self,
        labels: Vec<String>,
    ) -> CoreResult<Vec<RecentNote>> {
        let repo = self.inner.repository.clone();
        self.run_on_tokio(async move {
            repo.list_notes_by_text_contexts(&labels, DEFAULT_GRAPH_FILTER_LIMIT)
                .await
        })
        .await
    }

    pub async fn list_suggestion_data(&self) -> CoreResult<TextContextSuggestionData> {
        let repo = self.inner.repository.clone();
        self.run_on_tokio(async move { repo.list_text_context_suggestion_data().await })
            .await
    }

    pub async fn list_editable_text_contexts(&self) -> CoreResult<Vec<EditableTextContext>> {
        let repo = self.inner.repository.clone();
        self.run_on_tokio(async move { repo.list_editable_text_contexts().await })
            .await
    }

    pub async fn rename_text_context(
        &self,
        text_context_id: String,
        next_label: String,
    ) -> CoreResult<()> {
        let repo = self.inner.repository.clone();
        self.run_on_tokio(async move {
            repo.rename_text_context(&text_context_id, &next_label)
                .await
        })
        .await
    }

    pub async fn export_notes_markdown_to_file(
        &self,
        note_ids: Vec<String>,
        destination: PathBuf,
    ) -> CoreResult<()> {
        let repo = self.inner.repository.clone();
        self.run_on_tokio(async move {
            let markdown = repo.export_notes_markdown(&note_ids).await?;
            tokio::fs::write(&destination, markdown).await?;
            Ok(())
        })
        .await
    }

    pub async fn refresh_failed_url_titles(&self) -> CoreResult<()> {
        let repo = self.inner.repository.clone();
        let wake = Arc::clone(&self.inner.url_worker_wake);
        self.run_on_tokio(async move {
            repo.refresh_failed_url_titles().await?;
            wake.notify_one();
            Ok(())
        })
        .await
    }

    pub async fn refresh_all_url_titles(&self) -> CoreResult<()> {
        let repo = self.inner.repository.clone();
        let wake = Arc::clone(&self.inner.url_worker_wake);
        self.run_on_tokio(async move {
            repo.refresh_all_url_titles().await?;
            wake.notify_one();
            Ok(())
        })
        .await
    }

    pub async fn lookup_url_labels(&self, urls: Vec<String>) -> CoreResult<Vec<UrlLabelLookup>> {
        let repo = self.inner.repository.clone();
        self.run_on_tokio(async move { repo.lookup_url_labels(&urls).await })
            .await
    }
}

fn spawn_url_title_worker(
    handle: &tokio::runtime::Handle,
    repository: NoteRepository,
    wake: Arc<Notify>,
    mut shutdown_rx: watch::Receiver<bool>,
    event_tx: mpsc::UnboundedSender<CoreEvent>,
) {
    handle.spawn(async move {
        loop {
            if *shutdown_rx.borrow() {
                break;
            }
            match repository.process_next_url_title_job().await {
                Ok(Some(processed)) => {
                    let _ = event_tx.send(CoreEvent::UrlTitleUpdated {
                        url: processed.url,
                        display_label: processed.display_label,
                        status: processed.status,
                    });
                    continue;
                }
                Ok(None) => {
                    tokio::select! {
                        _ = shutdown_rx.changed() => break,
                        _ = wake.notified() => {}
                        _ = tokio::time::sleep(Duration::from_secs(30)) => {}
                    }
                }
                Err(error) => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                    log::error!("url title worker failed: {error}");
                    tokio::select! {
                        _ = shutdown_rx.changed() => break,
                        _ = tokio::time::sleep(Duration::from_millis(1000)) => {}
                    }
                }
            }
        }
    });
}
