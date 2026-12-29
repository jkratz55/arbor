//! Marks for characters that hide or reorder code on screen. Each mark has the
//! UTF-16 width of the original, so selections, gutters and Copy stay aligned.

const REORDER: char = '⇄';
const INVISIBLE: char = '◌';
const TAG: char = '🏷';

/// Scripts whose letters change shape beside a joiner, so that one belongs to
/// the spelling even at the end of a word.
fn joining(c: char) -> bool {
    matches!(
        c,
        '\u{600}'..='\u{8ff}'
            | '\u{900}'..='\u{dff}'
            | '\u{f00}'..='\u{109f}'
            | '\u{1780}'..='\u{18af}'
            | '\u{1a20}'..='\u{1bff}'
            | '\u{a800}'..='\u{a8df}'
            | '\u{a980}'..='\u{a9df}'
            | '\u{aae0}'..='\u{aaff}'
            | '\u{abc0}'..='\u{abff}'
            | '\u{fb50}'..='\u{fdff}'
            | '\u{fe70}'..='\u{fefc}'
            | '\u{10d00}'..='\u{10d3f}'
            | '\u{11000}'..='\u{11fff}'
            | '\u{1e900}'..='\u{1e95f}'
    )
}

/// Joiners are ordinary inside emoji and many scripts. Beside letters that do
/// not use them, they only make two identifiers look the same.
fn expected_joiner(c: char, before: Option<char>, after: Option<char>) -> bool {
    let Some(before) = before else {
        return false;
    };
    if before.is_ascii() {
        // A Persian suffix on a Latin word or a number.
        return c == '\u{200c}' && before.is_ascii_alphanumeric() && after.is_some_and(joining);
    }
    if before.is_whitespace() {
        return false;
    }
    match after {
        Some(c) if !c.is_ascii() && !c.is_whitespace() => true,
        Some(c) if c.is_ascii_alphanumeric() || c == '_' => false,
        // The end of a word, also without the line break that a diff removes.
        _ => joining(before),
    }
}

/// Scripts written without spaces mark word breaks with U+200B.
fn unspaced(c: char) -> bool {
    matches!(
        c,
        '\u{e00}'..='\u{eff}'
            | '\u{1000}'..='\u{109f}'
            | '\u{1780}'..='\u{17ff}'
            | '\u{19e0}'..='\u{19ff}'
            | '\u{a9e0}'..='\u{a9ff}'
            | '\u{aa60}'..='\u{aa7f}'
    )
}

fn mongolian(c: char) -> bool {
    matches!(c, '\u{1820}'..='\u{18aa}')
}

fn ideograph(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{323af}')
}

fn hangul_part(c: char) -> bool {
    matches!(c, '\u{1100}'..='\u{11ff}' | '\u{a960}'..='\u{a97f}' | '\u{d7b0}'..='\u{d7ff}')
}

fn selector(c: char) -> bool {
    matches!(c, '\u{180b}'..='\u{180d}' | '\u{180f}' | '\u{fe00}'..='\u{fe0f}' | '\u{e0100}'..='\u{e01ef}')
}

/// A selector changes the one visible character before it. Anywhere else, or
/// several in a row, it is invisible and can carry a message.
fn expected_selector(c: char, before: Option<char>, after: Option<char>) -> bool {
    let Some(base) = before.filter(|b| !selector(*b)) else {
        return false;
    };
    match c {
        '\u{180b}'..='\u{180d}' | '\u{180f}' => matches!(base, '\u{1800}'..='\u{18af}'),
        '\u{e0100}'..='\u{e01ef}' => ideograph(base),
        // A keycap such as 1️⃣ is the only use after ASCII.
        _ if base.is_ascii() => {
            c == '\u{fe0f}' && matches!(base, '0'..='9' | '#' | '*') && after == Some('\u{20e3}')
        }
        _ => !base.is_control() && !base.is_whitespace(),
    }
}

/// `flag` is set inside a tag sequence that began with a black flag emoji.
fn mark(c: char, before: Option<char>, after: Option<char>, flag: bool) -> Option<char> {
    match c {
        '\t' | '\n' => None,
        // The first half of a CRLF line ending, or the end of a split line.
        '\r' if matches!(after, None | Some('\n')) => None,
        '\0'..='\u{1f}' => char::from_u32(0x2400 + c as u32),
        '\u{7f}' => Some('\u{2421}'),
        '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => {
            Some(REORDER)
        }
        '\u{200c}' | '\u{200d}' if expected_joiner(c, before, after) => None,
        '\u{200b}' if before.is_some_and(unspaced) && after.is_some_and(unspaced) => None,
        '\u{180e}' if before.is_some_and(mongolian) && after.is_some_and(mongolian) => None,
        // Part of a decomposed Hangul syllable, but blank on its own.
        '\u{115f}' | '\u{1160}'
            if before.is_some_and(hangul_part) || after.is_some_and(hangul_part) =>
        {
            None
        }
        '\u{34f}' if before.is_some_and(|b| !b.is_ascii()) => None,
        c if selector(c) && expected_selector(c, before, after) => None,
        '\u{80}'..='\u{9f}'
        | '\u{ad}'
        | '\u{34f}'
        | '\u{115f}'
        | '\u{1160}'
        | '\u{17b4}'
        | '\u{17b5}'
        | '\u{180b}'..='\u{180f}'
        | '\u{200b}'..='\u{200d}'
        | '\u{2028}'
        | '\u{2029}'
        | '\u{2060}'..='\u{2065}'
        | '\u{206a}'..='\u{206f}'
        | '\u{3164}'
        | '\u{fe00}'..='\u{fe0f}'
        | '\u{feff}'
        | '\u{ffa0}'
        | '\u{fff9}'..='\u{fffb}' => Some(INVISIBLE),
        '\u{e0000}'..='\u{e007f}' if flag => None,
        '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e007f}' | '\u{e0100}'..='\u{e01ef}' => {
            Some(TAG)
        }
        _ => None,
    }
}

fn marked(text: &str) -> impl Iterator<Item = (char, Option<char>)> {
    let mut before = None;
    let mut flag = false;
    let mut chars = text.chars().peekable();
    std::iter::from_fn(move || {
        let c = chars.next()?;
        flag = c == '\u{1f3f4}' || flag && matches!(c, '\u{e0020}'..='\u{e007f}');
        let mark = mark(c, before, chars.peek().copied(), flag);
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
            ("const \u{3164} = \u{ffa0}", "const ◌ = ◌"),
            ("ok\u{e0100}\u{e0101}", "ok🏷🏷"),
            ("a\u{200c}b c\u{200d} d", "a◌b c◌ d"),
            ("п\u{200c}ath", "п◌ath"),
            ("let clé\u{200c} = 1;", "let clé◌ = 1;"),
            ("user\u{200c}é()", "user◌é()"),
            ("用户\u{200d}(x)", "用户◌(x)"),
            ("имя\u{200c}_id", "имя◌_id"),
            ("import clé\u{200c}", "import clé◌"),
            ("a\u{a0}\u{200c}é", "a\u{a0}◌é"),
            ("ไทย\u{200b}x", "ไทย◌x"),
            ("// ok ✨\u{e0041}\u{e0042}", "// ok ✨🏷🏷"),
            ("🏴\u{e0067}x\u{e0067}", "🏴\u{e0067}x🏷"),
            ("a\u{206a}b\u{fe0f}", "a◌b◌"),
            ("字\u{e0100}\u{e0101}", "字\u{e0100}🏷"),
            ("☺\u{fe0f}\u{fe0f}", "☺\u{fe0f}◌"),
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
            "1️⃣ ☺️ ❤️‍🔥 葛󠄀",
            "\u{1112}\u{1161}\u{11ab} \u{115f}\u{1161}",
            "ᠠ᠋",
            "فایل PDF\u{200c}ها دهه 90\u{200c}ها",
            "ಕಂಪ್ಯೂಟರ್\u{200c} ಬಳಕೆ",
            "ఇంటర్నెట్\u{200c}.",
            "ಬಳಕೆ\u{200c}",
            "\u{abc0}\u{abed}\u{200c} \u{abc0}",
            "അവന്\u{200d} വന്നു",
            "ភាសា\u{200b}ខ្មែរ",
            "ภาษา\u{200b}ไทย",
            "\u{182a}\u{180e}\u{1820}",
        ] {
            assert_eq!(characters(text).collect::<String>(), text);
            assert!(!has_hidden(text), "{text:?}");
        }
        assert!(!has_hidden("\u{feff}using System;"));
        assert!(has_hidden("ad\u{200b}min"));
    }
}
