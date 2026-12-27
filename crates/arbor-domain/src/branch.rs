//! Immediate feedback for literal local and remote branch names in setup.
//! The worker also asks Git to check the complete ref before writing.
pub fn validate(name: &str) -> Result<(), &'static str> {
    if name.is_empty() {
        return Err("Enter an initial branch name.");
    }
    if name == "HEAD" {
        return Err("HEAD is reserved. Choose another name.");
    }
    if name.starts_with('-') {
        return Err("A branch name can’t start with a dash.");
    }
    if name.bytes().any(|b| b <= b' ' || b == 127) {
        return Err("Remove spaces and control characters from the branch name.");
    }
    if name.contains(['~', '^', ':', '?', '*', '[', '\\']) {
        return Err("Branch names can’t contain ~ ^ : ? * [ or a backslash.");
    }
    if name.contains("@{") || name.contains("..") {
        return Err("Remove consecutive dots and the sequence @{ from the name.");
    }
    if name.ends_with('.') {
        return Err("A branch name can’t end with a dot.");
    }
    for part in name.split('/') {
        if part.is_empty() {
            return Err("Use a single slash between nonempty parts of the name.");
        }
        if part.starts_with('.') || part.ends_with(".lock") {
            return Err("No part of the name can start with a dot or end in .lock.");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_branch_names_keep_unicode_and_reject_ref_syntax() {
        for name in [
            "@",
            "t--test",
            "feature/試験",
            "repair/🚀",
            "cafe\u{301}",
            "a/-b",
            "a./b",
            "x.LOCK",
        ] {
            assert!(validate(name).is_ok(), "{name:?}");
        }
        for name in [
            "", "HEAD", "-release", " topic", "topic ", "a//b", "a/", "/a", "a/.", ".git", "a/.b",
            "a.lock/b", "a.", "a..b", "@{1}", "a\nb", "a\0b", "a\u{7f}b", "~", "^", ":", "?", "*",
            "[", "\\",
        ] {
            assert!(validate(name).is_err(), "{name:?}");
        }
    }
}
