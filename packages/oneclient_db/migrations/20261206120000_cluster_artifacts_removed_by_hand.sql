ALTER TABLE cluster_artifacts ADD COLUMN removed_by_hand_at TEXT;

CREATE TRIGGER cluster_artifacts_clear_removed_by_hand
AFTER UPDATE OF enabled ON cluster_artifacts
WHEN NEW.enabled != 0 AND NEW.removed_by_hand_at IS NOT NULL
BEGIN
    UPDATE cluster_artifacts
    SET removed_by_hand_at = NULL
    WHERE cluster_id = NEW.cluster_id AND hash = NEW.hash;
END;
