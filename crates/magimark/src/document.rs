//! Read-only document block parser built on [`crate::block`].
//!
//! While [`crate::block::split_blocks`] preserves every source line verbatim
//! (including blank lines) for lossless live editing, read-only consumers
//! (chat transcripts, documentation panes, CLIs) usually want blank lines
//! elided, consecutive prose or quote lines merged, and source list
//! indentation preserved in display columns.

use crate::block::{BlockKind, TableAlign, parse_table, shape, split_blocks};

/// List item marker carried by [`DocumentBlock::ListItem`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListMarker {
    Bullet,
    Ordered(u64),
    Task(bool),
}

/// High-level read-only Markdown block ready for UI or terminal rendering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocumentBlock {
    Heading {
        level: u8,
        text: String,
    },
    Paragraph(String),
    ListItem {
        /// Leading indentation in columns (tabs expanded to 4-column stops).
        indent: usize,
        marker: ListMarker,
        text: String,
    },
    BlockQuote(String),
    CodeBlock {
        lang: String,
        code: String,
    },
    MathBlock(String),
    Table {
        alignments: Vec<TableAlign>,
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    Divider,
}

/// Parse raw Markdown into high-level [`DocumentBlock`]s.
///
/// Shares [`split_blocks`], [`shape`], and [`parse_table`] with the editor
/// tier so fence matching, escape- and code-span-aware GFM tables, nested
/// quotes, and streaming unclosed fences behave identically everywhere.
pub fn parse_document(src: &str) -> Vec<DocumentBlock> {
    let mut blocks = Vec::new();
    let mut para_lines: Vec<&str> = Vec::new();
    let mut quote_lines: Vec<&str> = Vec::new();

    let flush_para = |para: &mut Vec<&str>, out: &mut Vec<DocumentBlock>| {
        if !para.is_empty() {
            out.push(DocumentBlock::Paragraph(para.join("\n")));
            para.clear();
        }
    };
    let flush_quote = |quote: &mut Vec<&str>, out: &mut Vec<DocumentBlock>| {
        if !quote.is_empty() {
            out.push(DocumentBlock::BlockQuote(quote.join("\n")));
            quote.clear();
        }
    };

    for group in split_blocks(src) {
        let raw = group.source;
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let derived = shape(raw);

        // Blank separator line outside literal blocks.
        if derived.kind == BlockKind::Paragraph && line.trim().is_empty() {
            flush_para(&mut para_lines, &mut blocks);
            flush_quote(&mut quote_lines, &mut blocks);
            continue;
        }

        // Blockquotes (including multi-level `> >` and composite `> - item`).
        if derived.quote_depth > 0 {
            flush_para(&mut para_lines, &mut blocks);
            let quote_body = if derived.kind == BlockKind::Quote {
                raw.get(derived.content.clone()).unwrap_or("")
            } else {
                raw.get(derived.inner_marker.start..).unwrap_or("")
            };
            quote_lines.push(quote_body.strip_suffix('\r').unwrap_or(quote_body));
            continue;
        }
        flush_quote(&mut quote_lines, &mut blocks);

        match derived.kind {
            BlockKind::Paragraph => {
                para_lines.push(line);
            }
            BlockKind::Heading { level } => {
                flush_para(&mut para_lines, &mut blocks);
                let text = raw
                    .get(derived.content.clone())
                    .unwrap_or("")
                    .trim_end_matches('\r')
                    .trim();
                blocks.push(DocumentBlock::Heading {
                    level,
                    text: text.to_owned(),
                });
            }
            BlockKind::Bullet | BlockKind::Ordered | BlockKind::Task { .. } => {
                flush_para(&mut para_lines, &mut blocks);
                let ws = raw.get(derived.indent_range.clone()).unwrap_or("");
                let indent = visual_indent_columns(ws);
                let marker = match derived.kind {
                    BlockKind::Bullet => ListMarker::Bullet,
                    BlockKind::Ordered => {
                        let num = derived
                            .ordered_numeral(raw)
                            .and_then(|s| s.trim_end_matches(['.', ')']).parse::<u64>().ok())
                            .unwrap_or(1);
                        ListMarker::Ordered(num)
                    }
                    BlockKind::Task { done } => ListMarker::Task(done),
                    _ => ListMarker::Bullet,
                };
                let text = raw
                    .get(derived.content.clone())
                    .unwrap_or("")
                    .trim_end_matches('\r');
                blocks.push(DocumentBlock::ListItem {
                    indent,
                    marker,
                    text: text.to_owned(),
                });
            }
            BlockKind::Code => {
                flush_para(&mut para_lines, &mut blocks);
                blocks.push(DocumentBlock::CodeBlock {
                    lang: derived.language(raw).to_owned(),
                    code: derived.body(raw).to_owned(),
                });
            }
            BlockKind::Math => {
                flush_para(&mut para_lines, &mut blocks);
                blocks.push(DocumentBlock::MathBlock(derived.body(raw).to_owned()));
            }
            BlockKind::Table => {
                flush_para(&mut para_lines, &mut blocks);
                if let Some(table) = parse_table(raw) {
                    let headers = table
                        .header
                        .cells
                        .iter()
                        .map(|r| raw.get(r.clone()).unwrap_or("").to_owned())
                        .collect();
                    let rows = table
                        .rows
                        .iter()
                        .map(|row| {
                            row.cells
                                .iter()
                                .map(|r| raw.get(r.clone()).unwrap_or("").to_owned())
                                .collect()
                        })
                        .collect();
                    blocks.push(DocumentBlock::Table {
                        alignments: table.alignments,
                        headers,
                        rows,
                    });
                } else {
                    para_lines.push(line);
                }
            }
            BlockKind::Divider => {
                flush_para(&mut para_lines, &mut blocks);
                blocks.push(DocumentBlock::Divider);
            }
            BlockKind::Quote => {
                // Already handled by `derived.quote_depth > 0`.
            }
        }
    }

    flush_quote(&mut quote_lines, &mut blocks);
    flush_para(&mut para_lines, &mut blocks);
    blocks
}

fn visual_indent_columns(ws: &str) -> usize {
    ws.chars().fold(0, |col, ch| {
        if ch == '\t' {
            col + 4 - (col % 4)
        } else {
            col + 1
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_lists_keep_source_indentation() {
        let blocks = parse_document("1. Projects\n   - `atlas` 项目\n\t- [x] Review");
        assert_eq!(
            blocks,
            vec![
                DocumentBlock::ListItem {
                    indent: 0,
                    marker: ListMarker::Ordered(1),
                    text: "Projects".into(),
                },
                DocumentBlock::ListItem {
                    indent: 3,
                    marker: ListMarker::Bullet,
                    text: "`atlas` 项目".into(),
                },
                DocumentBlock::ListItem {
                    indent: 4,
                    marker: ListMarker::Task(true),
                    text: "Review".into(),
                },
            ]
        );
    }

    #[test]
    fn merges_paragraphs_and_quotes_and_handles_streaming_fences() {
        let src = concat!(
            "# Title ###\n",
            "line one\n",
            "line two\n\n",
            "> first quote\n",
            "> second quote\n\n",
            "```python\n",
            "print(1)"
        );
        let blocks = parse_document(src);
        assert_eq!(
            blocks,
            vec![
                DocumentBlock::Heading {
                    level: 1,
                    text: "Title".into(),
                },
                DocumentBlock::Paragraph("line one\nline two".into()),
                DocumentBlock::BlockQuote("first quote\nsecond quote".into()),
                DocumentBlock::CodeBlock {
                    lang: "python".into(),
                    code: "print(1)".into(),
                },
            ]
        );
    }

    #[test]
    fn parses_tables_math_dividers_and_code_safe_pipes() {
        let src = concat!(
            "$$\n\\frac{a}{b}\n$$\n\n",
            "---\n\n",
            "| Name | Expr |\n",
            "| :--- | ---: |\n",
            "| A | `x|y` |\n"
        );
        let blocks = parse_document(src);
        assert_eq!(
            blocks,
            vec![
                DocumentBlock::MathBlock("\\frac{a}{b}".into()),
                DocumentBlock::Divider,
                DocumentBlock::Table {
                    alignments: vec![TableAlign::Left, TableAlign::Right],
                    headers: vec!["Name".into(), "Expr".into()],
                    rows: vec![vec!["A".into(), "`x|y`".into()]],
                },
            ]
        );
    }
}
