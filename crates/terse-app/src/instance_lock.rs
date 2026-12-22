//! Single-instance advisory lock for the Terse workspace.
//!
//! Ported from wisp's `Store::acquire_lock` pattern: the lock is a lockfile
//! next to the database, held open for the process lifetime with an OS-level
//! exclusive lock (`fs2`). Two Terse windows over one SQLite file means
//! two in-memory edit buffers racing autosave — the loser silently
//! overwrites the winner. A second launch instead fails fast with a clear
//! message, exactly like wisp refusing a second instance over its store.
//!
//! The advisory lock is held by the open file handle, so it is released
//! automatically when the process exits (including a crash — the OS closes
//! the fd). `Drop` is implemented for symmetry with explicit shutdown, not
//! because correctness depends on it.

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};

/// An exclusive single-instance lock over the Terse data directory.
///
/// Hold this value for the whole process lifetime. The file it locks is
/// `<data_dir>/terse.lock`.
pub struct InstanceLock {
    file: File,
    /// Kept for diagnostics.
    #[allow(dead_code)]
    path: PathBuf,
}

impl InstanceLock {
    /// Acquire the lock, or fail with a user-presentable message when
    /// another Terse instance already holds it. When `data_dir` contains
    /// no workspace yet the caller may skip the lock (a `--db` pointing at
    /// a scratch location, e.g. in tests) — see [`Self::acquire_if_shared`].
    pub fn acquire(data_dir: &Path) -> Result<InstanceLock, String> {
        std::fs::create_dir_all(data_dir)
            .map_err(|e| format!("cannot create {}: {e}", data_dir.display()))?;
        let path = data_dir.join("terse.lock");
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
        // `try_lock_exclusive` fails immediately instead of blocking: a
        // second instance should tell the user, not wait silently.
        fs2::FileExt::try_lock_exclusive(&file).map_err(|_| {
            format!(
                "another Terse instance appears to be running (lock held on {})",
                path.display()
            )
        })?;
        Ok(InstanceLock { file, path })
    }
}

impl Drop for InstanceLock {
    fn drop(&mut self) {
        // Best-effort unlock; the OS does this anyway on process exit.
        let _ = fs2::FileExt::unlock(&self.file);
    }
}

// The failure path is inlined in `main` (it returns an `ExitCode` rather
// than calling `exit`), so there is no `acquire_or_exit` convenience here.

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "terse-lock-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn second_acquire_is_rejected_and_release_allows_reacquire() {
        let dir = tmp_dir("reacquire");
        let first = InstanceLock::acquire(&dir);
        assert!(first.is_ok(), "first acquire must succeed");
        // A second lock on the same directory must be refused...
        assert!(
            InstanceLock::acquire(&dir).is_err(),
            "second concurrent acquire must be rejected"
        );
        // ...and after release, the lock is available again.
        drop(first);
        assert!(InstanceLock::acquire(&dir).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn independent_directories_do_not_conflict() {
        let a = tmp_dir("indep-a");
        let b = tmp_dir("indep-b");
        let _la = InstanceLock::acquire(&a).unwrap();
        assert!(InstanceLock::acquire(&b).is_ok());
        let _ = std::fs::remove_dir_all(&a);
        let _ = std::fs::remove_dir_all(&b);
    }
}
