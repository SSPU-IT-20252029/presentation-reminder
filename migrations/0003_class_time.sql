ALTER TABLE schedule_messages
    ADD COLUMN class_time TEXT NOT NULL DEFAULT '08:00';

INSERT OR IGNORE INTO schema_migrations (version, applied_at)
VALUES (3, strftime('%Y-%m-%dT%H:%M:%SZ', 'now'));
