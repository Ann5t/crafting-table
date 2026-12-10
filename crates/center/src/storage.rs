use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use axum::{
    body::{Body, Bytes},
    http::StatusCode,
};
use base64::{engine::general_purpose::STANDARD, write::EncoderWriter};
use futures_util::StreamExt;
use rusqlite::{Connection, Row, ToSql, Transaction, TransactionBehavior, params};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;
use tokio::io::AsyncWriteExt;
use tokio::sync::Semaphore;

use crate::{
    auth, dot,
    error::{Problem, Result},
};

const SCHEMA: &str = include_str!("schema.sql");

#[derive(Clone)]
pub(crate) struct Store {
    inner: Arc<StoreInner>,
}

struct StoreInner {
    database: PathBuf,
    blobs: PathBuf,
    provider_vault: PathBuf,
    pending: Arc<Semaphore>,
    dot_changed: tokio::sync::Notify,
}

impl Store {
    pub(crate) fn open(folder: &Path) -> Result<Self> {
        if folder.join(".restore-pending").exists() {
            return Err(Problem::conflict(
                "数据目录仅部分还原，请使用完整备份还原到新目录。",
            ));
        }
        let blobs = folder.join("blobs");
        auth::private_dir(&blobs)?;
        let store = Self {
            inner: Arc::new(StoreInner {
                database: folder.join("desk.sqlite3"),
                blobs,
                provider_vault: folder.join("provider-vault"),
                pending: Arc::new(Semaphore::new(8)),
                dot_changed: tokio::sync::Notify::new(),
            }),
        };
        let mut db = store.connect()?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        let tx = write_transaction(&mut db)?;
        tx.execute_batch(SCHEMA)?;
        ensure_column(&tx, "jobs", "project", "TEXT")?;
        ensure_column(&tx, "jobs", "manage_files", "INTEGER NOT NULL DEFAULT 0")?;
        ensure_column(&tx, "jobs", "input_sha", "TEXT")?;
        ensure_column(&tx, "jobs", "input_text", "TEXT NOT NULL DEFAULT ''")?;
        ensure_column(&tx, "jobs", "dot_project", "TEXT")?;
        ensure_column(&tx, "jobs", "followup_from", "TEXT")?;
        ensure_column(&tx, "jobs", "not_before", "REAL NOT NULL DEFAULT 0")?;
        ensure_column(&tx, "jobs", "followup_round", "INTEGER NOT NULL DEFAULT 0")?;
        ensure_column(&tx, "jobs", "followup_fact_key", "TEXT NOT NULL DEFAULT ''")?;
        tx.execute_batch(
            "CREATE INDEX IF NOT EXISTS assistant_queue ON jobs(target,not_before,created)
                WHERE kind='followup' AND status='queued';
             CREATE INDEX IF NOT EXISTS assistant_usage ON jobs(touched) WHERE followup_from IS NOT NULL;
             CREATE INDEX IF NOT EXISTS assistant_origin ON jobs(followup_from) WHERE followup_from IS NOT NULL;",
        )?;
        if !has_column(&tx, "jobs", "lease_device")? {
            tx.execute_batch(
                "ALTER TABLE jobs ADD COLUMN lease_device TEXT;
                ALTER TABLE jobs ADD COLUMN lease_project TEXT;
                UPDATE jobs SET lease_project=project,lease_device=CASE WHEN touched=0 THEN ''
                    ELSE coalesce((SELECT hash FROM devices WHERE id=jobs.target),'') END
                WHERE lease IS NOT NULL;",
            )?;
        }
        ensure_column(&tx, "jobs", "credential_source", "TEXT NOT NULL DEFAULT ''")?;
        ensure_column(&tx, "jobs", "model_requested", "INTEGER NOT NULL DEFAULT 0")?;
        ensure_column(&tx, "jobs", "failure_code", "TEXT NOT NULL DEFAULT ''")?;
        ensure_column(&tx, "jobs", "effort", "TEXT NOT NULL DEFAULT ''")?;
        ensure_column(&tx, "jobs", "actual_effort", "TEXT NOT NULL DEFAULT ''")?;
        ensure_column(&tx, "jobs", "attachment_context", "TEXT")?;
        ensure_column(&tx, "jobs", "confirm_stop", "INTEGER NOT NULL DEFAULT 0")?;
        ensure_column(&tx, "jobs", "workspace_id", "TEXT NOT NULL DEFAULT ''")?;
        ensure_column(&tx, "jobs", "workspace_log", "TEXT NOT NULL DEFAULT ''")?;
        ensure_column(
            &tx,
            "jobs",
            "lease_chatgpt_account",
            "TEXT NOT NULL DEFAULT ''",
        )?;
        tx.execute_batch(
            "CREATE INDEX IF NOT EXISTS jobs_executing ON jobs(target,touched,conversation)
             WHERE status='running' OR (status='stopped' AND confirm_stop=1);",
        )?;
        ensure_column(
            &tx,
            "devices",
            "managed_connections",
            "INTEGER NOT NULL DEFAULT 0",
        )?;
        ensure_column(&tx, "projects", "ai_write", "INTEGER NOT NULL DEFAULT 1")?;
        tx.execute_batch(concat!(
            include_str!("project_history.sql"),
            include_str!("handoff.sql")
        ))?;
        if !has_column(&tx, "material_versions", "extracted")? {
            tx.execute_batch(include_str!("material_version_text.sql"))?;
        }
        tx.execute_batch(
            "CREATE TRIGGER IF NOT EXISTS version_on_chat_output_insert AFTER INSERT ON materials
             WHEN NEW.status='pending'
             BEGIN
                 INSERT INTO material_versions(material,revision,project,name,sha,bytes,actor,created,legacy,extracted)
                 VALUES(NEW.id,NEW.revision,NEW.project,NEW.name,NEW.sha,NEW.bytes,NEW.actor,NEW.created,NEW.body,NEW.extracted);
             END;",
        )?;
        if !has_column(&tx, "material_reads", "revision")? {
            tx.execute_batch(include_str!("material_read_versions.sql"))?;
        }
        ensure_column(
            &tx,
            "project_watches",
            "last_reviewed",
            "REAL NOT NULL DEFAULT 0",
        )?;
        ensure_column(
            &tx,
            "project_watches",
            "seed_sha",
            "TEXT NOT NULL DEFAULT ''",
        )?;
        ensure_column(&tx, "notice_sources", "source_offset", "INTEGER")?;
        ensure_column(&tx, "notice_sources", "source_revision", "INTEGER")?;
        if !has_column(&tx, "dot_notices", "evidence_key")? {
            tx.execute_batch("ALTER TABLE dot_notices ADD COLUMN evidence_key TEXT;
                CREATE UNIQUE INDEX dot_evidence_key ON dot_notices(watch,evidence_key) WHERE evidence_key IS NOT NULL;")?;
            let previous = select(
                &tx,
                "SELECT id,excerpt FROM dot_notices ORDER BY created,id",
                &[],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )?;
            for (id, excerpt) in previous {
                tx.execute(
                    "UPDATE OR IGNORE dot_notices SET evidence_key=?1 WHERE id=?2",
                    params![dot::evidence_key(&excerpt), id],
                )?;
            }
        }
        crate::model_settings::initialize(&store, &tx)?;
        tx.commit()?;
        Ok(store)
    }

    pub(crate) fn connect(&self) -> Result<Connection> {
        let db = Connection::open(&self.inner.database)?;
        db.busy_timeout(Duration::from_secs(10))?;
        Ok(db)
    }

    pub(crate) fn provider_vault(&self) -> &Path {
        &self.inner.provider_vault
    }

    pub(crate) fn dot_changed(&self) -> &tokio::sync::Notify {
        &self.inner.dot_changed
    }

    pub(crate) async fn run<F, R>(&self, operation: F) -> Result<R>
    where
        F: FnOnce(&Self, &mut Connection) -> Result<R> + Send + 'static,
        R: Send + 'static,
    {
        let store = self.clone();
        let permit = self
            .inner
            .pending
            .clone()
            .acquire_owned()
            .await
            .map_err(Problem::internal)?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let mut db = store.connect()?;
            operation(&store, &mut db)
        })
        .await
        .map_err(Problem::internal)?
    }

    pub(crate) fn pair(&self, device: &str, token: &str) -> Result<()> {
        let device = auth::device_id(device)?;
        let db = self.connect()?;
        let inserted = db.execute(
            "INSERT INTO devices(id,hash) VALUES (?1,?2) ON CONFLICT(id) DO NOTHING",
            params![device, auth::digest(token.as_bytes())],
        )?;
        if inserted == 0 {
            return Err(Problem::conflict("此设备 ID 已登记。"));
        }
        Ok(())
    }

    pub(crate) fn revoke(&self, device: &str) -> Result<()> {
        let mut db = self.connect()?;
        let tx = write_transaction(&mut db)?;
        if tx.execute(
            "DELETE FROM devices WHERE id=?1",
            [auth::device_id(device)?],
        )? == 0
        {
            return Err(Problem::missing("执行设备未登记。"));
        }
        tx.execute(
            "DELETE FROM executor_capability_reports WHERE device=?1",
            [device],
        )?;
        tx.execute(
            "DELETE FROM executor_capability_settings WHERE device=?1",
            [device],
        )?;
        tx.execute(
            "UPDATE jobs SET touched=0,lease_device=coalesce(lease_device,'') WHERE target=?1 AND status='running'",
            [device],
        )?;
        tx.commit()?;
        Ok(())
    }

    fn blob_path(&self, sha: &str) -> Result<PathBuf> {
        if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Problem::internal(io::Error::other(
                "invalid stored content digest",
            )));
        }
        Ok(self.inner.blobs.join(sha))
    }

    pub(crate) fn stage(&self, content: &[u8]) -> Result<StagedBlob> {
        let sha = auth::digest(content);
        let mut file = NamedTempFile::new_in(&self.inner.blobs)?;
        file.write_all(content)?;
        file.as_file().sync_all()?;
        Ok(StagedBlob {
            sha,
            length: content.len() as u64,
            file,
        })
    }

    pub(crate) async fn stage_stream(&self, body: Body, limit: u64) -> Result<StagedBlob> {
        let store = self.clone();
        let temporary =
            tokio::task::spawn_blocking(move || NamedTempFile::new_in(&store.inner.blobs))
                .await
                .map_err(Problem::internal)??;
        let mut file = tokio::fs::File::from_std(temporary.as_file().try_clone()?);
        let mut stream = body.into_data_stream();
        let mut digest = Sha256::new();
        let mut length = 0;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|_| Problem::bad("原件传输中断，请重试。"))?;
            length += chunk.len() as u64;
            if length > limit {
                return Err(Problem::new(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "原件大小超出限制。",
                ));
            }
            digest.update(&chunk);
            file.write_all(&chunk).await?;
        }
        file.flush().await?;
        file.sync_all().await?;
        drop(file);
        Ok(StagedBlob {
            sha: format!("{:x}", digest.finalize()),
            length,
            file: temporary,
        })
    }

    pub(crate) fn publish(&self, staged: StagedBlob) -> Result<String> {
        let path = self.blob_path(&staged.sha)?;
        match staged.file.persist_noclobber(&path) {
            Ok(_) => {
                #[cfg(unix)]
                File::open(&self.inner.blobs)?.sync_all()?;
            }
            Err(error)
                if error.error.kind() == io::ErrorKind::AlreadyExists
                    && blob_is_present(&path, staged.length)? => {}
            Err(error) => return Err(error.error.into()),
        }
        Ok(staged.sha)
    }

    pub(crate) fn reclaim(&self, db: &mut Connection, sha: &str) -> Result<()> {
        let tx = write_transaction(db)?;
        let referenced = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM materials WHERE sha=?1 AND status<>'purged'
            UNION ALL SELECT 1 FROM material_versions WHERE sha=?1
            UNION ALL SELECT 1 FROM jobs WHERE input_sha=?1 OR result_sha256=?1
            UNION ALL SELECT 1 FROM job_image_previews WHERE preview_sha=?1
            UNION ALL SELECT 1 FROM job_extra_attachments WHERE input_sha=?1
            UNION ALL SELECT 1 FROM staged_job_outputs WHERE sha=?1)",
            [sha],
            |row| row.get::<_, bool>(0),
        )?;
        if !referenced {
            match fs::remove_file(self.blob_path(sha)?) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        tx.execute("DELETE FROM retired_blobs WHERE sha=?1", [sha])?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn reclaim_purged(&self) -> Result<()> {
        let mut db = self.connect()?;
        let digests = select(
            &db,
            "SELECT sha FROM materials WHERE status='purged' UNION SELECT sha FROM retired_blobs",
            &[],
            |row| row.get::<_, String>(0),
        )?;
        for sha in digests {
            self.reclaim(&mut db, &sha)?;
        }
        Ok(())
    }

    pub(crate) fn blob(&self, sha: Option<&str>, old: Option<Vec<u8>>) -> Result<Option<Blob>> {
        if let Some(content) = old {
            return Ok(Some(Blob::Legacy(Bytes::from(content))));
        }
        sha.filter(|sha| !sha.is_empty())
            .map(|sha| Ok(Blob::Disk(File::open(self.blob_path(sha)?)?)))
            .transpose()
    }
}

pub(crate) fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

pub(crate) fn write_transaction(db: &mut Connection) -> Result<Transaction<'_>> {
    Ok(db.transaction_with_behavior(TransactionBehavior::Immediate)?)
}

fn ensure_column(tx: &Transaction<'_>, table: &str, name: &str, sql_type: &str) -> Result<()> {
    if !has_column(tx, table, name)? {
        tx.execute_batch(&format!(
            "ALTER TABLE {table} ADD COLUMN {name} {sql_type};"
        ))?;
    }
    Ok(())
}

fn has_column(tx: &Transaction<'_>, table: &str, name: &str) -> Result<bool> {
    Ok(tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name=?2)",
        [table, name],
        |row| row.get(0),
    )?)
}

pub(crate) fn select<T>(
    db: &Connection,
    query: &str,
    parameters: &[&dyn ToSql],
    row: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>> {
    Ok(db
        .prepare(query)?
        .query_map(parameters, row)?
        .collect::<rusqlite::Result<_>>()?)
}

fn blob_is_present(path: &Path, length: u64) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() && metadata.len() == length => Ok(true),
        Ok(_) => Err(Problem::internal(io::Error::other(
            "stored content length or type differs",
        ))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

pub(crate) struct StagedBlob {
    pub(crate) sha: String,
    pub(crate) length: u64,
    file: NamedTempFile,
}

impl StagedBlob {
    pub(crate) fn open(&self) -> Result<Blob> {
        Ok(Blob::Disk(File::open(self.file.path())?))
    }

    pub(crate) fn read_small(&self, limit: u64) -> Result<Option<Vec<u8>>> {
        if self.length > limit {
            return Ok(None);
        }
        let mut bytes = Vec::new();
        File::open(self.file.path())?
            .take(limit + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 != self.length {
            return Err(Problem::internal(io::Error::other(
                "staged file length changed",
            )));
        }
        Ok(Some(bytes))
    }
}

pub(crate) enum Blob {
    Disk(File),
    Legacy(Bytes),
}

impl Blob {
    pub(crate) fn size(&self) -> Result<u64> {
        match self {
            Self::Disk(file) => Ok(file.metadata()?.len()),
            Self::Legacy(bytes) => Ok(bytes.len() as u64),
        }
    }

    pub(crate) fn encode(self) -> Result<String> {
        use base64::Engine;
        match self {
            Self::Legacy(bytes) => Ok(STANDARD.encode(bytes)),
            Self::Disk(file) => {
                let mut writer = EncoderWriter::new(Vec::new(), &STANDARD);
                io::copy(
                    &mut file.take(super::validate::MAX_INPUT as u64 + 1),
                    &mut writer,
                )?;
                String::from_utf8(writer.finish()?).map_err(Problem::internal)
            }
        }
    }
}
