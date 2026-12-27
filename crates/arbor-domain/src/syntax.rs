//! Optional, line-local highlighting. Never used to construct or select a Git patch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    Rust,
    CLike,
    Python,
    Shell,
    Json,
}
impl Language {
    pub fn from_path(path: &[u8]) -> Option<Self> {
        let extension = path.rsplit(|b| *b == b'.').next()?.to_ascii_lowercase();
        match extension.as_slice() {
            b"rs" => Some(Self::Rust),
            b"c" | b"h" | b"cpp" | b"cc" | b"hpp" | b"java" | b"kt" | b"cs" | b"ts" | b"js"
            | b"go" | b"swift" | b"tsx" | b"jsx" | b"m" => Some(Self::CLike),
            b"py" | b"pyi" => Some(Self::Python),
            b"sh" | b"zsh" | b"bash" => Some(Self::Shell),
            b"json" => Some(Self::Json),
            _ => None,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Token {
    Keyword,
    Literal,
    Number,
    Comment,
    Call,
}
#[derive(Debug, PartialEq, Eq)]
pub struct Span {
    pub utf16_start: usize,
    pub utf16_len: usize,
    pub token: Token,
}

/// Read only complete scalars and return Foundation-compatible character offsets.
/// Skip malformed literals instead of carrying uncertain state over a hunk boundary.
pub fn spans(lang: Language, line: &str) -> Vec<Span> {
    if line.len() > 4096 {
        return vec![];
    }
    let mut source = line;
    let mut offset = 0;
    let mut output = Vec::new();
    while let Some(ch) = source.chars().next() {
        let mut len = ch.len_utf8();
        let hash = matches!(lang, Language::Python | Language::Shell);
        let token = if (hash && ch == '#')
            || (!hash && lang != Language::Json && source.starts_with("//"))
        {
            len = source.len();
            Some(Token::Comment)
        } else if ch == '"'
            || (ch == '\'' && lang != Language::Json)
            || (ch == '\u{60}' && lang == Language::CLike)
        {
            let mut escaped = false;
            let end = source.char_indices().skip(1).find_map(|(i, c)| {
                if escaped {
                    escaped = false;
                    None
                } else if c == '\\' {
                    escaped = true;
                    None
                } else if c == ch {
                    Some(i + c.len_utf8())
                } else {
                    None
                }
            });
            if let Some(n) = end.filter(|&n| lang != Language::Rust || ch != '\'' || n <= 12) {
                len = n;
                Some(Token::Literal)
            } else {
                None
            }
        } else if ch.is_ascii_digit() {
            len = source
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                .count();
            Some(Token::Number)
        } else if ch == '_' || ch.is_alphabetic() {
            len = source
                .find(|c: char| !(c == '_' || c.is_alphanumeric()))
                .unwrap_or(source.len());
            match &source[..len] {
                "true" | "false" | "null" | "True" | "False" | "None" | "nil" => {
                    Some(Token::Keyword)
                }
                _ if lang == Language::Json => None,
                "as" | "async" | "await" | "break" | "case" | "catch" | "class" | "const"
                | "continue" | "crate" | "def" | "default" | "do" | "else" | "enum" | "export"
                | "extern" | "final" | "fn" | "for" | "from" | "func" | "function" | "if"
                | "impl" | "import" | "in" | "interface" | "let" | "loop" | "match" | "mod"
                | "move" | "mut" | "new" | "package" | "private" | "pub" | "public" | "raise"
                | "ref" | "return" | "self" | "static" | "struct" | "super" | "switch"
                | "throw" | "trait" | "try" | "type" | "unsafe" | "use" | "val" | "var"
                | "void" | "where" | "while" | "with" | "yield" => Some(Token::Keyword),
                _ if source[len..].starts_with('(') || source[len..].starts_with("!(") => {
                    Some(Token::Call)
                }
                _ => None,
            }
        } else {
            None
        };
        let units = source[..len].encode_utf16().count();
        if let Some(token) = token {
            output.push(Span {
                utf16_start: offset,
                utf16_len: units,
                token,
            })
        }
        source = &source[len..];
        offset += units;
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn spans_follow_utf16_and_do_not_treat_quoted_comment_markers_as_code() {
        let line = "let δ = lookup(\"🐾\\\"//\", 8); // fn";
        let raw = line.encode_utf16().collect::<Vec<_>>();
        let pieces = spans(Language::Rust, line)
            .into_iter()
            .map(|v| {
                (
                    v.token,
                    String::from_utf16(&raw[v.utf16_start..v.utf16_start + v.utf16_len]).unwrap(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            pieces,
            [
                (Token::Keyword, "let".into()),
                (Token::Call, "lookup".into()),
                (Token::Literal, "\"🐾\\\"//\"".into()),
                (Token::Number, "8".into()),
                (Token::Comment, "// fn".into())
            ]
        );
        assert_eq!(spans(Language::Python, "# 12 let")[0].token, Token::Comment);
        assert!(spans(Language::Rust, &"let ".repeat(2048)).is_empty());
        assert!(Language::from_path(b"readme.md").is_none());
    }
}
