//! Run with cargo run --release -p terse-store --example save_profile.
//! Select the target filesystem with TMPDIR. Every run owns its scratch files.
use std::time::Instant;
use terse_editor::Block;
use terse_store::Store;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempfile::tempdir()?;
    println!("SQLite {} in {}", rusqlite::version(), tmp.path().display());
    for n in [120, 2000, 20000] {
        let store = Store::create(&tmp.path().join(format!("{n}.sqlite")))?;
        let mut doc = store.load_document(store.create_document()?)?.unwrap();
        for i in 1..=n {
            let text = format!("第 {i} 行 重要事项 笔记同步 English text about local storage.");
            if i == 1 {
                doc.blocks[0].text = text;
            } else {
                let id = doc.reserve_id();
                doc.blocks.push(Block::new(id, text));
            }
        }
        let mut timings = Vec::new();
        for i in 0..35 {
            doc.blocks[n / 2].text = format!("改动 {i}");
            doc.revision += 1;
            let now = Instant::now();
            let receipt = store.save_document(&doc)?;
            let ms = now.elapsed().as_secs_f64() * 1000.;
            doc.mark_persisted(receipt.version());
            if i >= 5 {
                timings.push(ms);
            }
        }
        timings.sort_by(f64::total_cmp);
        println!(
            "blocks={n} p50={:.2}ms p95={:.2}ms",
            timings[14], timings[28]
        );
    }
    Ok(())
}
