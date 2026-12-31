//! Terse desktop client — the `portico-app` application shell.
//!
//! The notes sidebar and editor viewport share one Portico frame.

mod app;
mod chrome;
mod cli;
mod editor_view;
mod icons;
mod image_cache;
mod media;
mod preferences;
mod theme;
mod workspace;

use std::path::PathBuf;
use std::process::ExitCode;

use terse_store::Store;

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

fn execute(command: cli::Command) -> Result<(), Box<dyn std::error::Error>> {
    match command {
        cli::Command::Run { db } => {
            let path = match db {
                Some(path) => path,
                None => directories::ProjectDirs::from("io", "terse", "Terse")
                    .ok_or("cannot resolve user data directory")?
                    .data_dir()
                    .join("workspace.sqlite"),
            };
            app::App::run(&path)?;
        }
        cli::Command::Create(path) => {
            Store::create(&path)?;
            println!("Created workspace at {}", path.display());
        }
        cli::Command::Verify { path, strict } => {
            let report = Store::verify_file(&path)?;
            println!(
                "Verified {} managed attachments. {} unresolved document and {} unresolved capture references.",
                report.checked,
                report.dangling_refs.len(),
                report.dangling_capture_refs.len()
            );
            if strict && !report.is_clean() {
                return Err("unresolved attachment references failed strict verification".into());
            }
        }
        cli::Command::ReindexCopy {
            source,
            destination,
        } => {
            Store::reindex_copy(&source, &destination)?;
            println!(
                "Rebuilt titles and search in a verified copy at {}",
                destination.display()
            );
        }
        cli::Command::Copy {
            source,
            destination,
        } => {
            Store::restore_from(&source, &destination)?;
            println!(
                "Published a verified workspace at {}",
                destination.display()
            );
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    // One-time logger install (wisp convention): `RUST_LOG=terse=info`
    // (or =debug, =warn) controls verbosity; default is warn+error to stderr.
    let _ =
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("terse=warn"))
            .format_timestamp(None)
            .try_init();

    install_panic_hook();

    match execute(cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("terse: {e}");
            ExitCode::FAILURE
        }
    }
}
