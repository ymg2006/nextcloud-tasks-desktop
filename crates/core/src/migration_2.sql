-- Existing entries lack historical payloads and cannot be safely replayed.
ALTER TABLE mutation_queue ADD COLUMN payload TEXT;
ALTER TABLE mutation_queue ADD COLUMN state TEXT NOT NULL DEFAULT 'legacy_blocked';
