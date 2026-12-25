CREATE TABLE local_reminder_sequence (
    id INTEGER PRIMARY KEY CHECK(id = 1),
    revision INTEGER NOT NULL CHECK(revision >= 0)
);
INSERT INTO local_reminder_sequence(id, revision)
SELECT 1, COALESCE(MAX(revision), 0) FROM local_reminders;
