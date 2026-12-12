//! Lightweight hand-rolled syntax highlighting (no syntect): a small
//! tokenizer for Rust, TypeScript/JavaScript, Python and a generic
//! fallback (JSON/TOML/Markdown/others). Also word-level diff ranges.

use std::ops::Range;

use eframe::egui::Color32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Rust,
    TypeScript,
    Python,
    Generic,
}

impl Language {
    pub fn from_path(path: &str) -> Self {
        let lower = path.to_ascii_lowercase();
        let ext = lower.rsplit('.').next().unwrap_or("");
        match ext {
            "rs" => Self::Rust,
            "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" => Self::TypeScript,
            "py" | "pyi" => Self::Python,
            _ => Self::Generic,
        }
    }

    fn keywords(&self) -> &'static [&'static str] {
        match self {
            Self::Rust => &[
                "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else",
                "enum", "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop", "match",
                "mod", "move", "mut", "pub", "ref", "return", "self", "Self", "static", "struct",
                "super", "trait", "true", "type", "unsafe", "use", "where", "while",
            ],
            Self::TypeScript => &[
                "async",
                "await",
                "break",
                "case",
                "catch",
                "class",
                "const",
                "continue",
                "default",
                "delete",
                "do",
                "else",
                "export",
                "extends",
                "false",
                "finally",
                "for",
                "from",
                "function",
                "if",
                "import",
                "in",
                "instanceof",
                "interface",
                "let",
                "new",
                "null",
                "of",
                "private",
                "protected",
                "public",
                "readonly",
                "return",
                "static",
                "super",
                "switch",
                "this",
                "throw",
                "true",
                "try",
                "type",
                "typeof",
                "undefined",
                "var",
                "void",
                "while",
                "yield",
                "enum",
                "implements",
                "abstract",
                "as",
                "keyof",
            ],
            Self::Python => &[
                "and", "as", "assert", "async", "await", "break", "class", "continue", "def",
                "del", "elif", "else", "except", "False", "finally", "for", "from", "global", "if",
                "import", "in", "is", "lambda", "None", "nonlocal", "not", "or", "pass", "raise",
                "return", "True", "try", "while", "with", "yield",
            ],
            Self::Generic => &["true", "false", "null", "true", "false"],
        }
    }

    fn types(&self) -> &'static [&'static str] {
        match self {
            Self::Rust => &[
                "bool", "char", "str", "String", "i8", "i16", "i32", "i64", "i128", "isize", "u8",
                "u16", "u32", "u64", "u128", "usize", "f32", "f64", "Vec", "Option", "Result",
                "Some", "None", "Ok", "Err", "Box", "Self",
            ],
            Self::TypeScript => &[
                "string", "number", "boolean", "any", "unknown", "never", "object", "symbol",
                "bigint", "Array", "Promise", "Record", "Partial",
            ],
            Self::Python => &[
                "int", "str", "float", "bool", "list", "dict", "set", "tuple", "bytes", "object",
            ],
            Self::Generic => &[],
        }
    }

    fn line_comment(&self) -> &'static str {
        match self {
            Self::Python | Self::Generic => "#",
            _ => "//",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    Plain,
    Keyword,
    Type,
    String,
    Comment,
    Number,
    Function,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub range: Range<usize>,
    pub kind: TokenKind,
}

/// Tokenize one line. Block comments spanning lines and template literals
/// are approximated per-line (v1 limitation, documented in the README).
pub fn tokenize(line: &str, lang: Language) -> Vec<Token> {
    let bytes = line.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0usize;
    let comment = lang.line_comment();
    while i < bytes.len() {
        let rest = &line[i..];
        // Comments (but not `#` attributes / headings in Rust/TS, and not
        // `//` inside a string: strings are consumed before reaching here).
        let is_heading = lang == Language::Generic && i == 0 && rest.starts_with("# ");
        if (rest.starts_with(comment) && !is_heading)
            || (lang != Language::Python && rest.starts_with("/*"))
        {
            tokens.push(Token {
                range: i..line.len(),
                kind: TokenKind::Comment,
            });
            break;
        }
        let c = rest.chars().next().unwrap();
        // Strings
        if c == '"' || c == '\'' || (c == '`' && lang == Language::TypeScript) {
            let quote = c;
            let mut j = i + c.len_utf8();
            while j < bytes.len() {
                let ch = line[j..].chars().next().unwrap();
                if ch == '\\' {
                    j += 1 + line[j + 1..].chars().next().map_or(0, char::len_utf8);
                    continue;
                }
                j += ch.len_utf8();
                if ch == quote {
                    break;
                }
            }
            tokens.push(Token {
                range: i..j.min(line.len()),
                kind: TokenKind::String,
            });
            i = j;
            continue;
        }
        // Numbers
        if c.is_ascii_digit() {
            let mut j = i;
            while j < bytes.len()
                && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'.' || bytes[j] == b'_')
            {
                j += 1;
            }
            tokens.push(Token {
                range: i..j,
                kind: TokenKind::Number,
            });
            i = j;
            continue;
        }
        // Identifiers / keywords / types / function calls
        if c.is_alphabetic() || c == '_' || c == '$' {
            let mut j = i;
            while j < bytes.len() {
                let ch = line[j..].chars().next().unwrap();
                if ch.is_alphanumeric() || ch == '_' || ch == '$' {
                    j += ch.len_utf8();
                } else {
                    break;
                }
            }
            let word = &line[i..j];
            let kind = if lang.keywords().contains(&word) {
                TokenKind::Keyword
            } else if lang.types().contains(&word)
                || word.chars().next().is_some_and(char::is_uppercase)
            {
                TokenKind::Type
            } else if line[j..].trim_start().starts_with('(') {
                TokenKind::Function
            } else {
                TokenKind::Plain
            };
            tokens.push(Token { range: i..j, kind });
            i = j;
            continue;
        }
        // Anything else: single char, plain. Merge with previous plain token.
        let j = i + c.len_utf8();
        if let Some(last) = tokens.last_mut() {
            if last.kind == TokenKind::Plain && last.range.end == i {
                last.range.end = j;
                i = j;
                continue;
            }
        }
        tokens.push(Token {
            range: i..j,
            kind: TokenKind::Plain,
        });
        i = j;
    }
    tokens
}

#[derive(Debug, Clone, Copy)]
pub struct SyntaxColors {
    pub keyword: Color32,
    pub type_: Color32,
    pub string: Color32,
    pub comment: Color32,
    pub number: Color32,
    pub function: Color32,
}

impl SyntaxColors {
    pub fn for_dark(dark: bool) -> Self {
        let rgb = Color32::from_rgb;
        if dark {
            Self {
                keyword: rgb(255, 123, 114),
                type_: rgb(255, 166, 87),
                string: rgb(165, 214, 255),
                comment: rgb(139, 148, 158),
                number: rgb(121, 192, 255),
                function: rgb(210, 168, 255),
            }
        } else {
            Self {
                keyword: rgb(207, 34, 46),
                type_: rgb(149, 56, 0),
                string: rgb(10, 48, 105),
                comment: rgb(110, 119, 129),
                number: rgb(5, 80, 174),
                function: rgb(130, 80, 223),
            }
        }
    }

    pub fn color(&self, kind: TokenKind, plain: Color32) -> Color32 {
        match kind {
            TokenKind::Plain => plain,
            TokenKind::Keyword => self.keyword,
            TokenKind::Type => self.type_,
            TokenKind::String => self.string,
            TokenKind::Comment => self.comment,
            TokenKind::Number => self.number,
            TokenKind::Function => self.function,
        }
    }
}

/// Split a line into word-ish tokens (words, whitespace runs, single
/// punctuation chars) with byte ranges, for word-level diffing.
fn word_tokens(line: &str) -> Vec<(Range<usize>, &str)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < line.len() {
        let c = line[i..].chars().next().unwrap();
        let mut j = i + c.len_utf8();
        if c.is_alphanumeric() || c == '_' {
            while j < line.len() {
                let ch = line[j..].chars().next().unwrap();
                if ch.is_alphanumeric() || ch == '_' {
                    j += ch.len_utf8();
                } else {
                    break;
                }
            }
        } else if c.is_whitespace() {
            while j < line.len() && line[j..].chars().next().unwrap().is_whitespace() {
                j += line[j..].chars().next().unwrap().len_utf8();
            }
        }
        out.push((i..j, &line[i..j]));
        i = j;
    }
    out
}

/// Word-level diff via LCS over word tokens. Returns the byte ranges that
/// changed in `old` and in `new`. Lines that are too long / too different
/// return empty ranges (whole-line highlight is enough there).
pub fn word_diff_ranges(old: &str, new: &str) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    let a = word_tokens(old);
    let b = word_tokens(new);
    if a.len() > 200 || b.len() > 200 || a.is_empty() || b.is_empty() {
        return (Vec::new(), Vec::new());
    }
    // LCS lengths table.
    let mut dp = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            dp[i][j] = if a[i].1 == b[j].1 {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }
    // If less than a third is common, word highlighting is just noise.
    if dp[0][0] * 3 < a.len().max(b.len()) {
        return (Vec::new(), Vec::new());
    }
    let mut old_changed = Vec::new();
    let mut new_changed = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i].1 == b[j].1 {
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            old_changed.push(a[i].0.clone());
            i += 1;
        } else {
            new_changed.push(b[j].0.clone());
            j += 1;
        }
    }
    old_changed.extend(a[i..].iter().map(|t| t.0.clone()));
    new_changed.extend(b[j..].iter().map(|t| t.0.clone()));
    (old_changed, new_changed)
}

/// Case-insensitive substring match ranges (byte ranges) in `line`.
pub fn find_ranges(line: &str, needle: &str) -> Vec<Range<usize>> {
    if needle.is_empty() {
        return Vec::new();
    }
    let hay = line.to_ascii_lowercase();
    let needle = needle.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(idx) = hay[from..].find(&needle) {
        let start = from + idx;
        out.push(start..start + needle.len());
        from = start + needle.len();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenizes_rust() {
        let line = "let x: u32 = 42; // answer";
        let tokens = tokenize(line, Language::Rust);
        let kinds: Vec<(String, TokenKind)> = tokens
            .iter()
            .map(|t| (line[t.range.clone()].to_owned(), t.kind))
            .collect();
        assert!(kinds.contains(&("let".into(), TokenKind::Keyword)));
        assert!(kinds.contains(&("u32".into(), TokenKind::Type)));
        assert!(kinds.contains(&("42".into(), TokenKind::Number)));
        assert!(kinds
            .iter()
            .any(|(t, k)| *k == TokenKind::Comment && t.contains("answer")));
    }

    #[test]
    fn string_is_not_a_comment() {
        let line = "let url = \"https://example.com\";";
        let tokens = tokenize(line, Language::Rust);
        assert!(tokens
            .iter()
            .any(|t| t.kind == TokenKind::String && line[t.range.clone()].contains("https://")));
        assert!(!tokens.iter().any(|t| t.kind == TokenKind::Comment));
    }

    #[test]
    fn word_diff_highlights_only_changed_word() {
        let (old, new) = word_diff_ranges("println!(\"hello\");", "println!(\"hello, world\");");
        assert!(!new.is_empty());
        // The common prefix token must not be highlighted.
        assert!(new.iter().all(|r| r.start > 0));
        let _ = old;
    }

    #[test]
    fn find_ranges_case_insensitive() {
        assert_eq!(find_ranges("Hello hello", "hello").len(), 2);
        assert!(find_ranges("abc", "").is_empty());
    }
}
