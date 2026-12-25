CREATE TABLE sync_conflicts (
    operation_id TEXT PRIMARY KEY REFERENCES mutation_queue(id),
    account_id TEXT NOT NULL REFERENCES accounts(id),
    entity_id TEXT NOT NULL,
    reason TEXT NOT NULL,
    local_payload TEXT NOT NULL,
    local_body BLOB NOT NULL,
    remote_url TEXT NOT NULL,
    remote_etag TEXT NOT NULL,
    remote_body BLOB NOT NULL,
    observed_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE INDEX sync_conflicts_by_account ON sync_conflicts(account_id);
