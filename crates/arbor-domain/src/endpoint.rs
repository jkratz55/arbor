//! Validation shared by the native address field and the Git adapter.
//! Error text must never echo input from the clipboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Address<'a> {
    pub protocol: &'static str,
    pub host: &'a str,
    pub path: &'a str,
}

impl<'a> Address<'a> {
    pub fn parse(url: &'a str) -> Result<Self, &'static str> {
        if !url.is_ascii()
            || url.len() > 4096
            || url
                .bytes()
                .any(|b| b.is_ascii_control() || b.is_ascii_whitespace() || b"?#\\%".contains(&b))
        {
            return Err(
                "Use an HTTPS or SSH Git URL without credentials, escapes or query parameters.",
            );
        }
        let (protocol, host, path) = if let Some(rest) = url.strip_prefix("https://") {
            let (host, path) = rest
                .split_once('/')
                .ok_or("Expected HTTPS host and repository path.")?;
            ("HTTPS", host, path)
        } else if let Some(rest) = url.strip_prefix("ssh://") {
            let (host, path) = rest
                .strip_prefix("git@")
                .unwrap_or(rest)
                .split_once('/')
                .ok_or("Expected SSH host and repository path.")?;
            ("SSH", host, path)
        } else if let Some(rest) = url.strip_prefix("git@") {
            let (host, path) = rest.split_once(':').ok_or("Expected git@host:path.")?;
            ("SSH", host, path)
        } else {
            return Err(
                "Use HTTPS, ssh:// or git@host:path with a credential helper or SSH agent.",
            );
        };
        let name = if let Some((name, port)) = host.split_once(':') {
            if !port.bytes().all(|b| b.is_ascii_digit())
                || !port.parse::<u16>().is_ok_and(|p| p > 0)
            {
                return Err("Use a numeric port from 1 to 65535.");
            }
            name
        } else {
            host
        };
        if name.is_empty()
            || name.starts_with(['-', '.'])
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
        {
            return Err("Invalid host or embedded credentials. Use Git’s credential helper.");
        }
        if path.trim_matches('/').is_empty()
            || path.starts_with('-')
            || !path
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/._~-".contains(&b))
            || path.split('/').any(|s| matches!(s, "." | ".."))
        {
            return Err("Unsupported repository path.");
        }
        Ok(Self {
            protocol,
            host,
            path,
        })
    }

    pub fn suggested_folder(&self) -> &'a str {
        let last = self
            .path
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or_default();
        let name = last.strip_suffix(".git").unwrap_or(last);
        if name.is_empty() || name.starts_with(['.', '-']) || name.len() > 240 {
            "New Repository"
        } else {
            name
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clone_address_identifies_protocol_host_and_safe_folder() {
        for (url, protocol, host, folder) in [
            (
                "https://example.invalid/team/atlas.git",
                "HTTPS",
                "example.invalid",
                "atlas",
            ),
            (
                "git@example.invalid:team/atlas/",
                "SSH",
                "example.invalid",
                "atlas",
            ),
            (
                "ssh://git@work:2202/team/lite.git",
                "SSH",
                "work:2202",
                "lite",
            ),
            ("ssh://work/team/.git", "SSH", "work", "New Repository"),
        ] {
            let parsed = Address::parse(url).unwrap();
            assert_eq!(
                (parsed.protocol, parsed.host, parsed.suggested_folder()),
                (protocol, host, folder)
            );
        }
        for url in [
            "https://user:secret@example.invalid/team",
            "https://host/path?token=secret",
            "git@host:../private",
            "ssh://host:+22/x",
            "https://host/./hidden",
            "https://host//",
        ] {
            let text = Address::parse(url).unwrap_err();
            assert!(!text.contains("secret") && !text.contains(url));
        }
    }
}
