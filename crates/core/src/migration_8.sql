CREATE TABLE remote_inventory (list_id TEXT PRIMARY KEY REFERENCES task_lists(id));
CREATE TABLE remote_inventory_items (
    list_id TEXT NOT NULL REFERENCES remote_inventory(list_id),
    remote_url TEXT NOT NULL,
    version_sequence INTEGER NOT NULL REFERENCES remote_resource_versions(sequence),
    PRIMARY KEY (list_id, remote_url)
);
