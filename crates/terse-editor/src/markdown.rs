//! Plain Markdown source and the separate Terse annotated interchange format.
//!
//! Clipboard input and [`from_source`] share grouping rules for
//! multi-line fenced containers (```` ``` ````, `~~~`, `$$`) and GFM pipe
//! tables. Import preserves every source byte verbatim
//! (`from_source(id, src).body_text() == src`).
//!
//! Only an explicit import of [`render`] output may interpret block annotations
//! with [`parse`]. Database snapshots preserve exact block identities,
//! boundaries and allocator state.

use std::collections::HashSet;
use std::fmt::Write;

use crate::model::{Block, BlockId, Doc, DocId};
use magimark::block::{BlockGroup, is_fence_open, split_blocks};

/// Group raw source lines into blocks while preserving complete source
/// fidelity (`doc.body_text() == src`, including whitespace-only and trailing
/// lines). Fenced containers and GFM tables stay intact as single blocks.
/// A comment resembling an annotation is ordinary user content.
pub fn from_source(id: DocId, src: &str) -> Doc {
    let mut next = BlockId::FIRST;
    let blocks = split_blocks(src)
        .map(|group| {
            let block = Block::new(next, group.source);
            next = next.next();
            block
        })
        .collect();
    Doc::from_parts(id, blocks, 0, next)
}

/// Group source before assigning identities in the destination document.
pub(crate) fn source_blocks(src: &str) -> Vec<String> {
    split_blocks(src)
        .map(|group| group.source.to_owned())
        .collect()
}

/// Import the explicit annotated format into a detached document. Each
/// annotation ends one record, including blank and multiline records. For
/// legacy unannotated input (or a trailing fragment), keep the original
/// convention of skipping empty paragraphs. Plain text uses [`from_source`].
pub fn parse(id: DocId, src: &str) -> Doc {
    let mut next = BlockId::FIRST;
    let mut used = HashSet::new();
    let mut blocks = Vec::new();
    let mut pending = Vec::new();
    let mut records = split_blocks(src).peekable();
    while let Some(group) = records.next() {
        if let Some(found) = parse_id_comment(group.source.trim()) {
            if pending.is_empty() {
                continue;
            }
            // Reserve zero for the root and leave room for a valid allocation
            // cursor in the signed integer domain of the document store.
            let bid = if (1..i64::MAX as u64).contains(&found) && used.insert(BlockId(found)) {
                BlockId(found)
            } else {
                fresh_id(&mut next, &mut used)
            };
            // render() emits LF after the ID, even when source contains
            // CRLF. Only strip CR when the framing itself uses CRLF. A
            // final marker without a terminator keeps legacy normalization.
            let windows = group.source.ends_with('\r') || records.peek().is_none();
            let text = decode_record(&pending);
            let text = if windows { normalize_crlf(&text) } else { text };
            blocks.push(Block::new(bid, text));
            pending.clear();
        } else {
            pending.push(group);
        }
    }

    for group in pending {
        if !group.source.trim().is_empty() {
            blocks.push(Block::new(
                fresh_id(&mut next, &mut used),
                normalize_crlf(group.source),
            ));
        }
    }
    if blocks.is_empty() {
        return Doc::empty(id);
    }
    let next_block_id = blocks.iter().map(|b| b.id.next()).max().unwrap_or(next);
    Doc::from_parts(id, blocks, 0, next_block_id)
}

fn normalize_crlf(text: &str) -> String {
    text.strip_suffix('\r')
        .unwrap_or(text)
        .replace("\r\n", "\n")
}

fn fresh_id(next: &mut BlockId, used: &mut HashSet<BlockId>) -> BlockId {
    loop {
        let bid = *next;
        *next = next.next();
        if used.insert(bid) {
            return bid;
        }
    }
}

/// Render records for explicit interchange. An unclosed fence must be escaped
/// so it cannot swallow the following annotation or document blocks.
pub fn render(doc: &Doc) -> String {
    let mut out = String::new();
    for block in &doc.blocks {
        for group in split_blocks(&block.text) {
            if group.closed_fence {
                writeln!(out, "{}", group.source).unwrap();
                continue;
            }
            for line in group.source.split('\n') {
                if needs_escape(line) {
                    out.push('\\');
                }
                writeln!(out, "{line}").unwrap();
            }
        }
        writeln!(out, "<!-- id:{} -->", block.id).unwrap();
    }
    out
}

/// Also escape literal examples that already start with a backslash so
/// decoding removes exactly one layer.
fn needs_escape(line: &str) -> bool {
    let raw = line.trim_start_matches('\\');
    parse_id_comment(raw.trim()).is_some()
        || is_fence_open(raw.trim_start_matches([' ', '\t'])).is_some()
}

fn decode_record(groups: &[BlockGroup<'_>]) -> String {
    let mut out = String::new();
    for (i, group) in groups.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        if group.closed_fence {
            out.push_str(group.source);
            continue;
        }
        for (j, line) in group.source.split('\n').enumerate() {
            if j > 0 {
                out.push('\n');
            }
            let literal = line.strip_prefix('\\').filter(|rest| needs_escape(rest));
            out.push_str(literal.unwrap_or(line));
        }
    }
    out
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
    use crate::model::BlockKind;

    #[test]
    fn source_survives_round_trip_verbatim_with_grouped_fences_and_tables() {
        let src = "## Heading\n\n- item *one*\n\n```rust\nfn main() {}\n```\n\n| A | B |\n|---|---|\n| 1 | 2 |\n";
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
                "```rust\nfn main() {}\n```",
                "| A | B |\n|---|---|\n| 1 | 2 |",
            ]
        );
        assert_eq!(doc.blocks[2].kind(), BlockKind::Code);
        assert_eq!(doc.blocks[3].kind(), BlockKind::Table);
    }

    #[test]
    fn from_source_preserves_every_byte_while_grouping_fences_and_tables() {
        let src = "intro\n\n```rust\nlet x = 1;\n\nlet y = 2;\n```\n\n$$\na + b\n$$\n\n| K | V |\n| - | - |\n| a | 1 |\n";
        let doc = from_source(DocId(1), src);
        assert_eq!(doc.body_text(), src);
        assert_eq!(doc.blocks[2].kind(), BlockKind::Code);
        assert_eq!(doc.blocks[4].kind(), BlockKind::Math);
        assert_eq!(doc.blocks[6].kind(), BlockKind::Table);
    }

    #[test]
    fn source_grouping_requires_a_matching_table_header() {
        for source in [
            "|a|b|\n|---|\n|1|2|",
            "|a\\|b|\n|---|---|\n|1|2|",
            "|`a|b`|\n|---|---|\n|1|2|",
        ] {
            let doc = from_source(DocId(1), source);
            assert_eq!(doc.body_text(), source);
            assert_eq!(doc.len(), 3);
            assert_eq!(parse(DocId(2), source).blocks, doc.blocks);
        }
        let source = "|a\\|b|`c|d`|\r\n|---|---|\r\n|1|2|\r\nnext";
        let doc = from_source(DocId(1), source);
        assert_eq!(doc.body_text(), source);
        assert_eq!(doc.len(), 2);
        assert_eq!(doc.blocks[0].kind(), BlockKind::Table);
    }

    #[test]
    fn table_does_not_swallow_a_new_block_or_an_inline_code_example() {
        for next in [
            "# Heading | title",
            "see `a|b`",
            "> quote | body",
            "- item | two",
            "a\\|b",
        ] {
            let src = format!("|h|\n|-|\n{next}");
            let doc = from_source(DocId(1), &src);
            assert_eq!(doc.body_text(), src);
            assert_eq!(doc.blocks.len(), 2, "{src:?}");
            assert_eq!(doc.blocks[0].kind(), BlockKind::Table);
            assert_eq!(doc.blocks[1].text, next);
        }

        let src = "a|b\n- | -\n1|2\n```sh|cmd\n<!-- id:b123 -->\n```\nz";
        let doc = from_source(DocId(1), src);
        assert_eq!(doc.body_text(), src);
        assert_eq!(doc.blocks.len(), 3);
        assert_eq!(doc.blocks[0].kind(), BlockKind::Table);
        assert_eq!(doc.blocks[1].kind(), BlockKind::Code);
        assert_eq!(doc.blocks[2].text, "z");
        assert_eq!(parse(DocId(1), &render(&doc)).blocks, doc.blocks);
    }

    #[test]
    fn annotated_records_distinguish_original_cr_from_windows_transport() {
        for src in [
            "a\r\nb\r",
            "```rust\r\n<!-- id:b2 -->\r\n```\r\nnext",
            "|甲|\r\n|-|\r\n|x|\r\n\r\nnext",
            "\\<!-- id:b99 -->\r\n~~~\r\nunclosed\r\n",
        ] {
            let doc = from_source(DocId(1), src);
            assert_eq!(doc.body_text(), src);
            let encoded = render(&doc);
            for transport in [encoded.clone(), encoded.replace('\n', "\r\n")] {
                assert_eq!(parse(DocId(2), &transport).blocks, doc.blocks, "{src:?}");
            }
        }
        let legacy = "a\r\n<!-- id:b3 -->\r\nb\r\n<!-- id:b4 -->";
        assert_eq!(
            parse(DocId(1), legacy).blocks,
            [Block::new(BlockId(3), "a"), Block::new(BlockId(4), "b")]
        );
    }

    #[test]
    fn annotated_records_keep_blank_and_multiline_blocks_and_literal_comments() {
        let mut doc = from_source(DocId(1), "a\n\n   \nb\nc\n");
        doc.blocks[3].text = "one\n  <!-- id:b99 -->\n\\<!-- id:b12 -->\ntwo\n".into();
        doc.blocks[4].text = "```rust\n<!-- id:b7 -->\nunterminated".into();
        doc.blocks.swap(0, 3);
        let again = parse(DocId(2), &render(&doc));
        assert_eq!(again.blocks, doc.blocks);
        assert_eq!(again.next_block_id(), doc.next_block_id());
    }

    #[test]
    fn legacy_fences_keep_literal_and_escaped_id_comments() {
        for fence in ["```", "~~~~", "$$"] {
            let code = format!("{fence}\n<!-- id:b123 -->\n\\<!-- id:b99 -->\n{fence}");
            let src = format!("{code}\n<!-- id:b4 -->\nnext\n<!-- id:b6 -->\n");
            let doc = parse(DocId(1), &src);
            assert_eq!(
                doc.blocks,
                [Block::new(BlockId(4), code), Block::new(BlockId(6), "next")]
            );
            assert_eq!(render(&doc), src);
        }
    }

    #[test]
    fn unusable_annotations_cannot_reassign_a_previous_block_or_wrap_the_allocator() {
        let src = format!(
            "a\n<!-- id:b42 -->\n<!-- id:b8 -->\nb\n<!-- id:b{} -->\nc\n<!-- id:b{} -->\nd\n<!-- id:b0 -->",
            u64::MAX,
            i64::MAX
        );
        let mut doc = parse(DocId(1), &src);
        assert_eq!(doc.body_text(), "a\nb\nc\nd");
        assert_eq!(doc.blocks[0].id, BlockId(42));
        assert_eq!(doc.reserve_id(), BlockId(43));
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
        assert!(md.starts_with("\\<!-- id:b99 -->"));
        assert_eq!(again.blocks[0].text, doc.blocks[0].text);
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
