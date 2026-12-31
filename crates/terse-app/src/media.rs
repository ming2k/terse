//! Media ingestion, format/dimension sniffing, clipboard image capture, and
//! portable Markdown export.
//!
//! Archive picked or pasted images and their metadata directly in SQLite.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::time::{Duration, Instant};

use terse_editor::Doc;
use terse_store::blobs::blob_ref_ranges;
use terse_store::{BlobMeta, Store};

/// Safety cap for a single ingested image (50 MiB).
const MAX_IMAGE_BYTES: usize = 50 * 1024 * 1024;

/// Image metadata sniffed directly from raw header bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SniffedImage {
    pub mime: &'static str,
    pub dims: Option<(u32, u32)>,
}

/// Inspect raw bytes to identify a supported image format and, when available
/// in the header, its pixel dimensions `(width, height)`.
fn sniff_image(bytes: &[u8]) -> Option<SniffedImage> {
    if let Some(dims) = sniff_png(bytes) {
        return Some(SniffedImage {
            mime: "image/png",
            dims,
        });
    }
    if bytes.len() >= 3 && bytes[0] == 0xff && bytes[1] == 0xd8 && bytes[2] == 0xff {
        return Some(SniffedImage {
            mime: "image/jpeg",
            dims: sniff_jpeg_dims(bytes),
        });
    }
    if bytes.len() >= 10 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        let w = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
        let h = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
        return Some(SniffedImage {
            mime: "image/gif",
            dims: (w > 0 && h > 0).then_some((w, h)),
        });
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(SniffedImage {
            mime: "image/webp",
            dims: sniff_webp_dims(bytes),
        });
    }
    if bytes.len() >= 26 && &bytes[0..2] == b"BM" {
        let w = i32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]);
        let h = i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]);
        let dims = (w > 0 && h != 0).then_some((w as u32, h.unsigned_abs()));
        return Some(SniffedImage {
            mime: "image/bmp",
            dims,
        });
    }
    if is_svg(bytes) {
        return Some(SniffedImage {
            mime: "image/svg+xml",
            dims: None,
        });
    }
    None
}

/// Map a MIME type back to a file extension for portable export.
fn ext_for_mime(mime: &str) -> &'static str {
    match mime.trim().to_ascii_lowercase().as_str() {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/bmp" => "bmp",
        "image/svg+xml" => "svg",
        "application/pdf" => "pdf",
        _ => "bin",
    }
}

/// Archive raw image bytes into `store` and return `(BlobMeta, markdown_snippet)`.
pub fn ingest_image_bytes(
    store: &Store,
    bytes: &[u8],
    alt: &str,
) -> Result<(BlobMeta, String), String> {
    if bytes.is_empty() {
        return Err("image is empty".into());
    }
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(format!(
            "image exceeds {} MiB limit",
            MAX_IMAGE_BYTES / (1024 * 1024)
        ));
    }
    let sniffed =
        sniff_image(bytes).ok_or_else(|| "unsupported or unrecognised image format".to_string())?;
    let meta = store
        .put_blob(bytes, sniffed.mime, sniffed.dims)
        .map_err(|e| format!("could not persist image: {e}"))?;
    let clean_alt = sanitize_alt(alt);
    let md = format!("![{clean_alt}]({})", meta.hash.uri());
    Ok((meta, md))
}

/// Read an image file from disk, archive it into `store`, and return
/// `(BlobMeta, markdown_snippet)`.
pub fn ingest_image_file(store: &Store, path: &Path) -> Result<(BlobMeta, String), String> {
    let meta = fs::metadata(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("not a regular file: {}", path.display()));
    }
    if meta.len() > MAX_IMAGE_BYTES as u64 {
        return Err(format!(
            "image exceeds {} MiB limit",
            MAX_IMAGE_BYTES / (1024 * 1024)
        ));
    }
    // The file may grow between metadata and read. Cap the read itself.
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|f| f.take(MAX_IMAGE_BYTES as u64 + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let alt = path.file_stem().and_then(|s| s.to_str()).unwrap_or("image");
    ingest_image_bytes(store, &bytes, alt)
}

/// If `pasted` is a single-line local image path or `file://` URI pointing to
/// an existing image file, ingest it into `store` and return `Some(Result)`.
/// Otherwise returns `None` so callers fall back to ordinary text paste.
pub fn try_ingest_pasted_image_path(
    store: &Store,
    pasted: &str,
) -> Option<Result<(BlobMeta, String), String>> {
    let trimmed = pasted.trim();
    if trimmed.is_empty() || terse_editor::text_boundary::has_line_break(pasted) {
        return None;
    }
    let path: PathBuf = if let Some(local) = portico_window::file_uri_to_path(trimmed) {
        PathBuf::from(local)
    } else if trimmed.starts_with('/') || trimmed.starts_with("./") || trimmed.starts_with("../") {
        PathBuf::from(trimmed)
    } else {
        return None;
    };

    if !has_image_extension(&path) || !path.is_file() {
        return None;
    }
    Some(ingest_image_file(store, &path))
}

/// Attempt to read an image payload directly from the OS clipboard.
///
/// `portico-ui`'s clipboard interface currently exposes UTF-8 text only, so
/// binary image pastes probe the platform clipboard tool when available.
/// Returns `None` cleanly when no image is on the clipboard or the helper is
/// absent.
pub fn read_clipboard_image() -> Option<Vec<u8>> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let deadline = Instant::now() + Duration::from_secs(1);
    #[cfg(target_os = "linux")]
    const TYPES_LIMIT: usize = 64 * 1024;
    #[cfg(target_os = "linux")]
    {
        // Probe offered MIME types in ONE fast call before fetching bytes so
        // ordinary text pastes (99% of Ctrl+V) never spawn 3 failing processes.
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            if let Some(types) = run_capture("wl-paste", &["--list-types"], TYPES_LIMIT, deadline) {
                if let Some(mime) = pick_preferred_image_mime(&types) {
                    if let Some(bytes) = run_capture(
                        "wl-paste",
                        &["--no-newline", "--type", mime],
                        MAX_IMAGE_BYTES,
                        deadline,
                    ) {
                        if sniff_image(&bytes).is_some() {
                            return Some(bytes);
                        }
                    }
                }
            }
        }
        if std::env::var_os("DISPLAY").is_some() {
            if let Some(targets) = run_capture(
                "xclip",
                &["-selection", "clipboard", "-t", "TARGETS", "-o"],
                TYPES_LIMIT,
                deadline,
            ) {
                if let Some(mime) = pick_preferred_image_mime(&targets) {
                    if let Some(bytes) = run_capture(
                        "xclip",
                        &["-selection", "clipboard", "-t", mime, "-o"],
                        MAX_IMAGE_BYTES,
                        deadline,
                    ) {
                        if sniff_image(&bytes).is_some() {
                            return Some(bytes);
                        }
                    }
                }
            }
        }
        None
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(bytes) = run_capture("pngpaste", &["-"], MAX_IMAGE_BYTES, deadline) {
            if sniff_image(&bytes).is_some() {
                return Some(bytes);
            }
        }
        None
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        None
    }
}

/// Export `doc` to `dest_md` as portable Markdown.
///
/// When `doc` references managed `blob://<hash>` assets that exist in `store`,
/// each asset is written atomically into `<dest_dir>/<stem>_assets/<hash>.<ext>`
/// and its URI in the exported Markdown is rewritten to the relative path.
/// Returns the number of exported asset files. The Markdown file is only
/// published after all referenced media have been verified and written.
pub fn export_markdown_with_assets(
    store: &Store,
    doc: &Doc,
    dest_md: &Path,
) -> Result<usize, String> {
    // Do this before creating an assets directory or writing the first image.
    store
        .check_export_destination(dest_md)
        .map_err(|e| e.to_string())?;
    let source = doc.body_text();
    let mut md = String::with_capacity(source.len());
    let mut next = 0;
    let mut paths = std::collections::BTreeMap::<_, String>::new();
    let parent = dest_md
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let raw_stem = dest_md
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("note");
    // Keep the asset directory name CommonMark-URL-safe (no whitespace or
    // parentheses that would break `![alt](dir/file.png)`).
    let safe_stem = sanitize_asset_dir_stem(raw_stem);
    let assets_dir_name = format!("{safe_stem}_assets");
    let assets_dir = parent.join(&assets_dir_name);
    for (range, hash) in blob_ref_ranges(&source) {
        md.push_str(&source[next..range.start]);
        next = range.end;
        if let Some(path) = paths.get(&hash) {
            md.push_str(path);
            continue;
        }
        let meta = store
            .blob_meta(&hash)
            .map_err(|e| format!("could not read blob metadata: {e}"))?
            .ok_or_else(|| format!("missing attachment {hash}"))?;
        let bytes = store
            .read_blob(&hash)
            .map_err(|e| format!("could not read blob {}: {e}", hash.as_str()))?;
        if paths.is_empty() {
            store
                .ensure_export_directory(&assets_dir)
                .map_err(|e| format!("could not create {}: {e}", assets_dir.display()))?;
        }
        let filename = format!("{}.{}", hash.as_str(), ext_for_mime(&meta.mime));
        let asset_path = assets_dir.join(&filename);
        store
            .write_export(&asset_path, &bytes)
            .map_err(|e| format!("could not write {}: {e}", asset_path.display()))?;

        let rel_uri = format!("{assets_dir_name}/{filename}");
        md.push_str(&rel_uri);
        paths.insert(hash, rel_uri);
    }
    md.push_str(&source[next..]);

    store
        .write_export(dest_md, md.as_bytes())
        .map_err(|e| format!("export failed: {e}"))?;
    Ok(paths.len())
}

fn sanitize_asset_dir_stem(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_whitespace()
                || c.is_control()
                || matches!(
                    c,
                    '(' | ')' | '[' | ']' | '<' | '>' | '#' | '?' | '%' | '\\' | '&' | ':'
                )
            {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('_');
    if trimmed.is_empty() {
        "note".to_string()
    } else {
        trimmed.to_string()
    }
}

#[cfg(target_os = "linux")]
fn pick_preferred_image_mime(raw_types: &[u8]) -> Option<&'static str> {
    let Ok(list) = std::str::from_utf8(raw_types) else {
        return None;
    };
    let offered: Vec<&str> = list.lines().map(str::trim).collect();
    [
        "image/png",
        "image/webp",
        "image/jpeg",
        "image/gif",
        "image/bmp",
    ]
    .into_iter()
    .find(|preferred| offered.iter().any(|o| o.eq_ignore_ascii_case(preferred)))
}

fn sanitize_alt(raw: &str) -> String {
    raw.chars()
        .map(|c| match c {
            '[' | ']' | '\n' | '\r' => ' ',
            _ => c,
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn has_image_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg"
            )
        })
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn run_capture(program: &str, args: &[&str], limit: usize, deadline: Instant) -> Option<Vec<u8>> {
    use std::os::{fd::OwnedFd, unix::net::UnixStream};
    use std::process::{Command, Stdio};

    // A socket lets us enforce the deadline even if a helper never closes
    // stdout. All probes for this request share the same time budget.
    deadline.checked_duration_since(Instant::now())?;
    let (mut reader, writer) = UnixStream::pair().ok()?;
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(OwnedFd::from(writer)))
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let result = (|| {
        let mut bytes = Vec::new();
        let mut buf = [0; 16384];
        loop {
            let remaining = deadline.checked_duration_since(Instant::now())?;
            reader.set_read_timeout(Some(remaining)).ok()?;
            let n = reader.read(&mut buf).ok()?;
            if n == 0 {
                break;
            }
            if n > limit - bytes.len() {
                return None;
            }
            bytes.extend_from_slice(&buf[..n]);
        }
        // EOF can precede process exit.
        loop {
            if let Some(status) = child.try_wait().ok()? {
                return (status.success() && !bytes.is_empty()).then_some(bytes);
            }
            let remaining = deadline.checked_duration_since(Instant::now())?;
            std::thread::sleep(remaining.min(Duration::from_millis(2)));
        }
    })();
    if result.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

// ---------------------------------------------------------------------------
// Minimal header parsers (PNG, JPEG, WebP, SVG)
// ---------------------------------------------------------------------------

fn sniff_png(bytes: &[u8]) -> Option<Option<(u32, u32)>> {
    const SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if bytes.len() < 8 || &bytes[0..8] != SIG {
        return None;
    }
    let dims = if bytes.len() >= 24 && &bytes[12..16] == b"IHDR" {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        (w > 0 && h > 0).then_some((w, h))
    } else {
        None
    };
    Some(dims)
}

fn sniff_jpeg_dims(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2usize;
    while i + 4 < bytes.len() {
        if bytes[i] != 0xff {
            return None;
        }
        while i < bytes.len() && bytes[i] == 0xff {
            i += 1;
        }
        if i >= bytes.len() {
            return None;
        }
        let marker = bytes[i];
        i += 1;
        // Standalone markers with no length field.
        if marker == 0x01 || (0xd0..=0xd9).contains(&marker) {
            continue;
        }
        if i + 2 > bytes.len() {
            return None;
        }
        let seg_len = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize;
        if seg_len < 2 || i + seg_len > bytes.len() {
            return None;
        }
        // SOF0..SOF3, SOF5..SOF7, SOF9..SOF11, SOF13..SOF15
        let is_sof = matches!(
            marker,
            0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf
        );
        if is_sof && seg_len >= 7 {
            let h = u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]) as u32;
            let w = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
            return (w > 0 && h > 0).then_some((w, h));
        }
        i += seg_len;
    }
    None
}

fn sniff_webp_dims(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 30 {
        return None;
    }
    match &bytes[12..16] {
        b"VP8X" if bytes.len() >= 30 => {
            let w = 1 + (bytes[24] as u32 | ((bytes[25] as u32) << 8) | ((bytes[26] as u32) << 16));
            let h = 1 + (bytes[27] as u32 | ((bytes[28] as u32) << 8) | ((bytes[29] as u32) << 16));
            Some((w, h))
        }
        b"VP8 " if bytes.len() >= 30 && &bytes[23..26] == b"\x9d\x01\x2a" => {
            let w = (u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3fff) as u32;
            let h = (u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3fff) as u32;
            (w > 0 && h > 0).then_some((w, h))
        }
        b"VP8L" if bytes.len() >= 25 && bytes[20] == 0x2f => {
            let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
            let w = (bits & 0x3fff) + 1;
            let h = ((bits >> 14) & 0x3fff) + 1;
            Some((w, h))
        }
        _ => None,
    }
}

fn is_svg(bytes: &[u8]) -> bool {
    let prefix_len = bytes.len().min(512);
    // A fixed byte window can end partway through a UTF-8 scalar.
    let head = match std::str::from_utf8(&bytes[..prefix_len]) {
        Ok(head) => head,
        Err(e) if e.error_len().is_none() && bytes.len() > prefix_len => {
            std::str::from_utf8(&bytes[..e.valid_up_to()]).unwrap_or_default()
        }
        Err(_) => return false,
    };
    let trimmed = head.trim_start_matches('\u{feff}').trim_start();
    trimmed.starts_with("<svg") || (trimmed.starts_with("<?xml") && trimmed.contains("<svg"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use terse_editor::DocId;

    fn minimal_png(w: u32, h: u32) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        out.extend_from_slice(&13u32.to_be_bytes());
        out.extend_from_slice(b"IHDR");
        out.extend_from_slice(&w.to_be_bytes());
        out.extend_from_slice(&h.to_be_bytes());
        out.extend_from_slice(&[8, 6, 0, 0, 0]);
        out.extend_from_slice(&0u32.to_be_bytes()); // dummy CRC
        out
    }

    fn minimal_gif(w: u16, h: u16) -> Vec<u8> {
        let mut out = Vec::from(&b"GIF89a"[..]);
        out.extend_from_slice(&w.to_le_bytes());
        out.extend_from_slice(&h.to_le_bytes());
        out.extend_from_slice(&[0, 0, 0]);
        out
    }

    #[test]
    fn sniff_recognises_png_gif_and_svg_dimensions() {
        let png = minimal_png(1280, 720);
        assert_eq!(
            sniff_image(&png),
            Some(SniffedImage {
                mime: "image/png",
                dims: Some((1280, 720)),
            })
        );

        let gif = minimal_gif(320, 240);
        assert_eq!(
            sniff_image(&gif),
            Some(SniffedImage {
                mime: "image/gif",
                dims: Some((320, 240)),
            })
        );

        assert_eq!(
            sniff_image(b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>"),
            Some(SniffedImage {
                mime: "image/svg+xml",
                dims: None,
            })
        );

        assert_eq!(sniff_image(b"plain text is not an image"), None);
    }

    #[test]
    fn svg_header_scan_can_end_inside_a_multibyte_character() {
        let svg = format!("<svg>{}甲</svg>", " ".repeat(506));
        assert_eq!(sniff_image(svg.as_bytes()).unwrap().mime, "image/svg+xml");
    }

    #[test]
    fn exported_asset_names_are_literal_relative_urls() {
        assert_eq!(
            sanitize_asset_dir_stem("file:甲%20x&amp;z"),
            "file_甲_20x_amp;z"
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn helper_output_and_runtime_are_bounded() {
        let deadline = || Instant::now() + Duration::from_secs(2);
        assert_eq!(
            run_capture("printf", &["abc"], 3, deadline()).as_deref(),
            Some(b"abc".as_slice())
        );
        assert!(run_capture("printf", &["abcd"], 3, deadline()).is_none());
        let start = Instant::now();
        assert!(run_capture("sleep", &["5"], 3, start + Duration::from_millis(40)).is_none());
        assert!(start.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn ingest_file_and_portable_export_round_trip() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let store = Store::open(&dir.join("workspace.sqlite")).unwrap();

        let src_img = dir.join("arch [v1].png");
        let png_bytes = minimal_png(800, 600);
        fs::write(&src_img, &png_bytes).unwrap();

        let (meta, snippet) = ingest_image_file(&store, &src_img).unwrap();
        assert_eq!(meta.mime, "image/png");
        assert_eq!(meta.width, Some(800));
        assert_eq!(meta.height, Some(600));
        assert_eq!(snippet, format!("![arch v1]({})", meta.hash.uri()));

        // Pasting the local image path also ingests and deduplicates cleanly.
        let pasted_res = try_ingest_pasted_image_path(&store, src_img.to_str().unwrap())
            .expect("local image path should be detected")
            .unwrap();
        assert_eq!(pasted_res.0.hash, meta.hash);
        for wrapped in [
            format!("{}\n", src_img.display()),
            format!("{}\u{2028}", src_img.display()),
            format!("\r\n{}", src_img.display()),
        ] {
            assert!(try_ingest_pasted_image_path(&store, &wrapped).is_none());
        }

        // Save into a document and export as portable Markdown.
        let doc_id = store.create_document().unwrap();
        let mut doc = store.load_document(doc_id).unwrap().unwrap();
        doc.blocks[0].text = format!("Diagram: {snippet}");
        doc.revision += 1;
        store.save_document(&doc).unwrap();

        let export_path = dir.join("My Exported (Note).md");
        let count = export_markdown_with_assets(&store, &doc, &export_path).unwrap();
        assert_eq!(count, 1);

        let exported_md = fs::read_to_string(&export_path).unwrap();
        let expected_rel = format!("My_Exported__Note_assets/{}.png", meta.hash.as_str());
        assert!(exported_md.contains(&expected_rel), "md was: {exported_md}");
        assert!(!exported_md.contains("blob://"));
        assert!(!exported_md.contains("<!-- id:"));
        assert!(!expected_rel.chars().any(char::is_whitespace));
        assert_eq!(fs::read(dir.join(&expected_rel)).unwrap(), png_bytes);

        // Rewrite repeated links exactly once each, preserving near misses.
        let literal = format!("my{} {}f", meta.hash.uri(), meta.hash.uri());
        doc.blocks[0].text = format!("{snippet} {snippet} {literal}");
        assert_eq!(
            export_markdown_with_assets(&store, &doc, &export_path).unwrap(),
            1
        );
        let exported_md = fs::read_to_string(&export_path).unwrap();
        assert_eq!(exported_md.matches(&expected_rel).count(), 2);
        assert!(exported_md.contains(&literal));

        // A dangling attachment must not replace a prior, successful export.
        let missing = terse_store::BlobHash::of_bytes(b"not ingested");
        doc.blocks[0].text = format!("![missing]({})", missing.uri());
        let err = export_markdown_with_assets(&store, &doc, &export_path).unwrap_err();
        assert!(err.contains(missing.as_str()));
        assert_eq!(fs::read_to_string(&export_path).unwrap(), exported_md);

        doc.blocks[0].text = snippet;
        let db = dir.join("workspace.sqlite");
        assert!(export_markdown_with_assets(&store, &doc, &db).is_err());
        assert!(!dir.join("workspace_assets").exists());
        assert!(Store::verify_file(&db).unwrap().is_clean());
    }

    #[test]
    fn portable_export_respects_reserved_or_redirected_asset_directories() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let store = Store::open_memory().unwrap();
        let mut doc = Doc::empty(DocId(1));
        doc.blocks[0].text = ingest_image_bytes(&store, &minimal_png(4, 3), "test")
            .unwrap()
            .1;
        let target = dir.join("note.md");
        let assets = dir.join("note_assets");
        fs::write(&target, b"prior export").unwrap();
        for suffix in [".terse-lock", "-wal"] {
            let sidecar = dir.join(format!("note_assets{suffix}"));
            fs::write(&sidecar, b"keep").unwrap();
            assert!(export_markdown_with_assets(&store, &doc, &target).is_err());
            assert!(!assets.exists());
            fs::create_dir(&assets).unwrap();
            assert!(export_markdown_with_assets(&store, &doc, &target).is_err());
            assert_eq!(fs::read(&sidecar).unwrap(), b"keep");
            fs::remove_dir(&assets).unwrap();
            fs::remove_file(&sidecar).unwrap();
        }
        #[cfg(unix)]
        {
            let redirected = tempfile::tempdir().unwrap();
            std::os::unix::fs::symlink(redirected.path(), &assets).unwrap();
            assert!(export_markdown_with_assets(&store, &doc, &target).is_err());
            assert_eq!(fs::read_dir(redirected.path()).unwrap().count(), 0);
        }
        assert_eq!(fs::read(&target).unwrap(), b"prior export");
    }

    #[test]
    fn non_image_text_paste_is_ignored_by_path_detector() {
        let store = Store::open_memory().unwrap();
        assert!(try_ingest_pasted_image_path(&store, "hello world").is_none());
        assert!(try_ingest_pasted_image_path(&store, "/nonexistent/file.png").is_none());
        assert!(try_ingest_pasted_image_path(&store, "line1\nline2").is_none());
    }
}
