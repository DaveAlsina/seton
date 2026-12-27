use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{DateTime, Days, NaiveDate, TimeZone, Utc};
use sha2::{Digest, Sha256};
use sqlx::{QueryBuilder, Sqlite, SqlitePool};
use uuid::Uuid;

use crate::domain::capture_context::{CaptureContext, CaptureContextInput, CaptureContextKind};
use crate::domain::note::{
    AnalysisStatus, DayCounts, DayNotes, EditableTextContext, HighlightedText, KnownTextContext,
    MatchedTag, NoteDetail, NoteSearchResult, RecentNote, TextContextRelationship,
    TextContextSuggestionData, UrlLabelLookup,
};
use crate::error::{CoreError, CoreResult};
use crate::logic::format::preview_text;
use crate::logic::memory::{MemoryState, NoteRelation, is_note_due_for_recall};
use crate::logic::resonance::{ResonantEcho, extract_echo_keywords};
use crate::logic::highlight::{
    HIGHLIGHT_END_STR, HIGHLIGHT_START, HIGHLIGHT_START_STR, parse_highlighted_text,
    strip_highlight_sentinels,
};
use crate::paths::AppPaths;
use crate::url_titles::fetcher::{HttpUrlTitleFetcher, UrlTitleFetchResult, UrlTitleFetcher};

const CALENDAR_COUNT_CANDIDATES_SQL: &str = "SELECT created_at
 FROM notes
 WHERE (CASE
            WHEN created_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]*'
            THEN unixepoch(UPPER(created_at))
        END) >= ?1
   AND (CASE
            WHEN created_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]*'
            THEN unixepoch(UPPER(created_at))
        END) < ?2";

const CALENDAR_DAY_CANDIDATES_SQL: &str = "SELECT id, created_at
 FROM notes
 WHERE (CASE
            WHEN created_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]*'
            THEN unixepoch(UPPER(created_at))
        END) >= ?1
   AND (CASE
            WHEN created_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]*'
            THEN unixepoch(UPPER(created_at))
        END) < ?2";

#[derive(Clone)]
pub struct NoteRepository {
    pool: SqlitePool,
    paths: AppPaths,
    url_title_fetcher: Arc<dyn UrlTitleFetcher>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaveNoteInput {
    pub note_id: Option<String>,
    pub body: String,
    pub capture_contexts: Vec<CaptureContextInput>,
    pub request_analysis: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessedUrlTitleJob {
    pub url: String,
    pub display_label: Option<String>,
    pub status: String,
}

impl NoteRepository {
    pub fn new(pool: SqlitePool, paths: AppPaths) -> Self {
        Self::new_with_url_title_fetcher(pool, paths, Arc::new(HttpUrlTitleFetcher::default()))
    }

    pub fn new_with_url_title_fetcher(
        pool: SqlitePool,
        paths: AppPaths,
        url_title_fetcher: Arc<dyn UrlTitleFetcher>,
    ) -> Self {
        Self {
            pool,
            paths,
            url_title_fetcher,
        }
    }

    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    pub fn paths(&self) -> &AppPaths {
        &self.paths
    }

    /// Recovers any URL title jobs left `in_progress` by an unclean shutdown.
    pub async fn recover_stuck_url_title_jobs(&self) -> CoreResult<u64> {
        let result = sqlx::query(
            "UPDATE url_title_jobs
             SET status = 'pending', started_at = NULL, updated_at = ?
             WHERE status = 'in_progress'",
        )
        .bind(now_timestamp())
        .execute(&self.pool)
        .await?;

        Ok(result.rows_affected())
    }

    pub async fn save_note(&self, input: SaveNoteInput) -> CoreResult<NoteDetail> {
        let body = input.body.trim();
        if body.is_empty() {
            return Err(CoreError::Invalid("note body cannot be empty".into()));
        }

        let note_id = input
            .note_id
            .clone()
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let now = now_timestamp();
        let analysis_status = if input.request_analysis {
            AnalysisStatus::Requested
        } else {
            AnalysisStatus::NotRequested
        };
        let analysis_requested_at = input.request_analysis.then(|| now.clone());
        let content_hash = compute_content_hash(body, &input.capture_contexts);

        let mut tx = self.pool.begin().await?;
        let existing_created_at: Option<String> =
            sqlx::query_scalar("SELECT created_at FROM notes WHERE id = ?")
                .bind(&note_id)
                .fetch_optional(&mut *tx)
                .await?;

        if existing_created_at.is_some() {
            sqlx::query(
                "UPDATE notes
                 SET body = ?, content_hash = ?, analysis_status = ?, analysis_requested_at = ?, updated_at = ?
                 WHERE id = ?",
            )
            .bind(body)
            .bind(&content_hash)
            .bind(analysis_status.as_str())
            .bind(analysis_requested_at.as_deref())
            .bind(&now)
            .bind(&note_id)
            .execute(&mut *tx)
            .await?;

            sqlx::query("DELETE FROM capture_contexts WHERE note_id = ?")
                .bind(&note_id)
                .execute(&mut *tx)
                .await?;
        } else {
            sqlx::query(
                "INSERT INTO notes (
                    id, body, content_hash, analysis_status, analysis_requested_at, last_opened_at, created_at, updated_at
                 ) VALUES (?, ?, ?, ?, ?, NULL, ?, ?)",
            )
            .bind(&note_id)
            .bind(body)
            .bind(&content_hash)
            .bind(analysis_status.as_str())
            .bind(analysis_requested_at.as_deref())
            .bind(&now)
            .bind(&now)
            .execute(&mut *tx)
            .await?;
        }

        let mut urls_to_enqueue = BTreeSet::new();

        for context in &input.capture_contexts {
            let persisted =
                persist_capture_context(&self.paths, &mut tx, &note_id, context).await?;

            sqlx::query(
                "INSERT INTO capture_contexts (
                    id, note_id, context_type, text_context_id, text_value, url_value, url_label, url_title_status, url_title_error, url_title_fetched_at, source_path, managed_path, quote, created_at, updated_at
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&persisted.id)
            .bind(&persisted.note_id)
            .bind(context_kind_as_str(&persisted.kind))
            .bind(persisted.text_context_id.as_deref())
            .bind(persisted.text_value.as_deref())
            .bind(persisted.url_value.as_deref())
            .bind(persisted.display_label.as_deref())
            .bind(persisted.url_title_status.as_deref())
            .bind(persisted.url_title_error.as_deref())
            .bind(persisted.url_title_fetched_at.as_deref())
            .bind(persisted.source_path.as_deref())
            .bind(persisted.managed_path.as_deref())
            .bind(persisted.quote.as_deref())
            .bind(&persisted.created_at)
            .bind(&persisted.updated_at)
            .execute(&mut *tx)
            .await?;

            if matches!(persisted.kind, CaptureContextKind::Url)
                && matches!(
                    persisted.url_title_status.as_deref(),
                    Some("pending") | Some("failed")
                )
                && let Some(url) = persisted.url_value.clone()
                && (url.starts_with("http://") || url.starts_with("https://"))
            {
                urls_to_enqueue.insert(url);
            }
        }

        for url in urls_to_enqueue {
            enqueue_url_title_job(&mut tx, &url, UrlTitleJobStatus::Pending).await?;
        }

        upsert_note_search_index(&mut tx, &note_id, body).await?;

        tx.commit().await?;

        self.get_note(&note_id)
            .await?
            .ok_or_else(|| CoreError::NotFound("saved note could not be reloaded".into()))
    }

    pub async fn get_note(&self, note_id: &str) -> CoreResult<Option<NoteDetail>> {
        let note = sqlx::query_as::<_, NoteRow>(
            "SELECT id, body, content_hash, analysis_status, analysis_requested_at, last_opened_at, created_at, updated_at
             FROM notes WHERE id = ?",
        )
        .bind(note_id)
        .fetch_optional(&self.pool)
        .await?;

        let Some(note) = note else {
            return Ok(None);
        };

        let capture_contexts = sqlx::query_as::<_, CaptureContextRow>(
            "SELECT
                capture_contexts.id,
                capture_contexts.note_id,
                capture_contexts.context_type,
                capture_contexts.text_context_id,
                COALESCE(text_contexts.label, capture_contexts.text_value) AS text_value,
                capture_contexts.url_value,
                capture_contexts.url_label,
                capture_contexts.url_title_status,
                capture_contexts.url_title_error,
                capture_contexts.url_title_fetched_at,
                capture_contexts.source_path,
                capture_contexts.managed_path,
                capture_contexts.quote,
                capture_contexts.created_at,
                capture_contexts.updated_at
             FROM capture_contexts
             LEFT JOIN text_contexts ON text_contexts.id = capture_contexts.text_context_id
             WHERE note_id = ?
             ORDER BY capture_contexts.created_at ASC, capture_contexts.id ASC",
        )
        .bind(note_id)
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(CaptureContextRow::into_domain)
        .collect::<CoreResult<Vec<_>>>()?;

        Ok(Some(NoteDetail {
            id: note.id,
            body: note.body,
            content_hash: note.content_hash,
            analysis_status: parse_analysis_status(&note.analysis_status)?,
            analysis_requested_at: note.analysis_requested_at,
            last_opened_at: note.last_opened_at,
            created_at: note.created_at,
            updated_at: note.updated_at,
            capture_contexts,
        }))
    }

    pub async fn open_note(&self, note_id: &str) -> CoreResult<NoteDetail> {
        let now = now_timestamp();

        sqlx::query("UPDATE notes SET last_opened_at = ?, updated_at = updated_at WHERE id = ?")
            .bind(&now)
            .bind(note_id)
            .execute(&self.pool)
            .await?;

        self.get_note(note_id)
            .await?
            .ok_or_else(|| CoreError::NotFound(format!("note not found: {note_id}")))
    }

    pub async fn list_recent_notes(&self, limit: i64) -> CoreResult<Vec<RecentNote>> {
        let rows = sqlx::query_as::<_, RecentNoteRow>(
            "SELECT id, body, last_opened_at, created_at, updated_at
             FROM notes
             ORDER BY COALESCE(last_opened_at, updated_at) DESC, updated_at DESC
             LIMIT ?",
        )
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;

        let note_ids: Vec<String> = rows.iter().map(|row| row.id.clone()).collect();
        let text_context_labels = self.load_note_text_context_labels(&note_ids).await?;

        Ok(rows
            .into_iter()
            .map(|row| RecentNote {
                text_context_labels: text_context_labels
                    .get(&row.id)
                    .cloned()
                    .unwrap_or_default(),
                id: row.id,
                preview: preview_text(&row.body),
                last_opened_at: row.last_opened_at,
                created_at: row.created_at,
                updated_at: row.updated_at,
            })
            .collect())
    }

    pub async fn delete_note(&self, note_id: &str) -> CoreResult<()> {
        let mut tx = self.pool.begin().await?;

        sqlx::query("DELETE FROM note_search WHERE note_id = ?")
            .bind(note_id)
            .execute(&mut *tx)
            .await?;

        sqlx::query("DELETE FROM notes WHERE id = ?")
            .bind(note_id)
            .execute(&mut *tx)
            .await?;

        tx.commit().await?;
        Ok(())
    }

    pub async fn search_notes(&self, query: &str, limit: i64) -> CoreResult<Vec<NoteSearchResult>> {
        let Some(match_query) = build_fts_match_query(query) else {
            return Ok(Vec::new());
        };

        let rows = sqlx::query_as::<_, NoteSearchRow>(
            "SELECT
                notes.id,
                notes.body,
                COALESCE(
                    NULLIF(snippet(note_search, 1, ?, ?, '...', 18), ''),
                    ''
                ) AS preview,
                notes.last_opened_at,
                notes.updated_at,
                highlight(note_search, 2, ?, ?) AS highlighted_tags
             FROM note_search
             JOIN notes ON notes.id = note_search.note_id
             WHERE note_search MATCH ?
             ORDER BY bm25(note_search), COALESCE(notes.last_opened_at, notes.updated_at) DESC, notes.id ASC
             LIMIT ?",
        )
        .bind(HIGHLIGHT_START_STR)
        .bind(HIGHLIGHT_END_STR)
        .bind(HIGHLIGHT_START_STR)
        .bind(HIGHLIGHT_END_STR)
        .bind(match_query)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;

        let note_ids: Vec<String> = rows.iter().map(|row| row.id.clone()).collect();
        let text_context_labels = self.load_note_text_context_labels(&note_ids).await?;

        Ok(rows
            .into_iter()
            .map(|row| {
                let note_id = row.id.clone();
                row.into_domain(
                    text_context_labels
                        .get(&note_id)
                        .cloned()
                        .unwrap_or_default(),
                )
            })
            .collect())
    }

    /// Retrieves up to `limit` past notes that resonate with the user's live
    /// prose and/or attached tags via FTS5 `OR` matching, excluding
    /// `exclude_note_id` (the currently edited note).
    pub async fn find_echoes(
        &self,
        body: &str,
        attached_tags: &[String],
        exclude_note_id: Option<&str>,
        limit: i64,
    ) -> CoreResult<Vec<ResonantEcho>> {
        let keywords = extract_echo_keywords(body, 6);
        let mut query_terms: Vec<String> = Vec::new();
        let mut seen = HashSet::new();

        for tag in attached_tags {
            for tok in tag
                .split(|c: char| !c.is_alphanumeric())
                .filter(|t| t.len() >= 2)
            {
                let low = tok.to_lowercase();
                if seen.insert(low.clone()) {
                    query_terms.push(low);
                }
            }
        }
        for kw in &keywords {
            if seen.insert(kw.clone()) {
                query_terms.push(kw.clone());
            }
        }

        if query_terms.is_empty() {
            return Ok(Vec::new());
        }

        let match_query = query_terms
            .iter()
            .take(10)
            .map(|t| format!("\"{}\"*", t.replace('"', "\"\"")))
            .collect::<Vec<_>>()
            .join(" OR ");

        let fetch_limit = (limit.max(1) + 2).min(12);
        let rows = sqlx::query_as::<_, (String, String, String, String)>(
            "SELECT
                notes.id,
                notes.body,
                COALESCE(NULLIF(snippet(note_search, 1, '', '', '…', 20), ''), '') AS preview,
                notes.updated_at
             FROM note_search
             JOIN notes ON notes.id = note_search.note_id
             WHERE note_search MATCH ?
             ORDER BY bm25(note_search), COALESCE(notes.last_opened_at, notes.updated_at) DESC
             LIMIT ?",
        )
        .bind(&match_query)
        .bind(fetch_limit)
        .fetch_all(&self.pool)
        .await?;

        let filtered_rows: Vec<(String, String, String, String)> = rows
            .into_iter()
            .filter(|(id, _, _, _)| exclude_note_id != Some(id.as_str()))
            .take(limit.max(0) as usize)
            .collect();

        if filtered_rows.is_empty() {
            return Ok(Vec::new());
        }

        let note_ids: Vec<String> = filtered_rows.iter().map(|(id, _, _, _)| id.clone()).collect();
        let labels_by_note = self.load_note_text_context_labels(&note_ids).await?;
        let memory_by_note = self.load_note_memories(&note_ids).await?;
        let source_by_note = self.load_note_primary_source_labels(&note_ids).await?;
        let now = Utc::now();
        let attached_lower: HashSet<String> = attached_tags
            .iter()
            .map(|t| t.trim().to_lowercase())
            .filter(|t| !t.is_empty())
            .collect();

        Ok(filtered_rows
            .into_iter()
            .map(|(id, full_body, snippet_preview, updated_at)| {
                let tags = labels_by_note.get(&id).cloned().unwrap_or_default();
                let shared_tags: Vec<String> = tags
                    .iter()
                    .filter(|t| attached_lower.contains(&t.trim().to_lowercase()))
                    .cloned()
                    .collect();

                let body_lower = full_body.to_lowercase();
                let matched_terms: Vec<String> = keywords
                    .iter()
                    .filter(|kw| body_lower.contains(kw.as_str()))
                    .take(3)
                    .cloned()
                    .collect();

                let preview = if snippet_preview.trim().is_empty() {
                    preview_text(&full_body)
                } else {
                    snippet_preview
                };
                let body_excerpt = truncate_excerpt(&full_body, 280);
                let is_due = is_note_due_for_recall(memory_by_note.get(&id), &updated_at, now);
                let source_label = source_by_note.get(&id).cloned();

                ResonantEcho {
                    id,
                    preview,
                    body_excerpt,
                    updated_at,
                    tags,
                    shared_tags,
                    matched_terms,
                    semantic_score: None,
                    relation: if is_due {
                        NoteRelation::Recall
                    } else {
                        NoteRelation::Related
                    },
                    is_due,
                    relation_note: None,
                    source_label,
                }
            })
            .collect())
    }

    /// Loads recent notes (excluding `exclude_note_id`) as fallback candidates
    /// for semantic Jev echo discovery when lexical FTS5 finds fewer than 6 hits.
    pub async fn list_recent_echo_candidates(
        &self,
        exclude_note_id: Option<&str>,
        limit: i64,
    ) -> CoreResult<Vec<ResonantEcho>> {
        let fetch_limit = (limit.max(1) + 1).min(12);
        let rows = sqlx::query_as::<_, (String, String, String)>(
            "SELECT id, body, updated_at
             FROM notes
             ORDER BY COALESCE(last_opened_at, updated_at) DESC
             LIMIT ?",
        )
        .bind(fetch_limit)
        .fetch_all(&self.pool)
        .await?;

        let filtered: Vec<(String, String, String)> = rows
            .into_iter()
            .filter(|(id, _, _)| exclude_note_id != Some(id.as_str()))
            .take(limit.max(0) as usize)
            .collect();

        if filtered.is_empty() {
            return Ok(Vec::new());
        }

        let note_ids: Vec<String> = filtered.iter().map(|(id, _, _)| id.clone()).collect();
        let labels_by_note = self.load_note_text_context_labels(&note_ids).await?;
        let memory_by_note = self.load_note_memories(&note_ids).await?;
        let source_by_note = self.load_note_primary_source_labels(&note_ids).await?;
        let now = Utc::now();

        Ok(filtered
            .into_iter()
            .map(|(id, body, updated_at)| {
                let tags = labels_by_note.get(&id).cloned().unwrap_or_default();
                let is_due = is_note_due_for_recall(memory_by_note.get(&id), &updated_at, now);
                let source_label = source_by_note.get(&id).cloned();
                ResonantEcho {
                    id,
                    preview: preview_text(&body),
                    body_excerpt: truncate_excerpt(&body, 280),
                    updated_at,
                    tags,
                    shared_tags: Vec::new(),
                    matched_terms: Vec::new(),
                    semantic_score: None,
                    relation: if is_due {
                        NoteRelation::Recall
                    } else {
                        NoteRelation::Related
                    },
                    is_due,
                    relation_note: None,
                    source_label,
                }
            })
            .collect())
    }

    pub async fn get_note_memory(&self, note_id: &str) -> CoreResult<Option<MemoryState>> {
        let row: Option<(String, f64, f64, i64, Option<String>, String)> = sqlx::query_as(
            "SELECT note_id, stability_days, difficulty, reps, last_reviewed_at, due_at
             FROM note_memory
             WHERE note_id = ?",
        )
        .bind(note_id)
        .fetch_optional(&self.pool)
        .await?;

        Ok(row.map(
            |(note_id, stability_days, difficulty, reps, last_reviewed_at, due_at)| MemoryState {
                note_id,
                stability_days,
                difficulty,
                reps,
                last_reviewed_at,
                due_at,
            },
        ))
    }

    pub async fn upsert_note_memory(&self, state: &MemoryState) -> CoreResult<()> {
        sqlx::query(
            "INSERT INTO note_memory (note_id, stability_days, difficulty, reps, last_reviewed_at, due_at)
             VALUES (?, ?, ?, ?, ?, ?)
             ON CONFLICT(note_id) DO UPDATE SET
                 stability_days = excluded.stability_days,
                 difficulty = excluded.difficulty,
                 reps = excluded.reps,
                 last_reviewed_at = excluded.last_reviewed_at,
                 due_at = excluded.due_at",
        )
        .bind(&state.note_id)
        .bind(state.stability_days)
        .bind(state.difficulty)
        .bind(state.reps)
        .bind(&state.last_reviewed_at)
        .bind(&state.due_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn record_note_link(
        &self,
        synthesis_note_id: &str,
        source_a_id: Option<&str>,
        source_b_id: &str,
        relation: NoteRelation,
    ) -> CoreResult<()> {
        sqlx::query(
            "INSERT INTO note_links (id, synthesis_note_id, source_a_id, source_b_id, relation, created_at)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(synthesis_note_id)
        .bind(source_a_id)
        .bind(source_b_id)
        .bind(relation.as_link_str())
        .bind(now_timestamp())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn load_note_memories(
        &self,
        note_ids: &[String],
    ) -> CoreResult<HashMap<String, MemoryState>> {
        if note_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let mut qb: QueryBuilder<'_, Sqlite> = QueryBuilder::new(
            "SELECT note_id, stability_days, difficulty, reps, last_reviewed_at, due_at
             FROM note_memory WHERE note_id IN (",
        );
        let mut sep = qb.separated(", ");
        for id in note_ids {
            sep.push_bind(id);
        }
        sep.push_unseparated(")");

        let rows: Vec<(String, f64, f64, i64, Option<String>, String)> =
            qb.build_query_as().fetch_all(&self.pool).await?;

        Ok(rows
            .into_iter()
            .map(
                |(note_id, stability_days, difficulty, reps, last_reviewed_at, due_at)| {
                    (
                        note_id.clone(),
                        MemoryState {
                            note_id,
                            stability_days,
                            difficulty,
                            reps,
                            last_reviewed_at,
                            due_at,
                        },
                    )
                },
            )
            .collect())
    }

    async fn load_note_primary_source_labels(
        &self,
        note_ids: &[String],
    ) -> CoreResult<HashMap<String, String>> {
        if note_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let mut qb: QueryBuilder<'_, Sqlite> = QueryBuilder::new(
            "SELECT note_id, COALESCE(NULLIF(url_label, ''), url_value)
             FROM capture_contexts
             WHERE context_type = 'url' AND note_id IN (",
        );
        let mut sep = qb.separated(", ");
        for id in note_ids {
            sep.push_bind(id);
        }
        sep.push_unseparated(") ORDER BY created_at ASC");

        let rows: Vec<(String, Option<String>)> =
            qb.build_query_as().fetch_all(&self.pool).await?;

        let mut map = HashMap::new();
        for (note_id, label) in rows {
            if let Some(l) = label
                && !l.trim().is_empty()
            {
                map.entry(note_id).or_insert(l);
            }
        }
        Ok(map)
    }

    pub async fn list_notes_by_text_contexts(
        &self,
        labels: &[String],
        limit: i64,
    ) -> CoreResult<Vec<RecentNote>> {
        let normalized_labels: Vec<String> = labels
            .iter()
            .filter_map(|label| normalized_text_label(Some(label)).map(|(_, norm)| norm))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();

        if normalized_labels.is_empty() {
            return Ok(Vec::new());
        }

        let mut query = QueryBuilder::<Sqlite>::new(
            "SELECT
                notes.id,
                notes.body,
                notes.last_opened_at,
                notes.created_at,
                notes.updated_at
             FROM notes
             JOIN capture_contexts ON capture_contexts.note_id = notes.id
             LEFT JOIN text_contexts ON text_contexts.id = capture_contexts.text_context_id
             WHERE capture_contexts.context_type = 'text'
               AND COALESCE(text_contexts.normalized_label, LOWER(TRIM(capture_contexts.text_value))) IN (",
        );

        {
            let mut separated = query.separated(", ");
            for label in &normalized_labels {
                separated.push_bind(label);
            }
        }

        query.push(
            ")
             GROUP BY notes.id, notes.body, notes.last_opened_at, notes.created_at, notes.updated_at
             HAVING COUNT(DISTINCT COALESCE(text_contexts.normalized_label, LOWER(TRIM(capture_contexts.text_value)))) = ",
        );
        query.push_bind(normalized_labels.len() as i64);
        query.push(
            " ORDER BY COALESCE(notes.last_opened_at, notes.updated_at) DESC, notes.updated_at DESC
              LIMIT ",
        );
        query.push_bind(limit);

        let rows = query
            .build_query_as::<RecentNoteRow>()
            .fetch_all(&self.pool)
            .await?;

        let note_ids: Vec<String> = rows.iter().map(|row| row.id.clone()).collect();
        let text_context_labels = self.load_note_text_context_labels(&note_ids).await?;

        Ok(rows
            .into_iter()
            .map(|row| RecentNote {
                text_context_labels: text_context_labels
                    .get(&row.id)
                    .cloned()
                    .unwrap_or_default(),
                id: row.id,
                preview: preview_text(&row.body),
                last_opened_at: row.last_opened_at,
                created_at: row.created_at,
                updated_at: row.updated_at,
            })
            .collect())
    }

    /// Counts notes created on each local calendar day within the inclusive
    /// range `[from, to]` in `tz`.
    pub async fn count_notes_by_day<Tz: TimeZone>(
        &self,
        from: NaiveDate,
        to: NaiveDate,
        tz: &Tz,
    ) -> CoreResult<DayCounts> {
        let (start_epoch, end_epoch) = padded_utc_epoch_bounds(from, to)?;

        let rows: Vec<(String,)> = sqlx::query_as(CALENDAR_COUNT_CANDIDATES_SQL)
            .bind(start_epoch)
            .bind(end_epoch)
            .fetch_all(&self.pool)
            .await?;

        let mut counts = DayCounts::new();
        for (created_at,) in rows {
            match DateTime::parse_from_rfc3339(&created_at) {
                Ok(dt) => {
                    let local_day = dt.with_timezone(tz).date_naive();
                    if local_day >= from && local_day <= to {
                        *counts.entry(local_day).or_insert(0) += 1;
                    }
                }
                Err(err) => {
                    log::debug!("skipping note with malformed created_at {created_at:?}: {err}");
                }
            }
        }

        Ok(counts)
    }

    /// Lists notes created on `date` in `tz`, ordered newest-first
    /// (`created_at DESC, id DESC`), capped at `limit` while reporting the
    /// exact `total` count for that day.
    pub async fn list_notes_on_day<Tz: TimeZone>(
        &self,
        date: NaiveDate,
        tz: &Tz,
        limit: usize,
    ) -> CoreResult<DayNotes> {
        let (start_epoch, end_epoch) = padded_utc_epoch_bounds(date, date)?;
        let mut tx = self.pool.begin().await?;

        let candidates: Vec<(String, String)> = sqlx::query_as(CALENDAR_DAY_CANDIDATES_SQL)
            .bind(start_epoch)
            .bind(end_epoch)
            .fetch_all(&mut *tx)
            .await?;

        let mut matching: Vec<(DateTime<Utc>, String)> = Vec::new();
        for (id, created_at) in candidates {
            match DateTime::parse_from_rfc3339(&created_at) {
                Ok(dt) => {
                    if dt.with_timezone(tz).date_naive() == date {
                        matching.push((dt.with_timezone(&Utc), id));
                    }
                }
                Err(err) => {
                    log::debug!(
                        "skipping note {id} with malformed created_at {created_at:?}: {err}"
                    );
                }
            }
        }

        // Exact subsecond ordering within the day, tie-broken deterministically by id.
        matching.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));

        let total = u32::try_from(matching.len()).unwrap_or(u32::MAX);
        let selected_ids: Vec<String> =
            matching.into_iter().take(limit).map(|(_, id)| id).collect();

        if selected_ids.is_empty() {
            return Ok(DayNotes {
                date,
                notes: Vec::new(),
                total,
            });
        }

        let mut hydrated: HashMap<String, RecentNoteRow> =
            HashMap::with_capacity(selected_ids.len());
        let mut text_context_labels: HashMap<String, Vec<String>> =
            HashMap::with_capacity(selected_ids.len());

        // Chunk IN-clauses so even very large custom limits stay well below SQLite's bind cap.
        for chunk in selected_ids.chunks(500) {
            let mut query = QueryBuilder::<Sqlite>::new(
                "SELECT id, body, last_opened_at, created_at, updated_at
                 FROM notes
                 WHERE id IN (",
            );
            {
                let mut separated = query.separated(", ");
                for id in chunk {
                    separated.push_bind(id);
                }
            }
            query.push(")");

            let rows = query
                .build_query_as::<RecentNoteRow>()
                .fetch_all(&mut *tx)
                .await?;
            for row in rows {
                hydrated.insert(row.id.clone(), row);
            }

            let chunk_labels = Self::load_note_text_context_labels_with(&mut *tx, chunk).await?;
            text_context_labels.extend(chunk_labels);
        }

        let notes = selected_ids
            .into_iter()
            .filter_map(|id| {
                let row = hydrated.remove(&id)?;
                Some(RecentNote {
                    text_context_labels: text_context_labels.remove(&id).unwrap_or_default(),
                    id: row.id,
                    preview: preview_text(&row.body),
                    last_opened_at: row.last_opened_at,
                    created_at: row.created_at,
                    updated_at: row.updated_at,
                })
            })
            .collect();

        Ok(DayNotes { date, notes, total })
    }

    async fn load_note_text_context_labels(
        &self,
        note_ids: &[String],
    ) -> CoreResult<HashMap<String, Vec<String>>> {
        Self::load_note_text_context_labels_with(&self.pool, note_ids).await
    }

    async fn load_note_text_context_labels_with<'e, E>(
        executor: E,
        note_ids: &[String],
    ) -> CoreResult<HashMap<String, Vec<String>>>
    where
        E: sqlx::Executor<'e, Database = Sqlite>,
    {
        if note_ids.is_empty() {
            return Ok(HashMap::new());
        }

        let mut query = QueryBuilder::<Sqlite>::new(
            "SELECT
                capture_contexts.note_id,
                COALESCE(text_contexts.label, capture_contexts.text_value) AS text_value
             FROM capture_contexts
             LEFT JOIN text_contexts ON text_contexts.id = capture_contexts.text_context_id
             WHERE capture_contexts.context_type = 'text'
               AND capture_contexts.note_id IN (",
        );

        {
            let mut separated = query.separated(", ");
            for note_id in note_ids {
                separated.push_bind(note_id);
            }
        }

        query.push(")");

        let rows = query
            .build_query_as::<TextContextRow>()
            .fetch_all(executor)
            .await?;

        let mut grouped = HashMap::<String, Vec<String>>::new();
        let mut seen = HashMap::<String, HashSet<String>>::new();

        for row in rows {
            let Some((label, normalized_label)) = normalized_text_label(row.text_value.as_deref())
            else {
                continue;
            };

            if seen
                .entry(row.note_id.clone())
                .or_default()
                .insert(normalized_label)
            {
                grouped.entry(row.note_id).or_default().push(label);
            }
        }

        Ok(grouped)
    }

    pub async fn list_text_context_suggestion_data(&self) -> CoreResult<TextContextSuggestionData> {
        let rows = self.load_text_context_rows().await?;
        let mut contexts: BTreeMap<String, KnownTextContextSummary> = BTreeMap::new();
        let mut note_contexts: HashMap<String, BTreeSet<String>> = HashMap::new();

        for row in rows {
            let Some((label, normalized_label)) = normalized_text_label(row.text_value.as_deref())
            else {
                continue;
            };

            contexts
                .entry(normalized_label.clone())
                .and_modify(|entry| {
                    entry.use_count += 1;
                })
                .or_insert_with(|| KnownTextContextSummary {
                    label,
                    normalized_label: normalized_label.clone(),
                    use_count: 1,
                });

            note_contexts
                .entry(row.note_id)
                .or_default()
                .insert(normalized_label);
        }

        let mut known_text_contexts: Vec<KnownTextContext> = contexts
            .values()
            .map(|summary| KnownTextContext {
                label: summary.label.clone(),
                normalized_label: summary.normalized_label.clone(),
                use_count: summary.use_count,
            })
            .collect();

        known_text_contexts.sort_by(|left, right| {
            right
                .use_count
                .cmp(&left.use_count)
                .then_with(|| left.normalized_label.cmp(&right.normalized_label))
        });

        let mut pair_counts: BTreeMap<(String, String), i64> = BTreeMap::new();

        for normalized_labels in note_contexts.into_values() {
            let labels: Vec<String> = normalized_labels.into_iter().collect();
            for left_index in 0..labels.len() {
                for right_index in (left_index + 1)..labels.len() {
                    let left = labels[left_index].clone();
                    let right = labels[right_index].clone();
                    *pair_counts.entry((left, right)).or_insert(0) += 1;
                }
            }
        }

        let mut text_context_relationships: Vec<TextContextRelationship> = pair_counts
            .into_iter()
            .map(
                |((left_normalized, right_normalized), use_count)| TextContextRelationship {
                    left: contexts
                        .get(&left_normalized)
                        .map(|summary| summary.label.clone())
                        .unwrap_or(left_normalized),
                    right: contexts
                        .get(&right_normalized)
                        .map(|summary| summary.label.clone())
                        .unwrap_or(right_normalized),
                    use_count,
                },
            )
            .collect();

        text_context_relationships.sort_by(|left, right| {
            right
                .use_count
                .cmp(&left.use_count)
                .then_with(|| left.left.cmp(&right.left))
                .then_with(|| left.right.cmp(&right.right))
        });

        Ok(TextContextSuggestionData {
            known_text_contexts,
            text_context_relationships,
        })
    }

    pub async fn list_editable_text_contexts(&self) -> CoreResult<Vec<EditableTextContext>> {
        let rows = sqlx::query_as::<_, EditableTextContextRow>(
            "SELECT
                text_contexts.id,
                text_contexts.label,
                text_contexts.normalized_label,
                COUNT(capture_contexts.id) AS use_count
             FROM text_contexts
             LEFT JOIN capture_contexts ON capture_contexts.text_context_id = text_contexts.id
             GROUP BY text_contexts.id, text_contexts.label, text_contexts.normalized_label
             ORDER BY COUNT(capture_contexts.id) DESC, text_contexts.normalized_label ASC",
        )
        .fetch_all(&self.pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(|row| EditableTextContext {
                id: row.id,
                label: row.label,
                normalized_label: row.normalized_label,
                use_count: row.use_count,
            })
            .collect())
    }

    pub async fn rename_text_context(
        &self,
        text_context_id: &str,
        next_label: &str,
    ) -> CoreResult<()> {
        let trimmed = next_label.trim();
        if trimmed.is_empty() {
            return Err(CoreError::Invalid(
                "text context label cannot be empty".into(),
            ));
        }

        let normalized_label = trimmed.to_lowercase();
        let mut tx = self.pool.begin().await?;

        let existing_duplicate: Option<String> = sqlx::query_scalar(
            "SELECT id FROM text_contexts WHERE normalized_label = ? AND id != ?",
        )
        .bind(&normalized_label)
        .bind(text_context_id)
        .fetch_optional(&mut *tx)
        .await?;

        if existing_duplicate.is_some() {
            return Err(CoreError::Invalid(
                "a text context with that label already exists".into(),
            ));
        }

        let updated_rows = sqlx::query(
            "UPDATE text_contexts
             SET label = ?, normalized_label = ?, updated_at = ?
             WHERE id = ?",
        )
        .bind(trimmed)
        .bind(&normalized_label)
        .bind(now_timestamp())
        .bind(text_context_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();

        if updated_rows == 0 {
            return Err(CoreError::NotFound("text context not found".into()));
        }

        let affected_notes: Vec<(String, String)> = sqlx::query_as(
            "SELECT notes.id, notes.body
             FROM notes
             JOIN capture_contexts ON capture_contexts.note_id = notes.id
             WHERE capture_contexts.text_context_id = ?
             GROUP BY notes.id, notes.body",
        )
        .bind(text_context_id)
        .fetch_all(&mut *tx)
        .await?;

        for (note_id, body) in affected_notes {
            upsert_note_search_index(&mut tx, &note_id, &body).await?;
        }

        tx.commit().await?;
        Ok(())
    }

    /// Renames a tag, or merges it cleanly into an existing tag if `next_label`
    /// already exists (deduplicating per note and updating FTS5).
    /// Returns `true` when merged into an existing tag, `false` on plain rename.
    pub async fn rename_or_merge_text_context(
        &self,
        text_context_id: &str,
        next_label: &str,
    ) -> CoreResult<bool> {
        let trimmed = next_label.trim();
        if trimmed.is_empty() {
            return Err(CoreError::Invalid(
                "text context label cannot be empty".into(),
            ));
        }
        let normalized_label = trimmed.to_lowercase();
        let mut tx = self.pool.begin().await?;

        let existing_target: Option<(String, String)> = sqlx::query_as(
            "SELECT id, label FROM text_contexts WHERE normalized_label = ? AND id != ?",
        )
        .bind(&normalized_label)
        .bind(text_context_id)
        .fetch_optional(&mut *tx)
        .await?;

        if let Some((target_id, target_label)) = existing_target {
            let affected_notes: Vec<(String, String)> = sqlx::query_as(
                "SELECT DISTINCT notes.id, notes.body
                 FROM notes
                 JOIN capture_contexts ON capture_contexts.note_id = notes.id
                 WHERE capture_contexts.text_context_id = ?",
            )
            .bind(text_context_id)
            .fetch_all(&mut *tx)
            .await?;

            // Remove source link on notes that already have the target tag.
            sqlx::query(
                "DELETE FROM capture_contexts
                 WHERE text_context_id = ?
                   AND note_id IN (
                       SELECT note_id FROM capture_contexts WHERE text_context_id = ?
                   )",
            )
            .bind(text_context_id)
            .bind(&target_id)
            .execute(&mut *tx)
            .await?;

            // Move remaining references to the target tag.
            sqlx::query(
                "UPDATE capture_contexts
                 SET text_context_id = ?, text_value = ?, updated_at = ?
                 WHERE text_context_id = ?",
            )
            .bind(&target_id)
            .bind(&target_label)
            .bind(now_timestamp())
            .bind(text_context_id)
            .execute(&mut *tx)
            .await?;

            sqlx::query("DELETE FROM text_contexts WHERE id = ?")
                .bind(text_context_id)
                .execute(&mut *tx)
                .await?;

            for (note_id, body) in affected_notes {
                upsert_note_search_index(&mut tx, &note_id, &body).await?;
            }

            tx.commit().await?;
            return Ok(true);
        }

        drop(tx);
        self.rename_text_context(text_context_id, trimmed).await?;
        Ok(false)
    }

    /// Permanently deletes a tag and detaches it from all notes.
    pub async fn delete_text_context(&self, text_context_id: &str) -> CoreResult<()> {
        let mut tx = self.pool.begin().await?;

        let affected_notes: Vec<(String, String)> = sqlx::query_as(
            "SELECT DISTINCT notes.id, notes.body
             FROM notes
             JOIN capture_contexts ON capture_contexts.note_id = notes.id
             WHERE capture_contexts.text_context_id = ?",
        )
        .bind(text_context_id)
        .fetch_all(&mut *tx)
        .await?;

        sqlx::query("DELETE FROM capture_contexts WHERE text_context_id = ?")
            .bind(text_context_id)
            .execute(&mut *tx)
            .await?;

        sqlx::query("DELETE FROM text_contexts WHERE id = ?")
            .bind(text_context_id)
            .execute(&mut *tx)
            .await?;

        for (note_id, body) in affected_notes {
            upsert_note_search_index(&mut tx, &note_id, &body).await?;
        }

        tx.commit().await?;
        Ok(())
    }

    pub async fn refresh_failed_url_titles(&self) -> CoreResult<()> {
        self.enqueue_url_title_refresh(UrlTitleRefreshScope::Failed)
            .await
    }

    pub async fn refresh_all_url_titles(&self) -> CoreResult<()> {
        self.enqueue_url_title_refresh(UrlTitleRefreshScope::All)
            .await
    }

    /// Picks and processes the oldest pending URL title job.
    /// Returns `Ok(Some(ProcessedUrlTitleJob))` when a job was processed, or `Ok(None)` when idle.
    pub async fn process_next_url_title_job(&self) -> CoreResult<Option<ProcessedUrlTitleJob>> {
        let mut tx = self.pool.begin().await?;
        let job_url: Option<String> = sqlx::query_scalar(
            "SELECT url
             FROM url_title_jobs
             WHERE status = 'pending'
             ORDER BY scheduled_at ASC, url ASC
             LIMIT 1",
        )
        .fetch_optional(&mut *tx)
        .await?;

        let Some(url) = job_url else {
            tx.rollback().await?;
            return Ok(None);
        };

        let now = now_timestamp();
        sqlx::query(
            "UPDATE url_title_jobs
             SET status = ?,
                 started_at = ?,
                 attempt_count = attempt_count + 1,
                 updated_at = ?
             WHERE url = ?",
        )
        .bind(UrlTitleJobStatus::InProgress.as_str())
        .bind(&now)
        .bind(&now)
        .bind(&url)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        let metadata = fetch_url_metadata(&*self.url_title_fetcher, &url).await;
        let mut tx = self.pool.begin().await?;
        apply_url_metadata_to_existing_contexts(&mut tx, &url, &metadata).await?;
        let job_status = if metadata.status == UrlTitleStatus::Failed {
            UrlTitleJobStatus::Failed
        } else {
            UrlTitleJobStatus::Completed
        };
        finalize_url_title_job(&mut tx, &url, job_status, metadata.error.as_deref()).await?;

        let affected_notes: Vec<(String, String)> = sqlx::query_as(
            "SELECT notes.id, notes.body
             FROM notes
             JOIN capture_contexts ON capture_contexts.note_id = notes.id
             WHERE capture_contexts.context_type = 'url'
               AND capture_contexts.url_value = ?
             GROUP BY notes.id, notes.body",
        )
        .bind(&url)
        .fetch_all(&mut *tx)
        .await?;

        for (note_id, body) in affected_notes {
            upsert_note_search_index(&mut tx, &note_id, &body).await?;
        }

        tx.commit().await?;

        Ok(Some(ProcessedUrlTitleJob {
            url,
            display_label: metadata.display_label,
            status: metadata.status.as_str().to_string(),
        }))
    }

    pub async fn lookup_url_labels(&self, urls: &[String]) -> CoreResult<Vec<UrlLabelLookup>> {
        let mut results = Vec::new();

        for url in urls {
            let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
                "SELECT url_label, url_title_status
                 FROM capture_contexts
                 WHERE context_type = 'url'
                   AND url_value = ?
                 ORDER BY COALESCE(url_title_fetched_at, updated_at) DESC, id DESC
                 LIMIT 1",
            )
            .bind(url)
            .fetch_optional(&self.pool)
            .await?;

            if let Some((display_label, status)) = row {
                results.push(UrlLabelLookup {
                    url: url.clone(),
                    display_label,
                    status: status.unwrap_or_else(|| "pending".into()),
                });
            }
        }

        Ok(results)
    }

    pub async fn export_notes_markdown(&self, note_ids: &[String]) -> CoreResult<String> {
        if note_ids.is_empty() {
            return Err(CoreError::Invalid(
                "at least one note must be selected".into(),
            ));
        }

        let mut query = QueryBuilder::<Sqlite>::new("SELECT id, body FROM notes WHERE id IN (");
        let mut separated = query.separated(", ");

        for note_id in note_ids {
            separated.push_bind(note_id);
        }

        separated.push_unseparated(") ORDER BY created_at ASC, id ASC");

        let rows: Vec<ExportNoteRow> = query.build_query_as().fetch_all(&self.pool).await?;

        let mut rendered_notes = Vec::with_capacity(rows.len());

        for row in rows {
            let capture_contexts = sqlx::query_as::<_, CaptureContextRow>(
                "SELECT
                    capture_contexts.id,
                    capture_contexts.note_id,
                    capture_contexts.context_type,
                    capture_contexts.text_context_id,
                    COALESCE(text_contexts.label, capture_contexts.text_value) AS text_value,
                    capture_contexts.url_value,
                    capture_contexts.url_label,
                    capture_contexts.url_title_status,
                    capture_contexts.url_title_error,
                    capture_contexts.url_title_fetched_at,
                    capture_contexts.source_path,
                    capture_contexts.managed_path,
                    capture_contexts.quote,
                    capture_contexts.created_at,
                    capture_contexts.updated_at
                 FROM capture_contexts
                 LEFT JOIN text_contexts ON text_contexts.id = capture_contexts.text_context_id
                 WHERE note_id = ?
                 ORDER BY capture_contexts.created_at ASC, capture_contexts.id ASC",
            )
            .bind(&row.id)
            .fetch_all(&self.pool)
            .await?;

            rendered_notes.push(render_export_note(row.body, capture_contexts));
        }

        Ok(rendered_notes.join("\n\n---\n\n"))
    }

    async fn load_text_context_rows(&self) -> CoreResult<Vec<TextContextRow>> {
        Ok(sqlx::query_as::<_, TextContextRow>(
            "SELECT
                capture_contexts.note_id,
                COALESCE(text_contexts.label, capture_contexts.text_value) AS text_value
             FROM capture_contexts
             LEFT JOIN text_contexts ON text_contexts.id = capture_contexts.text_context_id
             WHERE context_type = 'text'
             ORDER BY capture_contexts.created_at ASC, capture_contexts.id ASC",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    async fn enqueue_url_title_refresh(&self, scope: UrlTitleRefreshScope) -> CoreResult<()> {
        let mut tx = self.pool.begin().await?;
        let rows: Vec<(String,)> = sqlx::query_as(match scope {
            UrlTitleRefreshScope::Failed => {
                "SELECT DISTINCT url_value
                 FROM capture_contexts
                 WHERE context_type = 'url'
                   AND url_value IS NOT NULL
                   AND COALESCE(url_title_status, '') = 'failed'"
            }
            UrlTitleRefreshScope::All => {
                "SELECT DISTINCT url_value
                 FROM capture_contexts
                 WHERE context_type = 'url'
                   AND url_value IS NOT NULL"
            }
        })
        .fetch_all(&mut *tx)
        .await?;

        for (url,) in rows {
            enqueue_url_title_job(&mut tx, &url, UrlTitleJobStatus::Pending).await?;
            sqlx::query(
                "UPDATE capture_contexts
                 SET url_title_status = 'pending',
                     url_title_error = NULL,
                     updated_at = ?
                 WHERE context_type = 'url' AND url_value = ?",
            )
            .bind(now_timestamp())
            .bind(&url)
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum UrlTitleRefreshScope {
    Failed,
    All,
}

#[derive(sqlx::FromRow)]
struct NoteRow {
    id: String,
    body: String,
    content_hash: String,
    analysis_status: String,
    analysis_requested_at: Option<String>,
    last_opened_at: Option<String>,
    created_at: String,
    updated_at: String,
}

#[derive(sqlx::FromRow)]
struct CaptureContextRow {
    id: String,
    note_id: String,
    context_type: String,
    text_context_id: Option<String>,
    text_value: Option<String>,
    url_value: Option<String>,
    url_label: Option<String>,
    url_title_status: Option<String>,
    url_title_error: Option<String>,
    url_title_fetched_at: Option<String>,
    source_path: Option<String>,
    managed_path: Option<String>,
    quote: Option<String>,
    created_at: String,
    updated_at: String,
}

impl CaptureContextRow {
    fn into_domain(self) -> CoreResult<CaptureContext> {
        Ok(CaptureContext {
            id: self.id,
            note_id: self.note_id,
            kind: parse_context_kind(&self.context_type)?,
            text_context_id: self.text_context_id,
            text_value: self.text_value,
            url_value: self.url_value,
            display_label: self.url_label,
            url_title_status: self.url_title_status,
            url_title_error: self.url_title_error,
            url_title_fetched_at: self.url_title_fetched_at,
            source_path: self.source_path,
            managed_path: self.managed_path,
            quote: self.quote,
            created_at: self.created_at,
            updated_at: self.updated_at,
        })
    }
}

#[derive(sqlx::FromRow)]
struct RecentNoteRow {
    id: String,
    body: String,
    last_opened_at: Option<String>,
    created_at: String,
    updated_at: String,
}

/// Computes a half-open UTC epoch window `[start, end)` padded by ±1 UTC day
/// around `[from, to]`. Because every real timezone offset is strictly within
/// ±24 hours, every instant that maps to a local date in `[from, to]` falls
/// inside this window without needing to resolve local midnight across DST.
fn padded_utc_epoch_bounds(from: NaiveDate, to: NaiveDate) -> CoreResult<(i64, i64)> {
    if from > to {
        return Err(CoreError::Invalid(format!(
            "calendar date range is inverted: {from} > {to}"
        )));
    }

    let padded_start = from
        .checked_sub_days(Days::new(1))
        .ok_or_else(|| CoreError::Invalid(format!("calendar start date out of bounds: {from}")))?;
    let padded_end_exclusive = to
        .checked_add_days(Days::new(2))
        .ok_or_else(|| CoreError::Invalid(format!("calendar end date out of bounds: {to}")))?;

    let start_epoch = padded_start
        .and_hms_opt(0, 0, 0)
        .expect("00:00:00 is always valid")
        .and_utc()
        .timestamp();
    let end_epoch = padded_end_exclusive
        .and_hms_opt(0, 0, 0)
        .expect("00:00:00 is always valid")
        .and_utc()
        .timestamp();

    Ok((start_epoch, end_epoch))
}

#[derive(sqlx::FromRow)]
struct ExportNoteRow {
    id: String,
    body: String,
}

#[derive(sqlx::FromRow)]
struct TextContextRow {
    note_id: String,
    text_value: Option<String>,
}

#[derive(sqlx::FromRow)]
struct EditableTextContextRow {
    id: String,
    label: String,
    normalized_label: String,
    use_count: i64,
}

struct KnownTextContextSummary {
    label: String,
    normalized_label: String,
    use_count: i64,
}

#[derive(sqlx::FromRow)]
struct NoteSearchRow {
    id: String,
    body: String,
    preview: String,
    last_opened_at: Option<String>,
    updated_at: String,
    highlighted_tags: String,
}

impl NoteSearchRow {
    fn into_domain(self, text_context_labels: Vec<String>) -> NoteSearchResult {
        let preview = if self.preview.trim().is_empty() {
            HighlightedText::plain(preview_text(&self.body))
        } else {
            parse_highlighted_text(&self.preview)
        };

        NoteSearchResult {
            id: self.id,
            preview,
            last_opened_at: self.last_opened_at,
            updated_at: self.updated_at,
            matched_tags: parse_highlighted_tags(&self.highlighted_tags),
            text_context_labels,
        }
    }
}

fn render_export_note(body: String, capture_contexts: Vec<CaptureContextRow>) -> String {
    if capture_contexts.is_empty() {
        return body;
    }

    let context_lines = capture_contexts
        .into_iter()
        .map(export_context_label)
        .collect::<Vec<_>>()
        .join("\n");

    format!("Context:\n{context_lines}\n\n{body}")
}

fn export_context_label(context: CaptureContextRow) -> String {
    match context.context_type.as_str() {
        "text" => format!("- {}", context.text_value.unwrap_or_default()),
        "url" => match context.quote {
            Some(quote) => format!(
                "- [{}]({})\n  > {quote}",
                context.url_label.as_deref().unwrap_or("source"),
                context.url_value.unwrap_or_default()
            ),
            None => format!(
                "- {}",
                context
                    .url_label
                    .unwrap_or_else(|| context.url_value.unwrap_or_default())
            ),
        },
        "image" => format!(
            "- image: {}",
            context
                .managed_path
                .or(context.source_path)
                .and_then(|path| Path::new(&path)
                    .file_name()
                    .and_then(OsStr::to_str)
                    .map(str::to_string))
                .unwrap_or_else(|| "image".to_string())
        ),
        _ => "- context".to_string(),
    }
}

fn normalized_text_label(value: Option<&str>) -> Option<(String, String)> {
    let trimmed = value?.trim();
    if trimmed.is_empty() {
        return None;
    }

    Some((trimmed.to_string(), trimmed.to_lowercase()))
}

async fn upsert_note_search_index(
    connection: &mut sqlx::SqliteConnection,
    note_id: &str,
    body: &str,
) -> CoreResult<()> {
    let tags = strip_highlight_sentinels(&searchable_tag_text(connection, note_id).await?);
    let clean_body = strip_highlight_sentinels(body);

    sqlx::query("DELETE FROM note_search WHERE note_id = ?")
        .bind(note_id)
        .execute(&mut *connection)
        .await?;

    sqlx::query("INSERT INTO note_search (note_id, body, tags) VALUES (?, ?, ?)")
        .bind(note_id)
        .bind(&clean_body)
        .bind(&tags)
        .execute(&mut *connection)
        .await?;

    Ok(())
}

async fn searchable_tag_text(
    connection: &mut sqlx::SqliteConnection,
    note_id: &str,
) -> CoreResult<String> {
    let rows: Vec<(String,)> = sqlx::query_as(
        "SELECT
            CASE
                WHEN capture_contexts.context_type = 'text' THEN trim(COALESCE(text_contexts.label, capture_contexts.text_value, ''))
                WHEN capture_contexts.context_type = 'url' THEN trim(COALESCE(capture_contexts.url_label, capture_contexts.url_value, '') || COALESCE(' ||| ❝ ' || REPLACE(capture_contexts.quote, '|||', '|'), ''))
                ELSE ''
            END AS value
         FROM capture_contexts
         LEFT JOIN text_contexts ON text_contexts.id = capture_contexts.text_context_id
         WHERE capture_contexts.note_id = ?
           AND capture_contexts.context_type IN ('text', 'url')
         ORDER BY capture_contexts.created_at ASC, capture_contexts.id ASC",
    )
    .bind(note_id)
    .fetch_all(&mut *connection)
    .await?;

    Ok(rows
        .into_iter()
        .map(|(value,)| value)
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>()
        .join(" ||| "))
}

fn truncate_excerpt(body: &str, max_chars: usize) -> String {
    let trimmed = body.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let prefix: String = trimmed.chars().take(max_chars).collect();
    format!("{}…", prefix.trim_end())
}

fn build_fts_match_query(query: &str) -> Option<String> {
    let tokens: Vec<String> = query
        .split(|character: char| !character.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .map(|token| format!("\"{}\"*", token.replace('"', "\"\"")))
        .collect();

    if tokens.is_empty() {
        None
    } else {
        Some(tokens.join(" "))
    }
}

fn parse_highlighted_tags(value: &str) -> Vec<MatchedTag> {
    value
        .split(" ||| ")
        .filter_map(|tag| {
            let trimmed = tag.trim();
            // Quoted passages (❝) are searchable but far too long for a chip.
            if trimmed.starts_with('❝') || !trimmed.contains(HIGHLIGHT_START) {
                return None;
            }

            Some(MatchedTag {
                text: parse_highlighted_text(trimmed),
            })
        })
        .collect()
}

async fn persist_capture_context(
    paths: &AppPaths,
    connection: &mut sqlx::SqliteConnection,
    note_id: &str,
    input: &CaptureContextInput,
) -> CoreResult<CaptureContext> {
    let now = now_timestamp();
    let id = Uuid::new_v4().to_string();

    let context = match input {
        CaptureContextInput::Text { text } => CaptureContext {
            id,
            note_id: note_id.to_string(),
            kind: CaptureContextKind::Text,
            text_context_id: Some(find_or_create_text_context(connection, text.trim()).await?),
            text_value: None,
            url_value: None,
            display_label: None,
            url_title_status: None,
            url_title_error: None,
            url_title_fetched_at: None,
            source_path: None,
            managed_path: None,
            quote: None,
            created_at: now.clone(),
            updated_at: now,
        },
        CaptureContextInput::Url {
            url,
            display_label,
            quote,
        } => {
            let trimmed_url = url.trim().to_string();
            let pre_captured_label = display_label
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);

            let metadata = if let Some(label) = pre_captured_label {
                UrlTitleMetadata {
                    display_label: Some(label),
                    status: UrlTitleStatus::Resolved,
                    error: None,
                    fetched_at: Some(now.clone()),
                }
            } else if !(trimmed_url.starts_with("http://") || trimmed_url.starts_with("https://")) {
                UrlTitleMetadata {
                    display_label: Some(crate::logic::contexts::url_display_host(&trimmed_url)),
                    status: UrlTitleStatus::Resolved,
                    error: None,
                    fetched_at: Some(now.clone()),
                }
            } else {
                match find_existing_url_metadata(connection, &trimmed_url).await? {
                    Some(existing)
                        if matches!(
                            existing.status,
                            UrlTitleStatus::Resolved
                                | UrlTitleStatus::EmptyTitle
                                | UrlTitleStatus::NonHtml
                        ) =>
                    {
                        existing
                    }
                    _ => pending_url_title_metadata(),
                }
            };

            CaptureContext {
                id,
                note_id: note_id.to_string(),
                kind: CaptureContextKind::Url,
                text_context_id: None,
                text_value: None,
                url_value: Some(trimmed_url),
                display_label: metadata.display_label,
                url_title_status: Some(metadata.status.as_str().to_string()),
                url_title_error: metadata.error,
                url_title_fetched_at: metadata.fetched_at,
                source_path: None,
                managed_path: None,
                quote: quote
                    .as_deref()
                    .map(str::trim)
                    .filter(|q| !q.is_empty())
                    .map(str::to_string),
                created_at: now.clone(),
                updated_at: now,
            }
        }
        CaptureContextInput::ImageFile { source_path } => {
            // If `source_path` is already inside managed storage, reuse it instead of re-copying.
            let (final_managed, final_source) =
                if let Ok(existing_managed) = validate_managed_image_path(paths, source_path) {
                    (existing_managed.display().to_string(), None)
                } else {
                    let source = Path::new(source_path);
                    let extension = source.extension().and_then(OsStr::to_str).unwrap_or("bin");
                    let managed_path = next_managed_image_path(paths, extension);
                    std::fs::copy(source, &managed_path)?;
                    (
                        managed_path.display().to_string(),
                        Some(source_path.clone()),
                    )
                };

            CaptureContext {
                id,
                note_id: note_id.to_string(),
                kind: CaptureContextKind::Image,
                text_context_id: None,
                text_value: None,
                url_value: None,
                display_label: None,
                url_title_status: None,
                url_title_error: None,
                url_title_fetched_at: None,
                source_path: final_source,
                managed_path: Some(final_managed),
                quote: None,
                created_at: now.clone(),
                updated_at: now,
            }
        }
        CaptureContextInput::ImageManaged { managed_path } => {
            let validated_path = validate_managed_image_path(paths, managed_path)?;

            CaptureContext {
                id,
                note_id: note_id.to_string(),
                kind: CaptureContextKind::Image,
                text_context_id: None,
                text_value: None,
                url_value: None,
                display_label: None,
                url_title_status: None,
                url_title_error: None,
                url_title_fetched_at: None,
                source_path: None,
                managed_path: Some(validated_path.display().to_string()),
                quote: None,
                created_at: now.clone(),
                updated_at: now,
            }
        }
        CaptureContextInput::ImagePasted {
            bytes,
            mime_type,
            file_name,
        } => {
            let extension = image_extension(file_name.as_deref(), mime_type);
            let managed_path = next_managed_image_path(paths, &extension);
            std::fs::write(&managed_path, bytes.as_ref())?;

            CaptureContext {
                id,
                note_id: note_id.to_string(),
                kind: CaptureContextKind::Image,
                text_context_id: None,
                text_value: None,
                url_value: None,
                display_label: None,
                url_title_status: None,
                url_title_error: None,
                url_title_fetched_at: None,
                source_path: None,
                managed_path: Some(managed_path.display().to_string()),
                quote: None,
                created_at: now.clone(),
                updated_at: now,
            }
        }
    };

    Ok(context)
}

fn next_managed_image_path(paths: &AppPaths, extension: &str) -> PathBuf {
    paths
        .images_dir
        .join(format!("{}.{}", Uuid::new_v4(), extension))
}

fn validate_managed_image_path(
    paths: &AppPaths,
    managed_path: &str,
) -> Result<PathBuf, std::io::Error> {
    let canonical_images_dir = std::fs::canonicalize(&paths.images_dir)?;
    let canonical_managed_path = std::fs::canonicalize(managed_path)?;

    if !canonical_managed_path.starts_with(&canonical_images_dir) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "managed image path must stay inside app storage",
        ));
    }

    Ok(canonical_managed_path)
}

fn image_extension(file_name: Option<&str>, mime_type: &str) -> String {
    if let Some(extension) = file_name
        .and_then(|name| Path::new(name).extension())
        .and_then(OsStr::to_str)
        .filter(|value| !value.is_empty())
    {
        return extension.to_string();
    }

    match mime_type {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/bmp" => "bmp",
        _ => "bin",
    }
    .to_string()
}

async fn find_or_create_text_context(
    connection: &mut sqlx::SqliteConnection,
    label: &str,
) -> CoreResult<String> {
    let trimmed = label.trim();
    let normalized_label = trimmed.to_lowercase();

    if let Some(existing_id) =
        sqlx::query_scalar::<_, String>("SELECT id FROM text_contexts WHERE normalized_label = ?")
            .bind(&normalized_label)
            .fetch_optional(&mut *connection)
            .await?
    {
        return Ok(existing_id);
    }

    let id = Uuid::new_v4().to_string();
    let now = now_timestamp();

    sqlx::query(
        "INSERT INTO text_contexts (id, label, normalized_label, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(trimmed)
    .bind(&normalized_label)
    .bind(&now)
    .bind(&now)
    .execute(&mut *connection)
    .await?;

    Ok(id)
}

fn pending_url_title_metadata() -> UrlTitleMetadata {
    UrlTitleMetadata {
        display_label: None,
        status: UrlTitleStatus::Pending,
        error: None,
        fetched_at: None,
    }
}

type UrlMetadataRow = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

async fn find_existing_url_metadata(
    connection: &mut sqlx::SqliteConnection,
    url: &str,
) -> CoreResult<Option<UrlTitleMetadata>> {
    let row: Option<UrlMetadataRow> = sqlx::query_as(
        "SELECT url_label, url_title_status, url_title_error, url_title_fetched_at
             FROM capture_contexts
             WHERE context_type = 'url'
               AND url_value = ?
               AND url_title_status IS NOT NULL
             ORDER BY COALESCE(url_title_fetched_at, updated_at) DESC, id DESC
             LIMIT 1",
    )
    .bind(url)
    .fetch_optional(&mut *connection)
    .await?;

    Ok(row.and_then(|(display_label, status, error, fetched_at)| {
        Some(UrlTitleMetadata {
            display_label,
            status: UrlTitleStatus::from_db(status.as_deref()?)?,
            error,
            fetched_at,
        })
    }))
}

async fn apply_url_metadata_to_existing_contexts(
    connection: &mut sqlx::SqliteConnection,
    url: &str,
    metadata: &UrlTitleMetadata,
) -> CoreResult<()> {
    sqlx::query(
        "UPDATE capture_contexts
         SET url_label = ?, url_title_status = ?, url_title_error = ?, url_title_fetched_at = ?, updated_at = ?
         WHERE context_type = 'url' AND url_value = ?",
    )
    .bind(metadata.display_label.as_deref())
    .bind(metadata.status.as_str())
    .bind(metadata.error.as_deref())
    .bind(metadata.fetched_at.as_deref())
    .bind(now_timestamp())
    .bind(url)
    .execute(&mut *connection)
    .await?;

    Ok(())
}

async fn enqueue_url_title_job(
    connection: &mut sqlx::SqliteConnection,
    url: &str,
    status: UrlTitleJobStatus,
) -> CoreResult<()> {
    let now = now_timestamp();

    sqlx::query(
        "INSERT INTO url_title_jobs (
            url, status, attempt_count, last_error, scheduled_at, started_at, finished_at, created_at, updated_at
         ) VALUES (?, ?, 0, NULL, ?, NULL, NULL, ?, ?)
         ON CONFLICT(url) DO UPDATE SET
            status = excluded.status,
            last_error = NULL,
            scheduled_at = excluded.scheduled_at,
            started_at = NULL,
            finished_at = NULL,
            updated_at = excluded.updated_at",
    )
    .bind(url)
    .bind(status.as_str())
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&mut *connection)
    .await?;

    Ok(())
}

async fn finalize_url_title_job(
    connection: &mut sqlx::SqliteConnection,
    url: &str,
    status: UrlTitleJobStatus,
    last_error: Option<&str>,
) -> CoreResult<()> {
    let now = now_timestamp();

    sqlx::query(
        "UPDATE url_title_jobs
         SET status = ?, last_error = ?, finished_at = ?, updated_at = ?
         WHERE url = ?",
    )
    .bind(status.as_str())
    .bind(last_error)
    .bind(&now)
    .bind(&now)
    .bind(url)
    .execute(&mut *connection)
    .await?;

    Ok(())
}

async fn fetch_url_metadata(fetcher: &dyn UrlTitleFetcher, url: &str) -> UrlTitleMetadata {
    let fetched_at = now_timestamp();

    match fetcher.fetch(url).await {
        UrlTitleFetchResult::Resolved(title) => UrlTitleMetadata {
            display_label: Some(title),
            status: UrlTitleStatus::Resolved,
            error: None,
            fetched_at: Some(fetched_at),
        },
        UrlTitleFetchResult::EmptyTitle => UrlTitleMetadata {
            display_label: None,
            status: UrlTitleStatus::EmptyTitle,
            error: None,
            fetched_at: Some(fetched_at),
        },
        UrlTitleFetchResult::NonHtml => UrlTitleMetadata {
            display_label: None,
            status: UrlTitleStatus::NonHtml,
            error: None,
            fetched_at: Some(fetched_at),
        },
        UrlTitleFetchResult::Failed(error) => UrlTitleMetadata {
            display_label: None,
            status: UrlTitleStatus::Failed,
            error: Some(error),
            fetched_at: Some(fetched_at),
        },
    }
}

#[derive(Clone)]
struct UrlTitleMetadata {
    display_label: Option<String>,
    status: UrlTitleStatus,
    error: Option<String>,
    fetched_at: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UrlTitleStatus {
    Pending,
    Resolved,
    EmptyTitle,
    NonHtml,
    Failed,
}

impl UrlTitleStatus {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Resolved => "resolved",
            Self::EmptyTitle => "empty_title",
            Self::NonHtml => "non_html",
            Self::Failed => "failed",
        }
    }

    fn from_db(value: &str) -> Option<Self> {
        match value {
            "pending" => Some(Self::Pending),
            "resolved" => Some(Self::Resolved),
            "empty_title" => Some(Self::EmptyTitle),
            "non_html" => Some(Self::NonHtml),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
enum UrlTitleJobStatus {
    Pending,
    InProgress,
    Completed,
    Failed,
}

impl UrlTitleJobStatus {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }
}

fn now_timestamp() -> String {
    Utc::now().to_rfc3339()
}

fn compute_content_hash(body: &str, capture_contexts: &[CaptureContextInput]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(body.as_bytes());

    for context in capture_contexts {
        match context {
            CaptureContextInput::Text { text } => {
                hasher.update(b"text:");
                hasher.update(text.trim().as_bytes());
            }
            CaptureContextInput::Url {
                url,
                display_label,
                quote,
            } => {
                hasher.update(b"url:");
                hasher.update(url.trim().as_bytes());
                if let Some(label) = display_label {
                    hasher.update(b":");
                    hasher.update(label.trim().as_bytes());
                }
                if let Some(quote) = quote {
                    hasher.update(b"quote:");
                    hasher.update(quote.trim().as_bytes());
                }
            }
            CaptureContextInput::ImageFile { source_path } => {
                hasher.update(b"image-file:");
                hasher.update(source_path.as_bytes());
            }
            CaptureContextInput::ImageManaged { managed_path } => {
                hasher.update(b"image-managed:");
                hasher.update(managed_path.as_bytes());
            }
            CaptureContextInput::ImagePasted {
                bytes,
                mime_type,
                file_name,
            } => {
                hasher.update(b"image-pasted:");
                hasher.update(mime_type.as_bytes());
                hasher.update(file_name.as_deref().unwrap_or("").as_bytes());
                hasher.update(bytes.as_ref());
            }
        }
    }

    format!("{:x}", hasher.finalize())
}

fn parse_analysis_status(value: &str) -> CoreResult<AnalysisStatus> {
    match value {
        "not_requested" => Ok(AnalysisStatus::NotRequested),
        "requested" => Ok(AnalysisStatus::Requested),
        other => Err(CoreError::Invalid(format!(
            "unknown analysis status: {other}"
        ))),
    }
}

fn parse_context_kind(value: &str) -> CoreResult<CaptureContextKind> {
    match value {
        "text" => Ok(CaptureContextKind::Text),
        "url" => Ok(CaptureContextKind::Url),
        "image" => Ok(CaptureContextKind::Image),
        other => Err(CoreError::Invalid(format!(
            "unknown capture context type: {other}"
        ))),
    }
}

fn context_kind_as_str(kind: &CaptureContextKind) -> &'static str {
    match kind {
        CaptureContextKind::Text => "text",
        CaptureContextKind::Url => "url",
        CaptureContextKind::Image => "image",
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::fs;
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    use chrono::{DateTime, NaiveDate, TimeZone, Utc};
    use tempfile::TempDir;

    use crate::db::schema::connect;
    use crate::domain::capture_context::{CaptureContextInput, CaptureContextKind};
    use crate::error::CoreError;
    use crate::paths::AppPaths;
    use crate::url_titles::fetcher::{UrlTitleFetchFuture, UrlTitleFetchResult, UrlTitleFetcher};

    use super::{NoteRepository, SaveNoteInput};

    struct TestRepo {
        _temp: TempDir,
        repo: NoteRepository,
    }

    impl std::ops::Deref for TestRepo {
        type Target = NoteRepository;
        fn deref(&self) -> &Self::Target {
            &self.repo
        }
    }

    #[tokio::test]
    async fn saves_note_with_text_and_url_contexts() {
        let repo = test_repo().await;
        let saved = repo
            .save_note(SaveNoteInput {
                note_id: None,
                body: "A durable note".into(),
                capture_contexts: vec![
                    CaptureContextInput::Text {
                        text: "crypto 2nd homework".into(),
                    },
                    CaptureContextInput::Url {
                        url: "https://example.com".into(),
                        display_label: None,
                        quote: None,
                    },
                ],
                request_analysis: false,
            })
            .await
            .unwrap();

        let reopened = repo.get_note(&saved.id).await.unwrap().unwrap();
        assert_eq!(reopened.body, "A durable note");
        assert_eq!(reopened.capture_contexts.len(), 2);
        assert_eq!(reopened.analysis_status.as_str(), "not_requested");
    }

    #[tokio::test]
    async fn save_note_enqueues_pending_url_title_jobs_without_fetching_inline() {
        let repo = test_repo_with_url_fetcher(vec![]).await;
        let saved = repo
            .save_note(SaveNoteInput {
                note_id: None,
                body: "URL note".into(),
                capture_contexts: vec![CaptureContextInput::Url {
                    url: "https://example.com/article".into(),
                    display_label: None,
                    quote: None,
                }],
                request_analysis: false,
            })
            .await
            .unwrap();

        let row: (Option<String>, String) = sqlx::query_as(
            "SELECT url_label, url_title_status FROM capture_contexts WHERE note_id = ?",
        )
        .bind(&saved.id)
        .fetch_one(repo.pool())
        .await
        .unwrap();

        assert_eq!(row.0, None);
        assert_eq!(row.1, "pending");

        let job_row: (String, i64) =
            sqlx::query_as("SELECT status, attempt_count FROM url_title_jobs WHERE url = ?")
                .bind("https://example.com/article")
                .fetch_one(repo.pool())
                .await
                .unwrap();

        assert_eq!(job_row.0, "pending");
        assert_eq!(job_row.1, 0);
    }

    #[tokio::test]
    async fn recovers_stuck_in_progress_url_jobs_on_startup() {
        let repo =
            test_repo_with_url_fetcher(vec![UrlTitleFetchResult::Resolved("Recovered".into())])
                .await;
        repo.save_note(SaveNoteInput {
            note_id: None,
            body: "Stuck URL".into(),
            capture_contexts: vec![CaptureContextInput::Url {
                url: "https://example.com/stuck".into(),
                display_label: None,
                quote: None,
            }],
            request_analysis: false,
        })
        .await
        .unwrap();

        sqlx::query("UPDATE url_title_jobs SET status = 'in_progress' WHERE url = ?")
            .bind("https://example.com/stuck")
            .execute(repo.pool())
            .await
            .unwrap();

        let recovered = repo.recover_stuck_url_title_jobs().await.unwrap();
        assert_eq!(recovered, 1);

        let processed = repo.process_next_url_title_job().await.unwrap().unwrap();
        assert_eq!(processed.display_label.as_deref(), Some("Recovered"));
    }

    #[tokio::test]
    async fn keeps_searches_and_exports_the_highlighted_passage() {
        let repo = test_repo_with_url_fetcher(vec![]).await;
        let saved = repo
            .save_note(SaveNoteInput {
                note_id: None,
                body: "My thought".into(),
                capture_contexts: vec![CaptureContextInput::Url {
                    url: "https://example.com/#:~:text=heliotropic".into(),
                    display_label: Some("Botany".into()),
                    quote: Some(" heliotropic plants ".into()),
                }],
                request_analysis: false,
            })
            .await
            .unwrap();
        assert_eq!(
            saved.capture_contexts[0].quote.as_deref(),
            Some("heliotropic plants")
        );

        let hits = repo.search_notes("heliotropic", 5).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].matched_tags.is_empty());

        let exported = repo
            .export_notes_markdown(std::slice::from_ref(&saved.id))
            .await
            .unwrap();
        assert!(exported.contains(
            "- [Botany](https://example.com/#:~:text=heliotropic)\n  > heliotropic plants"
        ));
    }

    #[tokio::test]
    async fn reuses_existing_url_title_metadata_for_duplicate_urls() {
        let repo = test_repo_with_url_fetcher(vec![UrlTitleFetchResult::Resolved(
            "Example Article".into(),
        )])
        .await;
        repo.save_note(SaveNoteInput {
            note_id: Some("first-note".into()),
            body: "First".into(),
            capture_contexts: vec![CaptureContextInput::Url {
                url: "https://example.com/article".into(),
                display_label: None,
                quote: None,
            }],
            request_analysis: false,
        })
        .await
        .unwrap();
        repo.process_next_url_title_job().await.unwrap();

        let saved = repo
            .save_note(SaveNoteInput {
                note_id: Some("second-note".into()),
                body: "Second".into(),
                capture_contexts: vec![CaptureContextInput::Url {
                    url: "https://example.com/article".into(),
                    display_label: None,
                    quote: None,
                }],
                request_analysis: false,
            })
            .await
            .unwrap();

        let url_context = saved
            .capture_contexts
            .into_iter()
            .find(|context| matches!(context.kind, CaptureContextKind::Url))
            .unwrap();

        assert_eq!(
            url_context.display_label.as_deref(),
            Some("Example Article")
        );
    }

    #[tokio::test]
    async fn refresh_failed_url_titles_only_updates_failed_urls() {
        let repo = test_repo_with_url_fetcher(vec![
            UrlTitleFetchResult::Failed("timeout".into()),
            UrlTitleFetchResult::Resolved("Recovered Title".into()),
        ])
        .await;

        repo.save_note(SaveNoteInput {
            note_id: Some("failed-note".into()),
            body: "Failed".into(),
            capture_contexts: vec![CaptureContextInput::Url {
                url: "https://example.com/failed".into(),
                display_label: None,
                quote: None,
            }],
            request_analysis: false,
        })
        .await
        .unwrap();

        repo.process_next_url_title_job().await.unwrap();
        repo.refresh_failed_url_titles().await.unwrap();
        repo.process_next_url_title_job().await.unwrap();

        let row: (Option<String>, String) = sqlx::query_as(
            "SELECT url_label, url_title_status FROM capture_contexts WHERE note_id = ?",
        )
        .bind("failed-note")
        .fetch_one(repo.pool())
        .await
        .unwrap();

        assert_eq!(row.0.as_deref(), Some("Recovered Title"));
        assert_eq!(row.1, "resolved");
    }

    #[tokio::test]
    async fn refresh_all_url_titles_replaces_existing_labels() {
        let repo = test_repo_with_url_fetcher(vec![
            UrlTitleFetchResult::Resolved("Old Title".into()),
            UrlTitleFetchResult::Resolved("New Title".into()),
        ])
        .await;

        repo.save_note(SaveNoteInput {
            note_id: Some("refresh-note".into()),
            body: "Refresh".into(),
            capture_contexts: vec![CaptureContextInput::Url {
                url: "https://example.com/refresh".into(),
                display_label: None,
                quote: None,
            }],
            request_analysis: false,
        })
        .await
        .unwrap();

        repo.process_next_url_title_job().await.unwrap();
        repo.refresh_all_url_titles().await.unwrap();
        repo.process_next_url_title_job().await.unwrap();

        let row: (Option<String>, String) = sqlx::query_as(
            "SELECT url_label, url_title_status FROM capture_contexts WHERE note_id = ?",
        )
        .bind("refresh-note")
        .fetch_one(repo.pool())
        .await
        .unwrap();

        assert_eq!(row.0.as_deref(), Some("New Title"));
        assert_eq!(row.1, "resolved");
    }

    #[tokio::test]
    async fn copies_image_and_refuses_recopy_when_already_managed() {
        let repo = test_repo().await;
        let (_img_dir, png_path) = fixture_png_path();

        let first = repo
            .save_note(SaveNoteInput {
                note_id: Some("img-note".into()),
                body: "First".into(),
                capture_contexts: vec![CaptureContextInput::ImageFile {
                    source_path: png_path,
                }],
                request_analysis: false,
            })
            .await
            .unwrap();

        let managed = first.capture_contexts[0]
            .managed_path()
            .unwrap()
            .to_string();
        assert!(Path::new(&managed).exists());

        // Passing the managed path back even as ImageFile must NOT create a duplicate copy
        let second = repo
            .save_note(SaveNoteInput {
                note_id: Some("img-note".into()),
                body: "Second".into(),
                capture_contexts: vec![CaptureContextInput::ImageFile {
                    source_path: managed.clone(),
                }],
                request_analysis: false,
            })
            .await
            .unwrap();

        assert_eq!(
            second.capture_contexts[0].managed_path(),
            Some(managed.as_str())
        );
    }

    #[tokio::test]
    async fn saves_pasted_image_contexts_into_managed_storage() {
        let repo = test_repo().await;
        let (_img_dir, png_path) = fixture_png_path();
        let saved = repo
            .save_note(SaveNoteInput {
                note_id: None,
                body: "Pasted image note".into(),
                capture_contexts: vec![CaptureContextInput::ImagePasted {
                    bytes: fs::read(&png_path).unwrap().into(),
                    mime_type: "image/png".into(),
                    file_name: Some("pasted-image.png".into()),
                }],
                request_analysis: false,
            })
            .await
            .unwrap();

        let image = saved
            .capture_contexts
            .into_iter()
            .find(|item| item.is_image())
            .unwrap();
        assert!(image.source_path.is_none());
        assert!(std::path::Path::new(image.managed_path().unwrap()).exists());
    }

    #[tokio::test]
    async fn exports_selected_notes_in_created_order() {
        let repo = test_repo().await;
        let newer = repo
            .save_note(SaveNoteInput {
                note_id: None,
                body: "Newer note".into(),
                capture_contexts: vec![CaptureContextInput::Url {
                    url: "https://example.com/newer".into(),
                    display_label: None,
                    quote: None,
                }],
                request_analysis: false,
            })
            .await
            .unwrap();
        let older = repo
            .save_note(SaveNoteInput {
                note_id: None,
                body: "Older note".into(),
                capture_contexts: vec![
                    CaptureContextInput::Text {
                        text: "crypto 2nd homework".into(),
                    },
                    CaptureContextInput::Url {
                        url: "https://example.com/older".into(),
                        display_label: None,
                        quote: None,
                    },
                ],
                request_analysis: false,
            })
            .await
            .unwrap();

        sqlx::query("UPDATE notes SET created_at = ? WHERE id = ?")
            .bind("2026-03-20T09:00:00Z")
            .bind(&older.id)
            .execute(repo.pool())
            .await
            .unwrap();
        sqlx::query("UPDATE notes SET created_at = ? WHERE id = ?")
            .bind("2026-03-21T09:00:00Z")
            .bind(&newer.id)
            .execute(repo.pool())
            .await
            .unwrap();

        let markdown = repo
            .export_notes_markdown(&[newer.id, older.id])
            .await
            .unwrap();

        assert_eq!(
            markdown,
            "Context:\n- crypto 2nd homework\n- https://example.com/older\n\nOlder note\n\n---\n\nContext:\n- https://example.com/newer\n\nNewer note"
        );
    }

    #[tokio::test]
    async fn rename_text_context_updates_all_references_and_search_data() {
        let repo = test_repo().await;

        repo.save_note(SaveNoteInput {
            note_id: Some("note-one".into()),
            body: "Shared note one".into(),
            capture_contexts: vec![CaptureContextInput::Text {
                text: "Cryptography".into(),
            }],
            request_analysis: false,
        })
        .await
        .unwrap();
        repo.save_note(SaveNoteInput {
            note_id: Some("note-two".into()),
            body: "Shared note two".into(),
            capture_contexts: vec![CaptureContextInput::Text {
                text: "cryptography".into(),
            }],
            request_analysis: false,
        })
        .await
        .unwrap();

        let context_id: String = sqlx::query_scalar(
            "SELECT id FROM text_contexts WHERE normalized_label = 'cryptography'",
        )
        .fetch_one(repo.pool())
        .await
        .unwrap();

        repo.rename_text_context(&context_id, "Applied cryptography")
            .await
            .unwrap();

        let data = repo.list_text_context_suggestion_data().await.unwrap();
        assert_eq!(data.known_text_contexts.len(), 1);
        assert_eq!(data.known_text_contexts[0].label, "Applied cryptography");
        assert_eq!(data.known_text_contexts[0].use_count, 2);

        let results = repo.search_notes("applied", 10).await.unwrap();
        assert_eq!(results.len(), 2);
        assert!(results.iter().all(|item| {
            item.matched_tags
                .iter()
                .any(|tag| tag.text.text.contains("Applied") && !tag.text.highlights.is_empty())
        }));
    }

    #[tokio::test]
    async fn search_notes_returns_structured_highlights_without_html_injection() {
        let repo = test_repo().await;
        repo.save_note(SaveNoteInput {
            note_id: Some("note-html".into()),
            body: "Practical <script>cipher</script> notes".into(),
            capture_contexts: vec![CaptureContextInput::Text {
                text: "classical cipher".into(),
            }],
            request_analysis: false,
        })
        .await
        .unwrap();

        let results = repo.search_notes("cipher", 10).await.unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].id, "note-html");
        assert!(!results[0].preview.text.contains("<mark>"));
        assert!(results[0].preview.text.contains("<script>cipher</script>"));
        assert_eq!(results[0].preview.highlights.len(), 1);
        assert_eq!(
            &results[0].preview.text[results[0].preview.highlights[0].clone()],
            "cipher"
        );
    }

    #[tokio::test]
    async fn search_notes_excludes_deleted_notes() {
        let repo = test_repo().await;
        let note = repo
            .save_note(SaveNoteInput {
                note_id: Some("note-delete".into()),
                body: "Seed search note".into(),
                capture_contexts: vec![CaptureContextInput::Text {
                    text: "seed".into(),
                }],
                request_analysis: false,
            })
            .await
            .unwrap();

        repo.delete_note(&note.id).await.unwrap();

        let results = repo.search_notes("seed", 10).await.unwrap();
        assert!(results.is_empty());
    }

    #[tokio::test]
    async fn filters_notes_by_all_selected_text_contexts() {
        let repo = test_repo().await;
        repo.save_note(SaveNoteInput {
            note_id: Some("both".into()),
            body: "Has both".into(),
            capture_contexts: vec![
                CaptureContextInput::Text {
                    text: "Rust".into(),
                },
                CaptureContextInput::Text {
                    text: "GPUI".into(),
                },
            ],
            request_analysis: false,
        })
        .await
        .unwrap();
        repo.save_note(SaveNoteInput {
            note_id: Some("only-rust".into()),
            body: "Only rust".into(),
            capture_contexts: vec![CaptureContextInput::Text {
                text: "Rust".into(),
            }],
            request_analysis: false,
        })
        .await
        .unwrap();

        let filtered = repo
            .list_notes_by_text_contexts(&["rust".into(), "gpui".into()], 48)
            .await
            .unwrap();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].id, "both");
        assert!(!filtered[0].created_at.is_empty());
    }

    async fn seed_note_at(
        repo: &NoteRepository,
        id: &str,
        body: &str,
        created_at: &str,
        tags: &[&str],
    ) {
        repo.save_note(SaveNoteInput {
            note_id: Some(id.to_string()),
            body: body.to_string(),
            capture_contexts: tags
                .iter()
                .map(|tag| CaptureContextInput::Text {
                    text: (*tag).to_string(),
                })
                .collect(),
            request_analysis: false,
        })
        .await
        .unwrap();

        sqlx::query("UPDATE notes SET created_at = ? WHERE id = ?")
            .bind(created_at)
            .bind(id)
            .execute(repo.pool())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn calendar_counts_and_day_list_handle_mixed_rfc3339_formats_and_subsecond_order() {
        let repo = test_repo().await;
        let d = |y, m, day| NaiveDate::from_ymd_opt(y, m, day).unwrap();

        // Day 2026-03-14 UTC: late boundary
        seed_note_at(
            &repo,
            "prev-last",
            "End of March 14",
            "2026-03-14T23:59:59.999999999+00:00",
            &[],
        )
        .await;
        // Day 2026-03-15 UTC: mixed Z, +00:00, subseconds, and +02:00 offset
        seed_note_at(
            &repo,
            "d15-midnight-z",
            "Midnight Z",
            "2026-03-15T00:00:00Z",
            &["alpha"],
        )
        .await;
        // Reverse IDs relative to fractional seconds so `id DESC` alone would fail.
        seed_note_at(
            &repo,
            "d15-subsec-z",
            "Same second .100",
            "2026-03-15T12:00:00.100+00:00",
            &[],
        )
        .await;
        seed_note_at(
            &repo,
            "d15-subsec-a",
            "Same second .900",
            "2026-03-15T12:00:00.900000000+00:00",
            &["beta"],
        )
        .await;
        // Lowercase 't'/'z' RFC3339 separators
        seed_note_at(
            &repo,
            "d15-lower-tz",
            "Lowercase t and z",
            "2026-03-15t14:00:00z",
            &[],
        )
        .await;
        // 2026-03-16T01:30:00+02:00 == 2026-03-15T23:30:00Z
        seed_note_at(
            &repo,
            "d15-plus2",
            "Offset +02:00 still March 15 UTC",
            "2026-03-16T01:30:00+02:00",
            &[],
        )
        .await;
        // Exact tie on instant: tie-broken by id DESC ("tie-b" before "tie-a")
        seed_note_at(&repo, "tie-a", "Tie A", "2026-03-15T15:00:00+00:00", &[]).await;
        seed_note_at(&repo, "tie-b", "Tie B", "2026-03-15T15:00:00Z", &[]).await;
        // Day 2026-03-16 UTC
        seed_note_at(
            &repo,
            "next-first",
            "Start of March 16",
            "2026-03-16T00:00:00+00:00",
            &[],
        )
        .await;

        let counts = repo
            .count_notes_by_day(d(2026, 3, 14), d(2026, 3, 16), &Utc)
            .await
            .unwrap();
        assert_eq!(counts.get(&d(2026, 3, 14)), Some(&1));
        assert_eq!(counts.get(&d(2026, 3, 15)), Some(&7));
        assert_eq!(counts.get(&d(2026, 3, 16)), Some(&1));

        let day15 = repo
            .list_notes_on_day(d(2026, 3, 15), &Utc, 200)
            .await
            .unwrap();
        assert_eq!(day15.date, d(2026, 3, 15));
        assert_eq!(day15.total, 7);
        let ids: Vec<&str> = day15.notes.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "d15-plus2",
                "tie-b",
                "tie-a",
                "d15-lower-tz",
                "d15-subsec-a",
                "d15-subsec-z",
                "d15-midnight-z",
            ]
        );
        assert_eq!(day15.notes[4].text_context_labels, vec!["beta".to_string()]);
        assert_eq!(day15.notes[6].created_at, "2026-03-15T00:00:00Z");
    }

    #[derive(Clone, Copy)]
    struct SwitchingDstZone {
        switch_utc_epoch: i64,
        before_offset_secs: i32,
        after_offset_secs: i32,
    }

    impl TimeZone for SwitchingDstZone {
        type Offset = chrono::FixedOffset;

        fn from_offset(offset: &Self::Offset) -> Self {
            Self {
                switch_utc_epoch: 0,
                before_offset_secs: offset.local_minus_utc(),
                after_offset_secs: offset.local_minus_utc(),
            }
        }

        fn offset_from_local_date(
            &self,
            _local: &NaiveDate,
        ) -> chrono::MappedLocalTime<Self::Offset> {
            unreachable!("calendar logic must never resolve local midnight")
        }

        fn offset_from_local_datetime(
            &self,
            _local: &chrono::NaiveDateTime,
        ) -> chrono::MappedLocalTime<Self::Offset> {
            unreachable!("calendar logic must never resolve local midnight")
        }

        fn offset_from_utc_date(&self, utc: &NaiveDate) -> Self::Offset {
            self.offset_from_utc_datetime(&utc.and_hms_opt(0, 0, 0).unwrap())
        }

        fn offset_from_utc_datetime(&self, utc: &chrono::NaiveDateTime) -> Self::Offset {
            let secs = if utc.and_utc().timestamp() < self.switch_utc_epoch {
                self.before_offset_secs
            } else {
                self.after_offset_secs
            };
            chrono::FixedOffset::east_opt(secs).unwrap()
        }
    }

    #[tokio::test]
    async fn calendar_queries_respect_timezones_and_dst_transitions() {
        let repo = test_repo().await;
        let d = |y, m, day| NaiveDate::from_ymd_opt(y, m, day).unwrap();

        // 2026-03-15T22:30:00Z:
        // - In UTC+9 -> 2026-03-16 07:30 (March 16)
        // - In UTC-5 -> 2026-03-15 17:30 (March 15)
        seed_note_at(&repo, "tz-note", "TZ check", "2026-03-15T22:30:00Z", &[]).await;

        let plus_9 = chrono::FixedOffset::east_opt(9 * 3600).unwrap();
        let minus_5 = chrono::FixedOffset::west_opt(5 * 3600).unwrap();

        let counts_p9 = repo
            .count_notes_by_day(d(2026, 3, 15), d(2026, 3, 16), &plus_9)
            .await
            .unwrap();
        assert_eq!(counts_p9.get(&d(2026, 3, 15)), None);
        assert_eq!(counts_p9.get(&d(2026, 3, 16)), Some(&1));

        let counts_m5 = repo
            .count_notes_by_day(d(2026, 3, 15), d(2026, 3, 16), &minus_5)
            .await
            .unwrap();
        assert_eq!(counts_m5.get(&d(2026, 3, 15)), Some(&1));
        assert_eq!(counts_m5.get(&d(2026, 3, 16)), None);

        // Nonexistent local midnight (like Sao Paulo spring-forward: -03:00 -> -02:00 at 03:00 UTC).
        // 2026-11-01T02:59:59Z -> 2026-10-31 23:59:59 (-03:00)
        // 2026-11-01T03:00:00Z -> 2026-11-01 01:00:00 (-02:00) — 00:00..00:59 never existed!
        let spring_switch = DateTime::parse_from_rfc3339("2026-11-01T03:00:00Z")
            .unwrap()
            .timestamp();
        let spring_tz = SwitchingDstZone {
            switch_utc_epoch: spring_switch,
            before_offset_secs: -3 * 3600,
            after_offset_secs: -2 * 3600,
        };
        seed_note_at(&repo, "pre-gap", "Before gap", "2026-11-01T02:59:59Z", &[]).await;
        seed_note_at(&repo, "post-gap", "After gap", "2026-11-01T03:00:00Z", &[]).await;

        let spring_counts = repo
            .count_notes_by_day(d(2026, 10, 31), d(2026, 11, 1), &spring_tz)
            .await
            .unwrap();
        assert_eq!(spring_counts.get(&d(2026, 10, 31)), Some(&1));
        assert_eq!(spring_counts.get(&d(2026, 11, 1)), Some(&1));

        let nov1 = repo
            .list_notes_on_day(d(2026, 11, 1), &spring_tz, 200)
            .await
            .unwrap();
        assert_eq!(nov1.total, 1);
        assert_eq!(nov1.notes[0].id, "post-gap");

        // Fall-back 25-hour day (+02:00 -> +01:00 at 2026-10-25T01:00:00Z).
        // Repeated local 02:30 happens at 00:30Z (+02:00) and 01:30Z (+01:00); both belong to Oct 25.
        let fall_switch = DateTime::parse_from_rfc3339("2026-10-25T01:00:00Z")
            .unwrap()
            .timestamp();
        let fall_tz = SwitchingDstZone {
            switch_utc_epoch: fall_switch,
            before_offset_secs: 2 * 3600,
            after_offset_secs: 3600,
        };
        seed_note_at(&repo, "fall-1", "First 02:30", "2026-10-25T00:30:00Z", &[]).await;
        seed_note_at(&repo, "fall-2", "Second 02:30", "2026-10-25T01:30:00Z", &[]).await;

        let oct25 = repo
            .list_notes_on_day(d(2026, 10, 25), &fall_tz, 200)
            .await
            .unwrap();
        assert_eq!(oct25.total, 2);
        assert_eq!(oct25.notes[0].id, "fall-2");
        assert_eq!(oct25.notes[1].id, "fall-1");
    }

    #[tokio::test]
    async fn calendar_ignores_malformed_timestamps_and_preserves_creation_day_on_edit() {
        let repo = test_repo().await;
        let d = |y, m, day| NaiveDate::from_ymd_opt(y, m, day).unwrap();

        seed_note_at(&repo, "bad-ts", "Bad timestamp", "not-a-timestamp", &[]).await;
        seed_note_at(&repo, "now-ts", "Literal now", "now", &[]).await;
        seed_note_at(
            &repo,
            "good",
            "Original body",
            "2026-04-10T10:00:00+00:00",
            &[],
        )
        .await;

        // Edit and reopen the note; created_at must remain 2026-04-10.
        repo.save_note(SaveNoteInput {
            note_id: Some("good".into()),
            body: "Edited body".into(),
            capture_contexts: vec![],
            request_analysis: false,
        })
        .await
        .unwrap();
        repo.open_note("good").await.unwrap();

        let counts = repo
            .count_notes_by_day(d(2026, 4, 1), d(2026, 4, 30), &Utc)
            .await
            .unwrap();
        assert_eq!(counts.len(), 1);
        assert_eq!(counts.get(&d(2026, 4, 10)), Some(&1));

        let day = repo
            .list_notes_on_day(d(2026, 4, 10), &Utc, 200)
            .await
            .unwrap();
        assert_eq!(day.total, 1);
        assert_eq!(day.notes[0].id, "good");
        assert_eq!(day.notes[0].preview, "Edited body");
    }

    #[tokio::test]
    async fn calendar_day_list_handles_large_day_and_reports_exact_total() {
        let repo = test_repo().await;
        let date = NaiveDate::from_ymd_opt(2026, 5, 20).unwrap();

        for i in 0..250u32 {
            let mins = i / 60;
            let secs = i % 60;
            let ts = format!("2026-05-20T10:{mins:02}:{secs:02}+00:00");
            seed_note_at(&repo, &format!("n-{i:03}"), &format!("Note {i}"), &ts, &[]).await;
        }

        let counts = repo.count_notes_by_day(date, date, &Utc).await.unwrap();
        assert_eq!(counts.get(&date), Some(&250));

        let day = repo.list_notes_on_day(date, &Utc, 200).await.unwrap();
        assert_eq!(day.total, 250);
        assert_eq!(day.notes.len(), 200);
        assert_eq!(day.notes[0].id, "n-249");
        assert_eq!(day.notes[199].id, "n-050");
    }

    #[tokio::test]
    async fn calendar_rejects_inverted_date_range() {
        let repo = test_repo().await;
        let from = NaiveDate::from_ymd_opt(2026, 6, 10).unwrap();
        let to = NaiveDate::from_ymd_opt(2026, 6, 5).unwrap();

        let err = repo.count_notes_by_day(from, to, &Utc).await.unwrap_err();
        assert!(matches!(err, CoreError::Invalid(_)));
    }

    #[tokio::test]
    async fn calendar_queries_use_covering_index() {
        let repo = test_repo().await;
        seed_note_at(&repo, "a", "Body", "2026-03-15T12:00:00+00:00", &[]).await;

        let count_explain = format!(
            "EXPLAIN QUERY PLAN {}",
            super::CALENDAR_COUNT_CANDIDATES_SQL
        );
        let count_plan: Vec<(i64, i64, i64, String)> = sqlx::query_as(&count_explain)
            .bind(1_773_446_400_i64)
            .bind(1_773_705_600_i64)
            .fetch_all(repo.pool())
            .await
            .unwrap();
        let count_detail = count_plan
            .iter()
            .map(|r| r.3.as_str())
            .collect::<Vec<_>>()
            .join(" | ");
        assert!(
            count_detail.contains("notes_created_epoch_idx"),
            "expected notes_created_epoch_idx in count plan, got: {count_detail}"
        );
        assert!(
            count_detail.contains("COVERING INDEX"),
            "expected covering index in count plan, got: {count_detail}"
        );

        let day_explain = format!("EXPLAIN QUERY PLAN {}", super::CALENDAR_DAY_CANDIDATES_SQL);
        let day_plan: Vec<(i64, i64, i64, String)> = sqlx::query_as(&day_explain)
            .bind(1_773_446_400_i64)
            .bind(1_773_705_600_i64)
            .fetch_all(repo.pool())
            .await
            .unwrap();
        let day_detail = day_plan
            .iter()
            .map(|r| r.3.as_str())
            .collect::<Vec<_>>()
            .join(" | ");
        assert!(
            day_detail.contains("notes_created_epoch_idx"),
            "expected notes_created_epoch_idx in day plan, got: {day_detail}"
        );
        assert!(
            day_detail.contains("COVERING INDEX"),
            "expected covering index in day plan, got: {day_detail}"
        );
    }

    #[tokio::test]
    async fn migration_0006_upgrades_vault_with_literal_now_created_at() {
        let temp = TempDir::new().unwrap();
        let paths = AppPaths::from_root(temp.path());
        paths.ensure_dirs().unwrap();

        let options = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&paths.db_path)
            .create_if_missing(true)
            .foreign_keys(true);
        let pre_pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .unwrap();

        // Simulate an existing schema-0005 database with a literal `'now'` timestamp row.
        sqlx::raw_sql(include_str!("../../migrations/0001_initial.sql"))
            .execute(&pre_pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO notes (id, body, content_hash, analysis_status, created_at, updated_at)
             VALUES ('legacy-now', 'Legacy', 'h1', 'not_requested', 'now', 'now')",
        )
        .execute(&pre_pool)
        .await
        .unwrap();
        sqlx::raw_sql(include_str!("../../migrations/0006_calendar_indexes.sql"))
            .execute(&pre_pool)
            .await
            .unwrap();
        pre_pool.close().await;
    }

    async fn test_repo() -> TestRepo {
        test_repo_with_url_fetcher(vec![UrlTitleFetchResult::Failed("network disabled".into())])
            .await
    }

    async fn test_repo_with_url_fetcher(results: Vec<UrlTitleFetchResult>) -> TestRepo {
        let temp = TempDir::new().unwrap();
        let paths = AppPaths::from_root(temp.path());
        paths.ensure_dirs().unwrap();
        let pool = connect(&paths).await.unwrap();

        let repo = NoteRepository::new_with_url_title_fetcher(
            pool,
            paths,
            Arc::new(StubUrlTitleFetcher::new(results)),
        );
        TestRepo { _temp: temp, repo }
    }

    fn fixture_png_path() -> (TempDir, String) {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("fixture.png");

        fs::write(
            &path,
            [
                137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0,
                1, 8, 6, 0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 156, 99, 248,
                15, 4, 0, 9, 251, 3, 253, 160, 77, 167, 219, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66,
                96, 130,
            ],
        )
        .unwrap();

        let path_str = path.display().to_string();
        (temp, path_str)
    }

    struct StubUrlTitleFetcher {
        results: Mutex<VecDeque<UrlTitleFetchResult>>,
    }

    impl StubUrlTitleFetcher {
        fn new(results: Vec<UrlTitleFetchResult>) -> Self {
            Self {
                results: Mutex::new(results.into()),
            }
        }
    }

    impl UrlTitleFetcher for StubUrlTitleFetcher {
        fn fetch<'a>(&'a self, _url: &'a str) -> UrlTitleFetchFuture<'a> {
            Box::pin(async move {
                self.results
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or(UrlTitleFetchResult::Failed("missing stub response".into()))
            })
        }
    }
}
