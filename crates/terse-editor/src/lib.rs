//! Terse headless editor engine (ADR-0016, ADR-0021).
//!
//! A document is an ordered list of [`Block`]s, each with a stable `BlockId`
//! and its **source text**. Inline formatting lives *in the text*: delimiters
//! are ordinary characters the user can see, move through and delete, and
//! styled rendering is a pure projection over them ([`projection`]).
//!
//! The text-offset convention inside a block is **UTF-8 byte offsets** (plan
//! §21 Q3). Every caret/navigation primitive exposed to the UI moves on
//! grapheme boundaries — see [`crate::editor`].

pub mod block;
pub mod editor;
pub mod history;
pub mod markdown;
pub mod model;
pub mod projection;
pub mod span;
pub mod tx;

pub use editor::{Editor, Selection};
pub use history::History;
pub use model::{Block, BlockKind, Doc, DocId, TITLE_MAX_CHARS, title_from_source};
pub use projection::Projection;
pub use span::{Span, SpanKind, scan};
pub use tx::{Command, EditError, Transaction};

/// Re-export the core `BlockId`.
pub use model::{BlockId as Id, BlockId};

/// Monotonic revision counter. Bumped on every committed transaction so caches
/// keyed on `block_revision` (plan §10.9) can detect staleness, and so async
/// background tasks can refuse to clobber a newer revision (plan §11.2).
pub type Revision = u64;
