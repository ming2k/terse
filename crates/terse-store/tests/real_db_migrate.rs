//! End-to-end smoke test: migrate a copy of the developer's real workspace
//! database. Self-skips on machines without one (CI, fresh checkouts).

use std::path::PathBuf;

use terse_store::Store;

#[test]
fn real_v1_db_migrates_to_current() {
    let src =
        PathBuf::from(std::env::var("HOME").unwrap()).join(".local/share/terse/workspace.sqlite");
    if !src.exists() {
        eprintln!("no real workspace DB, skipping");
        return;
    }
    let dst = std::env::temp_dir().join(format!(
        "terse-realdb-migrate-{}-{}.sqlite",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::copy(&src, &dst).unwrap();

    let store = Store::open(&dst).unwrap();
    let version: String = store
        .conn()
        .query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(version, terse_store::SCHEMA_VERSION.to_string());
    assert_eq!(store.health().unwrap(), terse_store::Health::Healthy);
    // Composite PK in place: a second document saves fine.
    let a = store.create_document("migration check a").unwrap();
    let b = store.create_document("migration check b").unwrap();
    assert!(store.load_document(a).unwrap().is_some());
    assert!(store.load_document(b).unwrap().is_some());
    drop(store);
    let _ = std::fs::remove_file(&dst);
}
