//! Per-path backend capabilities.

/// A bitset of capabilities.  A backend returns the set that applies to one
/// path, because mounts and directories differ (read-only mounts, casefolded
/// directories).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Caps(pub u32);

macro_rules! caps {
    ($($name:ident = $bit:expr;)*) => {
        impl Caps {
            $(pub const $name: Caps = Caps(1 << $bit);)*
        }
    };
}

caps! {
    SYMLINKS = 0;
    HARDLINKS = 1;
    POSIX_MODE = 2;
    OWNERSHIP = 3;
    XATTR = 4;
    SELINUX = 5;
    SET_MTIME = 6;
    SET_ATIME = 7;
    RANDOM_READ = 8;
    RANDOM_WRITE = 9;
    TRUNCATE_NONZERO = 10;
    RENAME_REPLACES = 11;
    RENAME_NOREPLACE = 12;
    SERVER_COPY = 13;
    NATIVE_WATCH = 14;
    CASE_INSENSITIVE = 15;
    READ_ONLY = 16;
    SEEKABLE = 17;
}

impl Caps {
    pub fn empty() -> Self {
        Caps(0)
    }

    pub fn contains(self, other: Caps) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn insert(&mut self, other: Caps) {
        self.0 |= other.0;
    }

    pub fn remove(&mut self, other: Caps) {
        self.0 &= !other.0;
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub fn bits(self) -> u32 {
        self.0
    }
}

impl std::ops::BitOr for Caps {
    type Output = Caps;
    fn bitor(self, rhs: Caps) -> Caps {
        Caps(self.0 | rhs.0)
    }
}

impl std::ops::BitOrAssign for Caps {
    fn bitor_assign(&mut self, rhs: Caps) {
        self.0 |= rhs.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitset() {
        let mut c = Caps::SYMLINKS | Caps::XATTR;
        assert!(c.contains(Caps::SYMLINKS));
        assert!(!c.contains(Caps::HARDLINKS));
        c.insert(Caps::HARDLINKS);
        c.remove(Caps::XATTR);
        assert!(c.contains(Caps::HARDLINKS));
        assert!(!c.contains(Caps::XATTR));
        assert_eq!(Caps::empty().bits(), 0);
    }
}
