CREATE TABLE remote_deletion_observations (
    operation_id TEXT PRIMARY KEY REFERENCES mutation_queue(id),
    observation_id TEXT NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('missing','unchanged')),
    observed_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    accepted_at TEXT
);
