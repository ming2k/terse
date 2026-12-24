//! Asynchronous off-thread image decoder and bounded GPU texture cache.
//!
//! Respects two core application invariants:
//! - **`[INV-APP-02]` Deterministic Host Lifecycle Envelope**: GPU textures
//!   (`optics_gfx::Image`) are uploaded only while the host `optics_gfx::Device`
//!   is live, and released in `on_stop` via [`ImageCache::clear_gpu`].
//! - **`[INV-APP-06]` Demand-Driven Quiescence**: decoding runs on a bounded
//!   worker pool. Each job owns one encoded SQLite payload. Workers verify
//!   the content hash before decoding and call
//!   `optics_app::Application::request_frame()` only when a decode finishes.

use std::collections::{HashMap, VecDeque};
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
                                optics_app::Application::request_frame();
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
    }

    /// Ensure `hash` is cached or queued on the bounded decode pool.
    pub fn request(&mut self, store: &Store, hash: &BlobHash) {
        if self.entries.contains_key(hash) {
            return;
        }
        self.tick = self.tick.wrapping_add(1);
        let tick = self.tick;
        let meta = match store.blob_meta(hash) {
            Ok(Some(m)) => m,
            Ok(None) => {
                self.entries.insert(
                    hash.clone(),
                    CacheEntry::Failed {
                        reason: "Image not found".into(),
                        last_used: tick,
                    },
                );
                self.evict_failures_if_needed();
                self.generation = self.generation.wrapping_add(1);
                return;
            }
            Err(e) => {
                self.entries.insert(
                    hash.clone(),
                    CacheEntry::Failed {
                        reason: format!("Store error: {e}"),
                        last_used: tick,
                    },
                );
                self.evict_failures_if_needed();
                self.generation = self.generation.wrapping_add(1);
                return;
            }
        };

        if let (Some(w), Some(h)) = (meta.width, meta.height) {
            self.record_dims(hash.clone(), (w, h));
        }

        if meta.mime.eq_ignore_ascii_case("image/svg+xml") {
            self.entries.insert(
                hash.clone(),
                CacheEntry::Failed {
                    reason: "SVG preview not supported yet".into(),
                    last_used: tick,
                },
            );
            self.evict_failures_if_needed();
            self.generation = self.generation.wrapping_add(1);
            return;
        }

        // The application repeats its request pass on each completion. Bound
        // both queued bytes and pending RGBA results by loading only one
        // payload per worker until the UI has consumed the previous results.
        if self.in_flight >= DECODE_WORKERS {
            return;
        }
        let queued = store
            .load_blob_payload(hash)
            .map_err(|e| format!("Image unavailable: {e}"))
            .and_then(|payload| self.pool.enqueue(hash.clone(), payload));
        match queued {
            Ok(()) => {
                self.in_flight += 1;
                self.entries.insert(hash.clone(), CacheEntry::Loading);
            }
            Err(reason) => {
                self.entries.insert(
                    hash.clone(),
                    CacheEntry::Failed {
                        reason,
                        last_used: tick,
                    },
                );
                self.evict_failures_if_needed();
                self.generation = self.generation.wrapping_add(1);
            }
        }
    }

    /// Drain completed background decodes and upload them to `device`.
    /// Returns `true` if any cache entry transitioned state.
    pub fn poll_uploads(&mut self, device: Option<&Device>) -> bool {
        let mut changed = false;
        while let Ok(msg) = self.rx.try_recv() {
            self.in_flight -= 1;
            self.tick = self.tick.wrapping_add(1);
            let tick = self.tick;
            match msg.result {
                Ok(decoded) => {
                    self.record_dims(msg.hash.clone(), (decoded.width, decoded.height));
                    let Some(dev) = device else {
                        // Headless / no GPU device: keep dimensions, drop pixel data.
                        self.entries.remove(&msg.hash);
                        changed = true;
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
                            let bytes = decoded.rgba.len();
                            self.entries.insert(
                                msg.hash,
                                CacheEntry::Ready {
                                    image,
                                    bytes,
                                    last_used: tick,
                                },
                            );
                            self.evict_if_needed();
                            changed = true;
                        }
                        Err(e) => {
                            self.entries.insert(
                                msg.hash,
                                CacheEntry::Failed {
                                    reason: format!("GPU upload failed: {e:?}"),
                                    last_used: tick,
                                },
                            );
                            self.evict_failures_if_needed();
                            changed = true;
                        }
                    }
                }
                Err(why) => {
                    self.entries.insert(
                        msg.hash,
                        CacheEntry::Failed {
                            reason: why,
                            last_used: tick,
                        },
                    );
                    self.evict_failures_if_needed();
                    changed = true;
                }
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
    }

    fn record_dims(&mut self, hash: BlobHash, dims: (u32, u32)) {
        if self.dims.len() >= MAX_META_ENTRIES && !self.dims.contains_key(&hash) {
            self.dims.clear();
        }
        self.dims.insert(hash, dims);
    }

    fn evict_if_needed(&mut self) {
        loop {
            let (count, total_bytes) = self.ready_usage();
            if count <= MAX_CACHED_IMAGES && total_bytes <= MAX_CACHED_BYTES {
                break;
            }
            let oldest = self
                .entries
                .iter()
                .filter_map(|(k, v)| match v {
                    CacheEntry::Ready { last_used, .. } => Some((k.clone(), *last_used)),
                    _ => None,
                })
                .min_by_key(|(_, ts)| *ts)
                .map(|(k, _)| k);
            match oldest {
                Some(key) => {
                    self.entries.remove(&key);
                }
                None => break,
            }
        }
    }

    fn evict_failures_if_needed(&mut self) {
        while self
            .entries
            .values()
            .filter(|v| matches!(v, CacheEntry::Failed { .. }))
            .count()
            > MAX_META_ENTRIES
        {
            let oldest = self
                .entries
                .iter()
                .filter_map(|(k, v)| match v {
                    CacheEntry::Failed { last_used, .. } => Some((k.clone(), *last_used)),
                    _ => None,
                })
                .min_by_key(|(_, ts)| *ts)
                .map(|(k, _)| k);
            match oldest {
                Some(key) => {
                    self.entries.remove(&key);
                }
                None => break,
            }
        }
    }

    fn ready_usage(&self) -> (usize, usize) {
        let mut count = 0usize;
        let mut bytes = 0usize;
        for entry in self.entries.values() {
            if let CacheEntry::Ready { bytes: b, .. } = entry {
                count += 1;
                bytes += *b;
            }
        }
        (count, bytes)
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
    Ok(DecodedImage {
        width,
        height,
        rgba: rgba.into_raw(),
    })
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
}
