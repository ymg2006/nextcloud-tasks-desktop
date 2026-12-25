CREATE TABLE upload_attempts_v6 (
    operation_id TEXT PRIMARY KEY REFERENCES mutation_queue(id),
    account_id TEXT NOT NULL REFERENCES accounts(id),
    resource_url TEXT NOT NULL,
    body BLOB NOT NULL,
    state TEXT NOT NULL CHECK(state IN ('prepared', 'in_flight', 'unknown', 'acknowledged')),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
INSERT INTO upload_attempts_v6 SELECT operation_id, account_id, resource_url, body, state, created_at FROM upload_attempts;
DROP TABLE upload_attempts;
ALTER TABLE upload_attempts_v6 RENAME TO upload_attempts;
