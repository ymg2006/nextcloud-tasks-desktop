CREATE TABLE accounts (id TEXT PRIMARY KEY, server_url TEXT NOT NULL, username TEXT NOT NULL);
CREATE TABLE task_lists (id TEXT PRIMARY KEY, account_id TEXT NOT NULL REFERENCES accounts(id), title TEXT NOT NULL, remote_url TEXT, etag TEXT);
CREATE TABLE tasks (id TEXT PRIMARY KEY, list_id TEXT NOT NULL REFERENCES task_lists(id), ical_uid TEXT NOT NULL UNIQUE, title TEXT NOT NULL, completed INTEGER NOT NULL DEFAULT 0 CHECK(completed IN (0,1)), deleted INTEGER NOT NULL DEFAULT 0 CHECK(deleted IN (0,1)), remote_url TEXT, etag TEXT);
CREATE INDEX tasks_by_list ON tasks(list_id, deleted);
CREATE TABLE mutation_queue (sequence INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE, account_id TEXT NOT NULL REFERENCES accounts(id), entity_id TEXT NOT NULL, kind TEXT NOT NULL, depends_on_entity TEXT, created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP, base_etag TEXT, retry_count INTEGER NOT NULL DEFAULT 0, last_error TEXT);
CREATE INDEX queue_by_account ON mutation_queue(account_id, sequence);
