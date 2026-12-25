CREATE TABLE notification_settings (
    id INTEGER PRIMARY KEY CHECK(id = 1),
    enabled INTEGER NOT NULL CHECK(enabled IN (0, 1)),
    privacy_mode INTEGER NOT NULL CHECK(privacy_mode IN (0, 1))
);
INSERT INTO notification_settings(id, enabled, privacy_mode) VALUES(1, 1, 1);
