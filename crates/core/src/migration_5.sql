CREATE TABLE upload_attempts (
    operation_id TEXT PRIMARY KEY REFERENCES mutation_queue(id),
    account_id TEXT NOT NULL REFERENCES accounts(id),
    resource_url TEXT NOT NULL,
    body BLOB NOT NULL,
    state TEXT NOT NULL CHECK(state IN ('prepared', 'in_flight', 'unknown')),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
