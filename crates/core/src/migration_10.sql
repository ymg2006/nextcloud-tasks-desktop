ALTER TABLE task_lists ADD COLUMN writable INTEGER CHECK(writable IN (0,1));
CREATE TABLE remote_summary_drafts (
    id TEXT PRIMARY KEY,
    account_id TEXT NOT NULL REFERENCES accounts(id),
    list_id TEXT NOT NULL REFERENCES task_lists(id),
    remote_url TEXT NOT NULL,
    base_sequence INTEGER NOT NULL REFERENCES remote_resource_versions(sequence),
    summary TEXT NOT NULL,
    revision INTEGER NOT NULL CHECK(revision > 0),
    UNIQUE(list_id, remote_url)
);
