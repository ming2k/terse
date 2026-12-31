//! Exercise maintenance through the shipped entry point without a window.
use std::path::Path;
use std::process::Command;
use tempfile::tempdir;
use terse_store::Store;

#[test]
fn maintenance_commands_are_headless_and_refuse_overwrite() {
    let tmp = tempdir().unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_terse"))
            .current_dir(tmp.path())
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .args(args)
            .output()
            .unwrap()
    };
    let ok = |args: &[&str]| {
        let out = run(args);
        assert!(
            out.status.success(),
            "{args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    for args in [
        &["--create", "--help"][..],
        &["--db", "--version"],
        &["--verify", "-h"],
        &["--restore", "source.db", "--create"],
    ] {
        assert_eq!(run(args).status.code(), Some(2), "{args:?}");
    }
    assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0);
    ok(&["--create", "./--help"]);
    ok(&["--verify", "./--help"]);
    ok(&["--create", "notes.db"]);
    let s = Store::open_existing(&tmp.path().join("notes.db")).unwrap();
    let id = s.create_document().unwrap();
    let hash = s.put_blob(b"test", "image/png", None).unwrap().hash;
    let mut doc = s.load_document(id).unwrap().unwrap();
    doc.blocks[0].text = format!("备份 ![image]({})", hash.uri());
    s.save_document(&doc).unwrap();
    ok(&["--verify", "notes.db"]);
    ok(&["--backup", "notes.db", "snapshot.db"]);
    drop(s);
    let snapshot = tmp.path().join("snapshot.db");
    let before = std::fs::read(&snapshot).unwrap();
    ok(&["--verify", "snapshot.db"]);
    ok(&["--restore", "snapshot.db", "restored.db"]);
    assert_eq!(
        run(&["--restore", "snapshot.db", "restored.db"])
            .status
            .code(),
        Some(1)
    );
    assert_eq!(run(&["--create", "notes.db"]).status.code(), Some(1));
    assert_eq!(
        run(&["--backup", "missing.db", "unused.db"]).status.code(),
        Some(1)
    );
    assert_eq!(run(&["--verify"]).status.code(), Some(2));
    assert!(!tmp.path().join("missing.db").exists());
    assert!(!tmp.path().join("unused.db").exists());
    assert_eq!(std::fs::read(snapshot).unwrap(), before);
    let restored = Store::open_existing(&tmp.path().join("restored.db")).unwrap();
    assert_eq!(restored.read_blob(&hash).unwrap(), b"test");
    assert_eq!(
        restored.load_document(id).unwrap().unwrap().blocks,
        doc.blocks
    );
}

fn run_cli(host: &Path, op: &str, paths: &[&Path], exit: i32) {
    let out = Command::new(env!("CARGO_BIN_EXE_terse"))
        .current_dir(host)
        .env("HOME", host)
        .env("XDG_DATA_HOME", host)
        .env("XDG_CONFIG_HOME", host)
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .arg(op)
        .args(paths)
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(exit),
        "{op} {paths:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Exercise the same binary a recovery operator receives. No window, no
/// default workspace, and no dependency on an existing desktop profile.
#[test]
fn isolated_recovery_drill_preserves_content_and_rejects_damaged_copies() {
    use std::fs;
    use terse_store::{BlobHash, CaptureIntent};

    let host = tempdir().unwrap();
    let origin = tempdir().unwrap();
    let archive = tempdir().unwrap();
    let recovery = tempdir().unwrap();
    let cli = |op, paths: &[&Path], exit| run_cli(host.path(), op, paths, exit);
    let db = origin.path().join("研究 notes.sqlite");
    let snap = archive.path().join("archive.sqlite");
    let dst = recovery.path().join("recovered.sqlite");
    cli("--create", &[&db], 0);
    let s = Store::open_existing(&db).unwrap();
    let wid = s.workspace_id().to_owned();
    let note = s.create_document().unwrap();
    let attachment = s.put_blob(b"retained", "image/png", None).unwrap().hash;
    let mut doc = s.load_document(note).unwrap().unwrap();
    doc.blocks[0].text = format!("# 归档 ![photo]({})", attachment.uri());
    for line in ["", "   ", "👩‍💻", "<!-- id:b7 -->", ""] {
        let id = doc.reserve_id();
        doc.blocks.push(terse_editor::Block::new(id, line));
    }
    let version = s.save_document(&doc).unwrap().version();
    let other = s.create_document().unwrap();
    s.trash_document(other).unwrap();
    let capture = s.add_capture("handover", CaptureIntent::JustSave).unwrap();
    let target = s.capture_to_document(capture).unwrap();
    s.set_setting("settings.future", "preserve").unwrap();
    cli("--backup", &[&db, &snap], 0);
    drop(s);
    origin.close().unwrap();
    let original = fs::read(&snap).unwrap();
    cli("--verify-strict", &[&snap], 0);
    cli("--restore", &[&snap, &dst], 0);
    assert_eq!(fs::read(&snap).unwrap(), original);
    let restored = Store::open_existing(&dst).unwrap();
    assert_eq!(restored.workspace_id(), wid);
    assert_eq!(restored.read_blob(&attachment).unwrap(), b"retained");
    assert_eq!(restored.list_trashed().unwrap()[0].id, other);
    assert_eq!(restored.capture_to_document(capture).unwrap(), target);
    assert_eq!(
        restored.get_setting("settings.future").unwrap().as_deref(),
        Some("preserve")
    );
    let mut draft = restored.load_document(note).unwrap().unwrap();
    assert_eq!(draft.blocks, doc.blocks);
    assert_eq!(draft.base_version, version);
    assert_eq!(draft.next_block_id(), doc.next_block_id());
    draft.blocks[0].text.push_str(" resumed");
    assert_eq!(
        restored.save_document(&draft).unwrap().version(),
        version + 1
    );
    drop(restored);
    cli("--verify-strict", &[&dst], 0);
    let reopened = Store::open_existing(&dst).unwrap();
    assert_eq!(reopened.search_documents("resumed").unwrap()[0].id, note.0);
    assert_eq!(
        reopened.load_document(note).unwrap().unwrap().blocks,
        draft.blocks
    );

    let phantom = BlobHash::of_bytes(b"not attached");
    reopened
        .add_capture(&phantom.uri(), CaptureIntent::JustSave)
        .unwrap();
    cli("--verify", &[&dst], 0);
    cli("--verify-strict", &[&dst], 1);
    drop(reopened);

    let damaged = archive.path().join("damaged.sqlite");
    fs::copy(&snap, &damaged).unwrap();
    rusqlite::Connection::open(&damaged)
        .unwrap()
        .execute("UPDATE blob_payloads SET data=?1", [b"modified".as_slice()])
        .unwrap();
    let before = fs::read(&damaged).unwrap();
    let unused = recovery.path().join("unpublished.sqlite");
    cli("--verify", &[&damaged], 1);
    cli("--verify-strict", &[&damaged], 1);
    cli("--restore", &[&damaged, &unused], 1);
    cli("--backup", &[&damaged, &unused], 1);
    cli("--reindex-copy", &[&damaged, &unused], 1);
    assert!(!unused.exists());
    assert_eq!(fs::read(&damaged).unwrap(), before);
    assert_eq!(fs::read(&snap).unwrap(), original);
    assert_eq!(fs::read_dir(host.path()).unwrap().count(), 0);
}

/// A v7 title derived before explicit Unicode rows were recognised can be
/// stale even when the FTS row IDs, block bytes and media all match.
#[test]
fn reindex_copy_repairs_legacy_titles_without_touching_the_source() {
    use std::fs;
    use terse_store::CaptureIntent;

    let host = tempdir().unwrap();
    let dir = tempdir().unwrap();
    let cli = |op, paths: &[&Path], exit| run_cli(host.path(), op, paths, exit);
    let input = dir.path().join("source.sqlite");
    let store = Store::create(&input).unwrap();
    let identity = store.workspace_id().to_owned();
    let note = store.create_document().unwrap();
    let mut doc = store.load_document(note).unwrap().unwrap();
    doc.blocks[0].text = "# title\u{2028}row ###".into();
    assert_eq!(doc.title(), "title row ###");
    let hash = store
        .put_blob(b"preserved", "image/png", None)
        .unwrap()
        .hash;
    let id = doc.reserve_id();
    doc.blocks.push(terse_editor::Block::new(
        id,
        format!("![keep]({})", hash.uri()),
    ));
    doc.reserve_id(); // A deleted block's identity must stay reserved.
    let version = store.save_document(&doc).unwrap().version();
    let capture = store
        .add_capture("inboxmatch", CaptureIntent::JustSave)
        .unwrap();
    let trashed = store.create_document().unwrap();
    store.trash_document(trashed).unwrap();
    store.set_setting("settings.future", "keep").unwrap();
    let old = dir.path().join("legacy.sqlite");
    store.backup_to(&old).unwrap();
    drop(store);
    // Simulate the old formatter. Membership is correct and no source is altered.
    rusqlite::Connection::open(&old)
        .unwrap()
        .execute_batch(
            "UPDATE documents SET title='title row' WHERE status='active';
         UPDATE documents_fts SET title='title row';",
        )
        .unwrap();
    let archive = dir.path().join("notes.backups");
    fs::create_dir(&archive).unwrap();
    let src = archive.join("旧 snapshot.sqlite");
    fs::rename(old, &src).unwrap();
    let before = fs::read(&src).unwrap();
    let dst = dir.path().join("new.sqlite");
    cli("--verify", &[&src], 1);
    cli("--verify-strict", &[&src], 1);
    cli("--restore", &[&src, &dst], 1);
    cli("--backup", &[&src, &dst], 1);
    assert!(!dst.exists());
    cli("--reindex-copy", &[&src], 2);
    cli("--reindex-copy", &[&src, &dst], 0);
    cli("--verify-strict", &[&dst], 0);
    let repaired = fs::read(&dst).unwrap();
    cli("--reindex-copy", &[&src, &dst], 1);
    assert_eq!(fs::read(&dst).unwrap(), repaired);
    assert_eq!(fs::read(&src).unwrap(), before);
    assert_eq!(fs::read_dir(&archive).unwrap().count(), 1);
    let reopened = Store::open_existing(&dst).unwrap();
    assert_eq!(reopened.workspace_id(), identity);
    let loaded = reopened.load_document(note).unwrap().unwrap();
    assert_eq!(loaded.blocks, doc.blocks);
    assert_eq!(loaded.next_block_id(), doc.next_block_id());
    assert_eq!(loaded.base_version, version);
    assert_eq!(reopened.list_documents().unwrap()[0].title, "title row ###");
    assert_eq!(reopened.search_documents("title").unwrap()[0].id, note.0);
    assert_eq!(reopened.list_trashed().unwrap()[0].id, trashed);
    assert_eq!(reopened.search("inboxmatch").unwrap()[0].id, capture);
    assert_eq!(reopened.read_blob(&hash).unwrap(), b"preserved");
    assert_eq!(
        reopened.get_setting("settings.future").unwrap().as_deref(),
        Some("keep")
    );
    assert_eq!(fs::read_dir(host.path()).unwrap().count(), 0);
}
