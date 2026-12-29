/// Git tree modes in octal. These describe the two endpoints of *one*
/// comparison, not the full POSIX permission bits returned by stat.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Modes {
    /// Porcelain omits mode fields for untracked paths.
    Untracked,
    /// HEAD → index for a staged row, index → working tree otherwise.
    Pair { before: u32, after: u32 },
    /// Index stages 1, 2 and 3 followed by working tree. Zero means absent.
    Conflict([u32; 4]),
}

impl Modes {
    pub const REGULAR: Self = Self::Pair {
        before: 0o100644,
        after: 0o100644,
    };

    /// A submodule on both sides, or on one that has nothing on the other. Git
    /// then leaves its folder alone. It deletes the folder if a file or link
    /// takes its place.
    pub fn stays_module(self) -> bool {
        let module = |mode| matches!(mode, 0 | 0o160000);
        match self {
            Self::Untracked => false,
            Self::Pair { before, after } => module(before) && module(after),
            Self::Conflict([base, ours, theirs, _]) => [base, ours, theirs].into_iter().all(module),
        }
    }

    pub fn partial_limit(self) -> Option<&'static str> {
        match self {
            Self::Pair { before, after }
                if before == after && matches!(before, 0o100644 | 0o100755) =>
            {
                None
            }
            Self::Conflict(_) => Some("Resolve the conflict first."),
            Self::Pair {
                before: 0o120000, ..
            }
            | Self::Pair {
                after: 0o120000, ..
            } => Some("Symbolic link. Whole file only."),
            Self::Pair {
                before: 0o160000, ..
            }
            | Self::Pair {
                after: 0o160000, ..
            } => Some("Inspect the submodule separately."),
            Self::Untracked | Self::Pair { before: 0, .. } | Self::Pair { after: 0, .. } => {
                Some("Whole file only.")
            }
            Self::Pair { before, after } if before != after => {
                Some("Mode change. Whole file only.")
            }
            Self::Pair { .. } => Some("Unsupported mode. No partial changes."),
        }
    }

    pub fn label(self) -> String {
        fn kind(mode: u32) -> &'static str {
            match mode {
                0o100644 => "Regular file",
                0o100755 => "Executable",
                0o120000 => "Symbolic link",
                0o160000 => "Submodule",
                _ => "Other mode",
            }
        }
        match self {
            Self::Untracked => "Untracked".into(),
            Self::Conflict([base, ours, theirs, disk]) => {
                format!("Base {base:06o} · Ours {ours:06o} · Theirs {theirs:06o} · Disk {disk:06o}")
            }
            Self::Pair { before: 0, after } => format!("Added · {} {after:06o}", kind(after)),
            Self::Pair { before, after: 0 } => format!("Deleted · {} {before:06o}", kind(before)),
            Self::Pair { before, after } if before == after => {
                format!("{} {after:06o}", kind(after))
            }
            Self::Pair { before, after } => format!("{before:06o} → {after:06o} · {}", kind(after)),
        }
    }
}
