//! URI-agnostic inline image resolution for Markdown layout and painting.
//!
//! Host applications implement [`ImageResolver`] to back Markdown `![alt](uri)`
//! previews with whatever storage or network cache they use (SQLite blobs,
//! local files, HTTP cache, in-memory textures). Text-only consumers pass
//! [`NoImages`].

use optics_gfx::Image;

/// Paint-time availability of a resolved inline image.
#[derive(Clone, Copy)]
pub enum ImageState<'a> {
    /// Image bytes are still decoding or uploading.
    Loading,
    /// GPU texture is ready to paint.
    Ready(&'a Image),
    /// Decoding or lookup failed; the string is shown inside the fallback frame.
    Failed(&'a str),
}

/// Bridge between Markdown image URIs and a host's dimension metadata / GPU
/// texture cache.
pub trait ImageResolver {
    /// Whether `uri` is handled as a rendered image preview box.
    ///
    /// When `true`, unfocused `![alt](uri)` atoms conceal their Markdown syntax
    /// and reserve an inline image box; when `false`, the atom falls back to
    /// styled inline alt text.
    fn handles_uri(&self, _uri: &str) -> bool {
        true
    }

    /// Natural pixel dimensions `(width, height)` of `uri`, if already known.
    /// Returning `None` reserves a default placeholder box until metadata lands.
    fn dimensions(&self, uri: &str) -> Option<(u32, u32)>;

    /// Current GPU texture or placeholder state for painting `uri`.
    fn render_state(&mut self, uri: &str) -> ImageState<'_>;
}

/// Default no-op resolver for text-only Markdown rendering.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoImages;

impl ImageResolver for NoImages {
    fn handles_uri(&self, _uri: &str) -> bool {
        false
    }

    fn dimensions(&self, _uri: &str) -> Option<(u32, u32)> {
        None
    }

    fn render_state(&mut self, _uri: &str) -> ImageState<'_> {
        ImageState::Loading
    }
}

/// One visible inline image preview slot recorded in viewport-local coordinates
/// during painting, useful for tests and overlay positioning.
#[derive(Debug, Clone, PartialEq)]
pub struct VisibleImage {
    pub uri: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}
