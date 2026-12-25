-- The server snapshot stays immutable. Keep an in-flight copy so a lost
-- response can be reconciled even if the user has edited the task again.
CREATE TABLE property_drafts (
    list_id TEXT NOT NULL REFERENCES task_lists(id),
    account_id TEXT NOT NULL REFERENCES accounts(id),
    remote_url TEXT NOT NULL,
    base_sequence INTEGER NOT NULL REFERENCES remote_resource_versions(sequence),
    revision TEXT NOT NULL UNIQUE,
    body BLOB NOT NULL,
    sent BLOB,
    destination TEXT REFERENCES task_lists(id),
    blocked INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(list_id, remote_url)
);
