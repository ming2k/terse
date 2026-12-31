//! Asynchronous off-thread image decoder and bounded GPU texture cache.
//!
//! Respects two core application invariants:
//! - **`[INV-APP-02]` Deterministic Host Lifecycle Envelope**: GPU textures
//!   (`optics_gfx::Image`) are uploaded only while the host `optics_gfx::Device`
//!   is live, and released in `on_stop` via [`ImageCache::clear_gpu`].
//! - **`[INV-APP-06]` Demand-Driven Quiescence**: decoding runs on a bounded
//!   worker pool and only requests images inside the active viewport/prefetch
//!   window, preventing eviction-redecode thrashing on image-heavy documents.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use image::imageops::FilterType;
use optics_gfx::{Device, Format, Image};
use terse_store::blobs::BlobPayload;
use terse_store::{BlobHash, Store};

/// Maximum dimension (width or height) for uploaded GPU preview textures.
const MAX_TEXTURE_DIM: u32 = 2048;

/// Upper bound on resident GPU textures before LRU eviction runs.
const MAX_CACHED_IMAGES: usize = 64;

/// Upper bound on total decoded RGBA8 bytes kept in GPU memory (128 MiB).
const MAX_CACHED_BYTES: usize = 128 * 1024 * 1024;

/// Upper bound on cached failure / dimension metadata entries.
const MAX_META_ENTRIES: usize = 512;

/// Fixed worker-thread count for background image decoding.
const DECODE_WORKERS: usize = 2;

/// Raw RGBA8 pixel buffer produced on a worker thread, ready for GPU upload.
#[derive(Debug)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

struct DecodeJob {
    hash: BlobHash,
    payload: BlobPayload,
}

struct DecodeMessage {
    hash: BlobHash,
    result: Result<DecodedImage, String>,
}

struct PoolState {
    queue: VecDeque<DecodeJob>,
    shutdown: bool,
}

struct DecodePool {
    shared: Arc<(Mutex<PoolState>, Condvar)>,
    workers: Vec<JoinHandle<()>>,
}

impl DecodePool {
    fn new(tx: Sender<DecodeMessage>) -> Self {
        let shared = Arc::new((
            Mutex::new(PoolState {
                queue: VecDeque::new(),
                shutdown: false,
            }),
            Condvar::new(),
        ));
        let mut workers = Vec::with_capacity(DECODE_WORKERS);
        for idx in 0..DECODE_WORKERS {
            let shared = Arc::clone(&shared);
            let tx = tx.clone();
            if let Ok(handle) = std::thread::Builder::new()
                .name(format!("terse-img-decode-{idx}"))
                .spawn(move || {
                    loop {
                        let job = {
                            let (lock, cvar) = &*shared;
                            let mut guard = match lock.lock() {
                                Ok(g) => g,
                                Err(_) => return,
                            };
                            while guard.queue.is_empty() && !guard.shutdown {
                                guard = match cvar.wait(guard) {
                                    Ok(g) => g,
                                    Err(_) => return,
                                };
                            }
                            if guard.shutdown {
                                return;
                            }
                            guard.queue.pop_front()
                        };
                        if let Some(job) = job {
                            let result = decode_blob(job.payload);
                            if tx
                                .send(DecodeMessage {
                                    hash: job.hash,
                                    result,
                                })
                                .is_ok()
                            {
                                // Wake the event loop once so idle CPU remains 0% (`[INV-APP-06]`).
                                portico_app::Application::request_frame();
                            }
                        }
                    }
                })
            {
                workers.push(handle);
            }
        }
        Self { shared, workers }
    }

    fn enqueue(&self, hash: BlobHash, payload: BlobPayload) -> Result<(), String> {
        if self.workers.is_empty() {
            return Err("Image decoder unavailable".into());
        }
        let (lock, cvar) = &*self.shared;
        let mut guard = lock.lock().map_err(|_| "Image decoder stopped")?;
        guard.queue.push_back(DecodeJob { hash, payload });
        cvar.notify_one();
        Ok(())
    }
}

impl Drop for DecodePool {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.shared;
        if let Ok(mut guard) = lock.lock() {
            guard.shutdown = true;
            guard.queue.clear();
            cvar.notify_all();
        }
        for handle in self.workers.drain(..) {
            let _ = handle.join();
        }
    }
}

/// Lifecycle state of one managed image blob in the cache.
pub enum CacheEntry {
    Loading,
    Ready {
        image: Image,
        bytes: usize,
        last_used: u64,
    },
    Failed {
        reason: String,
        last_used: u64,
    },
}

/// Read-only view of an image's render state for [`crate::editor_view::EditorView`].
pub enum ImageRender<'a> {
    Loading,
    Ready(&'a Image),
    Failed(&'a str),
}

/// Bounded asynchronous image decode + GPU texture cache.
pub struct ImageCache {
    entries: HashMap<BlobHash, CacheEntry>,
    /// Known pixel dimensions (from SQLite metadata or finished decode) so
    /// layout can reserve exact aspect-ratio geometry even before upload.
    dims: HashMap<BlobHash, (u32, u32)>,
    /// Active viewport/prefetch hashes pinned against eviction so visible
    /// images can never trigger an evict-then-redecode infinite loop.
    pinned: HashSet<BlobHash>,
    /// Hashes that were evicted while trying to fit inside a tight viewport
    /// window; cleared on scroll or document change to guarantee quiescence.
    evicted_this_window: HashSet<BlobHash>,
    pool: DecodePool,
    in_flight: usize,
    rx: Receiver<DecodeMessage>,
    tick: u64,
    generation: u64,
}

impl Default for ImageCache {
    fn default() -> Self {
        Self::new()
    }
}

impl ImageCache {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        let pool = DecodePool::new(tx);
        Self {
            entries: HashMap::new(),
            dims: HashMap::new(),
            pinned: HashSet::new(),
            evicted_this_window: HashSet::new(),
            pool,
            in_flight: 0,
            rx,
            tick: 0,
            generation: 0,
        }
    }

    /// Monotonic counter incremented whenever a texture finishes uploading or
    /// fails. Folded into `App::editor_signature` so layout and display lists
    /// refresh automatically on completion.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Known `(width, height)` for `hash`, if available from either metadata or
    /// a completed decode.
    pub fn dims_of(&self, hash: &BlobHash) -> Option<(u32, u32)> {
        self.dims.get(hash).copied()
    }

    /// Lightweight metadata-only dimension lookup (no payload load, no decode,
    /// no GPU allocation). Lets layout reserve exact heights for off-screen
    /// images without touching the decode pool or GPU budget.
    pub fn query_dims(&mut self, store: &Store, hash: &BlobHash) -> Option<(u32, u32)> {
        if let Some(&d) = self.dims.get(hash) {
            return Some(d);
        }
        if let Ok(Some(meta)) = store.blob_meta(hash) {
            if let (Some(w), Some(h)) = (meta.width, meta.height) {
                self.record_dims(hash.clone(), (w, h));
                return Some((w, h));
            }
        }
        None
    }

    /// Update the set of hashes currently inside the visible + prefetch window.
    /// Changing the window clears the per-window eviction suppression set so
    /// newly scrolled-in images load cleanly.
    pub fn set_active_window(&mut self, active: impl IntoIterator<Item = BlobHash>) {
        let next: HashSet<BlobHash> = active.into_iter().collect();
        if next != self.pinned {
            self.pinned = next;
            self.evicted_this_window.clear();
        }
    }

    /// True when at least one active-window hash is still waiting to be queued
    /// or decoded.
    #[cfg(test)]
    pub fn has_pending_in_window(&self) -> bool {
        self.in_flight > 0
            || self
                .pinned
                .iter()
                .any(|h| !self.entries.contains_key(h) && !self.evicted_this_window.contains(h))
    }

    /// Inspect render state for `hash` during `EditorView` DisplayList encoding.
    pub fn render_state(&mut self, hash: &BlobHash) -> ImageRender<'_> {
        self.tick = self.tick.wrapping_add(1);
        let tick = self.tick;
        match self.entries.get_mut(hash) {
            Some(CacheEntry::Ready {
                image, last_used, ..
            }) => {
                *last_used = tick;
                ImageRender::Ready(image)
            }
            Some(CacheEntry::Failed { reason, last_used }) => {
                *last_used = tick;
                ImageRender::Failed(reason.as_str())
            }
            Some(CacheEntry::Loading) | None => ImageRender::Loading,
        }
    }

    /// Drop cached `Failed` entries (e.g. on document switch) so restored or
    /// repaired blobs can be re-attempted cleanly.
    pub fn clear_failures(&mut self) {
        self.entries
            .retain(|_, v| !matches!(v, CacheEntry::Failed { .. }));
        self.evicted_this_window.clear();
    }

    /// Ensure `hash` is cached or queued on the bounded decode pool.
    /// Callers should pass only hashes inside the active viewport/prefetch
    /// window so off-screen images never thrash the GPU cache.
    pub fn request(&mut self, store: &Store, hash: &BlobHash) {
        if self.entries.contains_key(hash) || self.evicted_this_window.contains(hash) {
            return;
        }
        if let Err(reason) = self.queue_preview(store, hash) {
            self.record_failure(hash.clone(), reason);
            self.generation = self.generation.wrapping_add(1);
        }
    }

    fn queue_preview(&mut self, store: &Store, hash: &BlobHash) -> Result<(), String> {
        if self.in_flight >= DECODE_WORKERS {
            return Ok(());
        }
        let meta = store
            .blob_meta(hash)
            .map_err(|e| format!("Store error: {e}"))?
            .ok_or("Image not found")?;
        if let (Some(w), Some(h)) = (meta.width, meta.height) {
            self.record_dims(hash.clone(), (w, h));
        }
        if meta.mime.eq_ignore_ascii_case("image/svg+xml") {
            return Err("SVG preview not supported yet".into());
        }
        let payload = store
            .load_blob_payload(hash)
            .map_err(|e| format!("Image unavailable: {e}"))?;
        self.pool.enqueue(hash.clone(), payload)?;
        self.in_flight += 1;
        self.entries.insert(hash.clone(), CacheEntry::Loading);
        Ok(())
    }

    fn record_failure(&mut self, hash: BlobHash, reason: String) {
        self.tick = self.tick.wrapping_add(1);
        self.entries.insert(
            hash,
            CacheEntry::Failed {
                reason,
                last_used: self.tick,
            },
        );
        self.evict_if_needed();
    }

    /// Drain completed background decodes and upload them to `device`.
    /// Returns `true` if any cache entry transitioned state.
    pub fn poll_uploads(&mut self, device: Option<&Device>) -> bool {
        let mut changed = false;
        while let Ok(msg) = self.rx.try_recv() {
            self.in_flight = self.in_flight.saturating_sub(1);
            changed = true;
            let decoded = match msg.result {
                Ok(decoded) => decoded,
                Err(reason) => {
                    self.record_failure(msg.hash, reason);
                    continue;
                }
            };
            self.record_dims(msg.hash.clone(), (decoded.width, decoded.height));
            let Some(dev) = device else {
                // Headless: keep dimensions, drop pixel data.
                self.entries.remove(&msg.hash);
                self.evicted_this_window.insert(msg.hash);
                continue;
            };
            match Image::from_bytes(
                dev,
                decoded.width,
                decoded.height,
                Format::Rgba8Unorm,
                &decoded.rgba,
            ) {
                Ok(image) => {
                    self.tick = self.tick.wrapping_add(1);
                    self.entries.insert(
                        msg.hash,
                        CacheEntry::Ready {
                            image,
                            bytes: decoded.rgba.len(),
                            last_used: self.tick,
                        },
                    );
                    self.evict_if_needed();
                }
                Err(e) => self.record_failure(msg.hash, format!("GPU upload failed: {e:?}")),
            }
        }
        if changed {
            self.generation = self.generation.wrapping_add(1);
        }
        changed
    }

    /// Release all GPU textures before the host `optics_gfx::Device` is torn
    /// down (`[INV-APP-02]`).
    pub fn clear_gpu(&mut self) {
        self.entries.clear();
        self.pinned.clear();
        self.evicted_this_window.clear();
    }

    fn record_dims(&mut self, hash: BlobHash, dims: (u32, u32)) {
        if self.dims.len() >= MAX_META_ENTRIES && !self.dims.contains_key(&hash) {
            self.dims.clear();
        }
        self.dims.insert(hash, dims);
    }

    fn evict_if_needed(&mut self) {
        loop {
            let (mut ready, mut bytes, mut failed) = (0, 0, 0);
            for entry in self.entries.values() {
                match entry {
                    CacheEntry::Ready { bytes: size, .. } => {
                        ready += 1;
                        bytes += size;
                    }
                    CacheEntry::Failed { .. } => failed += 1,
                    CacheEntry::Loading => {}
                }
            }
            let trim_failures = failed > MAX_META_ENTRIES;
            if !trim_failures && ready <= MAX_CACHED_IMAGES && bytes <= MAX_CACHED_BYTES {
                break;
            }
            // Both budgets prefer off-screen victims, then the least recently
            // used. Suppress pinned victims until the viewport changes, even
            // for missing blobs that would otherwise hit SQLite every frame.
            let victim = self
                .entries
                .iter()
                .filter_map(|(hash, entry)| {
                    let age = match entry {
                        CacheEntry::Failed { last_used, .. } if trim_failures => *last_used,
                        CacheEntry::Ready { last_used, .. } if !trim_failures => *last_used,
                        _ => return None,
                    };
                    Some((hash, (self.pinned.contains(hash), age)))
                })
                .min_by_key(|(_, priority)| *priority);
            let Some((hash, (pinned, _))) = victim else {
                break;
            };
            let hash = hash.clone();
            self.entries.remove(&hash);
            if pinned {
                self.evicted_this_window.insert(hash);
            }
        }
    }
}

/// Check the payload digest on the worker before decoding it to RGBA8.
fn decode_blob(payload: BlobPayload) -> Result<DecodedImage, String> {
    let bytes = payload
        .into_verified_bytes()
        .map_err(|err| err.to_string())?;
    let img = image::load_from_memory(&bytes).map_err(|e| format!("decode failed: {e}"))?;
    let img = if img.width() > MAX_TEXTURE_DIM || img.height() > MAX_TEXTURE_DIM {
        img.resize(MAX_TEXTURE_DIM, MAX_TEXTURE_DIM, FilterType::Triangle)
    } else {
        img
    };
    let rgba = img.to_rgba8();
    let (width, height) = rgba.dimensions();
    if width == 0 || height == 0 {
        return Err("decoded image has zero dimensions".into());
    }
    let mut raw = rgba.into_raw();
    premultiply_rgba8(&mut raw);
    Ok(DecodedImage {
        width,
        height,
        rgba: raw,
    })
}

/// Convert straight RGBA8 pixels to premultiplied RGBA8 using the exact
/// integer formula expected by `optics-gfx` (`(c * a + 127) / 255`).
fn premultiply_rgba8(rgba: &mut [u8]) {
    for px in rgba.chunks_exact_mut(4) {
        let a = px[3];
        if a == 255 {
            continue;
        }
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
            continue;
        }
        let a = a as u16;
        px[0] = ((px[0] as u16 * a + 127) / 255) as u8;
        px[1] = ((px[1] as u16 * a + 127) / 255) as u8;
        px[2] = ((px[2] as u16 * a + 127) / 255) as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, ImageFormat, Rgba};
    use std::io::Cursor;

    fn encode_test_png(w: u32, h: u32) -> Vec<u8> {
        let img = ImageBuffer::from_pixel(w, h, Rgba([40u8, 120, 220, 255]));
        let mut buf = Cursor::new(Vec::new());
        img.write_to(&mut buf, ImageFormat::Png).unwrap();
        buf.into_inner()
    }

    #[test]
    fn verified_sqlite_payload_decodes_after_store_closes() {
        let store = Store::open_memory().unwrap();
        let png = encode_test_png(16, 12);
        let meta = store.put_blob(&png, "image/png", Some((16, 12))).unwrap();
        let payload = store.load_blob_payload(&meta.hash).unwrap();
        drop(store);

        let decoded = decode_blob(payload).unwrap();
        assert_eq!(decoded.width, 16);
        assert_eq!(decoded.height, 12);
        assert_eq!(decoded.rgba.len(), 16 * 12 * 4);
        assert_eq!(&decoded.rgba[0..4], &[40, 120, 220, 255]);
    }

    #[test]
    fn query_dims_reads_metadata_without_enqueuing_decode() {
        let store = Store::open_memory().unwrap();
        let png = encode_test_png(32, 24);
        let meta = store.put_blob(&png, "image/png", Some((32, 24))).unwrap();
        let mut cache = ImageCache::new();
        assert_eq!(cache.query_dims(&store, &meta.hash), Some((32, 24)));
        assert_eq!(cache.in_flight, 0);
        assert!(!cache.entries.contains_key(&meta.hash));
    }

    #[test]
    fn evicted_in_window_entry_is_not_requeued_until_window_changes() {
        let store = Store::open_memory().unwrap();
        let png = encode_test_png(12, 10);
        let meta = store.put_blob(&png, "image/png", Some((12, 10))).unwrap();
        let mut cache = ImageCache::new();
        cache.set_active_window([meta.hash.clone()]);
        cache.evicted_this_window.insert(meta.hash.clone());
        // Must not re-enqueue while still in the same window.
        cache.request(&store, &meta.hash);
        assert_eq!(cache.in_flight, 0);
        assert!(!cache.has_pending_in_window());

        // Scrolling/changing window clears suppression cleanly.
        cache.set_active_window([]);
        cache.set_active_window([meta.hash.clone()]);
        assert!(cache.has_pending_in_window());
    }

    #[test]
    fn missing_images_over_budget_settle_until_the_window_changes() {
        let store = Store::open_memory().unwrap();
        let mut cache = ImageCache::new();
        let hashes: Vec<_> = (0..=MAX_META_ENTRIES)
            .map(|n| BlobHash::of_bytes(&n.to_le_bytes()))
            .collect();
        cache.set_active_window(hashes.iter().cloned());
        for hash in &hashes {
            cache.request(&store, hash);
        }
        assert_eq!(cache.entries.len(), MAX_META_ENTRIES);
        assert!(!cache.has_pending_in_window());
        let generation = cache.generation();
        for hash in &hashes {
            cache.request(&store, hash);
        }
        assert_eq!(cache.generation(), generation);
        cache.set_active_window([hashes[0].clone()]);
        cache.request(&store, &hashes[0]);
        assert!(matches!(
            cache.render_state(&hashes[0]),
            ImageRender::Failed(_)
        ));
    }

    #[test]
    fn decode_blob_premultiplies_semitransparent_and_transparent_pixels() {
        let mut img = ImageBuffer::from_pixel(2, 1, Rgba([200u8, 100, 50, 128]));
        img.put_pixel(1, 0, Rgba([255u8, 80, 40, 0]));
        let mut buf = Cursor::new(Vec::new());
        img.write_to(&mut buf, ImageFormat::Png).unwrap();
        let png = buf.into_inner();

        let store = Store::open_memory().unwrap();
        let meta = store.put_blob(&png, "image/png", Some((2, 1))).unwrap();
        let payload = store.load_blob_payload(&meta.hash).unwrap();
        let decoded = decode_blob(payload).unwrap();
        assert_eq!(&decoded.rgba[0..4], &[100, 50, 25, 128]);
        assert_eq!(&decoded.rgba[4..8], &[0, 0, 0, 0]);
    }
}
