CREATE TABLE kept_artifacts (
    cluster_id INTEGER NOT NULL,
    hash TEXT NOT NULL,
    PRIMARY KEY (cluster_id, hash),
    FOREIGN KEY (cluster_id) REFERENCES clusters (id) ON DELETE CASCADE,
    FOREIGN KEY (hash) REFERENCES artifacts (hash) ON DELETE CASCADE
);

CREATE TRIGGER kept_artifacts_clear_when_linked
AFTER INSERT ON cluster_artifacts
BEGIN
    DELETE FROM kept_artifacts
    WHERE cluster_id = NEW.cluster_id AND hash = NEW.hash;
END;

CREATE TRIGGER kept_artifacts_block_delete
BEFORE DELETE ON artifacts
WHEN EXISTS (SELECT 1 FROM kept_artifacts WHERE hash = OLD.hash)
BEGIN
    SELECT RAISE(IGNORE);
END;
