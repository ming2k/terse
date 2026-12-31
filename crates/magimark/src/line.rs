//! UAX #14 mandatory line-break helpers shared by block parsing, projection,
//! and editing boundaries.

use std::ops::Range;

// UAX #14 mandatory breaks as consumed by the layout engine.
// None of these characters imply a block boundary in the document model.
fn separator(c: char) -> bool {
    matches!(
        c,
        '\n' | '\r' | '\u{000b}' | '\u{000c}' | '\u{0085}' | '\u{2028}' | '\u{2029}'
    )
}

/// Whether source text spans multiple explicit rows.
pub fn has_line_break(text: &str) -> bool {
    text.contains(separator)
}

/// Source ranges without their separators. CRLF consumes one break and a
/// trailing break always leaves an addressable empty row.
pub fn logical_lines(text: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    let mut start = 0;
    text.match_indices(separator)
        .chain(std::iter::once((text.len(), "")))
        .filter_map(move |(at, sep)| {
            let line = start..at;
            start = at + sep.len();
            if sep == "\n" && text[..at].ends_with('\r') {
                return None;
            }
            Some(line)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logical_rows_keep_empty_lines_and_treat_crlf_as_one_separator() {
        let source = "\r\n甲\r\n\n乙\u{2028}\u{0085}\r";
        let lines = logical_lines(source)
            .map(|range| &source[range])
            .collect::<Vec<_>>();
        assert_eq!(lines, ["", "甲", "", "乙", "", "", ""]);
        assert!(logical_lines("").eq(std::iter::once(0..0)));
        assert!(!has_line_break("甲乙"));
        assert!(has_line_break(source));
    }
}
