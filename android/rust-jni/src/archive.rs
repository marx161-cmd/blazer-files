//! Archives as folders (step 4): location tag `4` and the registry factory.
//!
//! A location inside an archive is
//! `4 | outer_len u16 LE | outer location bytes | inner path`, where the outer
//! location is any other tag (local, root, network place) naming the archive
//! file, and the inner path is absolute inside the archive (`/` = its top).
//! The decode is pure; the backend is created lazily by the registry's
//! `archive` factory from the outer location's own backend, so an archive on a
//! network place streams through that place's session.
//!
//! An archive inside an archive is refused here (the core's model allows it,
//! the UI does not browse it): every read of the inner archive would re-inflate
//! the outer one from the start.
//!
//! Every archive backend the factory makes is also kept in [`ArchiveTable`],
//! keyed by its outer location, so the app can hand it a password
//! ([`ArchiveTable::set_password`]) and drop it when the pane closes the archive
//! ([`ArchiveTable::forget`]).  The backend re-checks the outer file's
//! size/mtime/key on every call, so a changed archive re-indexes by itself.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};

use fs_archive::ArchiveBackend;
use fs_backend::{Backend, Registry};
use fs_types::{BPath, FsError, FsErrorKind, Location, RootSpec};

/// The location tag for a path inside an archive.
pub const ARCHIVE_TAG: u8 = 4;

/// Decode the payload after tag 4 (see the module docs).
pub fn decode_archive_location(payload: &[u8]) -> Result<Location, FsError> {
    if payload.len() < 2 {
        return Err(FsError::invalid_name("truncated archive location"));
    }
    let outer_len = u16::from_le_bytes([payload[0], payload[1]]) as usize;
    if outer_len == 0 || payload.len() < 2 + outer_len {
        return Err(FsError::invalid_name("truncated archive location"));
    }
    let outer_bytes = &payload[2..2 + outer_len];
    if outer_bytes.first() == Some(&ARCHIVE_TAG) {
        return Err(FsError::with_message(
            FsErrorKind::NotSupported,
            "an archive inside an archive cannot be opened as a folder",
        ));
    }
    let outer = crate::ctx::decode_location(outer_bytes)?;
    if outer.path.is_root() {
        return Err(FsError::invalid_name("an archive location needs the archive file"));
    }
    let inner = &payload[2 + outer_len..];
    let inner = if inner.is_empty() { BPath::root() } else { BPath::parse(inner)? };
    Ok(Location::new(RootSpec::Archive { outer: Box::new(outer) }, inner))
}

/// Encode an archive location (host tests and the Kotlin twin agree on this).
pub fn encode_archive_location(outer: &[u8], inner: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(3 + outer.len() + inner.len());
    out.push(ARCHIVE_TAG);
    out.extend_from_slice(&(outer.len() as u16).to_le_bytes());
    out.extend_from_slice(outer);
    out.extend_from_slice(inner);
    out
}

/// The archive backends the factory created, by outer location.
#[derive(Default)]
pub struct ArchiveTable {
    open: Mutex<HashMap<Location, ArchiveBackend>>,
}

impl ArchiveTable {
    fn note(&self, outer: &Location, backend: &ArchiveBackend) {
        self.open
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(outer.clone(), backend.clone());
    }

    /// Give the archive at `outer` a password (or clear it).  The index is
    /// rebuilt on the next call, so names hidden behind an encrypted header
    /// appear once the password is right.  `NotFound` when no backend exists
    /// for it yet (the caller lists it first).
    pub fn set_password(&self, outer: &Location, password: Option<String>) -> Result<(), FsError> {
        let open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        match open.get(outer) {
            Some(b) => {
                b.set_password(password);
                Ok(())
            }
            None => Err(FsError::with_message(FsErrorKind::NotFound, "this archive is not open")),
        }
    }

    /// Drop the archive at `outer` (its index and password).  True when it was
    /// open.
    pub fn forget(&self, registry: &Registry, outer: &Location) -> bool {
        let spec = RootSpec::Archive { outer: Box::new(outer.clone()) };
        let had_backend = registry.remove(&spec).is_some();
        let had_table = self
            .open
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(outer)
            .is_some();
        had_backend || had_table
    }

    pub fn len(&self) -> usize {
        self.open.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Register the `archive` factory.  It holds the registry weakly (the registry
/// owns the factory) and resolves the outer location through the registry, so
/// an archive on a network place uses that place's backend and credentials.
pub fn register(registry: &Arc<Registry>, table: Arc<ArchiveTable>) {
    let weak: Weak<Registry> = Arc::downgrade(registry);
    registry.register_factory("archive", move |spec| {
        let RootSpec::Archive { outer } = spec else { return None };
        if matches!(outer.root, RootSpec::Archive { .. }) {
            return None;
        }
        let registry = weak.upgrade()?;
        let outer_backend: Arc<dyn Backend> = registry.get(&outer.root)?;
        let backend = ArchiveBackend::new((**outer).clone(), outer_backend);
        table.note(outer, &backend);
        Some(Arc::new(backend) as Arc<dyn Backend>)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_location_round_trip() {
        let outer = crate::ctx::encode_local_location(b"/sdcard/Download/photos.zip");
        let bytes = encode_archive_location(&outer, b"/trip/a.jpg");
        let loc = crate::ctx::decode_location(&bytes).expect("decodes");
        match &loc.root {
            RootSpec::Archive { outer } => {
                assert_eq!(outer.root, RootSpec::Local);
                assert_eq!(outer.path.to_bytes(), b"/sdcard/Download/photos.zip".to_vec());
            }
            other => panic!("wrong root {other:?}"),
        }
        assert_eq!(loc.path.to_bytes(), b"/trip/a.jpg".to_vec());
        // An empty inner path is the archive's top.
        let top = crate::ctx::decode_location(&encode_archive_location(&outer, b"")).unwrap();
        assert!(top.path.is_root());
    }

    #[test]
    fn archive_location_refuses_nesting_and_truncation() {
        let outer = crate::ctx::encode_local_location(b"/a.zip");
        let inner = encode_archive_location(&outer, b"/b.zip");
        let nested = encode_archive_location(&inner, b"/");
        let err = crate::ctx::decode_location(&nested).unwrap_err();
        assert_eq!(err.kind, FsErrorKind::NotSupported);
        assert!(crate::ctx::decode_location(&[ARCHIVE_TAG, 9, 0, 0]).is_err());
        assert!(crate::ctx::decode_location(&[ARCHIVE_TAG]).is_err());
        // The archive file itself must be named: `/` is no archive.
        let root = crate::ctx::encode_local_location(b"/");
        assert!(crate::ctx::decode_location(&encode_archive_location(&root, b"/")).is_err());
    }
}
