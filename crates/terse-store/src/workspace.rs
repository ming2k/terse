//! Workspace ownership, admission and publication (ADR-0006).
//!
//! A committed SQLite image includes every managed payload. Never rename an
//! active database over its WAL. The only in-place upgrade is the final,
//! transactional SQLite backup from a fully checked staging database.

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::time::Duration;

use fs2::FileExt;
use rusqlite::backup::{Backup, StepResult};
use rusqlite::{Connection, OpenFlags};
use tempfile::NamedTempFile;

use crate::fsutil::{
    check_sidecars, export_target, occupied, parent, reserved, sibling, sync_parent, user_target,
};
use crate::{BlobVerification, Health, Result, SCHEMA_VERSION, Store, StoreError, blobs, schema};

fn lease(path: &Path) -> Result<File> {
    if occupied(path)? && !path.symlink_metadata()?.is_file() {
        return Err(StoreError::Conflict("invalid workspace lease"));
    }
    let handle = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?;
    FileExt::try_lock_exclusive(&handle).map_err(|err| {
        // fs2 reports ERROR_LOCK_VIOLATION on Windows and EWOULDBLOCK
        // on Unix. Match the native contention error on each platform.
        if err.raw_os_error() == fs2::lock_contended_error().raw_os_error() {
            StoreError::Busy
        } else {
            err.into()
        }
    })?;
    Ok(handle)
}

fn readonly(path: &Path) -> Result<Connection> {
    let path = path.canonicalize()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if path.metadata()?.nlink() > 1 {
            return Err(StoreError::Conflict(
                "multiple hard links would give one database separate WAL and lock paths",
            ));
        }
    }
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_timeout(Duration::from_secs(3))?;
    Ok(conn)
}

fn configure(conn: &Connection, wal: bool) -> Result<()> {
    conn.busy_timeout(Duration::from_secs(3))?;
    if wal {
        let mode: String = conn.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
        if mode != "wal" {
            return Err(StoreError::Unavailable(format!(
                "WAL is not available ({mode})"
            )));
        }
    }
    conn.execute_batch("PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL; PRAGMA fullfsync=ON;")?;
    let fk: bool = conn.query_row("PRAGMA foreign_keys", [], |r| r.get(0))?;
    let sync: i64 = conn.query_row("PRAGMA synchronous", [], |r| r.get(0))?;
    if !fk || sync < 2 {
        return Err(StoreError::Unavailable(
            "required SQLite durability settings unavailable".into(),
        ));
    }
    Ok(())
}

fn session_id(conn: &Connection) -> Result<[u8; 16]> {
    Ok(conn.query_row("SELECT randomblob(16)", [], |r| r.get(0))?)
}

fn identity(conn: &Connection) -> Result<String> {
    Ok(
        conn.query_row("SELECT value FROM meta WHERE key='workspace_id'", [], |r| {
            r.get(0)
        })?,
    )
}

fn copy_database(src: &Connection, dst: &mut Connection) -> Result<()> {
    let backup = Backup::new(src, dst)?;
    match backup.step(-1)? {
        StepResult::Done => Ok(()),
        _ => Err(StoreError::Busy),
    }
}

/// A private sibling keeps publication on one filesystem. Do not open the
/// destination with CREATE: even an existing zero-length file belongs to its owner.
fn stage(path: &Path) -> Result<(NamedTempFile, Connection)> {
    let file = NamedTempFile::new_in(parent(path))?;
    let conn = Connection::open_with_flags(file.path(), OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    configure(&conn, false)?;
    Ok((file, conn))
}

fn publish(file: NamedTempFile, path: &Path) -> Result<()> {
    check_sidecars(path, false)?;
    file.as_file().sync_all()?;
    file.persist_noclobber(path).map_err(|e| e.error)?;
    sync_parent(path)?;
    Ok(())
}

fn standalone(conn: &Connection) -> Result<()> {
    let mode: String = conn.query_row("PRAGMA journal_mode=DELETE", [], |r| r.get(0))?;
    if mode != "delete" {
        return Err(StoreError::Unavailable(
            "cannot close snapshot without a WAL".into(),
        ));
    }
    Ok(())
}

fn check_relations(conn: &Connection) -> Result<()> {
    if conn.prepare("PRAGMA foreign_key_check")?.exists([])? {
        return Err(StoreError::ForeignKey);
    }
    Ok(())
}

/// Check all reported rows. A single FTS failure must not hide other damage.
pub(crate) fn health(conn: &Connection) -> Result<Health> {
    assess(conn, false)
}

fn assess(conn: &Connection, deep: bool) -> Result<Health> {
    let mut index_issue = false;
    let mut stmt = conn.prepare(if deep {
        "PRAGMA integrity_check"
    } else {
        "PRAGMA quick_check"
    })?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let result: String = row.get(0)?;
        if result == "ok" {
            continue;
        }
        if result.contains("inverted index") {
            index_issue = true;
        } else {
            return Ok(Health::Damaged(result));
        }
    }
    check_relations(conn)?;
    let invalid = conn
        .prepare(
            "SELECT 1 FROM documents d WHERE typeof(d.revision) <> 'integer' OR d.revision < 0
         OR typeof(d.next_block_id) <> 'integer' OR d.status NOT IN ('active','trashed')
         OR NOT EXISTS (SELECT 1 FROM blocks b WHERE b.document_id=d.id)
         OR d.next_block_id <= (SELECT max(id) FROM blocks WHERE document_id=d.id)
         UNION ALL SELECT 1 FROM blocks
         WHERE id <= 0 OR ord < 0 OR typeof(id) <> 'integer' OR typeof(ord) <> 'integer'
         OR typeof(text) <> 'text' OR typeof(revision) <> 'integer' OR revision < 0 LIMIT 1",
        )?
        .exists([])?;
    if invalid {
        return Ok(Health::Damaged(
            "invalid block identity, order or document version".into(),
        ));
    }
    if index_issue
        || search_ids_differ(conn)?
        || (deep && !crate::documents::projections_match(conn)?)
    {
        return Ok(Health::IndexNeedsRebuild);
    }
    Ok(Health::Healthy)
}

fn search_ids_differ(conn: &Connection) -> Result<bool> {
    for sql in [
        "SELECT id FROM documents WHERE status='active' EXCEPT SELECT rowid FROM documents_fts",
        "SELECT rowid FROM documents_fts EXCEPT SELECT id FROM documents WHERE status='active'",
        "SELECT id FROM captures WHERE status='inbox' EXCEPT SELECT rowid FROM captures_fts",
        "SELECT rowid FROM captures_fts EXCEPT SELECT id FROM captures WHERE status='inbox'",
    ] {
        if conn.prepare(sql)?.exists([])? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Unresolved source URIs are legal. Missing or changed *managed* bytes are not.
pub(crate) fn validate(conn: &Connection) -> Result<BlobVerification> {
    check_snapshot(conn, SearchCheck::RequireCurrent)
}

enum SearchCheck {
    RequireCurrent,
    BeforeReindex,
}

/// Even an explicit reindex needs a structurally valid current workspace
/// and verified attachments. Only derived search data may be stale.
fn check_snapshot(conn: &Connection, search: SearchCheck) -> Result<BlobVerification> {
    if schema::probe(conn)? != Some(SCHEMA_VERSION) {
        return Err(StoreError::SchemaUnrecognised);
    }
    match assess(conn, true)? {
        Health::Damaged(msg) => return Err(StoreError::Corrupt(msg)),
        Health::IndexNeedsRebuild if matches!(search, SearchCheck::RequireCurrent) => {
            return Err(StoreError::Conflict(
                "rebuild search before publishing a snapshot",
            ));
        }
        Health::Healthy | Health::IndexNeedsRebuild => {}
    }
    let report = blobs::verify(conn)?;
    if let Some(hash) = report
        .missing
        .iter()
        .chain(&report.corrupt)
        .chain(&report.orphan_payloads)
        .next()
    {
        return Err(StoreError::BlobCorrupt {
            hash: hash.to_string(),
            why: "missing, corrupt or orphaned payload".into(),
        });
    }
    if report.reference_mismatches > 0 {
        return Err(StoreError::Conflict(
            "rebuild attachment references before publishing a snapshot",
        ));
    }
    Ok(report)
}

fn upgrade(path: &Path, source: &mut Connection, version: i64) -> Result<()> {
    // Pre-v7 clients lock the directory. Exclude them while importing their
    // external assets. They have no authority over a v7 workspace.
    let _legacy = (version < 7)
        .then(|| lease(&parent(path).join("terse.lock")))
        .transpose()?;
    let original: i64 = source.query_row("PRAGMA data_version", [], |r| r.get(0))?;
    let (before, mut old) = stage(path)?;
    copy_database(source, &mut old)?;
    standalone(&old)?;
    check_relations(&old)?;
    let (candidate, mut db) = stage(path)?;
    copy_database(&old, &mut db)?;
    drop(old);
    schema::migrate_copy(&mut db)?;
    if version == 6 {
        let tx = db.transaction()?;
        blobs::import_legacy(&tx, &parent(path).join("blobs"))?;
        tx.commit()?;
    }
    validate(&db)?;
    // The rollback image lives beside the original v6 blobs/ and is never
    // subject to ordinary rolling retention.
    let suffix: String = db.query_row("SELECT lower(hex(randomblob(8)))", [], |r| r.get(0))?;
    publish(
        before,
        &sibling(path, &format!(".pre-v{version}-{suffix}.sqlite")),
    )?;
    if original != source.query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0))? {
        return Err(StoreError::Busy);
    }
    // Publish through WAL even for pre-WAL workspaces. An interrupted
    // publication then leaves no hot rollback journal needing write access
    // during the next read-only probe. A verified rollback image is durable.
    configure(source, true)?;
    copy_database(&db, source)?;
    drop(db);
    drop(candidate);
    Ok(())
}

/// Check each missing directory before creating it. A blind create_dir_all
/// can occupy an absent neighbour's journal or lease name as a directory.
fn ensure_parent(path: &Path) -> Result<()> {
    let mut missing = Vec::new();
    for dir in parent(path).ancestors() {
        if dir.as_os_str().is_empty() || dir.try_exists()? {
            break;
        }
        missing.push(dir);
    }
    for dir in missing.into_iter().rev() {
        let target = user_target(dir)?;
        check_sidecars(&target, true)?;
        std::fs::create_dir(&target)?;
        sync_parent(&target)?;
    }
    Ok(())
}

impl Store {
    /// Open an existing workspace or initialize a missing path and parent
    /// directories. Existing empty files or detached WAL files block creation.
    pub fn open(path: &Path) -> Result<Self> {
        if path.try_exists()? {
            return Self::open_existing(path);
        }
        if reserved(path) {
            return Err(StoreError::Conflict("reserved workspace or recovery path"));
        }
        if occupied(&sibling(path, ".terse-lock"))? || occupied(&sibling(path, ".backups"))? {
            return Err(StoreError::Unavailable("workspace missing at a previously used path; restore a backup or explicitly create a new workspace".into()));
        }
        ensure_parent(path)?;
        Self::create(path)
    }

    pub fn create(path: &Path) -> Result<Self> {
        let target = user_target(path)?;
        let path = target.as_path();
        if occupied(path)? {
            return Err(StoreError::Conflict("workspace already exists"));
        }
        check_sidecars(path, false)?;
        let lease = lease(&sibling(path, ".terse-lock"))?;
        let (file, mut conn) = stage(path)?;
        schema::migrate(&mut conn)?;
        validate(&conn)?;
        drop(conn);
        publish(file, path)?;
        Self::admit(path.canonicalize()?, lease, SCHEMA_VERSION)
    }

    /// Open without ever creating a new database. Probe via a read-only
    /// connection before switching journal mode or executing application DDL.
    pub fn open_existing(path: &Path) -> Result<Self> {
        let canonical = path.canonicalize()?;
        if reserved(path) || reserved(&canonical) {
            return Err(StoreError::Conflict(
                "reserved workspace or recovery path. Restore a snapshot to a new file before editing",
            ));
        }
        let path = canonical;
        // Reject foreign and newer files before creating a lock sibling.
        let version = schema::probe(&readonly(&path)?)?.ok_or(StoreError::SchemaUnrecognised)?;
        let lease = lease(&sibling(&path, ".terse-lock"))?;
        Self::admit(path, lease, version)
    }

    fn admit(path: PathBuf, lease: File, version: i64) -> Result<Self> {
        let mut conn = if path.metadata()?.permissions().readonly() {
            readonly(&path)?
        } else {
            Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_WRITE)?
        };
        let read_only = conn.is_readonly(rusqlite::MAIN_DB)?;
        if schema::probe(&conn)? != Some(version) {
            return Err(StoreError::Busy);
        }
        if version != SCHEMA_VERSION {
            if read_only {
                return Err(StoreError::ReadOnly);
            }
            configure(&conn, false)?;
            upgrade(&path, &mut conn, version)?;
        } else if !read_only {
            configure(&conn, true)?;
        }
        let workspace_id = identity(&conn)?;
        Ok(Self {
            session_id: session_id(&conn)?,
            conn,
            workspace_id,
            path: Some(path),
            _lease: Some(lease),
        })
    }

    pub fn open_memory() -> Result<Self> {
        let mut conn = Connection::open_in_memory()?;
        configure(&conn, false)?;
        schema::migrate(&mut conn)?;
        Ok(Self {
            session_id: session_id(&conn)?,
            workspace_id: identity(&conn)?,
            conn,
            path: None,
            _lease: None,
        })
    }

    /// Preflight the selected file before creating any export assets.
    pub fn check_export_destination(&self, path: &Path) -> Result<()> {
        let (target, _) = export_target(path)?;
        if self.database_path() == Some(target.as_path()) {
            return Err(StoreError::Conflict(
                "export would replace the active workspace",
            ));
        }
        Ok(())
    }

    /// A generated assets directory must not occupy a missing workspace's
    /// name or redirect exports through a pre-existing directory link.
    pub fn ensure_export_directory(&self, path: &Path) -> Result<()> {
        let target = user_target(path)?;
        check_sidecars(&target, true)?;
        if self.database_path() == Some(target.as_path()) {
            return Err(StoreError::Conflict(
                "assets directory conflicts with workspace",
            ));
        }
        if occupied(&target)? {
            if !target.symlink_metadata()?.is_dir() {
                return Err(StoreError::Conflict(
                    "assets location is a link or non-directory",
                ));
            }
        } else {
            std::fs::create_dir(&target)?;
            sync_parent(&target)?;
        }
        Ok(())
    }

    pub fn write_export(&self, path: &Path, bytes: &[u8]) -> Result<()> {
        self.check_export_destination(path)?;
        Ok(crate::write_atomic(path, bytes)?)
    }

    pub fn database_path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn workspace_id(&self) -> &str {
        &self.workspace_id
    }

    pub fn is_read_only(&self) -> Result<bool> {
        Ok(self.conn.is_readonly(rusqlite::MAIN_DB)?)
    }

    /// Verify a current workspace without running migrations or maintenance.
    pub fn verify_file(path: &Path) -> Result<BlobVerification> {
        let mut conn = readonly(path)?;
        let tx = conn.transaction()?;
        validate(&tx)
    }

    /// Publish a self-contained, checked database at a new destination.
    pub fn backup_to(&self, path: &Path) -> Result<()> {
        snapshot(
            &self.conn,
            &user_target(path)?,
            Snapshot::Backup(&self.workspace_id),
        )?;
        Ok(())
    }

    /// Restore into a new location. Never upgrade or edit the backup itself.
    pub fn restore_from(backup: &Path, destination: &Path) -> Result<()> {
        let target = user_target(destination)?;
        let src = readonly(backup)?;
        snapshot(&src, &target, Snapshot::Restore)?;
        Ok(())
    }

    /// Rebuild titles and both search indexes in a new, verified workspace.
    /// The input may be a reserved snapshot. Never open it for writing.
    pub fn reindex_copy(source: &Path, destination: &Path) -> Result<()> {
        let target = user_target(destination)?;
        let src = readonly(source)?;
        snapshot(&src, &target, Snapshot::Reindex)?;
        Ok(())
    }
}

enum Snapshot<'a> {
    Backup(&'a str),
    Restore,
    Reindex,
}

fn snapshot(
    src: &Connection,
    destination: &Path,
    operation: Snapshot<'_>,
) -> Result<BlobVerification> {
    if occupied(destination)? {
        return Err(StoreError::Conflict("destination already exists"));
    }
    check_sidecars(destination, true)?;
    let (file, mut db) = stage(destination)?;
    copy_database(src, &mut db)?;
    standalone(&db)?;
    match operation {
        Snapshot::Backup(id) if identity(&db)? != id => {
            return Err(StoreError::Conflict("workspace changed during backup"));
        }
        Snapshot::Reindex => {
            // Preflight the exact SQLite image copied above, including committed
            // WAL data. Repair only this private file and verify it again below
            // through the same read-only path used by every publication.
            let tx = db.transaction()?;
            check_snapshot(&tx, SearchCheck::BeforeReindex)?;
            schema::rebuild_search_index(&tx)?;
            tx.commit()?;
        }
        Snapshot::Restore | Snapshot::Backup(_) => {}
    }
    drop(db);
    let report = Store::verify_file(file.path())?;
    check_sidecars(destination, true)?;
    publish(file, destination)?;
    Ok(report)
}

/// A read-only handle to the same file. Send this handle to a backup thread
/// without extending the writer API or allowing concurrent edits.
#[derive(Debug)]
pub struct BackupReader {
    conn: Connection,
    path: PathBuf,
    id: String,
}

impl Store {
    pub fn backup_reader(&self) -> Result<BackupReader> {
        let path = self
            .database_path()
            .ok_or(StoreError::Conflict("no database file"))?;
        let conn = readonly(path)?;
        if identity(&conn)? != self.workspace_id() {
            return Err(StoreError::Conflict("workspace changed before backup"));
        }
        Ok(BackupReader {
            conn,
            path: path.to_owned(),
            id: self.workspace_id.clone(),
        })
    }
}

impl BackupReader {
    pub fn workspace_id(&self) -> &str {
        &self.id
    }

    pub fn backup_to(&self, path: &Path) -> Result<()> {
        // SQLite establishes a consistent read snapshot for the backup
        // step. Release that snapshot before validating the private copy.
        snapshot(&self.conn, &user_target(path)?, Snapshot::Backup(&self.id))?;
        Ok(())
    }

    pub(crate) fn backup_before_gc(&self) -> Result<PathBuf> {
        let nonce: String = self
            .conn
            .query_row("SELECT lower(hex(randomblob(8)))", [], |r| r.get(0))?;
        let target = sibling(&self.path, &format!(".pre-gc-{nonce}.sqlite"));
        snapshot(&self.conn, &target, Snapshot::Backup(&self.id))?;
        Ok(target)
    }

    /// The rotation worker may only create managed files under its own root.
    /// A symlink at either directory level would redirect retention elsewhere.
    pub fn rolling_directory(&self) -> Result<PathBuf> {
        let root = sibling(&self.path, ".backups");
        let dir = root.join(&self.id);
        for path in [&root, &dir] {
            match std::fs::create_dir(path) {
                Ok(()) => sync_parent(path)?,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    if !path.symlink_metadata()?.is_dir() {
                        return Err(StoreError::Conflict(
                            "backup directory is a link or non-directory",
                        ));
                    }
                }
                Err(e) => return Err(e.into()),
            }
        }
        Ok(dir)
    }

    pub fn rolling_snapshot(&self, timestamp: u64) -> Result<PathBuf> {
        self.rolling_snapshot_with_report(timestamp)
            .map(|(path, _)| path)
    }

    /// Return the verification of the published image, even if the active
    /// workspace changes while the copy is being checked.
    pub fn rolling_snapshot_with_report(
        &self,
        timestamp: u64,
    ) -> Result<(PathBuf, BlobVerification)> {
        let path = self
            .rolling_directory()?
            .join(format!("snapshot-{timestamp:020}.sqlite"));
        let report = snapshot(&self.conn, &path, Snapshot::Backup(&self.id))?;
        Ok((path, report))
    }

    /// Validate identity as well as content before counting a recovery point.
    pub fn verify_snapshot(&self, path: &Path) -> Result<BlobVerification> {
        check_sidecars(path, true)?;
        if !path.symlink_metadata()?.is_file() {
            return Err(StoreError::Conflict("snapshot is not a regular file"));
        }
        let mut conn = readonly(path)?;
        let tx = conn.transaction()?;
        let report = validate(&tx)?;
        if identity(&tx)? != self.id {
            return Err(StoreError::Conflict(
                "snapshot belongs to another workspace",
            ));
        }
        Ok(report)
    }
}
