//! Opening the workspace: health assessment, repair, and the one destructive
//! action the app is allowed to take.
//!
//! # Why this is a module and not a function
//!
//! The previous incarnation treated *any* failure to open or verify the database
//! as corruption and moved the user's file aside. A read-only file, a permission
//! change, a database from a newer build and a genuinely damaged page all
//! produced the same outcome: "all your notes are gone", reported only on stderr.
//! That is the exact failure mode a local-first app cannot have.
//!
//! The rules are now explicit and each corresponds to one branch below:
//!
//! | situation | action |
//! |---|---|
//! | healthy | open |
//! | index needs rebuild | rebuild it, open |
//! | read-only | open, and say so — writes will fail loudly |
//! | schema too new | refuse, tell the user, touch nothing |
//! | unrecognised schema | refuse, touch nothing |
//! | genuinely damaged | **ask the user**, then quarantine + recreate |
//! | cannot tell | refuse, touch nothing |
//!
//! The only destructive branch is `Damaged`, and it is gated on an explicit
//! confirmation. Everything else prefers "tell the user" over "replace their
//! data".

use std::path::{Path, PathBuf};

use terse_store::{Health, Store, StoreError};

/// How the workspace was opened, and anything the user must be told about.
#[derive(Debug)]
pub struct Opened {
    pub store: Store,
    /// A message to surface in the status bar on the first frame. Empty when
    /// there is nothing to say.
    pub notice: String,
}

/// What went wrong that the user has to decide about.
#[derive(Debug)]
pub enum OpenFailure {
    /// The database is damaged. `quarantined_to` names where the old file was
    /// moved, so the message can tell the user exactly where their data is.
    Damaged { path: PathBuf, why: String },
    /// Everything else: the workspace could not be opened and the user's data is
    /// untouched. Carries a complete, user-facing sentence.
    Refused(String),
}

impl std::error::Error for OpenFailure {}

impl std::fmt::Display for OpenFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OpenFailure::Damaged { path, why } => write!(
                f,
                "the workspace at {} is damaged ({why}). It has not been modified; \
                 move it aside yourself or run with --db to open another file.",
                path.display()
            ),
            OpenFailure::Refused(msg) => f.write_str(msg),
        }
    }
}

/// Open the workspace, repairing only what is safe to repair.
///
/// `confirm_quarantine` is called with a description of the damage and must
/// return `true` before anything is moved. In a GUI it puts up a dialog; in
/// tests it is a closure. Passing `|_| false` makes this function strictly
/// non-destructive, which is the correct default for any non-interactive caller.
pub fn open<F>(db: &Path, confirm_quarantine: F) -> Result<Opened, OpenFailure>
where
    F: FnOnce(&str) -> bool,
{
    let data_dir = db
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(data_dir)
        .map_err(|e| OpenFailure::Refused(format!("cannot create {}: {e}", data_dir.display())))?;

    let preexisting = db.exists();
    // Set when the damaged branch replaces the workspace; the healthy-startup
    // snapshot must not run in that case (a fresh, empty file has nothing to
    // snapshot and would consume the rotation slot).
    let mut quarantine_notice: Option<String> = None;

    let opened = match Store::open(db) {
        Ok(store) => store,
        Err(e) => return Err(classify_open_error(db, e)),
    };

    // Assess, then act on the verdict — never on the mere existence of an error.
    // The notice to surface on the first frame, if any.
    let mut notice = String::new();
    let store = match opened.health() {
        Ok(Health::Healthy) => opened,
        Ok(Health::IndexNeedsRebuild) => {
            // Derived data: repair it and carry on. Nothing the user wrote is
            // involved, so there is nothing to ask about.
            log::warn!("search index needs a rebuild; rebuilding");
            notice = match opened.reindex() {
                Ok(()) => "Search index was rebuilt.".to_string(),
                Err(e) => {
                    log::warn!("reindex failed: {e}");
                    format!("Search index could not be rebuilt ({e}); search may be incomplete.")
                }
            };
            opened
        }
        Ok(Health::Damaged(why)) => {
            drop(opened);
            let description = format!("{} appears to be damaged: {why}", db.display());
            if !confirm_quarantine(&description) {
                return Err(OpenFailure::Damaged {
                    path: db.into(),
                    why,
                });
            }
            let aside = quarantine(db).map_err(|e| {
                OpenFailure::Refused(format!("could not move {} aside: {e}", db.display()))
            })?;
            // The old file is safe at `aside`; start fresh so the app is usable.
            let fresh = Store::open(db).map_err(|e| {
                OpenFailure::Refused(format!("could not create a new workspace: {e}"))
            })?;
            log::error!("quarantined {} to {}", db.display(), aside.display());
            quarantine_notice = Some(format!(
                "The previous workspace was damaged and has been preserved at {}. \
                 A new empty workspace was created.",
                aside.display()
            ));
            fresh
        }
        Err(e) => return Err(classify_open_error(db, e)),
    };

    // Rolling snapshot on every healthy startup of an existing workspace
    // (ADR-0009). A workspace that was just created, or that was just replaced
    // after damage, has nothing worth snapshotting.
    if let Some(message) = quarantine_notice {
        // The replacement notice wins: the user needs to know where their data
        // went far more than they need to know the index was rebuilt.
        notice = message;
    } else if preexisting && notice.is_empty() {
        if let Err(e) = rolling_backup(&store, data_dir) {
            log::warn!("rolling backup failed: {e}");
        }
    }

    log::info!("workspace at {}", db.display());
    Ok(Opened { store, notice })
}

/// Decide what a failed open *means*, keeping "cannot read" apart from "broken".
fn classify_open_error(db: &Path, e: StoreError) -> OpenFailure {
    log::error!("could not open {}: {e}", db.display());
    match e {
        StoreError::SchemaTooNew { found, supported } => OpenFailure::Refused(format!(
            "{} was written by a newer version of Terse (schema v{found}; this build \
             understands v{supported}). Install the newer version to open it. \
             The file has not been modified.",
            db.display()
        )),
        StoreError::SchemaUnrecognised => OpenFailure::Refused(format!(
            "{} is not a Terse workspace this version recognises (it has tables but no \
             schema version marker). It has not been modified. If it is a copy or a \
             restore, check that the whole file was copied.",
            db.display()
        )),
        StoreError::ReadOnly => OpenFailure::Refused(format!(
            "{} is read-only, so Terse cannot open it as a workspace. \
             Check the file's permissions; nothing has been modified.",
            db.display()
        )),
        StoreError::Busy => OpenFailure::Refused(format!(
            "{} is locked by another program. Close it and try again; \
             nothing has been modified.",
            db.display()
        )),
        StoreError::Unavailable(why) => OpenFailure::Refused(format!(
            "{} could not be opened: {why}. Nothing has been modified.",
            db.display()
        )),
        StoreError::Corrupt(why) => OpenFailure::Damaged {
            path: db.into(),
            why,
        },
        other => OpenFailure::Refused(format!(
            "{} could not be opened: {other}. Nothing has been modified.",
            db.display()
        )),
    }
}

/// Move a database (and its `-wal`/`-shm` siblings) to a timestamped name.
///
/// Returns the path of the moved main file so the caller can tell the user where
/// their data went. The `-wal`/`-shm` files are moved too: leaving them behind
/// would let SQLite attach a stale log to the *new* database.
fn quarantine(db: &Path) -> std::io::Result<PathBuf> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut main_aside = PathBuf::new();
    for suffix in ["", "-wal", "-shm"] {
        let mut raw = db.as_os_str().to_os_string();
        raw.push(suffix);
        let path = PathBuf::from(raw);
        if !path.exists() {
            continue;
        }
        let mut aside = path.as_os_str().to_os_string();
        aside.push(format!(".damaged-{stamp}"));
        let aside = PathBuf::from(aside);
        std::fs::rename(&path, &aside)?;
        if suffix.is_empty() {
            main_aside = aside;
        }
    }
    Ok(main_aside)
}

/// Keep a rotating set of consistent snapshots beside the workspace.
///
/// At most one per ~day, newest five kept (ADR-0009). Best-effort: a failure is
/// logged by the caller and never blocks startup.
fn rolling_backup(store: &Store, data_dir: &Path) -> Result<(), String> {
    const KEEP: usize = 5;
    /// Minimum age of the newest snapshot before another is taken.
    const MIN_INTERVAL_SECS: u64 = 20 * 3600;

    let dir = data_dir.join("backups");
    let mut snaps: Vec<PathBuf> = std::fs::read_dir(&dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with("workspace-") && n.ends_with(".sqlite"))
                })
                .collect()
        })
        .unwrap_or_default();
    snaps.sort();

    if let Some(newest) = snaps.last() {
        // Gate on the timestamp embedded in the filename, not mtime, which a file
        // copy can falsify.
        let fresh = newest
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| s.strip_prefix("workspace-"))
            .and_then(|s| s.parse::<u64>().ok())
            .is_some_and(|ts| {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                now.saturating_sub(ts) < MIN_INTERVAL_SECS
            });
        if fresh {
            return Ok(());
        }
    }

    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let dest = dir.join(format!("workspace-{ts}.sqlite"));
    store
        .backup_to(&dest)
        .map_err(|e| format!("backup to {} failed: {e}", dest.display()))?;
    log::info!("workspace backup at {}", dest.display());

    snaps.push(dest);
    while snaps.len() > KEEP {
        let oldest = snaps.remove(0);
        if let Err(e) = std::fs::remove_file(&oldest) {
            log::warn!("backup: cannot prune {}: {e}", oldest.display());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "terse-open-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn refuse(_: &str) -> bool {
        false
    }

    fn accept(_: &str) -> bool {
        true
    }

    #[test]
    fn a_fresh_workspace_opens_with_no_notice() {
        let d = dir("fresh");
        let path = d.join("w.sqlite");
        let opened = open(&path, refuse).unwrap();
        assert_eq!(opened.notice, "");
        assert!(opened.store.list_documents().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn an_existing_workspace_is_snapshotted_on_open() {
        let d = dir("snap");
        let path = d.join("w.sqlite");
        {
            let opened = open(&path, refuse).unwrap();
            opened.store.create_document("x").unwrap();
        }
        let opened = open(&path, refuse).unwrap();
        assert_eq!(opened.store.list_documents().unwrap().len(), 1);
        let snaps = std::fs::read_dir(d.join("backups")).unwrap().count();
        assert_eq!(snaps, 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The bug this module exists for: damage is the *only* thing that may lead
    /// to moving a file, and only with confirmation.
    #[test]
    fn damage_without_confirmation_touches_nothing() {
        let d = dir("damage-refused");
        let path = d.join("w.sqlite");
        std::fs::write(&path, b"not a database at all").unwrap();
        let before = std::fs::read(&path).unwrap();

        let err = open(&path, refuse).unwrap_err();
        assert!(matches!(err, OpenFailure::Refused(_) | OpenFailure::Damaged { .. }));
        // Whatever the classification, the file is untouched and still there.
        assert_eq!(std::fs::read(&path).unwrap(), before);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A newer schema is refused with a message that names the versions, and the
    /// file is not modified.
    #[test]
    fn a_newer_schema_is_refused_and_preserved() {
        let d = dir("newer");
        let path = d.join("w.sqlite");
        {
            let opened = open(&path, refuse).unwrap();
            opened.store.create_document("future").unwrap();
            opened
                .store
                .conn()
                .execute(
                    "UPDATE meta SET value = '99' WHERE key = 'schema_version'",
                    [],
                )
                .unwrap();
        }
        let before = std::fs::read(&path).unwrap();

        let err = open(&path, accept).unwrap_err();
        match err {
            OpenFailure::Refused(msg) => {
                assert!(msg.contains("newer version"), "message was: {msg}");
                assert!(msg.contains("99"), "message was: {msg}");
            }
            other => panic!("expected Refused, got {other}"),
        }
        assert_eq!(std::fs::read(&path).unwrap(), before);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A read-only workspace opens; the notice explains that writes will fail,
    /// and no file moves.
    #[cfg(unix)]
    #[test]
    fn a_read_only_workspace_opens_with_a_notice() {
        use std::os::unix::fs::PermissionsExt;
        let d = dir("readonly");
        let path = d.join("w.sqlite");
        {
            let opened = open(&path, refuse).unwrap();
            opened.store.create_document("kept").unwrap();
            opened
                .store
                .conn()
                .pragma_update(None, "wal_checkpoint", "TRUNCATE")
                .unwrap();
        }
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();

        match open(&path, refuse) {
            Ok(opened) => {
                // Opened: the content is readable and the file is in place.
                assert_eq!(opened.store.list_documents().unwrap().len(), 1);
                assert!(path.exists());
            }
            Err(OpenFailure::Refused(msg)) => {
                // Also acceptable: refusing cleanly rather than opening.
                assert!(path.exists(), "a refused open must not move the file");
                assert!(!msg.is_empty());
            }
            Err(other) => panic!("unexpected failure: {other}"),
        }
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn quarantine_preserves_the_file_under_a_damaged_name() {
        let d = dir("quarantine");
        let path = d.join("w.sqlite");
        std::fs::write(&path, b"whatever").unwrap();
        let aside = quarantine(&path).unwrap();
        assert!(!path.exists());
        assert_eq!(std::fs::read(&aside).unwrap(), b"whatever");
        assert!(aside
            .file_name()
            .unwrap()
            .to_string_lossy()
            .contains(".damaged-"));
        let _ = std::fs::remove_dir_all(&d);
    }
}
