use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{Local, NaiveDate, Utc, Weekday};
use tokio::runtime::{Builder, Runtime};
use tokio::sync::{Notify, mpsc, watch};

use crate::db::repository::{NoteRepository, SaveNoteInput};
use crate::db::schema::connect;
use crate::domain::note::{
    DayCounts, DayNotes, EditableTextContext, NoteDetail, NoteSearchResult, RecentNote,
    TextContextSuggestionData, UrlLabelLookup, WorkspaceBootstrap,
};
use crate::error::{CoreError, CoreResult};
use crate::logic::calendar::{YearMonth, grid_range, today_in};
use crate::paths::AppPaths;

pub const DEFAULT_RECENT_LIMIT: i64 = 12;
pub const DEFAULT_SEARCH_LIMIT: i64 = 24;
pub const DEFAULT_GRAPH_FILTER_LIMIT: i64 = 48;
pub const DEFAULT_DAY_FILTER_LIMIT: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CoreEvent {
    UrlTitleUpdated {
        url: String,
        display_label: Option<String>,
        status: String,
    },
}

#[derive(Clone, Copy, Debug)]
pub struct CoreOptions {
    /// Whether to start the background URL title worker immediately.
    /// Cold quick-capture launches can start with `false` and call
    /// `Core::ensure_url_worker_started()` if the main window opens.
    pub start_url_worker: bool,
}

impl Default for CoreOptions {
    fn default() -> Self {
        Self {
            start_url_worker: true,
        }
    }
}

struct CoreInner {
    rt: Mutex<Option<Runtime>>,
    handle: tokio::runtime::Handle,
    paths: AppPaths,
    repository: NoteRepository,
    url_worker_wake: Arc<Notify>,
    url_worker_started: AtomicBool,
    event_tx: mpsc::UnboundedSender<CoreEvent>,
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
        Self::start_with_options(paths, CoreOptions::default())
    }

    pub fn start_with_options(
        paths: AppPaths,
        options: CoreOptions,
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

        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let url_worker_wake = Arc::new(Notify::new());
        let (shutdown_tx, _shutdown_rx) = watch::channel(false);

        let core = Self {
            inner: Arc::new(CoreInner {
                rt: Mutex::new(Some(rt)),
                handle,
                paths,
                repository,
                url_worker_wake,
                url_worker_started: AtomicBool::new(false),
                event_tx,
                shutdown_tx,
            }),
        };

        if options.start_url_worker {
            core.ensure_url_worker_started();
        }

        Ok((core, event_rx))
    }

    /// Starts the background URL title worker at most once. Safe to call from
    /// any thread; recovers stuck jobs before polling.
    pub fn ensure_url_worker_started(&self) {
        if self
            .inner
            .url_worker_started
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }

        let repo = self.inner.repository.clone();
        let wake = Arc::clone(&self.inner.url_worker_wake);
        let shutdown_rx = self.inner.shutdown_tx.subscribe();
        let event_tx = self.inner.event_tx.clone();

        self.inner.handle.spawn(async move {
            if let Err(err) = repo.recover_stuck_url_title_jobs().await {
                log::error!("failed to recover stuck url title jobs: {err}");
            }
            run_url_title_worker(repo, wake, shutdown_rx, event_tx).await;
        });
    }

    pub fn paths(&self) -> &AppPaths {
        &self.inner.paths
    }

    /// Gracefully stops the background worker, closes the SQLite pool, and shuts
    /// down the Tokio runtime.
    pub fn shutdown(&self) {
        self.inner.shutdown_tx.send_replace(true);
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

    /// Returns today's calendar date in the system's local timezone.
    pub fn today(&self) -> NaiveDate {
        today_in(&Local, Utc::now())
    }

    /// Counts notes created on each local calendar day in `[from, to]`.
    pub async fn note_counts_by_day(
        &self,
        from: NaiveDate,
        to: NaiveDate,
    ) -> CoreResult<DayCounts> {
        let repo = self.inner.repository.clone();
        self.run_on_tokio(async move { repo.count_notes_by_day(from, to, &Local).await })
            .await
    }

    /// Counts notes created on every day visible in the 6x7 calendar grid for
    /// `month` (including leading/trailing days from adjacent months).
    pub async fn note_counts_for_month(
        &self,
        month: YearMonth,
        week_start: Weekday,
    ) -> CoreResult<DayCounts> {
        let (from, to) = grid_range(month, week_start).ok_or_else(|| {
            CoreError::Invalid(format!(
                "calendar grid range out of bounds for {:04}-{:02}",
                month.year(),
                month.month()
            ))
        })?;
        self.note_counts_by_day(from, to).await
    }

    /// Lists notes created on local calendar day `date`, newest first.
    pub async fn filter_notes_by_day(&self, date: NaiveDate) -> CoreResult<DayNotes> {
        let repo = self.inner.repository.clone();
        self.run_on_tokio(async move {
            repo.list_notes_on_day(date, &Local, DEFAULT_DAY_FILTER_LIMIT)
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

async fn run_url_title_worker(
    repository: NoteRepository,
    wake: Arc<Notify>,
    mut shutdown_rx: watch::Receiver<bool>,
    event_tx: mpsc::UnboundedSender<CoreEvent>,
) {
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
}

#[cfg(test)]
mod tests {
    use chrono::Weekday;
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn core_calendar_counts_and_day_filter_round_trip() {
        let temp = TempDir::new().unwrap();
        let paths = AppPaths::from_root(temp.path());
        let (core, _events) = Core::start_with_paths(paths).unwrap();
        let handle = core.inner.handle.clone();

        let saved = handle
            .block_on(core.save_note(SaveNoteInput {
                note_id: Some("today-note".into()),
                body: "Calendar smoke test".into(),
                capture_contexts: vec![],
                request_analysis: false,
            }))
            .unwrap();

        let saved_day = crate::logic::calendar::local_date_of(&saved.created_at, &Local).unwrap();
        let month = YearMonth::of(saved_day);

        let counts = handle
            .block_on(core.note_counts_for_month(month, Weekday::Mon))
            .unwrap();
        assert_eq!(counts.get(&saved_day), Some(&1));

        let day_notes = handle
            .block_on(core.filter_notes_by_day(saved_day))
            .unwrap();
        assert_eq!(day_notes.date, saved_day);
        assert_eq!(day_notes.total, 1);
        assert_eq!(day_notes.notes.len(), 1);
        assert_eq!(day_notes.notes[0].id, saved.id);
        assert_eq!(day_notes.notes[0].created_at, saved.created_at);

        handle.block_on(core.delete_note(saved.id)).unwrap();
        let after_delete = handle
            .block_on(core.note_counts_by_day(saved_day, saved_day))
            .unwrap();
        assert!(after_delete.is_empty());

        core.shutdown();
    }
}
