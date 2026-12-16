-- Covering index for calendar range queries by creation instant.
-- Requires SQLite 3.38+ for `unixepoch()`.
-- Guarded with `GLOB` so a malformed `'now'` string never triggers SQLite's
-- non-deterministic-function error during index creation or writes, and
-- `UPPER()` normalizes lowercase `'t'`/`'z'` RFC3339 separators.
CREATE INDEX IF NOT EXISTS notes_created_epoch_idx
ON notes (
    (CASE
        WHEN created_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]*'
        THEN unixepoch(UPPER(created_at))
    END),
    id,
    created_at
);

-- Speeds up batch text-context label loading (`WHERE note_id IN (...)`).
CREATE INDEX IF NOT EXISTS capture_contexts_note_id_idx
ON capture_contexts (note_id);
