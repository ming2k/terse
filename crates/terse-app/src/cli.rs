//! Command-line parsing for terse.
//!
//! Help and usage errors share [`USAGE`]. Paths stay in their native OS encoding.
//!
//! Exit codes
//!   - `0`  success (including `--help` / `--version`)
//!   - `1`  runtime failure (store open failure, GPU init failure, I/O)
//!   - `2`  usage error (unknown argument, missing required value)

/// The complete CLI usage text. Used for `--help`, `-h`, and error messages
/// so they can never drift apart.
pub const USAGE: &str = "\
terse — a local-first knowledge client.

USAGE:
    terse                           Run the app with the default workspace
                                      (~/.local/share/terse/workspace.sqlite).
    terse --db PATH                 Run against a specific SQLite workspace.
    terse --create NEW_FILE         Initialize a new empty workspace without a window.
    terse --verify PATH             Verify a current workspace without editing it.
    terse --verify-strict PATH      Also fail on unresolved attachment references.
    terse --backup PATH NEW_FILE    Create a verified, standalone snapshot.
    terse --restore PATH NEW_FILE   Restore a snapshot to a new workspace file.
    terse --reindex-copy SOURCE NEW_FILE
                                    Rebuild titles and search in a verified new copy.
    terse --version, -V             Print the version and exit.
    terse --help, -h                Show this message.

Prefix a filename that starts with a dash with ./ (for example ./--help).

ENV:
    RUST_LOG=terse=info             Logging verbosity (debug/info/warn/error).
";

/// A parsed command-line.
#[derive(Debug, Clone)]
pub enum Command {
    /// Run the windowed app against `PATH` (default workspace when `None`).
    Run {
        db: Option<std::path::PathBuf>,
    },
    Create(std::path::PathBuf),
    Verify {
        path: std::path::PathBuf,
        strict: bool,
    },
    ReindexCopy {
        source: std::path::PathBuf,
        destination: std::path::PathBuf,
    },
    Copy {
        source: std::path::PathBuf,
        destination: std::path::PathBuf,
    },
}

/// Parse `std::env::args_os`. On a usage error, prints the message + [`USAGE`]
/// to stderr and exits with code 2. On `--help`/`-h`, prints to stdout and
/// exits 0 — so the returned [`Command`] never includes a "Help" variant.
pub fn parse() -> Command {
    let mut args = std::env::args_os().skip(1);
    let Some(action) = args.next() else {
        return Command::Run { db: None };
    };
    let mut path = || {
        args.next()
            .filter(|p| !p.is_empty() && !p.as_encoded_bytes().starts_with(b"-"))
            .unwrap_or_else(|| usage_error("missing path"))
            .into()
    };
    let command = match action.to_str() {
        Some("--help" | "-h") => {
            print!("{USAGE}");
            std::process::exit(0);
        }
        Some("--version" | "-V") => {
            println!("terse {}", env!("CARGO_PKG_VERSION"));
            std::process::exit(0);
        }
        Some("--db") => Command::Run { db: Some(path()) },
        Some("--create") => Command::Create(path()),
        Some(mode @ ("--verify" | "--verify-strict")) => Command::Verify {
            path: path(),
            strict: mode == "--verify-strict",
        },
        Some("--reindex-copy") => Command::ReindexCopy {
            source: path(),
            destination: path(),
        },
        Some("--backup" | "--restore") => Command::Copy {
            source: path(),
            destination: path(),
        },
        _ => usage_error(&format!("unknown argument {action:?}")),
    };
    if let Some(extra) = args.next() {
        usage_error(&format!("unexpected extra argument {extra:?}"));
    }
    command
}

/// Print `msg` + [`USAGE`] to stderr and exit with code 2.
fn usage_error(msg: &str) -> ! {
    eprintln!("terse: {msg}\n");
    eprintln!("{USAGE}");
    std::process::exit(2);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_mentions_every_flag() {
        // Guards against the help text drifting from the parser: every
        // flag the parser accepts must appear in USAGE.
        for flag in [
            "--db",
            "--create",
            "--verify",
            "--verify-strict",
            "--backup",
            "--restore",
            "--reindex-copy",
            "--help",
            "--version",
            "-h",
            "-V",
        ] {
            assert!(
                USAGE.contains(flag),
                "USAGE is missing {flag} (single source of truth)"
            );
        }
    }
}
