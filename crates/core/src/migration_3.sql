CREATE UNIQUE INDEX task_lists_remote_identity ON task_lists(account_id, remote_url) WHERE remote_url IS NOT NULL;
CREATE TABLE remote_resource_versions (
    sequence INTEGER PRIMARY KEY AUTOINCREMENT,
    list_id TEXT NOT NULL REFERENCES task_lists(id),
    remote_url TEXT NOT NULL,
    etag TEXT NOT NULL,
    icalendar BLOB NOT NULL,
    observed_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    UNIQUE(list_id, remote_url, etag)
);
