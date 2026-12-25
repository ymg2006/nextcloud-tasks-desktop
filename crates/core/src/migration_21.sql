CREATE TABLE remote_description_drafts (
    id TEXT PRIMARY KEY,
    account_id TEXT NOT NULL REFERENCES accounts(id),
    list_id TEXT NOT NULL REFERENCES task_lists(id),
    remote_url TEXT NOT NULL,
    base_sequence INTEGER NOT NULL REFERENCES remote_resource_versions(sequence),
    description TEXT NOT NULL,
    revision INTEGER NOT NULL CHECK(revision > 0),
    UNIQUE(list_id, remote_url)
);
