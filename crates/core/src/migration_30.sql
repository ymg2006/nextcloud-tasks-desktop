CREATE TABLE server_reminder_drafts (
    id TEXT PRIMARY KEY REFERENCES mutation_queue(id),
    account_id TEXT NOT NULL REFERENCES accounts(id),
    list_id TEXT NOT NULL REFERENCES task_lists(id),
    remote_url TEXT NOT NULL,
    uid TEXT NOT NULL,
    base_sequence INTEGER NOT NULL REFERENCES remote_resource_versions(sequence),
    fire_at INTEGER,
    remote_etag TEXT,
    remote_body BLOB,
    UNIQUE(list_id, remote_url)
);
