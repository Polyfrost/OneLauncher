CREATE TABLE release_migration_waitlist_next (
    target_cluster_id INTEGER NOT NULL,
    provider INTEGER NOT NULL,
    project_id TEXT NOT NULL,
    bridged_loader INTEGER NOT NULL DEFAULT 0,
    content_type INTEGER NOT NULL,
    source_hash TEXT NOT NULL,
    display_name TEXT NOT NULL DEFAULT '',
    added_at TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    PRIMARY KEY (target_cluster_id, provider, project_id, bridged_loader),
    FOREIGN KEY (target_cluster_id) REFERENCES clusters (id) ON DELETE CASCADE
);

INSERT INTO release_migration_waitlist_next (
    target_cluster_id, provider, project_id, bridged_loader, content_type,
    source_hash, display_name, added_at, expires_at, enabled
)
SELECT
    target_cluster_id, provider, project_id, 0, content_type,
    source_hash, display_name, added_at, expires_at, enabled
FROM release_migration_waitlist;

DROP TABLE release_migration_waitlist;
ALTER TABLE release_migration_waitlist_next RENAME TO release_migration_waitlist;
CREATE INDEX release_migration_waitlist_expires_at_idx ON release_migration_waitlist (expires_at);
