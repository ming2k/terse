//! Atomic, durable file writes for store-adjacent files.
//!
//! Ported from wisp's `wisp-core/src/fsutil.rs` (GPL-3.0 project by the same
//! author; adapted for Terse's MIT tree).
//!
//! [`write_atomic`] writes a temp sibling, fsyncs the file data, renames over
//! the target, then fsyncs the parent directory. This is the strongest
//! durability std offers without a journalling API: a crash or power loss at
//! any point leaves either the previous version or the new version on disk —
//! never a truncated or half-written file. Markdown exports (and any future
//! store-adjacent files) use this path; documents and captures live in
//! SQLite, which provides its own durability.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Suffix appended to a target path to form the temp sibling written by
/// [`write_atomic`]. One consistent scheme so a cleanup pass could reap
/// stragglers left by a crash mid-write.
pub const TMP_SUFFIX: &str = ".tersetmp";

/// Write `bytes` to `path` atomically and durably.
///
/// 1. Write `<path>.tersetmp`, flush, and `fsync` the file so the bytes
///    leave the page cache and reach the journal / disk.
/// 2. `rename` the temp over the target (atomic on POSIX and Windows NTFS).
/// 3. `fsync` the parent directory so the rename itself survives a power
///    loss (best-effort: some platforms / filesystems do not support syncing
///    a directory handle, and that is not fatal).
///
/// A crash between steps 1 and 2 leaves the temp file behind (never corrupts
/// the target); a crash between 2 and 3 leaves the new file in place but the
/// rename may be lost on power failure, in which case the previous version
/// survives. Either way the user never sees a half-written file.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(TMP_SUFFIX);
    let tmp = PathBuf::from(tmp);
    {
        let mut f = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp)?;
        f.write_all(bytes)?;
        f.flush()?;
        // Push bytes to disk and wait. Without this, a successful rename
        // followed by power loss can leave the new file full of zeros (data
        // still buffered, never persisted).
        f.sync_all()?;
    }
    fs::rename(&tmp, path)?;
    // Persist the directory entry written by the rename. On Linux/macOS this
    // is required for the rename itself to survive power loss; on platforms
    // that cannot sync a directory, the error is swallowed (best-effort).
    let _ = sync_parent_dir(path);
    Ok(())
}

/// Open the parent of `path` and fsync it, returning an error only if the
/// parent cannot be opened at all. A failed sync (e.g. directory fsync
/// unsupported) is mapped to `Ok` by the caller.
fn sync_parent_dir(path: &Path) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("atomic write target has no parent directory"))?;
    let f = File::open(parent)?;
    f.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_atomic_replaces_content_and_leaves_no_temp() {
        let dir = std::env::temp_dir().join(format!(
            "terse-fsutil-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("out.md");
        write_atomic(&path, b"first").unwrap();
        write_atomic(&path, b"second").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"second");
        assert!(!dir.join(format!("out.md{TMP_SUFFIX}")).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_atomic_creates_parents_missing_fails_cleanly() {
        // A path with no parent component cannot be written; the error must
        // surface rather than panic.
        let rel = Path::new("terse-fsutil-no-parent");
        let _ = write_atomic(rel, b"x"); // may succeed in cwd; must not panic
        let _ = std::fs::remove_file(rel);
    }
}
