-- The highlighted passage a source link points at (browser text fragment or
-- Zotero annotation), kept verbatim so it survives edits to the source.
ALTER TABLE capture_contexts
  ADD COLUMN quote TEXT;
