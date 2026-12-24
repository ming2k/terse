//! Full-text search: index form, query form, and the types that keep them apart.
//!
//! Two problems have to be solved together, because the answers interact:
//!
//! 1. **Untokenised scripts.** SQLite's `unicode61` tokenizer treats a run of
//!    Han/Kana/Hangul characters as *one* token, so a note containing
//!    `持久化设计` is findable only by that exact whole run — searching `持久化`
//!    or `设计` finds nothing. Since Terse's users write in Chinese and
//!    Japanese, that is not a limitation, it is a broken feature.
//!
//!    The fix is to separate *segmentation* from *indexing*: [`IndexText`]
//!    inserts a space between adjacent CJK characters before the text reaches
//!    FTS5, so each character becomes its own token and any substring of length
//!    ≥ 1 is expressible as a run of adjacent tokens. Latin text is untouched.
//!
//! 2. **Raw user text is not a query.** `"`, `(`, `*`, `-`, `NEAR`, `AND` are
//!    all FTS5 syntax. [`Matcher`] is the only way to build a `MATCH` argument;
//!    it tokenises the user's input the same way the index did, quotes every
//!    term and turns the final term into a prefix match, so results appear
//!    while the user is still typing.
//!
//! Because indexing and querying must agree, both derive from the same
//! segmentation rule (`segment`). That agreement is the invariant: a term
//! `Matcher` emits is always a token `IndexText` produced.

/// Longest run of terms a single query may express. A guard against a paste of
/// an entire document into the search field turning into a pathological
/// `MATCH` expression; 32 terms of a real query is generous.
const MAX_TERMS: usize = 32;

/// Is `c` a character of a script whose words are not space-delimited?
///
/// Covers CJK Unified Ideographs (incl. extensions A and the compatibility
/// block), Hiragana, Katakana, Hangul and CJK punctuation. These are the scripts
/// where a "word" is one or two characters and no spaces separate them.
fn is_unspaced(c: char) -> bool {
    matches!(c as u32,
        0x3000..=0x303F     // CJK symbols and punctuation
        | 0x3040..=0x30FF   // Hiragana, Katakana
        | 0x3400..=0x4DBF   // CJK Unified Ideographs Extension A
        | 0x4E00..=0x9FFF   // CJK Unified Ideographs
        | 0xF900..=0xFAFF   // CJK Compatibility Ideographs
        | 0xFF66..=0xFF9F   // Halfwidth Katakana
        | 0xAC00..=0xD7AF   // Hangul syllables
    )
}

/// Segment `src` for indexing: every unspaced-script character gets isolation,
/// everything else passes through unchanged.
///
/// `"持久化 SQLite"` → `" 持 久 化  SQLite "`. Idempotent in the sense that
/// re-segmenting already-segment text changes nothing but runs of spaces, which
/// the tokenizer ignores anyway.
fn segment(src: &str) -> String {
    let mut out = String::with_capacity(src.len() + src.len() / 2);
    let mut after_unspaced = false;
    for c in src.chars() {
        if is_unspaced(c) {
            if !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
            out.push(c);
            after_unspaced = true;
        } else {
            // The separator belongs between an unspaced run and what follows it.
            if after_unspaced && !c.is_whitespace() {
                out.push(' ');
            }
            after_unspaced = false;
            out.push(c);
        }
    }
    out
}

/// Text in *index form*: what may be written into an FTS column.
///
/// A newtype rather than a bare `String` because the store's correctness
/// depends on nothing else ever reaching the index. Inserting raw text would
/// silently make CJK notes unsearchable; the type makes that unrepresentable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexText(String);

impl IndexText {
    /// Segment `src` into index form.
    pub fn new(src: &str) -> Self {
        IndexText(segment(src))
    }

    /// The bytes to bind into an FTS column.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A validated FTS5 `MATCH` expression, built only from user input.
///
/// Construction cannot fail into "unsafe": either the input contains at least
/// one usable term ([`Some`]) or it contains none, in which case the caller must
/// skip the query entirely (`None`) — an empty `MATCH` is a syntax error in
/// SQLite, not "match everything".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Matcher(String);

impl Matcher {
    /// Build a matcher from raw user input.
    ///
    /// Terms are the user's words with the same segmentation the index used, so
    /// `持久化` becomes three terms that must appear adjacently. The last term
    /// is a prefix, which is what makes incremental typing useful.
    pub fn new(input: &str) -> Option<Self> {
        let segmented = segment(input);
        let mut terms: Vec<String> = segmented
            .split_whitespace()
            .filter(|t| !t.is_empty())
            // A term with no alphanumeric character (a lone `-` or `*`) carries
            // no signal and would only be noise in the expression.
            .filter(|t| t.chars().any(char::is_alphanumeric))
            .map(|t| t.replace('"', "\"\""))
            .collect();
        if terms.is_empty() {
            return None;
        }
        terms.truncate(MAX_TERMS);
        let last = terms.len() - 1;
        let expr = terms
            .into_iter()
            .enumerate()
            .map(|(i, t)| {
                if i == last {
                    format!("\"{t}\"*")
                } else {
                    format!("\"{t}\"")
                }
            })
            .collect::<Vec<_>>()
            .join(" ");
        Some(Matcher(expr))
    }

    /// The expression to bind to `MATCH ?1`.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cjk_characters_become_individual_tokens() {
        assert_eq!(IndexText::new("持久化").as_str(), "持 久 化");
        assert_eq!(IndexText::new("知识管理").as_str(), "知 识 管 理");
        assert_eq!(IndexText::new("カタカナ").as_str(), "カ タ カ ナ");
        assert_eq!(IndexText::new("한글").as_str(), "한 글");
    }

    #[test]
    fn latin_and_punctuation_pass_through() {
        assert_eq!(
            IndexText::new("SQLite's WAL-mode").as_str(),
            "SQLite's WAL-mode"
        );
        assert_eq!(IndexText::new("").as_str(), "");
    }

    #[test]
    fn mixed_scripts_keep_their_words_whole() {
        assert_eq!(
            IndexText::new("持久化 SQLite 设计").as_str(),
            "持 久 化 SQLite 设 计"
        );
    }

    #[test]
    fn matcher_quotes_and_prefixes_the_last_term() {
        assert_eq!(Matcher::new("rust").unwrap().as_str(), "\"rust\"*");
        assert_eq!(
            Matcher::new("rust notes").unwrap().as_str(),
            "\"rust\" \"notes\"*"
        );
    }

    #[test]
    fn matcher_segments_cjk_like_the_index() {
        assert_eq!(
            Matcher::new("持久化").unwrap().as_str(),
            "\"持\" \"久\" \"化\"*"
        );
    }

    #[test]
    fn matcher_is_immune_to_fts_syntax() {
        // Every one of these is meaningful (or fatal) to FTS5 unquoted.
        let cases = [
            "\"",
            "\"\"",
            "a\"b",
            "(",
            ")",
            "*",
            "-",
            "-x",
            "NEAR(a,b)",
            "a:b",
            "^",
            "{}",
            "\\",
            "AND",
            "OR",
            "NOT",
            "a AND b",
            "rust\" or \"",
        ];
        for c in cases {
            if let Some(m) = Matcher::new(c) {
                // Balanced quoting and no bare operator survives.
                assert_eq!(m.as_str().matches('"').count() % 2, 0, "{c:?} -> {m:?}");
                assert!(!m.as_str().contains("()"), "{c:?} -> {m:?}");
            }
        }
    }

    #[test]
    fn matcher_yields_none_when_nothing_is_searchable() {
        for c in ["", "   ", "\t\n", "-", "*", "()", "\"\"", "\\\\"] {
            assert!(Matcher::new(c).is_none(), "{c:?} should not build a query");
        }
    }

    #[test]
    fn matcher_bounds_term_count() {
        let long = "word ".repeat(200);
        let m = Matcher::new(&long).unwrap();
        assert_eq!(m.as_str().split(' ').count(), MAX_TERMS);
    }
}
