-- IDs 1 through 4 correspond to the standard VTODO states in TaskFilter.
-- Custom IDs are never reused, including after a status has been removed.
CREATE TABLE status_definitions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL COLLATE NOCASE UNIQUE,
    position INTEGER NOT NULL
);
INSERT INTO status_definitions(id, name, position) VALUES
    (1, 'Planned', 0), (2, 'Doing', 1), (3, 'Done', 2), (4, 'Cancelled', 3);

-- A task keeps its iCalendar UID when it first uploads or changes lists.
CREATE TABLE custom_task_status (
    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    uid TEXT NOT NULL,
    status_id INTEGER NOT NULL CHECK(status_id > 4)
        REFERENCES status_definitions(id) ON DELETE CASCADE,
    PRIMARY KEY(account_id, uid)
);
CREATE INDEX custom_task_status_by_status ON custom_task_status(status_id);

CREATE VIEW task_workflow AS
SELECT t.id AS task_id,
       CASE
           WHEN t.completed THEN 3
           WHEN d.status = 'IN-PROCESS' THEN 2
           WHEN d.status = 'CANCELLED' THEN 4
           ELSE COALESCE(c.status_id, 1)
       END AS status_id
FROM tasks t
JOIN task_lists l ON l.id = t.list_id
LEFT JOIN task_details d ON d.task_id = t.id
LEFT JOIN custom_task_status c ON c.account_id = l.account_id AND c.uid = t.ical_uid;

CREATE TRIGGER clear_workflow_on_completion AFTER UPDATE OF completed ON tasks
WHEN OLD.completed <> NEW.completed
BEGIN
    DELETE FROM custom_task_status
    WHERE account_id = (SELECT account_id FROM task_lists WHERE id = NEW.list_id)
      AND uid = NEW.ical_uid;
END;
