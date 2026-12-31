//! Source positions and ordered, per-block selection coverage.
use crate::model::{Block, BlockId, Doc};
use crate::text_boundary::floor_boundary;

/// A position inside a document: a block id plus a UTF-8 byte offset within
/// that block's `text`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Position {
    pub block: BlockId,
    pub offset: usize,
}

impl Position {
    #[inline]
    pub const fn new(block: BlockId, offset: usize) -> Self {
        Self { block, offset }
    }
}

/// An anchor–focus selection. When `anchor == focus`, the selection is a
/// collapsed caret.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Selection {
    pub anchor: Position,
    pub focus: Position,
}

impl Selection {
    #[inline]
    pub const fn caret(pos: Position) -> Self {
        Self {
            anchor: pos,
            focus: pos,
        }
    }

    #[inline]
    pub fn is_caret(&self) -> bool {
        self.anchor == self.focus
    }

    /// Resolve the two endpoints once. Painting and copy must agree even
    /// when a selection contains only the separator between two blocks.
    pub fn fragments(self, doc: &Doc) -> impl Fn(usize, &Block) -> Option<SelectionFragment> {
        let bounds = self.bounds(doc);
        move |index, block| bounds?.fragment(index, block)
    }

    /// Clip to the bytes inside each block, ignoring the separator.
    pub fn coverage(self, doc: &Doc) -> impl Fn(usize, &Block) -> Option<Selection> {
        let fragments = self.fragments(doc);
        move |i, b| fragments(i, b).map(|f| f.selection)
    }

    /// Block-local focus byte range (`lo..hi`, or `pos..pos` for a caret) when
    /// this selection touches `block`, ready for [`magimark::Projection`].
    pub fn local_range(self, block: BlockId) -> Option<std::ops::Range<usize>> {
        if self.anchor.block == block && self.focus.block == block {
            let lo = self.anchor.offset.min(self.focus.offset);
            let hi = self.anchor.offset.max(self.focus.offset);
            return Some(lo..hi);
        }
        if self.focus.block == block {
            return Some(self.focus.offset..self.focus.offset);
        }
        if self.anchor.block == block {
            return Some(self.anchor.offset..self.anchor.offset);
        }
        None
    }

    pub(crate) fn bounds(self, doc: &Doc) -> Option<SelectionBounds> {
        let a = doc.index_of(self.anchor.block)?;
        let b = if self.is_single_block() {
            a
        } else {
            doc.index_of(self.focus.block)?
        };
        let (first, start, last, end) = if (a, self.anchor.offset) <= (b, self.focus.offset) {
            (a, self.anchor, b, self.focus)
        } else {
            (b, self.focus, a, self.anchor)
        };
        // A detached range can outlive a direct mutation. Even a valid
        // scalar boundary can now lie inside a larger grapheme.
        if floor_boundary(&doc.blocks[first].text, start.offset) != start.offset
            || (start != end && floor_boundary(&doc.blocks[last].text, end.offset) != end.offset)
        {
            return None;
        }
        Some(SelectionBounds {
            first,
            last,
            start,
            end,
        })
    }

    fn is_single_block(self) -> bool {
        self.anchor.block == self.focus.block
    }

    /// Return the two endpoints in document order.
    pub fn ordered(&self, doc: &Doc) -> (Position, Position) {
        if self.is_single_block() {
            return if self.anchor.offset <= self.focus.offset {
                (self.anchor, self.focus)
            } else {
                (self.focus, self.anchor)
            };
        }
        self.bounds(doc)
            .map_or((self.anchor, self.focus), |range| (range.start, range.end))
    }
}

/// A block-local range may be empty while its following boundary is selected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelectionFragment {
    pub selection: Selection,
    pub includes_boundary: bool,
}

/// Ordered endpoints and their indices for a single document revision.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SelectionBounds {
    pub first: usize,
    pub last: usize,
    pub start: Position,
    pub end: Position,
}

impl SelectionBounds {
    fn fragment(self, index: usize, block: &Block) -> Option<SelectionFragment> {
        if !(self.first..=self.last).contains(&index) {
            return None;
        }
        let lo = if index == self.first {
            self.start.offset
        } else {
            0
        };
        let hi = if index == self.last {
            self.end.offset
        } else {
            block.text.len()
        };
        Some(SelectionFragment {
            selection: Selection {
                anchor: Position::new(block.id, lo),
                focus: Position::new(block.id, hi),
            },
            includes_boundary: index < self.last,
        })
    }

    /// Visit only the selected blocks. Empty fragments contribute separators.
    pub fn source(self, doc: &Doc) -> impl Iterator<Item = &str> {
        (self.first..=self.last).map(move |i| {
            let block = &doc.blocks[i];
            let range = self
                .fragment(i, block)
                .expect("index within selection")
                .selection;
            &block.text[range.anchor.offset..range.focus.offset]
        })
    }
}
