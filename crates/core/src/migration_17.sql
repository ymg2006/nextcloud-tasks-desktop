CREATE TABLE remote_priority_drafts (
    id TEXT PRIMARY KEY,
    account_id TEXT NOT NULL REFERENCES accounts(id),
    list_id TEXT NOT NULL REFERENCES task_lists(id),
    remote_url TEXT NOT NULL,
    base_sequence INTEGER NOT NULL REFERENCES remote_resource_versions(sequence),
    priority INTEGER NOT NULL CHECK(priority BETWEEN 0 AND 9),
    revision INTEGER NOT NULL CHECK(revision > 0),
    UNIQUE(list_id, remote_url)
);
