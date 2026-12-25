CREATE TABLE remote_local_reminders (
    id TEXT PRIMARY KEY,
    list_id TEXT NOT NULL REFERENCES task_lists(id),
    remote_url TEXT NOT NULL,
    ical_uid TEXT NOT NULL,
    title TEXT NOT NULL,
    fire_at INTEGER NOT NULL,
    revision INTEGER NOT NULL CHECK(revision > 0),
    requested_at INTEGER,
    UNIQUE(list_id, remote_url)
);
