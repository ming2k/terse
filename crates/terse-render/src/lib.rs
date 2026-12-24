//! Terse rendering layer over `optics-gfx` / `optics-text`.
//!
//! It deliberately knows nothing about the document model or the UI toolkit —
//! only about geometry, colour and text → display-list recording.
//!
//! What lives here:
//! - [`Rgba`] — straight-alpha colour with premultiplied conversion to `optics-gfx`.
//! - [`Theme`] — the multi-tier palette tokens (light/dark) and semantic status tints.
//! - [`TextEngine`] — a shaping + recording context wrapping `optics_text::Text`.
//! - [`layout`] — text layout and CJK-aware line wrapping.

pub mod canvas;
pub mod color;
pub mod layout;
pub mod text;
pub mod theme;

pub use canvas::draw_image_rrect;
pub use color::Rgba;
pub use layout::WrappedLine;
pub use text::TextEngine;
pub use theme::Theme;
