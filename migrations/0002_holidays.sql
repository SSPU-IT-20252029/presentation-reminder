BEGIN;

ALTER TABLE schedule_messages ADD COLUMN week_offset INTEGER NOT NULL DEFAULT 0;

CREATE TABLE IF NOT EXISTS schedule_holidays (
    schedule_id  INTEGER NOT NULL REFERENCES schedule_messages(id),
    date         TEXT NOT NULL,
    reason       TEXT NOT NULL DEFAULT '',
    created_at   TEXT NOT NULL,
    PRIMARY KEY (schedule_id, date)
);

INSERT OR IGNORE INTO schema_migrations (version, applied_at)
VALUES (2, strftime('%Y-%m-%dT%H:%M:%SZ', 'now'));

COMMIT;
