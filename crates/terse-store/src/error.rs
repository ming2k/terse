//! The store's error taxonomy.
//!
//! The single most important distinction here is **"I could not read this" versus
//! "this is broken"**. An application that conflates the two will eventually
//! quarantine a healthy database because a file permission changed, and the user
//! experiences that as silent data loss. Every variant therefore says what the
//! caller is allowed to conclude, and [`StoreError::is_corruption`] is the only
//! question a self-healing startup path may ask before moving files around.

use std::fmt;

/// Errors surfaced by the store.
///
/// The app's contract is "any error means the edit buffer stays authoritative
/// and the user is told"; nothing here is recoverable by retrying the same call
/// within the same frame.
#[derive(Debug)]
pub enum StoreError {
    /// Any other SQLite failure. Kept as the escape hatch so a new driver error
    /// is never silently reclassified.
    Sqlite(rusqlite::Error),

    /// The database could not be opened or read: missing directory, bad path,
    /// I/O failure, or a file that is not a database.
    Unavailable(String),

    /// The database is present but not writable (permissions, read-only mount,
    /// or a snapshot opened for inspection). **Not** corruption: the bytes are
    /// fine and nothing may be moved aside.
    ReadOnly,

    /// Another connection holds the write lock past the busy timeout.
    Busy,

    /// The filesystem or SQLite page budget is exhausted.
    DiskFull,

    /// The file was written by a newer build. Refusing is the only safe answer;
    /// the data is intact and must not be touched.
    SchemaTooNew { found: i64, supported: i64 },

    /// Tables exist but the schema version marker does not. The database's
    /// shape cannot be trusted, so migration must not guess.
    SchemaUnrecognised,

    /// The file genuinely fails SQLite's own consistency check.
    Corrupt(String),

    /// A referenced row does not exist (or is not in the required state).
    NotFound,

    /// The row exists but is not in the state the operation requires — e.g.
    /// saving a trashed document, or permanently deleting an active one.
    Conflict(&'static str),

    /// A block row referenced a document or parent that does not exist.
    ForeignKey,

    /// A managed media blob on disk failed its length or SHA-256 integrity
    /// check. Localised to one asset — never triggers workspace quarantine.
    BlobCorrupt { hash: String, why: String },
}

impl StoreError {
    /// Whether the *data* is damaged — the only condition that justifies moving
    /// a user's database aside.
    ///
    /// Deliberately narrow: every other variant means "we could not act", which
    /// is a reason to tell the user, never a reason to replace their workspace.
    pub fn is_corruption(&self) -> bool {
        matches!(self, StoreError::Corrupt(_))
    }

    /// Whether retrying later could plausibly succeed.
    pub fn is_transient(&self) -> bool {
        matches!(self, StoreError::Busy)
    }

    /// Classify a driver error into the taxonomy above.
    pub fn from_sqlite(err: rusqlite::Error) -> StoreError {
        use rusqlite::ffi::ErrorCode;
        match &err {
            rusqlite::Error::SqliteFailure(code, msg) => {
                let text = msg.clone().unwrap_or_default();
                match code.code {
                    ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked => StoreError::Busy,
                    ErrorCode::DiskFull => StoreError::DiskFull,
                    ErrorCode::ReadOnly => StoreError::ReadOnly,
                    ErrorCode::NotADatabase | ErrorCode::CannotOpen => {
                        StoreError::Unavailable(text)
                    }
                    ErrorCode::DatabaseCorrupt => StoreError::Corrupt(text),
                    // An I/O failure is not proof of damage: the file may be on a
                    // vanished mount or a failing disk. Only a corrupt verdict
                    // moves data aside.
                    _ => StoreError::Sqlite(err),
                }
            }
            _ => StoreError::Sqlite(err),
        }
    }
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::Sqlite(e) => write!(f, "sqlite: {e}"),
            StoreError::Unavailable(why) => write!(f, "database unavailable: {why}"),
            StoreError::DiskFull => write!(f, "storage is full. Free space before retrying"),
            StoreError::ReadOnly => write!(f, "database is read-only"),
            StoreError::Busy => write!(f, "database is locked by another writer"),
            StoreError::SchemaTooNew { found, supported } => write!(
                f,
                "database schema v{found} is newer than this build supports (v{supported})"
            ),
            StoreError::SchemaUnrecognised => {
                write!(f, "unrecognised workspace structure or version metadata")
            }
            StoreError::Corrupt(why) => write!(f, "database is corrupt: {why}"),
            StoreError::NotFound => write!(f, "row not found"),
            StoreError::Conflict(why) => write!(f, "{why}"),
            StoreError::ForeignKey => write!(f, "foreign-key constraint violated"),
            StoreError::BlobCorrupt { hash, why } => {
                write!(f, "blob {hash} is corrupt: {why}")
            }
        }
    }
}

impl std::error::Error for StoreError {}

impl From<rusqlite::Error> for StoreError {
    fn from(e: rusqlite::Error) -> Self {
        StoreError::from_sqlite(e)
    }
}

impl From<std::io::Error> for StoreError {
    fn from(e: std::io::Error) -> Self {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            StoreError::ReadOnly
        } else {
            StoreError::Unavailable(e.to_string())
        }
    }
}

/// Result alias for the store's own operations.
pub type Result<T> = std::result::Result<T, StoreError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_corruption_justifies_moving_data() {
        assert!(StoreError::Corrupt("bad page".into()).is_corruption());
        for e in [
            StoreError::ReadOnly,
            StoreError::Busy,
            StoreError::Unavailable("permission denied".into()),
            StoreError::SchemaTooNew {
                found: 99,
                supported: 5,
            },
            StoreError::SchemaUnrecognised,
            StoreError::NotFound,
            StoreError::Conflict("nope"),
            StoreError::ForeignKey,
            StoreError::BlobCorrupt {
                hash: "0".repeat(64),
                why: "digest mismatch".into(),
            },
        ] {
            assert!(!e.is_corruption(), "{e} must not be treated as corruption");
        }
    }

    #[test]
    fn driver_codes_map_to_the_right_bucket() {
        // Raw SQLite primary result codes (not extended): SQLITE_BUSY = 5,
        // SQLITE_READONLY = 8, SQLITE_IOERR = 10, SQLITE_CORRUPT = 11,
        // SQLITE_NOTADB = 26.
        let mk = |code: i32| rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), None);

        assert!(matches!(
            StoreError::from_sqlite(mk(8)),
            StoreError::ReadOnly
        ));
        assert!(matches!(StoreError::from_sqlite(mk(5)), StoreError::Busy));
        assert!(matches!(
            StoreError::from_sqlite(mk(13)),
            StoreError::DiskFull
        ));
        assert!(matches!(
            StoreError::from_sqlite(mk(26)),
            StoreError::Unavailable(_)
        ));
        assert!(matches!(
            StoreError::from_sqlite(mk(11)),
            StoreError::Corrupt(_)
        ));
        // An I/O failure is "can't tell", never "damaged".
        assert!(matches!(
            StoreError::from_sqlite(mk(10)),
            StoreError::Sqlite(_)
        ));
        assert!(!StoreError::from_sqlite(mk(10)).is_corruption());
    }

    #[test]
    fn permission_denied_io_is_read_only_not_damage() {
        let e = StoreError::from(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
        assert!(matches!(e, StoreError::ReadOnly));
        assert!(!e.is_corruption());
        let e = StoreError::from(std::io::Error::from(std::io::ErrorKind::NotFound));
        assert!(matches!(e, StoreError::Unavailable(_)));
        assert!(!e.is_corruption());
    }
}
