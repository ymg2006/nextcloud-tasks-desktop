ALTER TABLE tasks ADD COLUMN parent_id TEXT REFERENCES tasks(id);
CREATE INDEX tasks_parent_id_idx ON tasks(parent_id);
