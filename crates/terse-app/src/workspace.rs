//! Admission policy and rolling retention. The store owns the lease, migrations,
//! verification and atomic publication. No opening path quarantines a database,
//! deletes attachments or falls back to a new database after an error.

use std::path::Path;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use terse_store::{BackupReader, Health, Store, StoreError};

#[derive(Debug)]
pub struct Opened {
    // Stop the reader before closing the writer and releasing its lease.
    pub backups: Option<BackupWorker>,
    pub store: Store,
    pub notice: String,
}

pub fn open(db: &Path) -> terse_store::Result<Opened> {
    let existing = db.try_exists()?;
    let store = Store::open(db)?;
    if store.is_read_only()? {
        // The editor does not implement a view-only mode. Reject before opening
        // a writable editor on an unsavable document.
        return Err(StoreError::ReadOnly);
    }
    let mut notice = String::new();
    match store.health()? {
        Health::Healthy => (),
        Health::IndexNeedsRebuild => {
            store.reindex()?;
            if store.health()? != Health::Healthy {
                return Err(StoreError::Conflict("search repair failed validation"));
            }
            notice.push_str("Search index rebuilt.");
        }
        Health::Damaged(reason) => return Err(StoreError::Corrupt(reason)),
    }
    let backups = match BackupWorker::start(&store, existing) {
        Ok(worker) => Some(worker),
        Err(e) => {
            log::error!("cannot start automatic backups: {e}");
            notice.push_str(" Automatic backups unavailable.");
            None
        }
    };
    Ok(Opened {
        store,
        notice,
        backups,
    })
}

const KEEP: usize = 5;
const INTERVAL: Duration = Duration::from_secs(20 * 3600);
const RETRY: Duration = Duration::from_secs(15 * 60);

/// Only the worker holds the read connection. It sleeps between snapshots,
/// wakes on shutdown, and never receives editor buffers or a write handle.
#[derive(Debug)]
pub struct BackupWorker {
    stop: mpsc::Sender<()>,
    task: Option<thread::JoinHandle<()>>,
    notices: mpsc::Receiver<String>,
}

impl BackupWorker {
    fn start(store: &Store, existing: bool) -> terse_store::Result<Self> {
        let reader = store.backup_reader()?;
        let (stop, stopped) = mpsc::channel();
        let (send, notices) = mpsc::sync_channel(1);
        let task = thread::Builder::new()
            .name("terse-backup".into())
            .spawn(move || {
                // Allow a new workspace to acquire content before its first copy.
                let mut delay = if existing { Duration::ZERO } else { RETRY };
                while let Err(mpsc::RecvTimeoutError::Timeout) = stopped.recv_timeout(delay) {
                    delay = match rolling_backup(&reader, SystemTime::now()) {
                        Ok(delay) => delay,
                        Err(err) => {
                            log::error!("automatic backup failed: {err}");
                            let _ = send.try_send(format!(
                                "Backup failed ({err}). Retrying in 15 minutes."
                            ));
                            RETRY
                        }
                    };
                }
            })?;
        Ok(Self {
            stop,
            task: Some(task),
            notices,
        })
    }

    pub fn take_notice(&self) -> Option<String> {
        self.notices.try_recv().ok()
    }
}

impl Drop for BackupWorker {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if self.task.take().is_some_and(|t| t.join().is_err()) {
            log::error!("backup worker terminated unexpectedly");
        }
    }
}

fn rolling_backup(reader: &BackupReader, now: SystemTime) -> terse_store::Result<Duration> {
    let now = now
        .duration_since(UNIX_EPOCH)
        .map_err(|_| StoreError::Unavailable("invalid system clock".into()))?
        .as_secs();
    let dir = reader.rolling_directory()?;
    let mut snapshots = Vec::new();
    for item in std::fs::read_dir(dir)? {
        let entry = item?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let name = entry.file_name();
        let Some(stamp) = name
            .to_str()
            .and_then(|s| s.strip_prefix("snapshot-"))
            .and_then(|s| s.strip_suffix(".sqlite"))
            .filter(|s| s.len() == 20 && s.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|s| s.parse::<u64>().ok())
        else {
            continue;
        };
        if stamp <= now {
            snapshots.push((stamp, entry.path()));
        }
    }
    snapshots.sort();
    // A bad snapshot must not suppress a replacement or count toward retention.
    if let Some((stamp, path)) = snapshots.last() {
        let age = Duration::from_secs(now - stamp);
        if age < INTERVAL && reader.verify_snapshot(path).is_ok() {
            return Ok(INTERVAL - age);
        }
    }
    let (dest, report) = reader.rolling_snapshot_with_report(now)?;
    log::info!("published workspace backup at {}", dest.display());
    // Keep the newest KEEP verified snapshots and the newest KEEP with
    // fully resolved references. Usually these are exactly the same files.
    let mut kept = 1;
    let mut resolved = usize::from(report.is_clean());
    if resolved == 0 {
        log::warn!("backup contains unresolved attachments, preserving complete recovery points");
    }
    for (_, path) in snapshots.iter().rev() {
        let clean = match reader.verify_snapshot(path) {
            Ok(report) => report.is_clean(),
            Err(e) => {
                log::warn!("preserving unverified snapshot {}: {e}", path.display());
                continue;
            }
        };
        if kept < KEEP || (clean && resolved < KEEP) {
            kept += 1;
            resolved += usize::from(clean);
        } else {
            std::fs::remove_file(path)?;
        }
    }
    Ok(INTERVAL)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn new_workspace_opens_and_bad_input_is_never_quarantined() {
        let dir = tempdir().unwrap();
        let db = dir.path().join("db");
        let opened = open(&db).unwrap();
        assert_eq!(opened.notice, "");
        assert!(opened.store.list_documents().unwrap().is_empty());
        drop(opened);
        let invalid = dir.path().join("unknown");
        std::fs::write(&invalid, b"invalid").unwrap();
        assert!(open(&invalid).is_err());
        assert_eq!(std::fs::read(invalid).unwrap(), b"invalid");
    }

    #[test]
    fn new_workspace_directories_do_not_take_over_journal_or_backup_names() {
        let dir = tempdir().unwrap();
        let db = dir.path().join("new/nested/notes");
        drop(open(&db).unwrap());
        assert!(db.exists());
        for component in [
            "other-wal",
            "other-journal",
            "other.backups",
            "new-workspace.terse-lock",
        ] {
            let reserved = db.parent().unwrap().join(component);
            assert!(open(&reserved.join("another")).is_err());
            assert!(!reserved.exists(), "{}", reserved.display());
        }
    }

    #[test]
    fn unsupported_files_and_read_only_files_do_not_start_maintenance() {
        let dir = tempdir().unwrap();
        let db = dir.path().join("db");
        let s = Store::create(&db).unwrap();
        let folder = dir.path().join("db.backups");
        s.conn()
            .execute("UPDATE meta SET value='99' WHERE key='schema_version'", [])
            .unwrap();
        drop(s);
        let before = std::fs::read(&db).unwrap();
        assert!(matches!(
            open(&db),
            Err(StoreError::SchemaTooNew { found: 99, .. })
        ));
        assert_eq!(std::fs::read(&db).unwrap(), before);
        assert!(!folder.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let db = dir.path().join("read-only");
            drop(Store::create(&db).unwrap());
            std::fs::set_permissions(&db, std::fs::Permissions::from_mode(0o444)).unwrap();
            assert!(matches!(open(&db), Err(StoreError::ReadOnly)));
        }
    }

    #[test]
    fn same_directory_databases_do_not_share_media_or_rotation() {
        let dir = tempdir().unwrap();
        let a = dir.path().join("a.sqlite");
        let b = dir.path().join("b.sqlite");
        let legacy = dir.path().join("blobs");
        std::fs::create_dir(&legacy).unwrap();
        std::fs::write(legacy.join("user-file"), b"unowned").unwrap();
        let first = open(&a).unwrap();
        let second = open(&b).unwrap();
        let meta = first
            .store
            .put_blob(b"retained", "image/png", None)
            .unwrap();
        first
            .store
            .conn()
            .execute("UPDATE blobs SET unreferenced_at='2000-01-01'", [])
            .unwrap();
        assert_ne!(first.store.workspace_id(), second.store.workspace_id());
        drop(first);
        drop(second);
        drop(open(&b).unwrap());
        let reopened = open(&a).unwrap();
        assert_eq!(reopened.store.read_blob(&meta.hash).unwrap(), b"retained");
        assert_eq!(std::fs::read(legacy.join("user-file")).unwrap(), b"unowned");
    }

    #[test]
    fn failed_media_check_preserves_every_recovery_point_until_repaired() {
        use std::collections::BTreeMap;
        let dir = tempdir().unwrap();
        let store = Store::create(&dir.path().join("notes")).unwrap();
        let payload = b"good";
        store.put_blob(payload, "image/png", None).unwrap();
        let reader = store.backup_reader().unwrap();
        let folder = reader.rolling_directory().unwrap();
        let files = || {
            std::fs::read_dir(&folder)
                .unwrap()
                .map(|entry| {
                    let path = entry.unwrap().path();
                    let bytes = std::fs::read(&path).unwrap();
                    (path, bytes)
                })
                .collect::<BTreeMap<_, _>>()
        };

        let mut due = UNIX_EPOCH + INTERVAL;
        for _ in 0..KEEP {
            rolling_backup(&reader, due).unwrap();
            due += INTERVAL;
        }
        let mut before = files();
        assert_eq!(before.len(), KEEP);
        store
            .conn()
            .execute("UPDATE blob_payloads SET data=?1", [b"oops".as_slice()])
            .unwrap();
        assert!(matches!(
            rolling_backup(&reader, due),
            Err(StoreError::BlobCorrupt { .. })
        ));
        assert_eq!(files(), before);

        store.put_blob(payload, "image/png", None).unwrap();
        rolling_backup(&reader, due).unwrap();
        let mut after = files();
        assert_eq!(after.len(), KEEP);
        let (oldest, _) = before.pop_first().unwrap();
        let (newest, _) = after.pop_last().unwrap();
        assert!(!oldest.exists());
        reader.verify_snapshot(&newest).unwrap();
        assert_eq!(before, after);
    }

    #[test]
    fn unresolved_references_never_displace_resolved_recovery_points() {
        let dir = tempdir().unwrap();
        let db = dir.path().join("notes");
        let store = Store::create(&db).unwrap();
        let payload = b"recoverable";
        let hash = store.put_blob(payload, "image/png", None).unwrap().hash;
        let id = store.create_document().unwrap();
        let mut note = store.load_document(id).unwrap().unwrap();
        note.blocks[0].text = format!("![image]({})", hash.uri());
        store.save_document(&note).unwrap();
        let reader = store.backup_reader().unwrap();
        let folder = reader.rolling_directory().unwrap();
        let mut due = UNIX_EPOCH;
        let mut rotate = || {
            due += INTERVAL;
            rolling_backup(&reader, due).unwrap();
            let mut paths: Vec<_> = std::fs::read_dir(&folder)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .collect();
            paths.sort();
            paths
        };
        for _ in 1..KEEP {
            rotate();
        }
        let complete = rotate();
        assert_eq!(complete.len(), KEEP);

        // Metadata and bytes can disappear together. The resulting reference
        // looks like a pasted URI, so text backups must still be possible.
        store.conn().execute("DELETE FROM blobs", []).unwrap();
        assert!(!Store::verify_file(&db).unwrap().is_clean());
        for _ in 0..KEEP {
            rotate();
        }
        let mixed = rotate();
        assert_eq!(mixed.len(), KEEP * 2);
        assert_eq!(&mixed[..KEEP], complete.as_slice());
        assert!(
            !Store::verify_file(mixed.last().unwrap())
                .unwrap()
                .is_clean()
        );
        let restored = dir.path().join("restored");
        Store::restore_from(&complete[0], &restored).unwrap();
        let recovered = Store::open_existing(&restored).unwrap();
        let bytes = recovered.read_blob(&hash).unwrap();
        assert_eq!(bytes, payload);
        store.put_blob(&bytes, "image/png", None).unwrap();
        for remaining in (0..KEEP).rev() {
            let retained = rotate();
            assert_eq!(retained.len(), KEEP + remaining);
            assert_eq!(&retained[..remaining], &complete[KEEP - remaining..]);
        }
    }

    #[test]
    fn production_rotation_only_counts_complete_owned_snapshots() {
        let dir = tempdir().unwrap();
        let db = dir.path().join("db");
        let s = Store::create(&db).unwrap();
        let reader = s.backup_reader().unwrap();
        let folder = reader.rolling_directory().unwrap();
        let now = UNIX_EPOCH + INTERVAL;
        rolling_backup(&reader, now).unwrap();
        let first = folder.join(format!("snapshot-{:020}.sqlite", INTERVAL.as_secs()));
        assert!(first.exists());
        assert!(matches!(open(&first), Err(StoreError::Conflict(_))));
        assert_eq!(
            rolling_backup(&reader, now + Duration::from_secs(1)).unwrap(),
            INTERVAL - Duration::from_secs(1)
        );
        let stray = folder.join("snapshot-00000000000000072002.sqlite");
        let foreign = folder.join("snapshot-00000000000000072003.sqlite");
        std::fs::write(&stray, b"incomplete").unwrap();
        let other = dir.path().join("other");
        Store::open_memory().unwrap().backup_to(&other).unwrap();
        std::fs::rename(&other, &foreign).unwrap();
        rolling_backup(&reader, now + Duration::from_secs(5)).unwrap();
        for i in 2..=7 {
            rolling_backup(&reader, now + INTERVAL * i).unwrap();
        }
        assert!(!first.exists());
        assert!(foreign.exists());
        assert_eq!(std::fs::read(stray).unwrap(), b"incomplete");
        assert_eq!(std::fs::read_dir(folder).unwrap().count(), KEEP + 2);
    }
}
