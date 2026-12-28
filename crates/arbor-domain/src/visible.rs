//! Marks for characters that hide or reorder code on screen. Each mark has the
//! UTF-16 width of the original, so selections, gutters and Copy stay aligned.

const REORDER: char = '⇄';
const INVISIBLE: char = '◌';
const TAG: char = '🏷';

/// Joiners and tags are ordinary inside emoji and many scripts. Next to ASCII
/// they only make two different identifiers look the same.
fn expected_joiner(before: Option<char>, after: Option<char>) -> bool {
    before.is_some_and(|c| !c.is_ascii()) && after.is_none_or(|c| !c.is_ascii())
}

fn mark(c: char, before: Option<char>, after: Option<char>) -> Option<char> {
    match c {
        '\t' | '\n' => None,
        // The first half of a CRLF line ending, or the end of a split line.
        '\r' if matches!(after, None | Some('\n')) => None,
        '\0'..='\u{1f}' => char::from_u32(0x2400 + c as u32),
        '\u{7f}' => Some('\u{2421}'),
        '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => {
            Some(REORDER)
        }
        '\u{200c}' | '\u{200d}' if expected_joiner(before, after) => None,
        '\u{80}'..='\u{9f}'
        | '\u{ad}'
        | '\u{180e}'
        | '\u{200b}'..='\u{200d}'
        | '\u{2028}'
        | '\u{2029}'
        | '\u{2060}'..='\u{2064}'
        | '\u{feff}' => Some(INVISIBLE),
        '\u{e0000}'..='\u{e007f}' if expected_joiner(before, after) => None,
        '\u{e0000}'..='\u{e007f}' => Some(TAG),
        _ => None,
    }
}

fn marked(text: &str) -> impl Iterator<Item = (char, Option<char>)> {
    let mut before = None;
    let mut chars = text.chars().peekable();
    std::iter::from_fn(move || {
        let c = chars.next()?;
        let mark = mark(c, before, chars.peek().copied());
        before = Some(c);
        Some((c, mark))
    })
}

pub fn characters(text: &str) -> impl Iterator<Item = char> {
    marked(text).map(|(c, mark)| mark.unwrap_or(c))
}

/// A byte order mark that starts a line is common and changes no order.
pub fn has_hidden(line: &str) -> bool {
    marked(line.strip_prefix('\u{feff}').unwrap_or(line)).any(|(_, mark)| mark.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_keep_every_utf16_offset() {
        for (text, shown) in [
            (
                "if admin\u{202e} // later\u{2066} {",
                "if admin⇄ // later⇄ {",
            ),
            ("a\rb\r\n", "a␍b\r\n"),
            ("trailing\r", "trailing\r"),
            ("x\u{b}y\u{0}z\u{7f}", "x␋y␀z␡"),
            ("a\u{200b}b\u{200d}c\u{2028}d\u{ad}", "a◌b◌c◌d◌"),
            ("x\u{e0041}", "x🏷"),
            ("\u{feff}using", "◌using"),
        ] {
            let result = characters(text).collect::<String>();
            assert_eq!(result, shown);
            assert_eq!(
                result.encode_utf16().count(),
                text.encode_utf16().count(),
                "{text:?}"
            );
        }
    }

    #[test]
    fn ordinary_text_stays_untouched_and_unflagged() {
        for text in [
            "\tlet a = 1;\r\n",
            "👨‍👩‍👧 family",
            "می‌خواهم",
            "🏴󠁧󠁢󠁥󠁮󠁧󠁿",
            "caf\u{e9} 文字",
        ] {
            assert_eq!(characters(text).collect::<String>(), text);
            assert!(!has_hidden(text), "{text:?}");
        }
        assert!(!has_hidden("\u{feff}using System;"));
        assert!(has_hidden("ad\u{200b}min"));
    }
}
