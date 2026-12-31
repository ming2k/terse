//! Zero-dependency linear-time lexical syntax highlighter for fenced code and
//! math blocks.
//!
//! Produces sorted, non-overlapping UTF-8 byte ranges tagged with semantic
//! [`TokenKind`]s so renderers map them through theme tokens without knowing
//! any language grammar.

use std::ops::Range;

/// Semantic syntax token roles mapped to theme ink colours by `terse-render`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TokenKind {
    Keyword,
    Type,
    String,
    Number,
    Comment,
    Macro,
}

/// One highlighted token in block-body byte coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxToken {
    pub range: Range<usize>,
    pub kind: TokenKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lang {
    Rust,
    CLike,
    JsTs,
    Python,
    Go,
    Shell,
    Sql,
    Json,
    TomlYaml,
    HtmlCss,
    Latex,
}

// Only the first word of a fence info string identifies a language.
// Plain text, terminal transcripts and unknown labels need no lexical scan.
fn classify_lang(info: &str) -> Option<Lang> {
    let name = info.split_whitespace().next()?;
    Some(match name.to_ascii_lowercase().as_str() {
        "rs" | "rust" => Lang::Rust,
        "c" | "h" | "cpp" | "cc" | "cxx" | "c++" | "hpp" | "java" | "cs" | "csharp" | "zig"
        | "swift" | "kotlin" | "kt" => Lang::CLike,
        "js" | "javascript" | "jsx" | "ts" | "typescript" | "tsx" | "mjs" | "cjs" => Lang::JsTs,
        "py" | "python" | "python3" => Lang::Python,
        "go" | "golang" => Lang::Go,
        "sh" | "bash" | "zsh" | "shell" | "fish" => Lang::Shell,
        "sql" | "sqlite" | "postgres" | "mysql" => Lang::Sql,
        "json" | "jsonc" => Lang::Json,
        "toml" | "yaml" | "yml" | "ini" => Lang::TomlYaml,
        "html" | "htm" | "xml" | "svg" | "css" | "scss" => Lang::HtmlCss,
        "tex" | "latex" | "math" => Lang::Latex,
        _ => return None,
    })
}

/// Tokenise `code` for `lang` in a single $O(N)$ pass.
pub fn highlight(lang: &str, code: &str) -> Vec<SyntaxToken> {
    let Some(lang) = classify_lang(lang) else {
        return Vec::new();
    };
    if lang == Lang::Latex {
        return highlight_latex(code);
    }
    if lang == Lang::HtmlCss {
        return highlight_markup(code);
    }

    let b = code.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;

    let hash_comment = matches!(lang, Lang::Python | Lang::Shell | Lang::TomlYaml);
    let slash_comment = matches!(
        lang,
        Lang::Rust | Lang::CLike | Lang::JsTs | Lang::Go | Lang::Json
    );
    let dash_comment = lang == Lang::Sql;

    while i < b.len() {
        // Line comments: `//`, `#`, `--`.
        if (slash_comment && b[i] == b'/' && b.get(i + 1) == Some(&b'/'))
            || (hash_comment && b[i] == b'#')
            || (dash_comment && b[i] == b'-' && b.get(i + 1) == Some(&b'-'))
        {
            let start = i;
            i += 1;
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            out.push(SyntaxToken {
                range: start..i,
                kind: TokenKind::Comment,
            });
            continue;
        }

        // Block comments `/* ... */`.
        if (slash_comment || dash_comment) && b[i] == b'/' && b.get(i + 1) == Some(&b'*') {
            let start = i;
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(b.len());
            out.push(SyntaxToken {
                range: start..i,
                kind: TokenKind::Comment,
            });
            continue;
        }

        // Rust attributes `#[...]` / `#![...]` or C preprocessor `#include`..
        if (lang == Lang::Rust || lang == Lang::CLike) && b[i] == b'#' {
            let start = i;
            if lang == Lang::Rust && matches!(b.get(i + 1), Some(b'[' | b'!')) {
                i += 1;
                while i < b.len() && b[i] != b']' && b[i] != b'\n' {
                    i += 1;
                }
                if i < b.len() && b[i] == b']' {
                    i += 1;
                }
                out.push(SyntaxToken {
                    range: start..i,
                    kind: TokenKind::Macro,
                });
                continue;
            }
            if lang == Lang::CLike {
                i += 1;
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                    i += 1;
                }
                if i > start + 1 {
                    out.push(SyntaxToken {
                        range: start..i,
                        kind: TokenKind::Macro,
                    });
                    continue;
                }
            }
        }

        // Rust raw string literals: `r"..."`, `r#"..."#`, `r##"..."##`.
        if lang == Lang::Rust && b[i] == b'r' {
            if let Some(end) = match_rust_raw_string(b, i) {
                out.push(SyntaxToken {
                    range: i..end,
                    kind: TokenKind::String,
                });
                i = end;
                continue;
            }
        }

        // Strings: `"..."`, `'...'` (avoid Rust lifetimes like `'a`), `` `...` ``.
        if b[i] == b'"'
            || (b[i] == b'`' && matches!(lang, Lang::JsTs | Lang::Go | Lang::Shell))
            || (b[i] == b'\''
                && !is_rust_lifetime(lang, code, i)
                && matches!(
                    lang,
                    Lang::Python
                        | Lang::JsTs
                        | Lang::Sql
                        | Lang::Shell
                        | Lang::TomlYaml
                        | Lang::CLike
                        | Lang::Rust
                        | Lang::Go
                ))
        {
            let quote = b[i];
            let start = i;
            // Python triple-quoted strings `"""` / `'''`.
            if lang == Lang::Python && b.get(i + 1) == Some(&quote) && b.get(i + 2) == Some(&quote)
            {
                i += 3;
                while i + 2 < b.len() && !(b[i] == quote && b[i + 1] == quote && b[i + 2] == quote)
                {
                    if b[i] == b'\\' && i + 1 < b.len() {
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                i = (i + 3).min(b.len());
            } else {
                i += 1;
                while i < b.len() {
                    if b[i] == b'\\' && quote != b'`' && i + 1 < b.len() {
                        i += 2;
                        continue;
                    }
                    if b[i] == quote {
                        i += 1;
                        break;
                    }
                    if b[i] == b'\n' && quote != b'`' {
                        break;
                    }
                    i += 1;
                }
            }
            out.push(SyntaxToken {
                range: start..i,
                kind: TokenKind::String,
            });
            continue;
        }

        // Numbers: `0x...`, `0b...`, `123_456.78e-3f32`.
        if b[i].is_ascii_digit()
            && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_'))
        {
            let start = i;
            i += 1;
            while i < b.len() {
                if b[i].is_ascii_alphanumeric()
                    || b[i] == b'_'
                    || (b[i] == b'.' && b.get(i + 1).is_some_and(u8::is_ascii_digit))
                {
                    // Scientific notation exponent sign: `1e-5`, `2.5E+3`.
                    if matches!(b[i], b'e' | b'E')
                        && matches!(b.get(i + 1), Some(b'+' | b'-'))
                        && b.get(i + 2).is_some_and(u8::is_ascii_digit)
                    {
                        i += 2;
                        continue;
                    }
                    i += 1;
                } else {
                    break;
                }
            }
            // Shell arguments are words. Colouring numeric fragments splits
            // session IDs, paths and grouped counts in terminal transcripts.
            if lang != Lang::Shell {
                out.push(SyntaxToken {
                    range: start..i,
                    kind: TokenKind::Number,
                });
            }
            continue;
        }

        // Identifiers, keywords, types, Rust macros (`println!`), Python/JS decorators (`@foo`).
        if b[i] == b'@' && matches!(lang, Lang::Python | Lang::JsTs | Lang::CLike) {
            let start = i;
            i += 1;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'.') {
                i += 1;
            }
            if i > start + 1 {
                out.push(SyntaxToken {
                    range: start..i,
                    kind: TokenKind::Macro,
                });
                continue;
            }
        }

        if b[i].is_ascii_alphabetic() || b[i] == b'_' {
            let start = i;
            i += 1;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            let word = &code[start..i];
            if lang == Lang::Rust && b.get(i) == Some(&b'!') {
                i += 1;
                out.push(SyntaxToken {
                    range: start..i,
                    kind: TokenKind::Macro,
                });
            } else if is_keyword(lang, word) {
                out.push(SyntaxToken {
                    range: start..i,
                    kind: TokenKind::Keyword,
                });
            } else if is_type(lang, word) {
                out.push(SyntaxToken {
                    range: start..i,
                    kind: TokenKind::Type,
                });
            }
            continue;
        }

        // Advance cleanly past any non-ASCII UTF-8 character.
        let Some(ch) = code[i..].chars().next() else {
            break;
        };
        i += ch.len_utf8();
    }

    out
}

fn match_rust_raw_string(b: &[u8], start: usize) -> Option<usize> {
    let mut k = start + 1;
    let mut hashes = 0usize;
    while k < b.len() && b[k] == b'#' {
        hashes += 1;
        k += 1;
    }
    if b.get(k) != Some(&b'"') {
        return None;
    }
    k += 1;
    while k < b.len() {
        if b[k] == b'"' {
            let mut matched = 0usize;
            while matched < hashes && b.get(k + 1 + matched) == Some(&b'#') {
                matched += 1;
            }
            if matched == hashes {
                return Some(k + 1 + hashes);
            }
        }
        k += 1;
    }
    Some(b.len())
}

fn is_rust_lifetime(lang: Lang, code: &str, i: usize) -> bool {
    if lang != Lang::Rust {
        return false;
    }
    let b = code.as_bytes();
    // Escaped char literals (`'\n'`, `'\x7f'`, `'\u{1F600}'`) are not lifetimes.
    if b.get(i + 1) == Some(&b'\\') {
        return false;
    }
    // Single-codepoint char literal (`'a'`, `'中'`) closes immediately after one char.
    let Some(ch) = code.get(i + 1..).and_then(|s| s.chars().next()) else {
        return true;
    };
    b.get(i + 1 + ch.len_utf8()) != Some(&b'\'')
}

fn highlight_latex(code: &str) -> Vec<SyntaxToken> {
    let b = code.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let start = i;
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            out.push(SyntaxToken {
                range: start..i,
                kind: TokenKind::Comment,
            });
            continue;
        }
        if b[i] == b'\\' {
            let start = i;
            i += 1;
            if i < b.len() && b[i].is_ascii_alphabetic() {
                while i < b.len() && b[i].is_ascii_alphabetic() {
                    i += 1;
                }
            } else if i < b.len() {
                i += 1;
            }
            out.push(SyntaxToken {
                range: start..i,
                kind: TokenKind::Keyword,
            });
            continue;
        }
        if b[i].is_ascii_digit() {
            let start = i;
            while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'.') {
                i += 1;
            }
            out.push(SyntaxToken {
                range: start..i,
                kind: TokenKind::Number,
            });
            continue;
        }
        let Some(ch) = code[i..].chars().next() else {
            break;
        };
        i += ch.len_utf8();
    }
    out
}

fn highlight_markup(code: &str) -> Vec<SyntaxToken> {
    let b = code.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if code[i..].starts_with("<!--") {
            let start = i;
            let end = code[i + 4..].find("-->").map_or(b.len(), |k| i + 4 + k + 3);
            out.push(SyntaxToken {
                range: start..end,
                kind: TokenKind::Comment,
            });
            i = end;
            continue;
        }
        if code[i..].starts_with("/*") {
            let start = i;
            let end = code[i + 2..].find("*/").map_or(b.len(), |k| i + 2 + k + 2);
            out.push(SyntaxToken {
                range: start..end,
                kind: TokenKind::Comment,
            });
            i = end;
            continue;
        }
        if b[i] == b'"' || b[i] == b'\'' {
            let q = b[i];
            let start = i;
            i += 1;
            while i < b.len() && b[i] != q && b[i] != b'\n' {
                if b[i] == b'\\' && i + 1 < b.len() {
                    i += 2;
                } else {
                    i += 1;
                }
            }
            if i < b.len() && b[i] == q {
                i += 1;
            }
            out.push(SyntaxToken {
                range: start..i,
                kind: TokenKind::String,
            });
            continue;
        }
        if b[i] == b'<' {
            let mut k = i + 1;
            if k < b.len() && b[k] == b'/' {
                k += 1;
            }
            let tag_start = k;
            while k < b.len() && (b[k].is_ascii_alphanumeric() || b[k] == b'-' || b[k] == b'_') {
                k += 1;
            }
            if k > tag_start {
                out.push(SyntaxToken {
                    range: tag_start..k,
                    kind: TokenKind::Keyword,
                });
                i = k;
                continue;
            }
        }
        let Some(ch) = code[i..].chars().next() else {
            break;
        };
        i += ch.len_utf8();
    }
    out
}

fn is_keyword(lang: Lang, w: &str) -> bool {
    match lang {
        Lang::Rust => matches!(
            w,
            "as" | "async"
                | "await"
                | "break"
                | "const"
                | "continue"
                | "crate"
                | "dyn"
                | "else"
                | "enum"
                | "extern"
                | "false"
                | "fn"
                | "for"
                | "if"
                | "impl"
                | "in"
                | "let"
                | "loop"
                | "match"
                | "mod"
                | "move"
                | "mut"
                | "pub"
                | "ref"
                | "return"
                | "self"
                | "Self"
                | "static"
                | "struct"
                | "super"
                | "trait"
                | "true"
                | "type"
                | "unsafe"
                | "use"
                | "where"
                | "while"
        ),
        Lang::CLike => matches!(
            w,
            "auto"
                | "break"
                | "case"
                | "catch"
                | "class"
                | "const"
                | "constexpr"
                | "continue"
                | "default"
                | "delete"
                | "do"
                | "else"
                | "enum"
                | "extern"
                | "false"
                | "final"
                | "for"
                | "if"
                | "import"
                | "inline"
                | "interface"
                | "namespace"
                | "new"
                | "null"
                | "nullptr"
                | "override"
                | "package"
                | "private"
                | "protected"
                | "public"
                | "return"
                | "sizeof"
                | "static"
                | "struct"
                | "switch"
                | "template"
                | "this"
                | "throw"
                | "true"
                | "try"
                | "typedef"
                | "typename"
                | "union"
                | "using"
                | "virtual"
                | "void"
                | "volatile"
                | "while"
        ),
        Lang::JsTs => matches!(
            w,
            "as" | "async"
                | "await"
                | "break"
                | "case"
                | "catch"
                | "class"
                | "const"
                | "continue"
                | "default"
                | "delete"
                | "do"
                | "else"
                | "enum"
                | "export"
                | "extends"
                | "false"
                | "finally"
                | "for"
                | "from"
                | "function"
                | "if"
                | "implements"
                | "import"
                | "in"
                | "instanceof"
                | "interface"
                | "let"
                | "new"
                | "null"
                | "of"
                | "private"
                | "protected"
                | "public"
                | "readonly"
                | "return"
                | "static"
                | "super"
                | "switch"
                | "this"
                | "throw"
                | "true"
                | "try"
                | "type"
                | "typeof"
                | "undefined"
                | "var"
                | "void"
                | "while"
                | "yield"
        ),
        Lang::Python => matches!(
            w,
            "and"
                | "as"
                | "assert"
                | "async"
                | "await"
                | "break"
                | "class"
                | "continue"
                | "def"
                | "del"
                | "elif"
                | "else"
                | "except"
                | "False"
                | "finally"
                | "for"
                | "from"
                | "global"
                | "if"
                | "import"
                | "in"
                | "is"
                | "lambda"
                | "None"
                | "nonlocal"
                | "not"
                | "or"
                | "pass"
                | "raise"
                | "return"
                | "True"
                | "try"
                | "while"
                | "with"
                | "yield"
        ),
        Lang::Go => matches!(
            w,
            "break"
                | "case"
                | "chan"
                | "const"
                | "continue"
                | "default"
                | "defer"
                | "else"
                | "fallthrough"
                | "false"
                | "for"
                | "func"
                | "go"
                | "goto"
                | "if"
                | "import"
                | "interface"
                | "map"
                | "nil"
                | "package"
                | "range"
                | "return"
                | "select"
                | "struct"
                | "switch"
                | "true"
                | "type"
                | "var"
        ),
        Lang::Shell => matches!(
            w,
            "case"
                | "do"
                | "done"
                | "elif"
                | "else"
                | "esac"
                | "export"
                | "fi"
                | "for"
                | "function"
                | "if"
                | "in"
                | "local"
                | "return"
                | "then"
                | "until"
                | "while"
        ),
        Lang::Sql => {
            let up = w.to_ascii_uppercase();
            matches!(
                up.as_str(),
                "SELECT"
                    | "FROM"
                    | "WHERE"
                    | "INSERT"
                    | "INTO"
                    | "VALUES"
                    | "UPDATE"
                    | "SET"
                    | "DELETE"
                    | "CREATE"
                    | "TABLE"
                    | "INDEX"
                    | "DROP"
                    | "ALTER"
                    | "JOIN"
                    | "LEFT"
                    | "RIGHT"
                    | "INNER"
                    | "OUTER"
                    | "ON"
                    | "AND"
                    | "OR"
                    | "NOT"
                    | "NULL"
                    | "IS"
                    | "IN"
                    | "AS"
                    | "ORDER"
                    | "BY"
                    | "GROUP"
                    | "HAVING"
                    | "LIMIT"
                    | "DISTINCT"
                    | "PRIMARY"
                    | "KEY"
                    | "BEGIN"
                    | "COMMIT"
                    | "ROLLBACK"
                    | "PRAGMA"
                    | "UNION"
                    | "CASE"
                    | "WHEN"
                    | "THEN"
                    | "ELSE"
                    | "END"
                    | "EXISTS"
                    | "RETURNING"
            )
        }
        Lang::Json | Lang::TomlYaml => matches!(w, "true" | "false" | "null" | "yes" | "no"),
        Lang::HtmlCss | Lang::Latex => false,
    }
}

fn is_type(lang: Lang, w: &str) -> bool {
    match lang {
        Lang::Rust => matches!(
            w,
            "bool"
                | "char"
                | "str"
                | "u8"
                | "u16"
                | "u32"
                | "u64"
                | "u128"
                | "usize"
                | "i8"
                | "i16"
                | "i32"
                | "i64"
                | "i128"
                | "isize"
                | "f32"
                | "f64"
                | "String"
                | "Vec"
                | "Option"
                | "Result"
                | "Box"
                | "Arc"
                | "Rc"
                | "HashMap"
                | "HashSet"
                | "BTreeMap"
                | "BTreeSet"
                | "Path"
                | "PathBuf"
                | "Some"
                | "None"
                | "Ok"
                | "Err"
        ),
        Lang::CLike => matches!(
            w,
            "bool"
                | "char"
                | "short"
                | "int"
                | "long"
                | "float"
                | "double"
                | "signed"
                | "unsigned"
                | "size_t"
                | "uint8_t"
                | "uint16_t"
                | "uint32_t"
                | "uint64_t"
                | "int8_t"
                | "int16_t"
                | "int32_t"
                | "int64_t"
                | "string"
                | "String"
                | "vector"
        ),
        Lang::JsTs => matches!(
            w,
            "string"
                | "number"
                | "boolean"
                | "any"
                | "unknown"
                | "never"
                | "object"
                | "Promise"
                | "Array"
                | "Map"
                | "Set"
                | "Record"
        ),
        Lang::Python => matches!(
            w,
            "int" | "float" | "str" | "bool" | "bytes" | "list" | "dict" | "set" | "tuple"
        ),
        Lang::Go => matches!(
            w,
            "bool"
                | "byte"
                | "rune"
                | "string"
                | "error"
                | "any"
                | "int"
                | "int8"
                | "int16"
                | "int32"
                | "int64"
                | "uint"
                | "uint8"
                | "uint16"
                | "uint32"
                | "uint64"
                | "uintptr"
                | "float32"
                | "float64"
        ),
        Lang::Sql => {
            let up = w.to_ascii_uppercase();
            matches!(
                up.as_str(),
                "INTEGER" | "INT" | "TEXT" | "BLOB" | "REAL" | "VARCHAR" | "BOOLEAN" | "TIMESTAMP"
            )
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untyped_and_unknown_fences_leave_transcripts_unstyled() {
        let output = "let x = \"test\" // 42\nresume 01a2bb58-3ded-7750-9126\nTotal 4,843,895";
        for label in [
            "",
            "  ",
            "text",
            "plaintext",
            "log",
            "output",
            "console",
            "unknown rust",
        ] {
            assert!(highlight(label, output).is_empty(), "{label:?}");
        }
    }

    #[test]
    fn shell_commands_keep_syntax_without_fragmenting_arguments() {
        let src = "export DIR=\"$HOME\"\nresume 01a2bb58-3ded-7750-9126\nTotal 4,843,895 # done";
        for label in ["sh", "BASH", "shell", "zsh"] {
            let tokens: Vec<_> = highlight(label, src)
                .into_iter()
                .map(|t| (&src[t.range], t.kind))
                .collect();
            assert_eq!(
                tokens,
                [
                    ("export", TokenKind::Keyword),
                    ("\"$HOME\"", TokenKind::String),
                    ("# done", TokenKind::Comment)
                ]
            );
        }
    }

    #[test]
    fn language_metadata_does_not_disable_highlighting() {
        for label in ["rust", "python", "javascript"] {
            let code = "x = 42";
            assert_eq!(
                highlight(&format!(" {label} linenos"), code),
                [SyntaxToken {
                    range: 4..6,
                    kind: TokenKind::Number
                }]
            );
        }
    }

    #[test]
    fn highlights_rust_keywords_strings_comments_and_macros() {
        let code = "fn main() {\n    // greet\n    let x: usize = 42;\n    println!(\"hi\");\n}";
        let toks = highlight("rust", code);
        let mapped: Vec<(&str, TokenKind)> = toks
            .iter()
            .map(|t| (&code[t.range.clone()], t.kind))
            .collect();
        assert!(mapped.contains(&("fn", TokenKind::Keyword)));
        assert!(mapped.contains(&("// greet", TokenKind::Comment)));
        assert!(mapped.contains(&("let", TokenKind::Keyword)));
        assert!(mapped.contains(&("usize", TokenKind::Type)));
        assert!(mapped.contains(&("42", TokenKind::Number)));
        assert!(mapped.contains(&("println!", TokenKind::Macro)));
        assert!(mapped.contains(&("\"hi\"", TokenKind::String)));
    }

    #[test]
    fn rust_lifetimes_do_not_consume_rest_of_line_as_string() {
        let code = "fn foo<'a>(s: &'a str) -> (char, &str, f64) { ('中', r#\"a \"b\"\"#, 1.5e-3) }";
        let toks = highlight("rust", code);
        let strings: Vec<&str> = toks
            .iter()
            .filter(|t| t.kind == TokenKind::String)
            .map(|t| &code[t.range.clone()])
            .collect();
        assert_eq!(strings, vec!["'中'", "r#\"a \"b\"\"#"]);
        assert!(
            toks.iter()
                .any(|t| &code[t.range.clone()] == "1.5e-3" && t.kind == TokenKind::Number)
        );
        assert!(
            toks.iter()
                .any(|t| &code[t.range.clone()] == "str" && t.kind == TokenKind::Type)
        );
    }

    #[test]
    fn tokens_are_sorted_disjoint_and_utf8_safe() {
        let code = "let 标题 = \"中文\\n\"; // 注释\n";
        let toks = highlight("rust", code);
        for w in toks.windows(2) {
            assert!(w[0].range.end <= w[1].range.start);
        }
        for t in &toks {
            assert!(code.is_char_boundary(t.range.start));
            assert!(code.is_char_boundary(t.range.end));
        }
    }
}
