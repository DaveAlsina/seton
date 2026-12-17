-- Silent FSRS-like spaced memory state per note (drives veiled recall when due)
-- and explicit synthesis links created when reconciling a conflict or naming a
-- cross-domain connection between two notes.

CREATE TABLE IF NOT EXISTS note_memory (
    note_id TEXT PRIMARY KEY REFERENCES notes(id) ON DELETE CASCADE,
    stability_days REAL NOT NULL DEFAULT 1.0,
    difficulty REAL NOT NULL DEFAULT 5.0,
    reps INTEGER NOT NULL DEFAULT 0,
    last_reviewed_at TEXT,
    due_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_note_memory_due_at ON note_memory(due_at);

CREATE TABLE IF NOT EXISTS note_links (
    id TEXT PRIMARY KEY,
    synthesis_note_id TEXT NOT NULL REFERENCES notes(id) ON DELETE CASCADE,
    source_a_id TEXT REFERENCES notes(id) ON DELETE SET NULL,
    source_b_id TEXT NOT NULL REFERENCES notes(id) ON DELETE CASCADE,
    relation TEXT NOT NULL CHECK (relation IN ('conflict', 'connection')),
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_note_links_sources ON note_links(source_a_id, source_b_id);
