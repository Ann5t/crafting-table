CREATE TABLE IF NOT EXISTS display_icons (
    kind TEXT NOT NULL, id TEXT NOT NULL, icon TEXT NOT NULL, PRIMARY KEY (kind,id)
);
CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS model_presets (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    provider TEXT NOT NULL,
    model TEXT NOT NULL,
    effort TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS devices (id TEXT PRIMARY KEY, hash TEXT NOT NULL, seen REAL DEFAULT 0, caps TEXT DEFAULT '[]');
CREATE TABLE IF NOT EXISTS executor_names (id TEXT PRIMARY KEY, name TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS executor_capability_reports (
    device TEXT PRIMARY KEY, probe TEXT NOT NULL, checked REAL NOT NULL, payload TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS executor_capability_settings (
    device TEXT NOT NULL, operation TEXT NOT NULL, alias TEXT NOT NULL DEFAULT '',
    enabled INTEGER NOT NULL DEFAULT 1, PRIMARY KEY(device,operation)
);
CREATE TABLE IF NOT EXISTS client_devices (
    id TEXT PRIMARY KEY, platform TEXT NOT NULL, seen REAL NOT NULL, name TEXT NOT NULL DEFAULT ''
);
CREATE TABLE IF NOT EXISTS jobs (
    id TEXT PRIMARY KEY, fingerprint TEXT NOT NULL, conversation TEXT NOT NULL, created REAL NOT NULL,
    prompt TEXT NOT NULL, kind TEXT NOT NULL, target TEXT NOT NULL, provider TEXT NOT NULL, model TEXT NOT NULL,
    context TEXT NOT NULL, filename TEXT, input BLOB, status TEXT NOT NULL DEFAULT 'queued',
    lease TEXT, touched REAL, message TEXT DEFAULT '', actual_model TEXT DEFAULT '', provider_request TEXT DEFAULT '',
    pages INTEGER DEFAULT 0, result BLOB, result_sha256 TEXT DEFAULT '',
    project TEXT, manage_files INTEGER NOT NULL DEFAULT 0, input_sha TEXT,
    workspace_id TEXT NOT NULL DEFAULT '', workspace_log TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS pending ON jobs(target,status,created);
CREATE INDEX IF NOT EXISTS history ON jobs(conversation,created);
CREATE INDEX IF NOT EXISTS project_history_lookup ON jobs(project,created DESC,id DESC) WHERE status='done';
CREATE TABLE IF NOT EXISTS chat_subagents (
    id TEXT PRIMARY KEY, job TEXT NOT NULL REFERENCES jobs(id) ON DELETE CASCADE,
    lease_hash BLOB NOT NULL, title TEXT NOT NULL, status TEXT NOT NULL,
    result TEXT NOT NULL DEFAULT '', created REAL NOT NULL
);
CREATE INDEX IF NOT EXISTS chat_subagents_job ON chat_subagents(job,created DESC);
CREATE TRIGGER IF NOT EXISTS chat_subagents_job_deleted AFTER DELETE ON jobs BEGIN
    DELETE FROM chat_subagents WHERE job=old.id;
END;
CREATE TABLE IF NOT EXISTS job_image_previews (
    job TEXT PRIMARY KEY, preview_sha TEXT NOT NULL, original_sha TEXT NOT NULL, original_bytes INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS job_extra_attachments (
    id TEXT PRIMARY KEY, job TEXT NOT NULL, position INTEGER NOT NULL,
    filename TEXT NOT NULL, input_sha TEXT NOT NULL, input_text TEXT NOT NULL,
    image INTEGER NOT NULL, UNIQUE(job,position)
);
CREATE TABLE IF NOT EXISTS conversation_archives (id TEXT PRIMARY KEY);
CREATE TABLE IF NOT EXISTS conversation_projects (id TEXT PRIMARY KEY, project TEXT);
CREATE TABLE IF NOT EXISTS assistant_pauses (conversation TEXT PRIMARY KEY, created REAL NOT NULL);
CREATE TABLE IF NOT EXISTS assistant_manual_checks (request TEXT PRIMARY KEY, job TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS assistant_manual_job ON assistant_manual_checks(job);
CREATE TABLE IF NOT EXISTS retired_codex_sessions (session TEXT PRIMARY KEY);
CREATE TABLE IF NOT EXISTS projects (id TEXT PRIMARY KEY, name TEXT NOT NULL, created REAL NOT NULL, ai_write INTEGER NOT NULL DEFAULT 1);
CREATE TABLE IF NOT EXISTS materials (
    id TEXT PRIMARY KEY, project TEXT NOT NULL, original_name TEXT NOT NULL, name TEXT NOT NULL,
    sha TEXT NOT NULL, bytes INTEGER NOT NULL, body BLOB, extracted TEXT NOT NULL,
    actor TEXT NOT NULL, revision INTEGER NOT NULL DEFAULT 1, status TEXT NOT NULL DEFAULT 'active', created REAL NOT NULL
);
CREATE INDEX IF NOT EXISTS material_project ON materials(project,status,created);
CREATE TABLE IF NOT EXISTS chat_material_saves (
    job TEXT NOT NULL, part TEXT NOT NULL, project TEXT NOT NULL, material TEXT NOT NULL,
    PRIMARY KEY(job,part,project)
);
CREATE INDEX IF NOT EXISTS chat_material_origin ON chat_material_saves(material);
CREATE TABLE IF NOT EXISTS material_reads(job TEXT,material TEXT,name TEXT,sha TEXT,PRIMARY KEY(job,material,sha));
CREATE TABLE IF NOT EXISTS material_writes(job TEXT,call_id TEXT,signature TEXT,receipt TEXT,PRIMARY KEY(job,call_id));
CREATE TABLE IF NOT EXISTS project_watches (
    id TEXT PRIMARY KEY, project TEXT NOT NULL, phrase TEXT NOT NULL, created REAL NOT NULL,
    UNIQUE(project,phrase)
);
CREATE TABLE IF NOT EXISTS dot_notices (
    id TEXT PRIMARY KEY, watch TEXT NOT NULL, material TEXT NOT NULL, name TEXT NOT NULL,
    sha TEXT NOT NULL, excerpt TEXT NOT NULL, archived INTEGER NOT NULL DEFAULT 0, created REAL NOT NULL,
    UNIQUE(watch,sha)
);
CREATE TABLE IF NOT EXISTS dot_follows (
    project TEXT NOT NULL, question TEXT NOT NULL, created REAL NOT NULL,
    PRIMARY KEY(project,question)
);
CREATE TABLE IF NOT EXISTS dot_checks (
    id INTEGER PRIMARY KEY, project TEXT NOT NULL, kind TEXT NOT NULL, source TEXT NOT NULL,
    sha TEXT NOT NULL, revision INTEGER, created REAL NOT NULL, due REAL,
    attempt INTEGER NOT NULL DEFAULT 0, UNIQUE(project,kind,sha)
);
CREATE INDEX IF NOT EXISTS dot_due ON dot_checks(due,id) WHERE due IS NOT NULL;
CREATE TABLE IF NOT EXISTS dot_updates (
    seq INTEGER PRIMARY KEY, job TEXT NOT NULL UNIQUE, project TEXT NOT NULL,
    question TEXT NOT NULL, evidence_key TEXT NOT NULL, UNIQUE(project,question,evidence_key)
);
INSERT OR IGNORE INTO settings VALUES ('models','{"deepseek":"deepseek-flash","minimax":"MiniMax-M4","codex":""}');
INSERT OR IGNORE INTO settings VALUES ('default','');
INSERT OR IGNORE INTO settings VALUES ('default_model_preset','');
INSERT OR IGNORE INTO settings VALUES ('model_efforts','{}');
