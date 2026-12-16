//! Error model shared by every backend and the job engine.

use std::fmt;

use crate::path::BPath;

/// Categories of failure.  Protocol-specific errors are carried verbatim in
/// [`FsErrorKind::Protocol`] but must not be used where a shared variant fits.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FsErrorKind {
    NotFound,
    Exists,
    NotDir,
    IsDir,
    NotEmpty,
    AccessDenied,
    ReadOnly,
    CrossDevice,
    InvalidName,
    Loop,
    NoSpace,
    NotSupported,
    PasswordRequired,
    AuthFailed,
    HostKeyUnknown { fingerprint: String },
    /// A key was recorded for this host but the server presented a different
    /// one: a hard error, never a prompt.
    HostKeyChanged { fingerprint: String },
    Timeout,
    /// The only cancel signal.  Backends map `EINTR` and their own cancel
    /// checks to this.
    Interrupted,
    Disconnected,
    Protocol(String),
    /// Raw OS error that has no better category.
    Io { errno: i32 },
    /// A per-entry error in a listing: the entry itself could not be read.
    /// Kept as a distinct kind so callers can report it without aborting.
    EntryUnreadable,
    /// The engine hit an internal invariant failure (for example a panic in a
    /// worker that was caught).
    Internal,
    /// The job queue is full and the submission was refused.  `submit()` never
    /// blocks the caller.
    Busy,
}

impl FsErrorKind {
    /// Stable numeric code for the wire formats.
    pub fn code(&self) -> i32 {
        match self {
            FsErrorKind::NotFound => 1,
            FsErrorKind::Exists => 2,
            FsErrorKind::NotDir => 3,
            FsErrorKind::IsDir => 4,
            FsErrorKind::NotEmpty => 5,
            FsErrorKind::AccessDenied => 6,
            FsErrorKind::ReadOnly => 7,
            FsErrorKind::CrossDevice => 8,
            FsErrorKind::InvalidName => 9,
            FsErrorKind::Loop => 10,
            FsErrorKind::NoSpace => 11,
            FsErrorKind::NotSupported => 12,
            FsErrorKind::PasswordRequired => 13,
            FsErrorKind::AuthFailed => 14,
            FsErrorKind::HostKeyUnknown { .. } => 15,
            FsErrorKind::HostKeyChanged { .. } => 24,
            FsErrorKind::Timeout => 16,
            FsErrorKind::Interrupted => 17,
            FsErrorKind::Disconnected => 18,
            FsErrorKind::Protocol(_) => 19,
            FsErrorKind::Io { .. } => 20,
            FsErrorKind::EntryUnreadable => 21,
            FsErrorKind::Internal => 22,
            FsErrorKind::Busy => 23,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            FsErrorKind::NotFound => "not-found",
            FsErrorKind::Exists => "exists",
            FsErrorKind::NotDir => "not-a-directory",
            FsErrorKind::IsDir => "is-a-directory",
            FsErrorKind::NotEmpty => "not-empty",
            FsErrorKind::AccessDenied => "access-denied",
            FsErrorKind::ReadOnly => "read-only",
            FsErrorKind::CrossDevice => "cross-device",
            FsErrorKind::InvalidName => "invalid-name",
            FsErrorKind::Loop => "loop",
            FsErrorKind::NoSpace => "no-space",
            FsErrorKind::NotSupported => "not-supported",
            FsErrorKind::PasswordRequired => "password-required",
            FsErrorKind::AuthFailed => "auth-failed",
            FsErrorKind::HostKeyUnknown { .. } => "host-key-unknown",
            FsErrorKind::HostKeyChanged { .. } => "host-key-changed",
            FsErrorKind::Timeout => "timeout",
            FsErrorKind::Interrupted => "interrupted",
            FsErrorKind::Disconnected => "disconnected",
            FsErrorKind::Protocol(_) => "protocol",
            FsErrorKind::Io { .. } => "io",
            FsErrorKind::EntryUnreadable => "entry-unreadable",
            FsErrorKind::Internal => "internal",
            FsErrorKind::Busy => "busy",
        }
    }
}

/// A failure, with the path(s) it concerns.  `path` and `other` are optional
/// because some errors (auth, timeouts) are not path-specific.
#[derive(Clone, PartialEq, Eq)]
pub struct FsError {
    pub kind: FsErrorKind,
    pub path: Option<BPath>,
    pub other: Option<BPath>,
    pub message: String,
    /// What a copy/move already did when it failed ([`ErrorDetail`]); set by
    /// the transfer layer, never parsed from `message`.  Process-local: the
    /// wire formats carry `kind` and `message` only.
    pub detail: ErrorDetail,
}

/// A transfer outcome an error carries besides its kind (S1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ErrorDetail {
    #[default]
    None,
    /// A move's source changed while it was copied: nothing was published,
    /// the source is kept.
    SourceChanged,
    /// A move's copy is complete and published at the destination, but the
    /// source was NOT deleted (it changed after the publish, or it could not
    /// be checked): both are kept.  Never retried as a copy.
    CopiedSourceKept,
}

impl FsError {
    pub fn new(kind: FsErrorKind) -> Self {
        FsError { kind, path: None, other: None, message: String::new(), detail: ErrorDetail::None }
    }

    pub fn with_message(kind: FsErrorKind, message: impl Into<String>) -> Self {
        FsError { kind, path: None, other: None, message: message.into(), detail: ErrorDetail::None }
    }

    pub fn at(kind: FsErrorKind, path: impl Into<Option<BPath>>) -> Self {
        FsError { kind, path: path.into(), other: None, message: String::new(), detail: ErrorDetail::None }
    }

    pub fn path(mut self, p: BPath) -> Self {
        self.path = Some(p);
        self
    }

    pub fn other(mut self, p: BPath) -> Self {
        self.other = Some(p);
        self
    }

    pub fn message(mut self, m: impl Into<String>) -> Self {
        self.message = m.into();
        self
    }

    pub fn detail(mut self, d: ErrorDetail) -> Self {
        self.detail = d;
        self
    }

    pub fn interrupted() -> Self {
        FsError::new(FsErrorKind::Interrupted)
    }

    pub fn not_found(p: BPath) -> Self {
        FsError::at(FsErrorKind::NotFound, Some(p))
    }

    pub fn invalid_name(m: impl Into<String>) -> Self {
        FsError::with_message(FsErrorKind::InvalidName, m)
    }

    pub fn not_supported() -> Self {
        FsError::new(FsErrorKind::NotSupported)
    }

    pub fn is_interrupted(&self) -> bool {
        matches!(self.kind, FsErrorKind::Interrupted)
    }

    pub fn is_not_found(&self) -> bool {
        matches!(self.kind, FsErrorKind::NotFound)
    }

    pub fn is_exists(&self) -> bool {
        matches!(self.kind, FsErrorKind::Exists)
    }

    pub fn is_cross_device(&self) -> bool {
        matches!(self.kind, FsErrorKind::CrossDevice)
    }

    /// Errors that metadata preservation (times, mode, owner, xattr) may hit
    /// without failing the job.
    pub fn metadata_soft(&self) -> bool {
        matches!(
            self.kind,
            FsErrorKind::NotSupported
                | FsErrorKind::AccessDenied
                | FsErrorKind::InvalidName
                | FsErrorKind::ReadOnly
                | FsErrorKind::Io { .. }
                | FsErrorKind::NotFound
        )
    }

    /// Map a Linux errno to the shared error model.
    pub fn from_errno(errno: i32, path: Option<BPath>) -> Self {
        let kind = match errno {
            2 => FsErrorKind::NotFound,
            17 => FsErrorKind::Exists,
            20 => FsErrorKind::NotDir,
            21 => FsErrorKind::IsDir,
            39 => FsErrorKind::NotEmpty,
            13 | 1 => FsErrorKind::AccessDenied,
            30 => FsErrorKind::ReadOnly,
            18 => FsErrorKind::CrossDevice,
            22 => FsErrorKind::InvalidName,
            40 => FsErrorKind::Loop,
            28 | 122 => FsErrorKind::NoSpace,
            38 | 95 | 51 => FsErrorKind::NotSupported,
            4 | 512 => FsErrorKind::Interrupted,
            other => FsErrorKind::Io { errno: other },
        };
        FsError { kind, path, other: None, message: String::new(), detail: ErrorDetail::None }
    }

    /// Map a `std::io::Error` to the shared model.
    pub fn from_io(err: &std::io::Error, path: Option<BPath>) -> Self {
        if let Some(raw) = err.raw_os_error() {
            let mut e = FsError::from_errno(raw, path);
            if e.message.is_empty() {
                e.message = err.to_string();
            }
            e
        } else if err.kind() == std::io::ErrorKind::Unsupported {
            // A backend's honest "I cannot do that" (the default of
            // `WriteHandle::write_at`) must not become `Io { errno: 0 }`.
            FsError {
                kind: FsErrorKind::NotSupported,
                path,
                other: None,
                message: err.to_string(),
                detail: ErrorDetail::None,
            }
        } else if err.kind() == std::io::ErrorKind::Interrupted {
            FsError { kind: FsErrorKind::Interrupted, path, other: None, message: err.to_string(), detail: ErrorDetail::None }
        } else {
            FsError {
                kind: FsErrorKind::Io { errno: 0 },
                path,
                other: None,
                message: err.to_string(),
                detail: ErrorDetail::None,
            }
        }
    }
}

impl fmt::Display for FsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.kind.name())?;
        if let Some(p) = &self.path {
            write!(f, ": {}", p.display_lossy())?;
        }
        if let Some(p) = &self.other {
            write!(f, " -> {}", p.display_lossy())?;
        }
        if !self.message.is_empty() {
            write!(f, ": {}", self.message)?;
        }
        if let FsErrorKind::Protocol(m) = &self.kind {
            if !m.is_empty() && m != &self.message {
                write!(f, " ({m})")?;
            }
        }
        if let FsErrorKind::Io { errno } = &self.kind {
            write!(f, " (errno {errno})")?;
        }
        Ok(())
    }
}

impl fmt::Debug for FsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl std::error::Error for FsError {}

impl From<std::io::Error> for FsError {
    fn from(e: std::io::Error) -> Self {
        FsError::from_io(&e, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errno_mapping() {
        assert_eq!(FsError::from_errno(2, None).kind, FsErrorKind::NotFound);
        assert_eq!(FsError::from_errno(13, None).kind, FsErrorKind::AccessDenied);
        assert_eq!(FsError::from_errno(18, None).kind, FsErrorKind::CrossDevice);
        assert_eq!(FsError::from_errno(39, None).kind, FsErrorKind::NotEmpty);
        assert_eq!(FsError::from_errno(95, None).kind, FsErrorKind::NotSupported);
        assert_eq!(FsError::from_errno(28, None).kind, FsErrorKind::NoSpace);
        assert!(FsError::from_errno(4, None).is_interrupted());
        assert!(matches!(
            FsError::from_errno(1234, None).kind,
            FsErrorKind::Io { errno: 1234 }
        ));
    }

    #[test]
    fn an_unsupported_io_error_is_not_supported_not_errno_zero() {
        // The default `WriteHandle::write_at` returns this kind with no raw
        // errno; it must reach the UI as NotSupported, not Io { errno: 0 }.
        let e = std::io::Error::new(std::io::ErrorKind::Unsupported, "positional write unsupported");
        assert_eq!(FsError::from_io(&e, None).kind, FsErrorKind::NotSupported);
        // A real errno keeps its mapping.
        let e = std::io::Error::from_raw_os_error(95);
        assert_eq!(FsError::from_io(&e, None).kind, FsErrorKind::NotSupported);
    }

    #[test]
    fn codes_are_stable_and_unique() {
        let all = [
            FsErrorKind::NotFound,
            FsErrorKind::Exists,
            FsErrorKind::NotDir,
            FsErrorKind::IsDir,
            FsErrorKind::NotEmpty,
            FsErrorKind::AccessDenied,
            FsErrorKind::ReadOnly,
            FsErrorKind::CrossDevice,
            FsErrorKind::InvalidName,
            FsErrorKind::Loop,
            FsErrorKind::NoSpace,
            FsErrorKind::NotSupported,
            FsErrorKind::PasswordRequired,
            FsErrorKind::AuthFailed,
            FsErrorKind::HostKeyUnknown { fingerprint: String::new() },
            FsErrorKind::HostKeyChanged { fingerprint: String::new() },
            FsErrorKind::Timeout,
            FsErrorKind::Interrupted,
            FsErrorKind::Disconnected,
            FsErrorKind::Protocol(String::new()),
            FsErrorKind::Io { errno: 0 },
            FsErrorKind::EntryUnreadable,
            FsErrorKind::Internal,
            FsErrorKind::Busy,
        ];
        let mut codes: Vec<i32> = all.iter().map(|k| k.code()).collect();
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), all.len());
    }
}
