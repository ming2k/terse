//! Standalone Optics Markdown layout and GPU rendering engine over
//! `optics-gfx` / `optics-text`.
//!
//! `terse-render` knows nothing about persistence (`terse-store`), editing
//! transactions (`terse-editor`), or application chrome (`portico-ui`). Any
//! Optics application can render Markdown directly via [`MarkdownView`] (read-
//! only, streaming-friendly, interactive link/checkbox/code-copy hit-testing)
//! or compose [`markdown::DocumentLayout`] for live reveal-on-focus editing.
//!
//! What lives here:
//! - [`Rgba`] — straight-alpha sRGB colour with packing to `optics-gfx`.
//! - [`DocumentTheme`] — customizable light/dark palette tokens for prose,
//!   code, syntax highlighting, tables, highlights, selection, and caret.
//! - [`DocumentStyle`] — pure typography and page-measure settings.
//! - [`ImageResolver`] / [`ImageState`] — URI-agnostic image sizing & GPU
//!   texture bridge (defaults to [`NoImages`]).
//! - [`TextEngine`] — shaping + display-list recording over `optics-text`.
//! - [`layout`] — UAX #14 multi-run editable and code line wrapping.
//! - [`markdown`] — unified block, GFM table, 2D LaTeX math, syntax-highlighted
//!   code, and inline Markdown layout + GPU painting ([`DocumentLayout`],
//!   [`MarkdownView`]).

pub mod canvas;
pub mod color;
pub mod image;
pub mod layout;
pub mod markdown;
pub mod style;
pub mod text;
pub mod theme;

pub use canvas::draw_image_rrect;
pub use color::Rgba;
pub use image::{ImageResolver, ImageState, NoImages, VisibleImage};
pub use layout::WrappedLine;
pub use magimark;
pub use markdown::{
    BlockInput, BlockOverlay, BlockSelection, CaretAnchor, CaretTarget, CodeAction, DocumentHit,
    DocumentLayout, LaidBlock, MarkdownView,
};
pub use style::{
    DEFAULT_FONT_SIZE, DEFAULT_PAGE_INSET_Y, DocumentStyle, FontFamily, MIN_FONT_SIZE, Spacing,
};
pub use text::TextEngine;
pub use theme::DocumentTheme;
