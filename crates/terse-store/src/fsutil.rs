//! Same-directory, private temporary files for atomic publication.
//! On Unix a directory sync failure must reach the caller even after rename.
//! Rust does not offer portable directory fsync on Windows.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

pub(crate) fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

pub(crate) fn sync_parent(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(parent(path))?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

pub(crate) fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

/// A dangling symlink still owns the destination name.
pub(crate) fn occupied(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

/// These names belong to SQLite or to recovery, even while absent. Check
/// every workspace, including a neighbour whose main file has another name.
pub(crate) fn reserved(path: &Path) -> bool {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    let sidecar = name == "terse.lock"
        || ["-wal", "-shm", "-journal", ".terse-lock"]
            .iter()
            .any(|suffix| name.ends_with(suffix));
    let recovery = name
        .strip_suffix(".sqlite")
        .and_then(|stem| stem.rsplit_once(".pre-"))
        .and_then(|(_, kind)| kind.split_once('-'))
        .is_some_and(|(kind, nonce)| {
            !nonce.is_empty()
                && (kind == "gc"
                    || kind
                        .strip_prefix('v')
                        .is_some_and(|n| n.parse::<u64>().is_ok()))
        });
    let legacy_snapshot = parent(path)
        .file_name()
        .is_some_and(|p| p.eq_ignore_ascii_case("backups"))
        && name.starts_with("workspace-")
        && name.ends_with(".sqlite");
    let rotation = path.ancestors().filter_map(Path::file_name).any(|part| {
        part.to_string_lossy()
            .to_ascii_lowercase()
            .ends_with(".backups")
    });
    // An old v6 rollback image still depends on its adjacent media.
    let legacy_media = name.len() == 64
        && name.bytes().all(|c| c.is_ascii_hexdigit())
        && parent(path)
            .file_name()
            .is_some_and(|p| p.to_string_lossy().eq_ignore_ascii_case(&name[..2]))
        && parent(parent(path))
            .file_name()
            .is_some_and(|p| p.to_string_lossy().eq_ignore_ascii_case("blobs"));
    sidecar || recovery || rotation || legacy_media || legacy_snapshot
}

/// Canonicalise the directory independently from the final name. This works
/// before the destination exists and keeps publication in the checked parent.
pub(crate) fn user_target(path: &Path) -> io::Result<PathBuf> {
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other("missing destination name"))?;
    let target = parent(path).canonicalize()?.join(name);
    if reserved(path) || reserved(&target) {
        return Err(io::Error::other(
            "destination is reserved for workspace data",
        ));
    }
    Ok(target)
}

pub(crate) fn check_sidecars(path: &Path, check_lock: bool) -> io::Result<()> {
    for suffix in ["-wal", "-shm", "-journal"] {
        if occupied(&sibling(path, suffix))? {
            return Err(io::Error::other("destination has existing SQLite sidecars"));
        }
    }
    if check_lock
        && (occupied(&sibling(path, ".terse-lock"))? || occupied(&sibling(path, ".backups"))?)
    {
        return Err(io::Error::other("destination belongs to a workspace"));
    }
    Ok(())
}

/// Recovery bundles own their existing files. A new bundle can still write
/// each draft, portable export and generated asset once.
fn recovery_bundle(path: &Path) -> bool {
    path.ancestors().any(|dir| {
        dir.file_name().is_some_and(|name| {
            name.to_string_lossy()
                .to_ascii_lowercase()
                .starts_with("note-")
        }) && parent(parent(dir))
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("recovery"))
    })
}

pub(crate) fn export_target(path: &Path) -> io::Result<(PathBuf, bool)> {
    let target = user_target(path)?;
    check_sidecars(&target, true)?;
    let exists = occupied(&target)?;
    if exists {
        if recovery_bundle(path) || recovery_bundle(&target) {
            return Err(io::Error::other(
                "refusing to replace a recovery draft or asset",
            ));
        }
        let meta = target.symlink_metadata()?;
        if !meta.is_file() {
            return Err(io::Error::other("refusing to replace a link or non-file"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.nlink() > 1 {
                return Err(io::Error::other("refusing to replace a hard link"));
            }
        }
        // A standalone SQLite image can be named notes.md and have no lease.
        let mut header = Vec::new();
        File::open(&target)?.take(16).read_to_end(&mut header)?;
        if header == b"SQLite format 3\0" {
            return Err(io::Error::other("refusing to replace a SQLite database"));
        }
    }
    Ok((target, exists))
}

/// Existing Markdown can be explicitly replaced. Generated assets can be
/// reused byte-for-byte, but a filename match alone grants no overwrite.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let (target, exists) = export_target(path)?;
    let markdown = target
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown"));
    if exists && !markdown {
        if target.metadata()?.len() == bytes.len() as u64 && fs::read(&target)? == bytes {
            return Ok(());
        }
        return Err(io::Error::other("refusing to replace an existing asset"));
    }
    let mut tmp = NamedTempFile::new_in(parent(&target))?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    if exists {
        tmp.persist(&target).map_err(|e| e.error)?;
    } else {
        tmp.persist_noclobber(&target).map_err(|e| e.error)?;
    }
    sync_parent(&target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_atomic_replaces_content_and_leaves_no_temp() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let path = dir.join("out.md");
        write_atomic(&path, b"first").unwrap();
        write_atomic(&path, b"second").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"second");
        assert_eq!(std::fs::read_dir(dir).unwrap().count(), 1);
    }

    #[test]
    fn write_atomic_creates_parents_missing_fails_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing/out.md");
        assert!(write_atomic(&path, b"x").is_err());
        assert!(!path.exists());
    }
}
