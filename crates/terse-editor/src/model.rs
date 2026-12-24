//! The document tree: an ordered list of blocks keyed by stable id.
//!
//! A block is exactly its source: `text` holds the complete
//! Markdown of that line — indentation, marker, content and any closing fence —
//! and the structure ([`crate::block::BlockShape`]) is derived from it. Nothing
//! structural is stored, so what the user sees is what the bytes say.

use std::fmt;

use crate::Revision;
use crate::block::{BlockShape, shape};

/// Maximum number of characters a derived [`Doc::title`] carries.
///
/// A title is a label, not content: it appears in list rows, window titles and
/// export filenames, all of which need a single bounded line. The bound lives
/// here — with the derivation — rather than at each call site, so every
/// consumer truncates identically.
pub const TITLE_MAX_CHARS: usize = 60;

/// Derive a title from one block's source line.
///
/// This is the single place the rule lives. It scans the block, keeps the
/// **content** range (marker and indentation are structure, not words), splits
/// a fenced container's body onto its first meaningful line, collapses
/// whitespace and truncates. A block with no content (a divider, an empty
/// fence) yields `""`.
pub fn title_from_source(text: &str) -> String {
    let shape = shape(text);
    // A fenced container's content spans the whole body; its title is the
    // first non-blank line of that body, not the fence or the info string.
    let content = text.get(shape.content.clone()).unwrap_or("");
    let line = if shape.literal {
        content
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("")
    } else {
        content.trim()
    };
    let cleaned = if shape.literal {
        std::borrow::Cow::Borrowed(line)
    } else {
        strip_image_destinations(line)
    };
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(TITLE_MAX_CHARS).collect()
}

/// Replace inline `![alt](url)` atoms with their `alt` text so a note starting
/// with a pasted image displays its caption (or falls back to empty) rather
/// than a raw `blob://<sha256>` hash in the sidebar.
fn strip_image_destinations(line: &str) -> std::borrow::Cow<'_, str> {
    if !line.contains("![") {
        return std::borrow::Cow::Borrowed(line);
    }
    let spans = crate::span::scan(line);
    if !spans.iter().any(|s| s.kind == crate::span::SpanKind::Image) {
        return std::borrow::Cow::Borrowed(line);
    }
    let mut out = String::with_capacity(line.len());
    let mut cursor = 0usize;
    for s in spans {
        if s.kind == crate::span::SpanKind::Image {
            out.push_str(&line[cursor..s.start]);
            out.push_str(&line[s.inner]);
            cursor = s.end;
        }
    }
    out.push_str(&line[cursor..]);
    std::borrow::Cow::Owned(out)
}

/// Opaque, stable identifier for a document block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BlockId(pub u64);

impl BlockId {
    /// Sentinel used for the synthetic document root.
    pub const ROOT: BlockId = BlockId(0);

    /// First id handed to a real block.
    pub const FIRST: BlockId = BlockId(1);

    #[inline]
    pub fn next(self) -> BlockId {
        BlockId(self.0.wrapping_add(1))
    }
}

impl fmt::Display for BlockId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "b{}", self.0)
    }
}

/// Top-level block kinds supported by the editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum BlockKind {
    Paragraph,
    Heading { level: u8 },
    Quote,
    Bullet,
    Ordered,
    Task { done: bool },
    Code,
    Divider,
    Math,
}

impl BlockKind {
    pub const MAX_HEADING: u8 = 6;

    #[inline]
    pub fn is_text_bearing(self) -> bool {
        !matches!(self, BlockKind::Divider)
    }

    #[inline]
    pub fn is_list_item(self) -> bool {
        matches!(
            self,
            BlockKind::Bullet | BlockKind::Ordered | BlockKind::Task { .. }
        )
    }

    #[inline]
    pub fn is_heading(self) -> bool {
        matches!(self, BlockKind::Heading { .. })
    }

    #[inline]
    pub fn is_literal(self) -> bool {
        matches!(self, BlockKind::Code | BlockKind::Math)
    }
}

/// Workspace-local document id (the `documents.id` primary key).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DocId(pub i64);

/// One block in the document: a stable id and its complete Markdown source.
/// Structure — kind, indentation, marker, fences, language — is
/// derived on demand by [`Block::shape`]; nothing about it is stored, so it can
/// never drift from the bytes the user edits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub id: BlockId,
    pub text: String,
}

impl Block {
    pub fn new(id: BlockId, text: impl Into<String>) -> Self {
        Self {
            id,
            text: text.into(),
        }
    }

    pub fn new_paragraph(id: BlockId) -> Self {
        Self::new(id, String::new())
    }

    /// Replace this block's text.
    pub fn set_text(&mut self, text: String) {
        self.text = text;
    }

    /// The block's derived structure (`[INV-BLOCK-02]`).
    pub fn shape(&self) -> BlockShape {
        shape(&self.text)
    }

    /// The block's derived kind.
    pub fn kind(&self) -> BlockKind {
        self.shape().kind
    }

    /// Does this block accept an inline caret?
    pub fn is_text_bearing(&self) -> bool {
        self.kind().is_text_bearing()
    }

    /// The inline spans of the block's *content*, in **source**
    /// coordinates. Block parsing precedes inline scanning
    /// (`[INV-BLOCK-04]`), so the scan runs over `shape().content` and the
    /// ranges are shifted back — never across the marker — and a fenced
    /// container has no inline spans at all.
    pub fn spans(&self) -> Vec<crate::span::Span> {
        let shape = self.shape();
        if shape.literal {
            return Vec::new();
        }
        crate::span::scan(&self.text[shape.content.clone()])
            .into_iter()
            .map(|s| s.shifted(shape.content.start))
            .collect()
    }

    /// The ranges the renderer treats as *scaffolding*: the block's indentation
    /// and marker. Combine with the delimiters of
    /// [`Self::spans`] for the complete set; both are byte ranges in the
    /// block's own source, so a single mechanism covers both tiers.
    pub fn scaffold_ranges(&self) -> Vec<std::ops::Range<usize>> {
        let shape = self.shape();
        let mut out = Vec::new();
        if !shape.indent_range.is_empty() {
            out.push(shape.indent_range);
        }
        if !shape.marker.is_empty() {
            out.push(shape.marker);
        }
        if let Some(close) = shape.close {
            out.push(close);
        }
        out
    }

    /// Clone with a fresh id but identical content (used by split/duplicate).
    pub fn clone_with_id(&self, id: BlockId) -> Block {
        Block {
            id,
            text: self.text.clone(),
        }
    }
}

/// A structured document: an ordered list of blocks plus a monotonically
/// increasing [`Revision`].
///
/// A `Doc` holds **no derived state**. There is no `title` field: a title is a
/// projection of the source text ([`Doc::title`]), computed on demand exactly
/// like a block's [`crate::Block::kind`] (ADR-0004). Storing a title
/// would create a second source of truth that drifts the moment the first
/// block is edited, deleted or reformatted.
#[derive(Debug, Clone)]
pub struct Doc {
    pub id: DocId,
    pub blocks: Vec<Block>,
    /// In-memory edit sequence for history and render caches.
    pub revision: Revision,
    /// Last acknowledged document version. Editing never advances this value.
    pub base_version: u64,
    /// Opaque binding to the session and document that supplied the source.
    /// A detached import must be adopted explicitly before it can be saved.
    origin: Option<([u8; 16], DocId)>,
    /// Next block id to hand out. Bumped on every allocation.
    next_block_id: BlockId,
}

impl Doc {
    /// An empty document with a single empty paragraph (so the editor always
    /// has somewhere to put a caret).
    pub fn empty(id: DocId) -> Self {
        let mut doc = Self {
            id,
            blocks: Vec::new(),
            revision: 0,
            base_version: 0,
            origin: None,
            next_block_id: BlockId::FIRST,
        };
        doc.alloc();
        doc
    }

    /// Construct from already-id'd blocks (used by the loader). The caller is
    /// responsible for `next_block_id` being strictly greater than every
    /// existing block id.
    pub fn from_parts(
        id: DocId,
        blocks: Vec<Block>,
        revision: Revision,
        next_block_id: BlockId,
    ) -> Self {
        Self {
            id,
            blocks,
            revision,
            base_version: 0,
            origin: None,
            next_block_id,
        }
    }

    /// Attach a snapshot to its originating session. Cloning the document
    /// (including undo history) preserves this binding.
    pub fn from_loaded(
        id: DocId,
        blocks: Vec<Block>,
        version: u64,
        next_block_id: BlockId,
        session_id: [u8; 16],
    ) -> Self {
        let mut doc = Self::from_parts(id, blocks, 0, next_block_id);
        doc.base_version = version;
        doc.origin = Some((session_id, id));
        doc
    }

    pub fn belongs_to(&self, session_id: [u8; 16]) -> bool {
        self.origin == Some((session_id, self.id))
    }

    /// Document numbers can repeat across workspaces and backup copies.
    pub(crate) fn same_origin(&self, other: &Self) -> bool {
        self.id == other.id && self.origin == other.origin
    }

    /// A delayed or repeated acknowledgement cannot rewind the base.
    pub fn mark_persisted(&mut self, version: u64) {
        self.base_version = self.base_version.max(version);
    }

    /// Undo restores content but must never recycle an allocated block id.
    pub(crate) fn retain_block_ids(&mut self, next: BlockId) {
        self.next_block_id = self.next_block_id.max(next);
    }

    /// The document's display title, derived from its source.
    ///
    /// The first heading wins, because a heading is the author's explicit
    /// statement of what the note is about. Otherwise the first block's
    /// **content** — its text with the structural marker and indentation
    /// removed — supplies the title, so a note that opens with `## Plan` is
    /// titled "Plan" rather than "## Plan", and one that opens with `- milk`
    /// is titled "milk" rather than "- milk".
    ///
    /// Whitespace is collapsed and the result truncated to
    /// [`TITLE_MAX_CHARS`]; an empty document (or one whose leading blocks are
    /// content-free, e.g. a divider) yields `""`. Callers render their own
    /// placeholder for that case.
    pub fn title(&self) -> String {
        let heading = self
            .blocks
            .iter()
            .find(|b| b.kind().is_heading())
            .or_else(|| self.blocks.first());
        let Some(block) = heading else {
            return String::new();
        };
        title_from_source(&block.text)
    }

    pub fn next_block_id(&self) -> BlockId {
        self.next_block_id
    }

    /// Allocate the next block id without inserting the block.
    pub fn reserve_id(&mut self) -> BlockId {
        let id = self.next_block_id;
        self.next_block_id = id.next();
        id
    }

    /// Allocate an empty block with a fresh id, appending it to the block
    /// list, and return the new id. Content is source, so an empty
    /// parse means an empty paragraph.
    pub fn alloc(&mut self) -> BlockId {
        let id = self.reserve_id();
        self.blocks.push(Block::new_paragraph(id));
        id
    }

    // ---------------------------------------------------------------------
    // Pure structural queries (no mutation -> easy to test, cache-friendly)
    // ---------------------------------------------------------------------

    /// Number of blocks.
    #[inline]
    pub fn len(&self) -> usize {
        self.blocks.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    /// Index of the block with `id`, or `None`.
    pub fn index_of(&self, id: BlockId) -> Option<usize> {
        self.blocks.iter().position(|b| b.id == id)
    }

    pub fn get(&self, id: BlockId) -> Option<&Block> {
        self.index_of(id).map(|i| &self.blocks[i])
    }

    pub fn get_mut(&mut self, id: BlockId) -> Option<&mut Block> {
        self.index_of(id).map(move |i| &mut self.blocks[i])
    }

    pub fn get_index(&self, i: usize) -> Option<&Block> {
        self.blocks.get(i)
    }

    /// Total UTF-8 byte length of all block text (rough word/char accounting).
    pub fn total_bytes(&self) -> usize {
        self.blocks.iter().map(|b| b.text.len()).sum()
    }

    /// Plain-text body (blocks joined by '\n'), for word counts and search.
    pub fn body_text(&self) -> String {
        let mut out = String::new();
        for (i, b) in self.blocks.iter().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            out.push_str(&b.text);
        }
        out
    }

    // ---------------------------------------------------------------------
    // Structural mutations. Each one bumps `revision`.
    // ---------------------------------------------------------------------

    pub fn bump(&mut self) {
        self.revision = self.revision.saturating_add(1);
    }

    /// Insert `block` at sibling index `at`. `at` may equal `len()` (append).
    pub fn insert(&mut self, at: usize, mut block: Block) {
        if block.id >= self.next_block_id {
            self.next_block_id = block.id.next();
        }
        let _ = &mut block; // id already final
        let at = at.min(self.blocks.len());
        self.blocks.insert(at, block);
        self.bump();
    }

    pub fn push(&mut self, block: Block) {
        let len = self.blocks.len();
        self.insert(len, block);
    }

    /// Remove the block at `at` and return it. Refuses to remove the last
    /// block so the editor always has a caret home.
    pub fn remove(&mut self, at: usize) -> Option<Block> {
        if self.blocks.len() <= 1 || at >= self.blocks.len() {
            return None;
        }
        let b = self.blocks.remove(at);
        self.bump();
        Some(b)
    }

    /// Remove a block by id (see [`Self::remove`]).
    pub fn remove_id(&mut self, id: BlockId) -> Option<Block> {
        let at = self.index_of(id)?;
        self.remove(at)
    }

    /// Swap two sibling blocks.
    pub fn swap(&mut self, a: usize, b: usize) {
        if a != b && a < self.blocks.len() && b < self.blocks.len() {
            self.blocks.swap(a, b);
            self.bump();
        }
    }

    /// Move block at `from` to `to` (re-orders the list).
    pub fn move_block(&mut self, from: usize, to: usize) {
        if from == to || from >= self.blocks.len() {
            return;
        }
        let to = to.min(self.blocks.len() - 1);
        let b = self.blocks.remove(from);
        self.blocks.insert(to, b);
        self.bump();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_doc_has_one_paragraph() {
        let d = Doc::empty(DocId(1));
        assert_eq!(d.len(), 1);
        assert_eq!(d.blocks[0].kind(), BlockKind::Paragraph);
        assert_eq!(d.next_block_id(), BlockId(2));
    }

    #[test]
    fn insert_remove_preserves_at_least_one_block() {
        let mut d = Doc::empty(DocId(1));
        let p1 = d.blocks[0].id;
        let p2 = d.reserve_id();
        d.push(Block::new_paragraph(p2));
        assert_eq!(d.len(), 2);
        // can't remove the only-remaining after removing one of two:
        assert!(d.remove_id(p1).is_some());
        assert_eq!(d.len(), 1);
        // removing the last is refused
        assert!(d.remove(0).is_none());
    }

    #[test]
    fn next_id_tracks_inserted_blocks() {
        let mut d = Doc::empty(DocId(1));
        // insert a block with a high id -> next_id should jump past it
        let high = Block::new(BlockId(100), "## h");
        d.push(high);
        assert_eq!(d.next_block_id(), BlockId(101));
    }

    #[test]
    fn move_block_reorders() {
        let mut d = Doc::empty(DocId(1));
        d.blocks[0].text = "a".into();
        let b = d.reserve_id();
        d.push(Block::new(b, "b"));
        let c = d.reserve_id();
        d.push(Block::new(c, "c"));
        // move first to end
        d.move_block(0, 2);
        assert_eq!(
            d.blocks.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(),
            ["b", "c", "a"]
        );
    }

    #[test]
    fn body_text_joins_blocks() {
        let mut d = Doc::empty(DocId(1));
        d.blocks[0].text = "hello".into();
        let id = d.reserve_id();
        d.push(Block::new(id, "world"));
        assert_eq!(d.body_text(), "hello\nworld");
    }

    // -- derived title (ADR-0004) --------------------------------------------

    /// The title must read the *content* of the source, never the marker:
    /// reading `text` verbatim would leak block markers into the title.
    #[test]
    fn title_strips_the_block_marker() {
        for (src, want) in [
            ("## Project plan", "Project plan"),
            ("# One", "One"),
            ("> quoted", "quoted"),
            ("- milk", "milk"),
            ("1. first", "first"),
            ("- [ ] task", "task"),
            ("    indented words", "indented words"),
            ("plain paragraph", "plain paragraph"),
            ("**bold** words", "**bold** words"),
        ] {
            let mut d = Doc::empty(DocId(1));
            d.blocks[0].text = src.into();
            assert_eq!(d.title(), want, "title of {src:?}");
        }
    }

    #[test]
    fn title_prefers_the_first_heading() {
        let mut d = Doc::empty(DocId(1));
        d.blocks[0].text = "intro line".into();
        let h = d.reserve_id();
        d.push(Block::new(h, "## Real title"));
        let later = d.reserve_id();
        d.push(Block::new(later, "### Subtitle"));
        assert_eq!(d.title(), "Real title");
    }

    #[test]
    fn title_collapses_whitespace_and_truncates() {
        let mut d = Doc::empty(DocId(1));
        d.blocks[0].text = "  spaced    out   words ".into();
        assert_eq!(d.title(), "spaced out words");

        d.blocks[0].text = "x".repeat(200);
        assert_eq!(d.title().chars().count(), TITLE_MAX_CHARS);
        // Truncation counts chars, not bytes.
        d.blocks[0].text = "知".repeat(200);
        assert_eq!(d.title().chars().count(), TITLE_MAX_CHARS);
    }

    #[test]
    fn title_of_content_free_blocks_is_empty() {
        let mut d = Doc::empty(DocId(1));
        d.blocks[0].text = "---".into();
        assert_eq!(d.title(), "");
        // An empty fence has a body, but no *line* to name the note after.
        d.blocks[0].text = "```".into();
        assert_eq!(d.title(), "");
    }

    #[test]
    fn title_of_a_fence_uses_its_first_body_line() {
        let mut d = Doc::empty(DocId(1));
        d.blocks[0].text = "```rust\nfn main() {}\n```".into();
        assert_eq!(d.title(), "fn main() {}");
    }

    /// Editing the first block changes the title, and deleting it selects the
    /// next block: the projection is total, with no stale cached copy.
    #[test]
    fn title_tracks_its_source() {
        let mut d = Doc::empty(DocId(1));
        d.blocks[0].text = "first".into();
        assert_eq!(d.title(), "first");
        d.blocks[0].text = "## changed".into();
        assert_eq!(d.title(), "changed");
        let next = d.reserve_id();
        d.push(Block::new(next, "second"));
        d.remove_id(d.blocks[0].id);
        assert_eq!(d.title(), "second");
    }

    #[test]
    fn title_strips_inline_image_destinations() {
        let hash = "a".repeat(64);
        assert_eq!(
            title_from_source(&format!("![Architecture Diagram](blob://{hash})")),
            "Architecture Diagram"
        );
        assert_eq!(title_from_source(&format!("![](blob://{hash})")), "");
    }
}
