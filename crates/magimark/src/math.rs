//! Pure-Rust LaTeX math symbol projection and display-math box tree.
//!
//! Keeps `magimark` zero-dependency while giving both inline `$...$` and
//! display `$$...$$` genuine mathematical typography in preview mode. Source
//! bytes remain authoritative: touching a math span or block immediately
//! reveals the exact LaTeX source.

use std::ops::Range;

/// One source-to-Unicode substitution inside an unfocused inline `$...$` span.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MathSub {
    /// Byte range relative to the math inner text.
    pub range: Range<usize>,
    /// Unicode display replacement.
    pub display: String,
}

/// One visual node in a parsed display-math line (`$$...$$`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MathNode {
    /// Ordinary italic math variable / symbol text.
    Text(String),
    /// Upright (roman) math text: digits, operators, punctuation, `\text{...}`,
    /// `\mathrm{...}`, and standard named functions (`sin`, `cos`, `log`, `lim`).
    Roman(String),
    /// Structured sub-expression group `{ ... }` preserving inner 2D nodes
    /// (e.g. `{\frac{a}{b}}^2`).
    Group(Vec<MathNode>),
    /// Stacked fraction `\frac{num}{den}`.
    Frac {
        num: Vec<MathNode>,
        den: Vec<MathNode>,
    },
    /// Square or nth root `\sqrt[index]{body}` with vinculum bar.
    Sqrt {
        index: Option<Vec<MathNode>>,
        body: Vec<MathNode>,
    },
    /// Base expression with optional superscript and/or subscript.
    Script {
        base: Box<MathNode>,
        sup: Option<Vec<MathNode>>,
        sub: Option<Vec<MathNode>>,
    },
}

/// Compute disjoint, sorted Unicode substitutions for an unfocused inline math
/// body (`$...$`), covering common LaTeX symbols, `\mathbb{...}`, and simple
/// Unicode superscripts/subscripts (`x^2`, `x_i`, `x^{n+1}`).
pub fn inline_substitutions(latex: &str) -> Vec<MathSub> {
    let mut out = Vec::new();
    let b = latex.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' {
            // Double backslash `\\` is a line-break / escaped backslash: skip
            // both bytes so the second `\` never consumes the next token.
            if b.get(i + 1) == Some(&b'\\') {
                i += 2;
                continue;
            }
            if let Some((end, rep)) = parse_command(latex, i) {
                out.push(MathSub {
                    range: i..end,
                    display: rep,
                });
                i = end;
                continue;
            }
            i += 1;
            continue;
        }
        if b[i] == b'^' || b[i] == b'_' {
            let is_sup = b[i] == b'^';
            if let Some((end, rep)) = parse_unicode_script(latex, i, is_sup) {
                out.push(MathSub {
                    range: i..end,
                    display: rep,
                });
                i = end;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// Parse a display-math body (`$$...$$`) into lines of structured [`MathNode`]s
/// for centered preview rendering. Splits lines on `\n` and LaTeX `\\`.
pub fn parse_display_math(latex: &str) -> Vec<Vec<MathNode>> {
    let mut lines = Vec::new();
    let mut current = String::new();
    let b = latex.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\n' {
            let trimmed = current.trim();
            if !trimmed.is_empty() {
                lines.push(parse_nodes(trimmed));
            }
            current.clear();
            i += 1;
        } else if b[i] == b'\\' && b.get(i + 1) == Some(&b'\\') {
            let trimmed = current.trim();
            if !trimmed.is_empty() {
                lines.push(parse_nodes(trimmed));
            }
            current.clear();
            i += 2;
        } else {
            let Some(ch) = latex[i..].chars().next() else {
                break;
            };
            current.push(ch);
            i += ch.len_utf8();
        }
    }
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        lines.push(parse_nodes(trimmed));
    }
    if lines.is_empty() {
        lines.push(vec![MathNode::Text(String::new())]);
    }
    lines
}

fn parse_nodes(input: &str) -> Vec<MathNode> {
    let mut p = Parser { s: input, i: 0 };
    p.parse_seq(None)
}

struct Parser<'a> {
    s: &'a str,
    i: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<u8> {
        self.s.as_bytes().get(self.i).copied()
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\r') {
                self.i += 1;
            } else {
                break;
            }
        }
    }

    fn parse_seq(&mut self, stop: Option<u8>) -> Vec<MathNode> {
        let mut nodes: Vec<MathNode> = Vec::new();
        while let Some(b) = self.peek() {
            if Some(b) == stop {
                self.i += 1;
                break;
            }
            if b == b'^' || b == b'_' {
                let is_sup = b == b'^';
                self.i += 1;
                let arg = self.parse_group_or_atom();
                let base = nodes.pop().unwrap_or_else(|| MathNode::Text(String::new()));
                let merged = match base {
                    MathNode::Script {
                        base: inner,
                        mut sup,
                        mut sub,
                    } => {
                        if is_sup {
                            sup = Some(arg);
                        } else {
                            sub = Some(arg);
                        }
                        MathNode::Script {
                            base: inner,
                            sup,
                            sub,
                        }
                    }
                    other => MathNode::Script {
                        base: Box::new(other),
                        sup: is_sup.then_some(arg.clone()),
                        sub: (!is_sup).then_some(arg),
                    },
                };
                nodes.push(merged);
                continue;
            }
            if let Some(node) = self.parse_atom() {
                // Coalesce adjacent plain Text/Roman nodes only when not
                // followed by `^`/`_` so scripts attach to a single token.
                let next_is_script = matches!(self.peek(), Some(b'^' | b'_'));
                if !next_is_script {
                    match (nodes.last_mut(), &node) {
                        (Some(MathNode::Text(prev)), MathNode::Text(t)) => {
                            prev.push_str(t);
                            continue;
                        }
                        (Some(MathNode::Roman(prev)), MathNode::Roman(t)) => {
                            prev.push_str(t);
                            continue;
                        }
                        _ => {}
                    }
                }
                nodes.push(node);
            }
        }
        nodes
    }

    fn parse_group_or_atom(&mut self) -> Vec<MathNode> {
        self.skip_ws();
        if self.peek() == Some(b'{') {
            self.i += 1;
            self.parse_seq(Some(b'}'))
        } else {
            self.parse_atom().into_iter().collect()
        }
    }

    fn parse_atom(&mut self) -> Option<MathNode> {
        let b = self.peek()?;
        if b == b'{' {
            self.i += 1;
            let mut inner = self.parse_seq(Some(b'}'));
            return match inner.len() {
                0 => None,
                1 => inner.pop(),
                _ => Some(MathNode::Group(inner)),
            };
        }
        if b == b'\\' {
            let cmd_start = self.i + 1;
            let cmd_end = cmd_start
                + self.s[cmd_start..]
                    .bytes()
                    .take_while(|c| c.is_ascii_alphabetic())
                    .count();
            let cmd = &self.s[cmd_start..cmd_end];
            if matches!(cmd, "frac" | "dfrac" | "tfrac") {
                self.i = cmd_end;
                let num = self.parse_group_or_atom();
                let den = self.parse_group_or_atom();
                return Some(MathNode::Frac { num, den });
            }
            if cmd == "sqrt" {
                self.i = cmd_end;
                self.skip_ws();
                let index = if self.peek() == Some(b'[') {
                    self.i += 1;
                    Some(self.parse_seq(Some(b']')))
                } else {
                    None
                };
                let body = self.parse_group_or_atom();
                return Some(MathNode::Sqrt { index, body });
            }
            if matches!(cmd, "left" | "right" | "big" | "Big" | "bigg" | "Bigg") {
                self.i = cmd_end;
                self.skip_ws();
                if self.peek() == Some(b'.') {
                    self.i += 1;
                    return None;
                }
                return self.parse_atom();
            }
            if matches!(cmd, "text" | "mathrm" | "mathbf" | "operatorname") {
                self.i = cmd_end;
                let inner = self.parse_group_or_atom();
                return Some(MathNode::Roman(render_nodes_plain(&inner)));
            }
            if cmd == "mathit" {
                self.i = cmd_end;
                let inner = self.parse_group_or_atom();
                return Some(MathNode::Text(render_nodes_plain(&inner)));
            }
            if is_roman_operator(cmd) {
                self.i = cmd_end;
                return Some(MathNode::Roman(cmd.to_string()));
            }
            if let Some((end, rep)) = parse_command(self.s, self.i) {
                self.i = end;
                return Some(MathNode::Roman(rep));
            }
            let end = if cmd_end > cmd_start {
                cmd_end
            } else {
                (self.i + 1).min(self.s.len())
            };
            let raw = self.s[self.i..end].to_string();
            self.i = end;
            return Some(MathNode::Roman(raw));
        }
        let ch = self.s[self.i..].chars().next()?;
        self.i += ch.len_utf8();
        if ch.is_ascii_alphabetic() {
            Some(MathNode::Text(ch.to_string()))
        } else {
            let text = match ch {
                '-' => "−".to_string(),
                _ => ch.to_string(),
            };
            Some(MathNode::Roman(text))
        }
    }
}

fn is_roman_operator(cmd: &str) -> bool {
    matches!(
        cmd,
        "sin"
            | "cos"
            | "tan"
            | "cot"
            | "sec"
            | "csc"
            | "arcsin"
            | "arccos"
            | "arctan"
            | "sinh"
            | "cosh"
            | "tanh"
            | "log"
            | "ln"
            | "exp"
            | "lim"
            | "sup"
            | "inf"
            | "max"
            | "min"
            | "arg"
            | "deg"
            | "det"
            | "dim"
            | "gcd"
            | "hom"
            | "ker"
            | "Pr"
            | "mod"
    )
}

fn render_nodes_plain(nodes: &[MathNode]) -> String {
    let mut out = String::new();
    for n in nodes {
        match n {
            MathNode::Text(s) | MathNode::Roman(s) => out.push_str(s),
            MathNode::Group(inner) => out.push_str(&render_nodes_plain(inner)),
            MathNode::Frac { num, den } => {
                out.push_str(&render_nodes_plain(num));
                out.push('/');
                out.push_str(&render_nodes_plain(den));
            }
            MathNode::Sqrt { index, body } => {
                if let Some(idx) = index {
                    out.push_str(&render_nodes_plain(idx));
                }
                out.push('√');
                out.push('(');
                out.push_str(&render_nodes_plain(body));
                out.push(')');
            }
            MathNode::Script { base, sup, sub } => {
                out.push_str(&render_nodes_plain(std::slice::from_ref(base.as_ref())));
                if let Some(s) = sup {
                    out.push('^');
                    out.push_str(&render_nodes_plain(s));
                }
                if let Some(s) = sub {
                    out.push('_');
                    out.push_str(&render_nodes_plain(s));
                }
            }
        }
    }
    out
}

fn parse_command(s: &str, start: usize) -> Option<(usize, String)> {
    let rest = &s[start + 1..];
    let first = rest.as_bytes().first().copied()?;
    // Single-character escaped symbol commands: `\,`, `\;`, `\ `, `\{`, `\}`, `\%`, `\|`.
    if !first.is_ascii_alphabetic() {
        let rep = match first {
            b',' | b';' | b':' | b' ' => "\u{2009}",
            b'!' => "",
            b'{' => "{",
            b'}' => "}",
            b'%' => "%",
            b'|' => "‖",
            b'_' => "_",
            b'$' => "$",
            _ => return None,
        };
        return Some((start + 2, rep.to_string()));
    }
    let len = rest.bytes().take_while(|b| b.is_ascii_alphabetic()).count();
    let cmd = &rest[..len];
    let end = start + 1 + len;

    // Blackboard bold `\mathbb{R}` etc.
    if cmd == "mathbb" {
        let after = &s[end..];
        if let Some(inner) = after.strip_prefix('{') {
            if let Some(close) = inner.find('}') {
                let sym = match inner[..close].trim() {
                    "R" => "ℝ",
                    "N" => "ℕ",
                    "Z" => "ℤ",
                    "Q" => "ℚ",
                    "C" => "ℂ",
                    "E" => "𝔼",
                    "P" => "ℙ",
                    _ => return None,
                };
                return Some((end + 1 + close + 1, sym.to_string()));
            }
        }
        return None;
    }

    let sym = latex_symbol(cmd)?;
    // Swallow a single separating space after a named command when followed by
    // an alphabetic letter? No — keep spaces explicit so `a \in B` keeps its
    // breathing room!
    Some((end, sym.to_string()))
}

fn parse_unicode_script(s: &str, start: usize, is_sup: bool) -> Option<(usize, String)> {
    let rest = &s[start + 1..];
    let (inner, end) = if let Some(after) = rest.strip_prefix('{') {
        let close = after.find('}')?;
        (&after[..close], start + 2 + close + 1)
    } else {
        let ch = rest.chars().next()?;
        if ch.is_whitespace() || ch == '\\' || ch == '{' || ch == '}' {
            return None;
        }
        (&rest[..ch.len_utf8()], start + 1 + ch.len_utf8())
    };
    if inner.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(inner.len() * 3);
    for ch in inner.chars() {
        let mapped = if is_sup {
            unicode_sup(ch)?
        } else {
            unicode_sub(ch)?
        };
        out.push(mapped);
    }
    Some((end, out))
}

fn unicode_sup(c: char) -> Option<char> {
    Some(match c {
        '0' => '⁰',
        '1' => '¹',
        '2' => '²',
        '3' => '³',
        '4' => '⁴',
        '5' => '⁵',
        '6' => '⁶',
        '7' => '⁷',
        '8' => '⁸',
        '9' => '⁹',
        '+' => '⁺',
        '-' => '⁻',
        '=' => '⁼',
        '(' => '⁽',
        ')' => '⁾',
        'n' => 'ⁿ',
        'i' => 'ⁱ',
        'x' => 'ˣ',
        'y' => 'ʸ',
        'k' => 'ᵏ',
        'T' => 'ᵀ',
        _ => return None,
    })
}

fn unicode_sub(c: char) -> Option<char> {
    Some(match c {
        '0' => '₀',
        '1' => '₁',
        '2' => '₂',
        '3' => '₃',
        '4' => '₄',
        '5' => '₅',
        '6' => '₆',
        '7' => '₇',
        '8' => '₈',
        '9' => '₉',
        '+' => '₊',
        '-' => '₋',
        '=' => '₌',
        '(' => '₍',
        ')' => '₎',
        'a' => 'ₐ',
        'e' => 'ₑ',
        'h' => 'ₕ',
        'i' => 'ᵢ',
        'j' => 'ⱼ',
        'k' => 'ₖ',
        'l' => 'ₗ',
        'm' => 'ₘ',
        'n' => 'ₙ',
        'o' => 'ₒ',
        'p' => 'ₚ',
        'r' => 'ᵣ',
        's' => 'ₛ',
        't' => 'ₜ',
        'u' => 'ᵤ',
        'v' => 'ᵥ',
        'x' => 'ₓ',
        _ => return None,
    })
}

fn latex_symbol(cmd: &str) -> Option<&'static str> {
    Some(match cmd {
        // Greek lowercase
        "alpha" => "α",
        "beta" => "β",
        "gamma" => "γ",
        "delta" => "δ",
        "epsilon" | "varepsilon" => "ε",
        "zeta" => "ζ",
        "eta" => "η",
        "theta" | "vartheta" => "θ",
        "iota" => "ι",
        "kappa" => "κ",
        "lambda" => "λ",
        "mu" => "μ",
        "nu" => "ν",
        "xi" => "ξ",
        "pi" | "varpi" => "π",
        "rho" | "varrho" => "ρ",
        "sigma" | "varsigma" => "σ",
        "tau" => "τ",
        "upsilon" => "υ",
        "phi" => "ϕ",
        "varphi" => "φ",
        "chi" => "χ",
        "psi" => "ψ",
        "omega" => "ω",
        // Greek uppercase
        "Gamma" => "Γ",
        "Delta" => "Δ",
        "Theta" => "Θ",
        "Lambda" => "Λ",
        "Xi" => "Ξ",
        "Pi" => "Π",
        "Sigma" => "Σ",
        "Upsilon" => "Υ",
        "Phi" => "Φ",
        "Psi" => "Ψ",
        "Omega" => "Ω",
        // Big operators & calculus
        "sum" => "∑",
        "prod" => "∏",
        "coprod" => "∐",
        "int" => "∫",
        "iint" => "∬",
        "iiint" => "∭",
        "oint" => "∮",
        "partial" => "∂",
        "nabla" => "∇",
        "infty" => "∞",
        "sqrt" => "√",
        // Arithmetic & relations
        "pm" => "±",
        "mp" => "∓",
        "times" => "×",
        "cdot" => "·",
        "div" => "÷",
        "circ" => "∘",
        "oplus" => "⊕",
        "otimes" => "⊗",
        "le" | "leq" => "≤",
        "ge" | "geq" => "≥",
        "ne" | "neq" => "≠",
        "approx" => "≈",
        "equiv" => "≡",
        "sim" => "∼",
        "simeq" => "≃",
        "cong" => "≅",
        "propto" => "∝",
        "ll" => "≪",
        "gg" => "≫",
        // Arrows
        "to" | "rightarrow" => "→",
        "leftarrow" => "←",
        "leftrightarrow" => "↔",
        "Rightarrow" | "implies" => "⇒",
        "Leftarrow" => "⇐",
        "Leftrightarrow" | "iff" => "⇔",
        "mapsto" => "↦",
        "uparrow" => "↑",
        "downarrow" => "↓",
        // Logic & sets
        "in" => "∈",
        "notin" => "∉",
        "ni" => "∋",
        "subset" => "⊂",
        "subseteq" => "⊆",
        "supset" => "⊃",
        "supseteq" => "⊇",
        "cup" | "bigcup" => "∪",
        "cap" | "bigcap" => "∩",
        "emptyset" | "varnothing" => "∅",
        "forall" => "∀",
        "exists" => "∃",
        "nexists" => "∄",
        "neg" | "lnot" => "¬",
        "land" | "wedge" => "∧",
        "lor" | "vee" => "∨",
        "top" => "⊤",
        "bot" | "perp" => "⊥",
        "parallel" => "∥",
        // Misc
        "dots" | "ldots" => "…",
        "cdots" => "⋯",
        "vdots" => "⋮",
        "ddots" => "⋱",
        "therefore" => "∴",
        "because" => "∵",
        "angle" => "∠",
        "degree" => "°",
        "hbar" => "ℏ",
        "ell" => "ℓ",
        "Re" => "ℜ",
        "Im" => "ℑ",
        "aleph" => "ℵ",
        "langle" => "⟨",
        "rangle" => "⟩",
        "lceil" => "⌈",
        "rceil" => "⌉",
        "lfloor" => "⌊",
        "rfloor" => "⌋",
        "quad" => "  ",
        "qquad" => "    ",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_substitutions_map_greek_operators_and_scripts() {
        let src = r"\alpha x^2 + \beta_i \le \infty";
        let subs = inline_substitutions(src);
        let mut out = String::new();
        let mut cur = 0;
        for s in subs {
            out.push_str(&src[cur..s.range.start]);
            out.push_str(&s.display);
            cur = s.range.end;
        }
        out.push_str(&src[cur..]);
        assert_eq!(out, "α x² + βᵢ ≤ ∞");
    }

    #[test]
    fn display_math_parses_frac_sqrt_and_scripts() {
        let lines = parse_display_math(r"\frac{-b \pm \sqrt[3]{b^2 - 4ac}}{2a}");
        assert_eq!(lines.len(), 1);
        assert!(matches!(lines[0][0], MathNode::Frac { .. }));

        // Braced groups preserve nested 2D structures instead of flattening to text.
        let grouped = parse_display_math(r"{\frac{a}{b} + 1}^2");
        assert_eq!(grouped.len(), 1);
        match &grouped[0][0] {
            MathNode::Script { base, .. } => {
                assert!(matches!(
                    base.as_ref(),
                    MathNode::Group(v) if matches!(v[0], MathNode::Frac { .. })
                ));
            }
            other => panic!("expected Script(Group(Frac..)), got {other:?}"),
        }

        // Double backslash in inline math never corrupts following space.
        assert!(inline_substitutions(r"a \\ b").is_empty());
    }
}
