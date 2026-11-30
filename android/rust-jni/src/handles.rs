//! Handle tables: every native object the bridge hands to Kotlin lives here
//! under a monotonically increasing id, never as a raw pointer.
//!
//! Review F1/F2: the old search/watch free functions did `Arc::from_raw` on a
//! pointer owned by Kotlin.  A second free (or a poll racing a free) dropped
//! freed memory.  With a table, `free` is "remove by id" — a stale or repeated
//! id is simply not found, which is a typed error, never undefined behaviour.
//! Ids are never reused, so a stale id cannot name a new object either.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub struct HandleTable<T> {
    inner: Mutex<HashMap<u64, Arc<T>>>,
    next: AtomicU64,
}

impl<T> HandleTable<T> {
    pub fn new() -> Self {
        HandleTable {
            inner: Mutex::new(HashMap::new()),
            next: AtomicU64::new(1),
        }
    }

    pub fn insert(&self, value: Arc<T>) -> u64 {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let mut map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        map.insert(id, value);
        id
    }

    pub fn get(&self, id: u64) -> Option<Arc<T>> {
        let map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        map.get(&id).cloned()
    }

    /// Removes the handle.  The second call for the same id returns `None`.
    pub fn take(&self, id: u64) -> Option<Arc<T>> {
        let mut map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        map.remove(&id)
    }

    pub fn len(&self) -> usize {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

pub fn searches() -> &'static HandleTable<crate::search::SearchSession> {
    static TABLE: OnceLock<HandleTable<crate::search::SearchSession>> = OnceLock::new();
    TABLE.get_or_init(HandleTable::new)
}

pub fn watches() -> &'static HandleTable<crate::watch::WatchSession> {
    static TABLE: OnceLock<HandleTable<crate::watch::WatchSession>> = OnceLock::new();
    TABLE.get_or_init(HandleTable::new)
}

/// Open document handles (provider IO).  Same table, same rules: a stale id is
/// not found, and an id is never reused.
pub fn docs() -> &'static HandleTable<crate::doc::DocHandle> {
    static TABLE: OnceLock<HandleTable<crate::doc::DocHandle>> = OnceLock::new();
    TABLE.get_or_init(HandleTable::new)
}

/// Live contexts, keyed by their address.  The address is only ever used as a
/// key: it is compared, never dereferenced, unless it is known to be live.
pub fn contexts() -> &'static HandleTable<crate::ctx::Ctx> {
    static TABLE: OnceLock<HandleTable<crate::ctx::Ctx>> = OnceLock::new();
    TABLE.get_or_init(HandleTable::new)
}
