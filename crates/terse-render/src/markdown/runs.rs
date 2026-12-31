//! Constant-style display run generation for Markdown blocks, syntax-highlighted
//! literal containers, GFM table source mode, and arbitrarily nested inline marks.

use magimark::block::{BlockKind, parse_table};
use magimark::projection::Projection;
use magimark::span::SpanKind;
use magimark::syntax::{TokenKind, highlight};

use crate::color::Rgba;
use crate::layout::{RunSpec, VisualLine};
use crate::style::{self, BOLD_WEIGHT};
use crate::text::{Family, Style, style as text_style, style_mono};
use crate::theme::DocumentTheme;

/// Inline code horizontal pill padding reserved directly in layout coordinates.
pub const INLINE_CODE_PAD_H: f32 = 4.0;

/// One constant-style run inside a projected block or table cell.
#[derive(Debug, Clone)]
pub struct DrawItem {
    /// Exclusive UTF-8 byte end in the projected display string.
    pub end: usize,
    /// Active inline semantic span kinds covering this run.
    pub kinds: Vec<SpanKind>,
    /// Ink classification (prose, delimiter/scaffolding, fence, or syntax token).
    pub ink: RunInk,
}

/// Ink classification of a [`DrawItem`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunInk {
    Text,
    Delimiter,
    Fence,
    Syntax(TokenKind),
}

impl DrawItem {
    /// True when this run renders dimmed Markdown scaffolding or fence syntax.
    pub fn is_delimiter(&self) -> bool {
        matches!(self.ink, RunInk::Delimiter | RunInk::Fence)
    }
}

/// Bare backtick fences have ink only near the ascender; nudge them down
/// slightly when recording glyphs so both opening and closing fences sit
/// optically centred inside their compact strip without moving caret or
/// selection coordinates.
pub(crate) fn bare_backtick_y_offset(text: &str, size_px: f32) -> f32 {
    let trimmed = text.trim();
    if !trimmed.is_empty() && trimmed.bytes().all(|b| b == b'`') {
        size_px * 0.35
    } else {
        0.0
    }
}

/// Build constant-style display runs for a block:
/// - Literal containers (`Code`, focused `Math`) get lexical syntax tokens +
///   closing fence scaffolding;
/// - Focused `Table` blocks dim `|` separators and the delimiter row;
/// - All other blocks use a sweep-line over nested `DisplaySpan`s and
///   scaffolding ranges.
pub fn block_items(proj: &Projection, source: &str) -> Vec<DrawItem> {
    let hi = proj.text.len();
    if hi == 0 {
        return Vec::new();
    }
    if proj.shape.literal {
        let close_start = proj
            .shape
            .close
            .as_ref()
            .map(|c| proj.to_display(c.start).min(hi))
            .unwrap_or(hi);
        let body = &proj.text[..close_start];
        let lang = if proj.shape.kind == BlockKind::Math {
            "latex"
        } else {
            proj.shape.language(source)
        };
        let tokens = highlight(lang, body);
        let mut items = Vec::with_capacity(tokens.len() * 2 + 2);
        let mut at = 0usize;
        for tok in tokens {
            let a = tok.range.start.min(close_start);
            let b = tok.range.end.min(close_start);
            if a >= b || a < at {
                continue;
            }
            if at < a {
                items.push(DrawItem {
                    end: a,
                    kinds: Vec::new(),
                    ink: RunInk::Text,
                });
            }
            items.push(DrawItem {
                end: b,
                kinds: Vec::new(),
                ink: RunInk::Syntax(tok.kind),
            });
            at = b;
        }
        if at < close_start {
            items.push(DrawItem {
                end: close_start,
                kinds: Vec::new(),
                ink: RunInk::Text,
            });
        }
        if close_start < hi {
            items.push(DrawItem {
                end: hi,
                kinds: Vec::new(),
                ink: RunInk::Fence,
            });
        }
        return items;
    }

    if proj.shape.kind == BlockKind::Table {
        return table_source_items(&proj.text);
    }

    inline_items(proj, 0, hi)
}

/// Dim `|` pipes and the GFM delimiter row when editing a table in source mode.
fn table_source_items(text: &str) -> Vec<DrawItem> {
    let delim_range = parse_table(text).map(|t| t.delimiter_line);
    let b = text.as_bytes();
    let mut items = Vec::new();
    let mut i = 0usize;
    let mut run_start = 0usize;
    let mut run_dim = false;

    while i < b.len() {
        let in_delim = delim_range
            .as_ref()
            .is_some_and(|r| i >= r.start && i < r.end);
        let dim = in_delim || b[i] == b'|';
        if i > run_start && dim != run_dim {
            items.push(DrawItem {
                end: i,
                kinds: Vec::new(),
                ink: if run_dim {
                    RunInk::Delimiter
                } else {
                    RunInk::Text
                },
            });
            run_start = i;
        }
        run_dim = dim;
        let ch = text[i..].chars().next().unwrap();
        i += ch.len_utf8();
    }
    if run_start < text.len() {
        items.push(DrawItem {
            end: text.len(),
            kinds: Vec::new(),
            ink: if run_dim {
                RunInk::Delimiter
            } else {
                RunInk::Text
            },
        });
    }
    items
}

/// Sweep-line run builder delegating directly to [`Projection::styled_runs`].
pub fn inline_items(proj: &Projection, lo: usize, hi: usize) -> Vec<DrawItem> {
    proj.styled_runs(lo, hi)
        .into_iter()
        .map(|run| DrawItem {
            end: run.end,
            kinds: run.kinds,
            ink: if run.is_delimiter {
                RunInk::Delimiter
            } else {
                RunInk::Text
            },
        })
        .collect()
}

/// Build `RunSpec`s for `runs`. Inline code gets horizontal pill padding on
/// sides that do not abut a revealed delimiter run (so editing `` `code` ``
/// keeps the backticks flush against the code text while unfocused pills keep
/// clean breathing room from surrounding prose).
pub fn run_specs_for(runs: &[DrawItem], size: f32, weight: f32, literal: bool) -> Vec<RunSpec> {
    runs.iter()
        .enumerate()
        .map(|(i, it)| {
            let st = run_style(size, weight, literal, Rgba::hex(0), it);
            let is_inline_code =
                !literal && !it.is_delimiter() && it.kinds.contains(&SpanKind::Code);
            if !is_inline_code {
                return RunSpec::plain(it.end, st);
            }
            let prev_is_delim = i > 0 && runs[i - 1].is_delimiter();
            let next_is_delim = runs.get(i + 1).is_some_and(|r| r.is_delimiter());
            RunSpec {
                end: it.end,
                style: st,
                pad_l: if prev_is_delim {
                    0.0
                } else {
                    INLINE_CODE_PAD_H
                },
                pad_r: if next_is_delim {
                    0.0
                } else {
                    INLINE_CODE_PAD_H
                },
            }
        })
        .collect()
}

pub(crate) fn syntax_color(theme: DocumentTheme, tok: TokenKind) -> Rgba {
    match tok {
        TokenKind::Keyword => theme.syntax_keyword,
        TokenKind::Type => theme.syntax_type,
        TokenKind::String => theme.syntax_string,
        TokenKind::Number => theme.syntax_number,
        TokenKind::Comment => theme.syntax_comment,
        TokenKind::Macro => theme.syntax_macro,
    }
}

pub fn run_style(size: f32, weight: f32, literal: bool, base: Rgba, it: &DrawItem) -> Style {
    if literal {
        let size = if it.ink == RunInk::Fence {
            style::fence_size(size)
        } else {
            size
        };
        let mut st = style_mono(size, base).with_weight(weight);
        if it.ink == RunInk::Syntax(TokenKind::Comment) {
            st = st.with_italic(true);
        }
        st
    } else if it.is_delimiter() {
        text_style(size, base)
    } else {
        compose_style(size, base, &it.kinds, weight)
    }
}

pub(crate) fn scaffold_style(size_px: f32, weight: f32, color: Rgba) -> Style {
    text_style(size_px, color).with_weight(weight)
}

pub fn compose_style(size_px: f32, base: Rgba, marks: &[SpanKind], base_weight: f32) -> Style {
    let mut st = if marks.contains(&SpanKind::Code) {
        style_mono(style::inline_code_size(size_px), base)
    } else if marks.contains(&SpanKind::Math) {
        Style::new(size_px, base.to_packed()).with_family(Family::OPTICS_TEXT_FAMILY_SERIF)
    } else {
        text_style(size_px, base)
    };
    st = st.with_weight(if marks.contains(&SpanKind::Bold) {
        BOLD_WEIGHT
    } else {
        base_weight
    });
    if marks.contains(&SpanKind::Italic) || marks.contains(&SpanKind::Math) {
        st = st.with_italic(true);
    }
    st
}

pub fn line_visual_width(line: &VisualLine) -> f32 {
    line.pieces.last().map_or(0.0, |p| p.box_x + p.box_w)
}
