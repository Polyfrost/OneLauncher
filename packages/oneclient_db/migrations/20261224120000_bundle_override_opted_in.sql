-- Set on a `disabled` row that replaced an `enabled` one, so switching the mod
-- back on can restore the opt-in.
ALTER TABLE cluster_bundle_overrides ADD COLUMN opted_in INTEGER NOT NULL DEFAULT 0;
