//! Terse desktop client — the `optics-app` application shell.
//!
//! Wires the document model, storage, renderer and the four-way navigation
//! (Today / Inbox / Library / Editor) onto the Optics stack (`optics-app`,
//! `optics-window`, `optics-ui`, `optics-gfx`, `optics-text`).
//!
//! Layout: a fixed activity strip on the left + a flexible content region.
//! The content region paints either `optics-ui` chrome (Today/Inbox/Library) or
//! a custom vector canvas editor (the document view). Per `optics-app`'s
//! contract, the `record` closure records host canvas content into a display
//! list that is composited *under* the UI chrome.

mod app;
mod chrome;
mod cli;
mod editor_view;
mod icons;
mod instance_lock;
mod workspace;

use std::process::ExitCode;

use std::path::{Path, PathBuf};

/// Install a panic hook that writes a crash log into the terse config dir
/// and echoes the panic to stderr. Ported from wisp's `main.rs`: the release
/// profile uses `panic = "abort"`, but the hook still runs before the abort —
/// so a crash is no longer silent, and the user (or a bug report) can find a
/// timestamped log instead of the app simply vanishing.
fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let payload = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| (*s).to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "<non-string panic payload>".to_string());
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "<unknown location>".to_string());
        let msg = format!("terse panicked at {location}: {payload}");

        // Always surface on stderr first (cheap, works even if the disk is
        // gone).
        eprintln!("{msg}");

        // Best-effort: drop a timestamped crash log next to the config dir
        // so the user can attach it to a bug report.
        if let Some(path) = crash_log_dir() {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let entry = format!(
                "[{stamp}] {msg}\n{}",
                std::backtrace::Backtrace::force_capture()
            );
            let _ = std::fs::create_dir_all(&path);
            let _ = std::fs::write(path.join(format!("terse-crash-{stamp}.log")), entry);
        }
    }));
}

/// The terse crash-log directory (`<config>/crashlogs`), kept next to the
/// user's data so it is easy to find on a bug report.
fn crash_log_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from("io", "terse", "Terse")
        .map(|d| d.config_dir().join("crashlogs").to_path_buf())
}

/// Resolve the workspace directory (and the lock that guards it) for the
/// requested `--db` override or the platform default. Returns the data dir
/// (lock parent) and the database path.
fn resolve_workspace(db_override: Option<&Path>) -> (PathBuf, PathBuf) {
    if let Some(db) = db_override {
        let data_dir = db
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        (data_dir, db.to_path_buf())
    } else {
        let dir = directories::ProjectDirs::from("io", "terse", "Terse")
            .expect("cannot resolve user data directory");
        let data_dir = dir.data_dir().to_path_buf();
        let db = data_dir.join("workspace.sqlite");
        (data_dir, db)
    }
}

fn main() -> ExitCode {
    // One-time logger install (wisp convention): `RUST_LOG=terse=info`
    // (or =debug, =warn) controls verbosity; default is warn+error to stderr.
    let _ =
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("terse=warn"))
            .format_timestamp(None)
            .try_init();

    install_panic_hook();

    let cli::Command::Run { db } = cli::parse();

    let (data_dir, db_path) = resolve_workspace(db.as_deref());
    // Single-instance guard (wisp pattern): two windows racing autosave over
    // one SQLite file would silently lose edits; refuse the second instead.
    let _lock = match instance_lock::InstanceLock::acquire(&data_dir) {
        Ok(lock) => lock,
        Err(msg) => {
            eprintln!("terse: {msg}");
            return ExitCode::FAILURE;
        }
    };

    match app::App::run(&db_path) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("terse: {e}");
            ExitCode::FAILURE
        }
    }
}
