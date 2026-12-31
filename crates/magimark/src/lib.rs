//! **magimark** — A Christmas gift of inscribed knowledge.
//!
//! Zero-dependency (`std`-only), `#![forbid(unsafe_code)]`, linear-time
//! Markdown parser, lexical syntax highlighter, LaTeX math analyzer, and
//! source-authoritative projection engine.
//!
//! `magimark` serves both **live reveal-on-focus editors** and **streaming
//! read-only renderers** (chat timelines, desktop UIs, CLIs, and docs viewers)
//! through a single source-authoritative algebra:
//!
//! - [`block`] — block taxonomy ([`BlockKind`]), structural derivation
//!   ([`shape`]), GFM pipe tables ([`parse_table`]), and verbatim multi-line
//!   block grouping ([`split_blocks`]).
//! - [`document`] — read-only document block parser ([`parse_document`]) that
//!   merges consecutive prose/blockquote lines, preserves source column
//!   indentation, and tolerates unclosed streaming fences.
//! - [`span`] — single-pass $O(N)$ nested inline Markdown scanner ([`scan`],
//!   [`scan_detailed`]).
//! - [`syntax`] — zero-dependency $O(N)$ lexical syntax highlighter for code
//!   and LaTeX blocks ([`highlight`]).
//! - [`math`] — inline LaTeX Unicode substitutions ([`inline_substitutions`])
//!   and 2D display-math box trees ([`parse_display_math`]).
//! - [`projection`] — source-authoritative display projection ([`Projection`])
//!   supporting pure read-only preview (`Projection::preview`), live
//!   reveal-on-focus (`Projection::project`), and nested style run sweeping
//!   ([`Projection::styled_runs`]).
//! - [`mod@line`] — UAX #14 explicit line-break helpers ([`has_line_break`],
//!   [`logical_lines`]).

#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod block;
pub mod document;
pub mod line;
pub mod math;
pub mod projection;
pub mod span;
pub mod syntax;

pub use block::{
    BlockGroup, BlockKind, BlockShape, TableAlign, TableRow, TableShape, band_text, parse_table,
    shape, split_blocks,
};
pub use document::{DocumentBlock, ListMarker, parse_document};
pub use line::{has_line_break, logical_lines};
pub use math::{MathNode, MathSub, inline_substitutions, parse_display_math};
pub use projection::{
    Chrome, DisplaySpan, Elision, Head, Projection, Replacement, Slot, SourceRange, StyledRun,
    head_touched,
};
pub use span::{ScanResult, Span, SpanKind, scan, scan_detailed};
pub use syntax::{SyntaxToken, TokenKind, highlight};
