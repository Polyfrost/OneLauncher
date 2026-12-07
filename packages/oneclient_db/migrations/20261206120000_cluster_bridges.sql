CREATE TABLE bridge_projects (
    provider INTEGER NOT NULL,
    project_id TEXT NOT NULL,
    bridge INTEGER NOT NULL,
    PRIMARY KEY (provider, project_id)
);

INSERT INTO bridge_projects (provider, project_id, bridge) VALUES
    (0, 't87XZEqv', 1),
    (0, 'u58R1TMW', 2),
    (1, '890127', 2);

CREATE TABLE bridge_artifacts (
    hash TEXT PRIMARY KEY NOT NULL,
    bridge INTEGER NOT NULL,
    FOREIGN KEY (hash) REFERENCES artifacts (hash) ON DELETE CASCADE
);

CREATE VIEW bridge_hashes AS
SELECT pr.hash, bp.bridge
FROM provider_releases pr
JOIN bridge_projects bp ON bp.provider = pr.provider AND bp.project_id = pr.project_id
UNION ALL
SELECT hash, bridge FROM bridge_artifacts;

CREATE VIEW cluster_bridge_links AS
SELECT ca.cluster_id, bp.bridge
FROM cluster_artifacts ca
JOIN provider_releases pr ON pr.hash = ca.hash
JOIN bridge_projects bp ON bp.provider = pr.provider AND bp.project_id = pr.project_id
UNION ALL
SELECT ca.cluster_id, ba.bridge
FROM cluster_artifacts ca
JOIN bridge_artifacts ba ON ba.hash = ca.hash;

ALTER TABLE clusters ADD COLUMN bridges INTEGER NOT NULL DEFAULT 0;

UPDATE clusters
SET bridges = (SELECT COALESCE(MAX(bridge & 1), 0) | COALESCE(MAX(bridge & 2), 0) FROM cluster_bridge_links WHERE cluster_id = clusters.id);

CREATE TRIGGER cluster_bridges_on_link
AFTER INSERT ON cluster_artifacts
WHEN EXISTS (SELECT 1 FROM bridge_hashes WHERE hash = NEW.hash)
BEGIN
    UPDATE clusters
    SET bridges = (SELECT COALESCE(MAX(bridge & 1), 0) | COALESCE(MAX(bridge & 2), 0) FROM cluster_bridge_links WHERE cluster_id = NEW.cluster_id)
    WHERE id = NEW.cluster_id;
END;

CREATE TRIGGER cluster_bridges_on_unlink
AFTER DELETE ON cluster_artifacts
WHEN EXISTS (SELECT 1 FROM bridge_hashes WHERE hash = OLD.hash)
BEGIN
    UPDATE clusters
    SET bridges = (SELECT COALESCE(MAX(bridge & 1), 0) | COALESCE(MAX(bridge & 2), 0) FROM cluster_bridge_links WHERE cluster_id = OLD.cluster_id)
    WHERE id = OLD.cluster_id;
END;

CREATE TRIGGER cluster_bridges_on_release
AFTER INSERT ON provider_releases
WHEN EXISTS (SELECT 1 FROM bridge_projects WHERE provider = NEW.provider AND project_id = NEW.project_id)
BEGIN
    UPDATE clusters
    SET bridges = (SELECT COALESCE(MAX(bridge & 1), 0) | COALESCE(MAX(bridge & 2), 0) FROM cluster_bridge_links WHERE cluster_id = clusters.id)
    WHERE id IN (SELECT cluster_id FROM cluster_artifacts WHERE hash = NEW.hash);
END;

CREATE TRIGGER cluster_bridges_on_release_changed
AFTER UPDATE OF hash, provider, project_id ON provider_releases
WHEN EXISTS (SELECT 1 FROM bridge_projects WHERE provider = OLD.provider AND project_id = OLD.project_id)
    OR EXISTS (SELECT 1 FROM bridge_projects WHERE provider = NEW.provider AND project_id = NEW.project_id)
BEGIN
    UPDATE clusters
    SET bridges = (SELECT COALESCE(MAX(bridge & 1), 0) | COALESCE(MAX(bridge & 2), 0) FROM cluster_bridge_links WHERE cluster_id = clusters.id)
    WHERE id IN (SELECT cluster_id FROM cluster_artifacts WHERE hash IN (OLD.hash, NEW.hash));
END;

CREATE TRIGGER cluster_bridges_on_release_removed
AFTER DELETE ON provider_releases
WHEN EXISTS (SELECT 1 FROM bridge_projects WHERE provider = OLD.provider AND project_id = OLD.project_id)
BEGIN
    UPDATE clusters
    SET bridges = (SELECT COALESCE(MAX(bridge & 1), 0) | COALESCE(MAX(bridge & 2), 0) FROM cluster_bridge_links WHERE cluster_id = clusters.id)
    WHERE id IN (SELECT cluster_id FROM cluster_artifacts WHERE hash = OLD.hash);
END;

CREATE TRIGGER cluster_bridges_on_jar
AFTER INSERT ON bridge_artifacts
BEGIN
    UPDATE clusters
    SET bridges = (SELECT COALESCE(MAX(bridge & 1), 0) | COALESCE(MAX(bridge & 2), 0) FROM cluster_bridge_links WHERE cluster_id = clusters.id)
    WHERE id IN (SELECT cluster_id FROM cluster_artifacts WHERE hash = NEW.hash);
END;
