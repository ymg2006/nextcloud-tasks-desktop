CREATE TABLE remote_resource_heads (
    list_id TEXT NOT NULL REFERENCES task_lists(id),
    remote_url TEXT NOT NULL,
    version_sequence INTEGER NOT NULL REFERENCES remote_resource_versions(sequence),
    PRIMARY KEY (list_id, remote_url)
);
INSERT INTO remote_resource_heads(list_id, remote_url, version_sequence)
SELECT list_id, remote_url, MAX(sequence) FROM remote_resource_versions GROUP BY list_id, remote_url;
