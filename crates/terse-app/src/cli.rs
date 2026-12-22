//! Command-line parsing for terse.
//!
//! Hand-rolled after wisp's `cli.rs` rather than pulling in `clap` — the
//! surface is tiny (a couple of flags) and the binary already links a heavy
//! GPU stack, so a zero-dep parser keeps startup fast. The usage text is the
//! single source of truth: [`USAGE`] is printed for `--help`, `-h`, unknown
//! arguments, and parsing failures, so help and errors can never drift.
//!
//! Exit codes follow the BSD `sysexits.h` convention where it lines up:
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
    terse --version, -V             Print the version and exit.
    terse --help, -h                Show this message.

ENV:
    RUST_LOG=terse=info             Logging verbosity (debug/info/warn/error).
";

/// A parsed command-line.
#[derive(Debug, Clone)]
pub enum Command {
    /// Run the windowed app against `PATH` (default workspace when `None`).
    Run { db: Option<std::path::PathBuf> },
}

/// Parse `std::env::args`. On a usage error, prints the message + [`USAGE`]
/// to stderr and exits with code 2. On `--help`/`-h`, prints to stdout and
/// exits 0 — so the returned [`Command`] never includes a "Help" variant.
pub fn parse() -> Command {
    let mut args = std::env::args().skip(1);
    let mut db: Option<std::path::PathBuf> = None;
    let mut saw_action = false;
    while let Some(arg) = args.next() {
        if saw_action {
            usage_error(&format!("unexpected extra argument {arg:?}"));
        }
        match arg.as_str() {
            "--help" | "-h" => {
                print!("{USAGE}");
                std::process::exit(0);
            }
            "--version" | "-V" => {
                println!("terse {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "--db" => {
                let Some(value) = args.next() else {
                    usage_error("--db needs a path");
                };
                db = Some(value.into());
            }
            other => usage_error(&format!("unknown argument {other:?}")),
        }
        saw_action = true;
    }
    Command::Run { db }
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
        for flag in ["--db", "--help", "--version", "-h", "-V"] {
            assert!(
                USAGE.contains(flag),
                "USAGE is missing {flag} (single source of truth)"
            );
        }
    }
}
