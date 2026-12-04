//! Backend instance identity and a path inside one instance.

use std::fmt;

use crate::path::BPath;

/// Identifies one backend *instance*.  Equality decides connection reuse in the
/// [`Registry`](../fs_backend/struct.Registry.html).
///
/// Credentials are never part of this type; they are supplied separately by a
/// credential provider when a backend is created.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RootSpec {
    /// The local filesystem, rooted at `/`.  Strategy (local vs root helper) is
    /// decided per call, not here.
    Local,
    /// A file inside an archive.  Nested archives are allowed by the model even
    /// if the UI forbids browsing them.
    Archive { outer: Box<Location> },
    Smb { host: String, port: u16, user: String, domain: Option<String> },
    Sftp { host: String, port: u16, user: String },
    /// Kotlin-owned SAF tree or content URI; opaque id.
    Host { tree: u32 },
    /// The same local filesystem, served by `blazer-rootd` as uid 0 over a
    /// pipe.  Added for the root backend; everything else about a location is
    /// unchanged.
    Root,
    /// An Immich server (plain HTTP inside the tailnet), browsed as virtual
    /// folders (`fs_net::immich`).  The API key comes from the credential
    /// provider, never from here.
    Immich { host: String, port: u16 },
}

impl RootSpec {
    pub fn scheme(&self) -> &'static str {
        match self {
            RootSpec::Local => "file",
            RootSpec::Archive { .. } => "archive",
            RootSpec::Smb { .. } => "smb",
            RootSpec::Sftp { .. } => "sftp",
            RootSpec::Host { .. } => "host",
            RootSpec::Root => "root",
            RootSpec::Immich { .. } => "immich",
        }
    }

    /// True when the instance lives on another device and every byte has to
    /// cross the network (or, for `Host`, the framework).
    pub fn is_remote(&self) -> bool {
        !matches!(self, RootSpec::Local)
    }

    pub fn smb(host: impl Into<String>, port: u16, user: impl Into<String>, domain: Option<String>) -> Self {
        RootSpec::Smb { host: host.into(), port, user: user.into(), domain }
    }

    pub fn sftp(host: impl Into<String>, port: u16, user: impl Into<String>) -> Self {
        RootSpec::Sftp { host: host.into(), port, user: user.into() }
    }
}

/// One path inside one backend instance.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Location {
    pub root: RootSpec,
    pub path: BPath,
}

impl Location {
    pub fn new(root: RootSpec, path: BPath) -> Self {
        Location { root, path }
    }

    pub fn local(path: BPath) -> Self {
        Location { root: RootSpec::Local, path }
    }

    pub fn local_bytes(path: &[u8]) -> Result<Self, crate::error::FsError> {
        Ok(Location::local(BPath::parse(path)?))
    }

    pub fn is_local(&self) -> bool {
        matches!(self.root, RootSpec::Local)
    }

    pub fn with_path(&self, path: BPath) -> Self {
        Location { root: self.root.clone(), path }
    }

    pub fn join(&self, name: &[u8]) -> Result<Self, crate::error::FsError> {
        Ok(self.with_path(self.path.join(name)?))
    }

    /// Stable identity key used by the UI: `scheme:path` (path lossy on
    /// purpose, display only).
    pub fn key(&self) -> String {
        format!("{}:{}", self.root.scheme(), self.path.display_lossy())
    }
}

impl fmt::Display for Location {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.root {
            RootSpec::Local => write!(f, "file://{}", self.path.display_lossy()),
            RootSpec::Archive { outer } => {
                write!(f, "archive:{}!/{}", outer, self.path.display_lossy().trim_start_matches('/'))
            }
            RootSpec::Smb { host, port, user, domain } => {
                let dom = domain.as_deref().map(|d| format!("{d};")).unwrap_or_default();
                write!(f, "smb://{dom}{user}@{host}:{port}{}", self.path.display_lossy())
            }
            RootSpec::Sftp { host, port, user } => {
                write!(f, "sftp://{user}@{host}:{port}{}", self.path.display_lossy())
            }
            RootSpec::Host { tree } => write!(f, "host://{tree}{}", self.path.display_lossy()),
            RootSpec::Root => write!(f, "root://{}", self.path.display_lossy()),
            RootSpec::Immich { host, port } => {
                write!(f, "immich://{host}:{port}{}", self.path.display_lossy())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roots_differ_by_instance() {
        let a = RootSpec::smb("nas", 445, "u", None);
        let b = RootSpec::smb("nas", 445, "u", Some("WORKGROUP".into()));
        assert_ne!(a, b);
        assert_ne!(RootSpec::Local, RootSpec::Host { tree: 1 });
        assert!(!RootSpec::Local.is_remote());
        assert!(a.is_remote());
    }

    #[test]
    fn location_identity() {
        let p = BPath::parse(b"/a/b").unwrap();
        let l = Location::local(p.clone());
        assert_eq!(l.join(b"c").unwrap().path.to_bytes(), b"/a/b/c");
        assert_eq!(l.key(), "file:/a/b");
        assert!(Location::local(p.clone()).is_local());
        assert_eq!(
            Location::new(RootSpec::Host { tree: 7 }, p).to_string(),
            "host://7/a/b"
        );
    }

    #[test]
    fn archive_location_roundtrip_model() {
        let outer = Location::local_bytes(b"/sdcard/a.tar.gz").unwrap();
        let inner = Location::new(
            RootSpec::Archive { outer: Box::new(outer.clone()) },
            BPath::parse(b"/dir/f").unwrap(),
        );
        assert!(inner.to_string().starts_with("archive:file:///sdcard/a.tar.gz!/"));
        assert_eq!(inner.root, RootSpec::Archive { outer: Box::new(outer) });
    }
}
