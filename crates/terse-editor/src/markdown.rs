//! Plain Markdown source and the separate Terse annotated interchange format.
//!
//! Clipboard input and capture promotion use [`from_source`]. Only an explicit
//! import of [`render`] output may interpret block annotations with [`parse`].
//! The annotated importer historically skips blank lines. Database snapshots
//! preserve exact block identities, boundaries and allocator state.

use crate::model::{Block, BlockId, Doc, DocId};

/// Preserve the complete source, including whitespace-only and trailing lines.
/// A comment resembling an annotation is ordinary user content.
pub fn from_source(id: DocId, src: &str) -> Doc {
    let mut next = BlockId::FIRST;
    let blocks = src
        .split('\n')
        .map(|line| {
            let block = Block::new(next, line);
            next = next.next();
            block
        })
        .collect();
    Doc::from_parts(id, blocks, 0, next)
}

/// Import annotated Markdown into a detached document.
pub fn parse(id: DocId, src: &str) -> Doc {
    let mut next = BlockId::FIRST;
    let mut used: std::collections::HashSet<BlockId> = std::collections::HashSet::new();
    let mut blocks: Vec<Block> = Vec::new();

    for raw in src.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        // Stable-id annotation emitted by `render`: `<!-- id:bN -->`. It
        // applies to the block just emitted, and only when usable — never the
        // ROOT sentinel, never an id already taken (a duplicated or spoofed
        // comment must not rewrite ids).
        if let Some(found) = parse_id_comment(line.trim()) {
            let candidate = BlockId(found);
            if candidate != BlockId::ROOT && !used.contains(&candidate) {
                if let Some(b) = blocks.last_mut() {
                    used.remove(&b.id);
                    b.id = candidate;
                    used.insert(candidate);
                }
            }
            continue;
        }
        // A blank line carries no block: with one block per line, an empty
        // source line would otherwise become a phantom empty paragraph.
        if line.trim().is_empty() {
            continue;
        }
        let bid = fresh_id(&mut next, &mut used);
        blocks.push(Block::new(bid, line));
    }

    if blocks.is_empty() {
        let bid = fresh_id(&mut next, &mut used);
        blocks.push(Block::new_paragraph(bid));
    }
    let next_block_id = blocks.iter().map(|b| b.id.next()).max().unwrap_or(next);
    Doc::from_parts(id, blocks, 0, next_block_id)
}

/// Hand out the next unused block id, skipping any already claimed by an
/// annotation, so the finished doc never holds duplicate ids.
fn fresh_id(next: &mut BlockId, used: &mut std::collections::HashSet<BlockId>) -> BlockId {
    loop {
        let bid = *next;
        *next = next.next();
        if bid != BlockId::ROOT && used.insert(bid) {
            return bid;
        }
    }
}

/// Render a `Doc` to Markdown, annotating each block with a trailing
/// `<!-- id:bN -->` comment so the ids round-trip on re-import.
pub fn render(doc: &Doc) -> String {
    let mut out = String::new();
    for b in &doc.blocks {
        out.push_str(&escape_id_comment_line(&b.text));
        out.push('\n');
        out.push_str(&format!("<!-- id:{} -->\n", b.id));
    }
    out
}

/// Escape a content line the parser would read as an id annotation, so user
/// text can never spoof a block id on re-import. The leading `<` gets a
/// backslash, which is an inert character in Markdown for this purpose.
fn escape_id_comment_line(line: &str) -> String {
    let trimmed = line.trim_start();
    if parse_id_comment(trimmed).is_some() {
        let ws = line.len() - trimmed.len();
        return format!("{}\\{}", &line[..ws], trimmed);
    }
    line.to_string()
}

/// Recognise `<!-- id:bN -->` and return `N`.
pub fn parse_id_comment(s: &str) -> Option<u64> {
    let rest = s.strip_prefix("<!--")?.trim_start();
    let rest = rest.strip_prefix("id:")?;
    let rest = rest.strip_prefix('b')?;
    rest.trim_end()
        .strip_suffix("-->")?
        .trim()
        .parse::<u64>()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_survives_round_trip_verbatim() {
        let src = "## Heading\n\n- item *one*\n\n```rust\nfn main() {}\n```\n";
        let doc = parse(DocId(1), src);
        let again = parse(DocId(2), &render(&doc));
        let a: Vec<&str> = doc.blocks.iter().map(|b| b.text.as_str()).collect();
        let b: Vec<&str> = again.blocks.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(a, b);
        assert_eq!(
            a,
            vec![
                "## Heading",
                "- item *one*",
                "```rust",
                "fn main() {}",
                "```"
            ]
        );
    }

    #[test]
    fn ids_round_trip() {
        let doc = parse(DocId(1), "one\n\ntwo\n");
        let md = render(&doc);
        assert!(md.contains("<!-- id:b1 -->"));
        let again = parse(DocId(2), &md);
        let a: Vec<u64> = doc.blocks.iter().map(|b| b.id.0).collect();
        let b: Vec<u64> = again.blocks.iter().map(|b| b.id.0).collect();
        assert_eq!(a, b);
    }

    #[test]
    fn duplicate_or_spoofed_id_does_not_rewrite() {
        let src = "one\n<!-- id:b1 -->\ntwo\n<!-- id:b1 -->\n";
        let doc = parse(DocId(1), src);
        let ids: Vec<u64> = doc.blocks.iter().map(|b| b.id.0).collect();
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(ids.len(), sorted.len(), "ids must stay unique: {ids:?}");
    }

    #[test]
    fn user_text_cannot_spoof_an_id_line() {
        let mut doc = parse(DocId(1), "hello\n");
        doc.blocks[0].text = "<!-- id:b99 -->".into();
        let md = render(&doc);
        let again = parse(DocId(2), &md);
        // The escaped line stays content; the id comes from the real annotation.
        assert_eq!(again.blocks[0].text, "\\<!-- id:b99 -->");
        assert_eq!(again.blocks[0].id, doc.blocks[0].id);
    }

    #[test]
    fn blank_lines_do_not_become_blocks() {
        let doc = parse(DocId(1), "a\n\n\n\nb\n");
        assert_eq!(doc.len(), 2);
    }

    #[test]
    fn empty_source_has_one_empty_paragraph() {
        let doc = parse(DocId(1), "\n\n");
        assert_eq!(doc.len(), 1);
        assert!(doc.blocks[0].text.is_empty());
    }

    #[test]
    fn crlf_is_normalised() {
        let doc = parse(DocId(1), "a\r\nb\r\n");
        assert_eq!(
            doc.blocks
                .iter()
                .map(|b| b.text.as_str())
                .collect::<Vec<_>>(),
            ["a", "b"]
        );
    }

    #[test]
    fn parse_id_comment_accepts_the_rendered_form() {
        assert_eq!(parse_id_comment("<!-- id:b12 -->"), Some(12));
        assert_eq!(parse_id_comment("<!--id:b7-->"), Some(7));
        assert_eq!(parse_id_comment("<!-- id:o7 -->"), None);
        assert_eq!(parse_id_comment("not a comment"), None);
        assert_eq!(parse_id_comment("<!-- id:b1 --> original text"), None);
    }
}
