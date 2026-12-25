CREATE TABLE local_reminders (
    task_id TEXT PRIMARY KEY REFERENCES tasks(id),
    fire_at INTEGER NOT NULL,
    revision INTEGER NOT NULL CHECK(revision > 0),
    requested_at INTEGER
);
