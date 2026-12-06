CREATE TABLE IF NOT EXISTS material_versions (
    material TEXT NOT NULL, revision INTEGER NOT NULL, project TEXT NOT NULL, name TEXT NOT NULL,
    sha TEXT NOT NULL, bytes INTEGER NOT NULL, actor TEXT NOT NULL, created REAL NOT NULL, legacy BLOB,
    PRIMARY KEY(material,revision)
);
CREATE INDEX IF NOT EXISTS material_version_digest ON material_versions(sha);
CREATE TABLE IF NOT EXISTS retired_blobs(sha TEXT PRIMARY KEY);
CREATE TABLE IF NOT EXISTS job_retries(original TEXT PRIMARY KEY, retry TEXT NOT NULL UNIQUE);
CREATE TABLE IF NOT EXISTS job_outputs(job TEXT NOT NULL, material TEXT NOT NULL, PRIMARY KEY(job,material));
CREATE INDEX IF NOT EXISTS output_material ON job_outputs(material);
CREATE TABLE IF NOT EXISTS project_notes(id TEXT PRIMARY KEY,project TEXT NOT NULL,title TEXT NOT NULL,
  detail TEXT NOT NULL,created REAL NOT NULL);
INSERT OR IGNORE INTO material_versions(material,revision,project,name,sha,bytes,actor,created,legacy)
    SELECT id, revision, project, name, sha, bytes, actor, created, body
    FROM materials m WHERE status<>'purged'
    AND NOT EXISTS(SELECT 1 FROM material_versions v WHERE v.material=m.id AND v.revision=m.revision);
CREATE TRIGGER IF NOT EXISTS versions_on_material_purge AFTER UPDATE OF status ON materials WHEN NEW.status='purged'
BEGIN
    INSERT OR IGNORE INTO retired_blobs SELECT sha FROM material_versions WHERE material=NEW.id;
    DELETE FROM material_versions WHERE material=NEW.id;
END;
CREATE TABLE IF NOT EXISTS research_jobs(
    job TEXT PRIMARY KEY, operation TEXT NOT NULL, material TEXT, revision INTEGER, session TEXT
);
CREATE TABLE IF NOT EXISTS codex_sessions(
    conversation TEXT PRIMARY KEY, device TEXT NOT NULL, session TEXT NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS codex_session_binding ON codex_sessions(device,session);
CREATE TABLE IF NOT EXISTS session_receipts(job TEXT PRIMARY KEY,session TEXT NOT NULL,workspace TEXT NOT NULL,
    workspace_revision TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS project_sources(
    id TEXT PRIMARY KEY,project TEXT NOT NULL,url TEXT NOT NULL,last_checked REAL NOT NULL DEFAULT 0,
    last_error TEXT NOT NULL DEFAULT '',UNIQUE(project,url)
);
CREATE TABLE IF NOT EXISTS notice_sources(
    notice TEXT PRIMARY KEY,kind TEXT NOT NULL,url TEXT NOT NULL DEFAULT '',
    reason TEXT NOT NULL,next_step TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS job_references(
    job TEXT NOT NULL, position INTEGER NOT NULL, snapshot TEXT NOT NULL,
    PRIMARY KEY(job,position)
);
CREATE INDEX IF NOT EXISTS job_reference_source ON job_references(json_extract(snapshot,'$.kind'),json_extract(snapshot,'$.id'));
CREATE TABLE IF NOT EXISTS staged_job_outputs(
    job TEXT PRIMARY KEY, sha TEXT NOT NULL, bytes INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS staged_job_output_digest ON staged_job_outputs(sha);
CREATE TRIGGER IF NOT EXISTS retire_staged_job_output AFTER DELETE ON staged_job_outputs
BEGIN
    INSERT OR IGNORE INTO retired_blobs VALUES(OLD.sha);
END;
