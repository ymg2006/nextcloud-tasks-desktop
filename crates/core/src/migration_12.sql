ALTER TABLE sync_conflicts ADD COLUMN resolution TEXT CHECK(resolution IN ('server', 'local'));
ALTER TABLE sync_conflicts ADD COLUMN resolved_at TEXT;
