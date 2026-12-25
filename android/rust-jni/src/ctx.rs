//! One context: registry, job engine, MIME table and the listing cache.
//!
//! The registry only knows the local backend for this step; the `Host` scheme
//! is reserved for SAF trees (browsed by Kotlin through `host/HostSource.kt`,
//! which builds the same wire buffer).
//!
//! Network places (SFTP) are additive: [`crate::net::NetPlaces`] supplies their
//! credentials and host-key state, and location tag `3` carries the place spec
//! inline.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use fs_backend::Registry;
use fs_jobs::JobEngine;
use fs_query::{DirListing, MimeTable};
use fs_types::{BPath, FsError, FsErrorKind, Location, RootSpec};

use fs_local::LocalBackend;
use fs_root::RootBackend;

use crate::archive::{self, ArchiveTable};
use crate::net::{self, NetPlaces};

/// How many listings the resort cache keeps.  A pane needs one per expanded
/// directory, so this covers a generous tree with room for both panes.
pub const MAX_CACHED_LISTINGS: usize = 128;

/// Safety cap for one directory listing (a directory with more entries than
/// this is marked partial instead of blowing up the JNI buffer).
pub const MAX_LIST_ENTRIES: usize = 20_000;

pub struct ListingEntryCache {
    pub listing: Arc<DirListing>,
    /// The order array the buffer was encoded with; kept so the buffer can be
    /// re-encoded for `blazer_list_bytes` without a second copy of it.
    pub order: Vec<u32>,
}

pub struct Ctx {
    pub registry: Arc<Registry>,
    pub engine: JobEngine,
    pub mime: MimeTable,
    /// Path of the shipped `blazer-rootd`, set by the app on first root use.
    rootd: Arc<Mutex<Option<std::path::PathBuf>>>,
    /// Network places: SFTP roots the app configured (see `net.rs`).
    pub net: Arc<NetPlaces>,
    /// Archives opened as folders (location tag 4), by outer location.
    pub archives: Arc<ArchiveTable>,
    listings: Mutex<ListingCache>,
    next_listing: AtomicU64,
}

/// Freeing the context shuts its job engine down even while other holders
/// (sorter watchers, report threads) still keep engine handles: dropping a
/// handle alone is inert since round 4 (E1).
impl Drop for Ctx {
    fn drop(&mut self) {
        // The sorter's watchers of this context go first (the global map
        // would otherwise keep them, and a shut-down engine, alive).
        crate::sorter::stop_watchers_of(&self.engine);
        self.engine.shutdown();
    }
}

#[derive(Default)]
struct ListingCache {
    map: HashMap<u64, Arc<ListingEntryCache>>,
    order: VecDeque<u64>,
}

impl Ctx {
    pub fn new(workers: usize) -> Ctx {
        let registry = Arc::new(Registry::new());
        registry.register(RootSpec::Local, Arc::new(LocalBackend::new()));
        let rootd: Arc<Mutex<Option<std::path::PathBuf>>> = Arc::new(Mutex::new(None));
        let rootd_for_factory = Arc::clone(&rootd);
        registry.register_factory("root", move |_spec| {
            let path = rootd_for_factory
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()?;
            // The app always goes through `su`; host tests set this variable so
            // the daemon runs as the test user.
            let direct = std::env::var("BLAZER_ROOTD_NO_SU").as_deref() == Ok("1");
            Some(Arc::new(if direct {
                RootBackend::direct(path)
            } else {
                RootBackend::new(path)
            }))
        });
        let net = Arc::new(NetPlaces::new());
        net::register(&registry, Arc::clone(&net));
        // One logcat line (tag `blazer-fast`) per transfer of 1 MiB or more,
        // fast path or stream (2026-12-25).
        fs_backend::set_transfer_log(fs_fast::log::line);
        let archives = Arc::new(ArchiveTable::default());
        archive::register(&registry, Arc::clone(&archives));
        let engine = JobEngine::new(Arc::clone(&registry), workers.max(1));
        Ctx {
            registry,
            engine,
            mime: MimeTable::standard(),
            rootd,
            net,
            archives,
            listings: Mutex::new(ListingCache::default()),
            next_listing: AtomicU64::new(1),
        }
    }

    /// The app ships the daemon and tells the core where it is.
    pub fn set_rootd_path(&self, path: std::path::PathBuf) {
        *self.rootd.lock().unwrap_or_else(|e| e.into_inner()) = Some(path);
    }

    pub fn rootd_path(&self) -> Option<std::path::PathBuf> {
        self.rootd.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Store a listing and return its id (never 0).
    pub fn store_listing(&self, entry: ListingEntryCache) -> u64 {
        let id = self.next_listing.fetch_add(1, Ordering::Relaxed);
        let mut cache = self.listings.lock().unwrap_or_else(|e| e.into_inner());
        cache.map.insert(id, Arc::new(entry));
        cache.order.push_back(id);
        while cache.order.len() > MAX_CACHED_LISTINGS {
            if let Some(old) = cache.order.pop_front() {
                cache.map.remove(&old);
            }
        }
        id
    }

    pub fn get_listing(&self, id: u64) -> Option<Arc<ListingEntryCache>> {
        let cache = self.listings.lock().unwrap_or_else(|e| e.into_inner());
        cache.map.get(&id).cloned()
    }

    pub fn drop_listing(&self, id: u64) -> bool {
        let mut cache = self.listings.lock().unwrap_or_else(|e| e.into_inner());
        cache.order.retain(|x| *x != id);
        cache.map.remove(&id).is_some()
    }
}

// ---------------------------------------------------------------------------
// Location / sort decoding

/// Location bytes as sent from Kotlin:
/// `tag u8` then the payload.
///   0 = local: payload is the absolute path bytes.
///   1 = host (SAF/provider tree): `tree_id u32 LE` then the absolute path bytes.
///   2 = root (uid 0): payload is the absolute path bytes.
///   3 = network place: `spec_len u16 LE`, the SFTP spec, then the path bytes.
///   4 = inside an archive: `outer_len u16 LE`, the archive file's own
///       location (any other tag), then the absolute path inside the archive.
/// Unknown tags are rejected instead of guessed.
pub fn decode_location(bytes: &[u8]) -> Result<Location, FsError> {
    let tag = *bytes
        .first()
        .ok_or_else(|| FsError::invalid_name("empty location"))?;
    match tag {
        0 => Location::local_bytes(&bytes[1..]),
        1 => {
            if bytes.len() < 5 {
                return Err(FsError::invalid_name("truncated host location"));
            }
            let tree = u32::from_le_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]);
            let path = BPath::parse(&bytes[5..])?;
            Ok(Location::new(RootSpec::Host { tree }, path))
        }
        // The root daemon serves the same paths as Local, as uid 0.
        2 => Ok(Location::new(RootSpec::Root, BPath::parse(&bytes[1..])?) ),
        // A network place: the SFTP spec travels with the location, so the
        // decode is pure and the place table is only needed for credentials.
        3 => net::decode_net_location(&bytes[1..]),
        archive::ARCHIVE_TAG => archive::decode_archive_location(&bytes[1..]),
        other => Err(FsError::with_message(
            FsErrorKind::NotSupported,
            format!("unknown location tag {other}"),
        )),
    }
}

/// Encode a local path for the bridge.
pub fn encode_local_location(path: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(path.len() + 1);
    out.push(0);
    out.extend_from_slice(path);
    out
}

/// Sort key numbers are a stable part of the Kotlin contract.
/// 0 = name, 1 = size, 2 = mtime, 3 = type, 4 = as the backend listed them.
pub fn sort_spec(key: i32, reverse: bool) -> fs_query::SortSpec {
    use fs_query::{SortKey, SortSpec};
    let key = match key {
        1 => SortKey::Size,
        2 => SortKey::MTime,
        3 => SortKey::Type,
        4 => SortKey::Listed,
        _ => SortKey::Name,
    };
    SortSpec { key, reverse, dirs_first: true }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn location_tags_roundtrip() {
        let enc = encode_local_location(b"/storage/emulated/0/DCIM");
        let loc = decode_location(&enc).unwrap();
        assert_eq!(loc.path.to_bytes(), b"/storage/emulated/0/DCIM");
        assert!(loc.is_local());

        let mut host = vec![1u8];
        host.extend_from_slice(&7u32.to_le_bytes());
        host.extend_from_slice(b"/tree/dir");
        let loc = decode_location(&host).unwrap();
        assert_eq!(loc.root, RootSpec::Host { tree: 7 });
        assert_eq!(loc.path.to_bytes(), b"/tree/dir");

        assert!(decode_location(&[]).is_err());
        assert!(decode_location(&[9, b'/']).is_err());
    }
}
