//! Terse headless editor engine.
//!
//! A document is an ordered list of [`Block`]s, each with a stable `BlockId`
//! and its **source text**. Markdown grammar, syntax highlighting, LaTeX math,
//! and source-authoritative display projection live in [`magimark`].
//!
//! The text-offset convention inside a block is **UTF-8 byte offsets**. Every
//! caret/navigation primitive exposed to the UI moves on grapheme boundaries —
//! see [`crate::editor`].

pub mod clipboard;
pub mod editor;
pub mod history;
pub mod markdown;
pub mod model;
pub mod selection;
pub mod text_boundary;
pub mod tx;

pub use editor::Editor;
pub use history::History;
pub use magimark::{BlockShape, Projection, Span, SpanKind, scan};
pub use model::{
    Block, BlockId, BlockKind, Doc, DocId, TITLE_MAX_CHARS, should_draw_document_hint,
    title_from_source,
};
pub use selection::{Position, Selection, SelectionFragment};
pub use tx::{Command, EditError, Transaction};

/// Re-export the core `BlockId`.
pub use model::BlockId as Id;

/// Monotonic revision counter. Bumped on every committed transaction so caches
/// keyed on `revision` can detect staleness, and so async background tasks can
/// refuse to clobber a newer revision.
pub type Revision = u64;
