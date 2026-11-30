//! Backend registry: one backend instance per [`RootSpec`].
//!
//! Instances are created lazily through registered factories, or registered
//! directly (tests, the local backend).  Network instance expiry is out of
//! scope for this step; the map keeps every instance alive.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};

use fs_types::{BPath, FsError, FsErrorKind, Location, RootSpec};

use crate::traits::Backend;

type Factory = Box<dyn Fn(&RootSpec) -> Option<Arc<dyn Backend>> + Send + Sync>;

struct CreateGuard<'a> {
    map: &'a Mutex<HashMap<RootSpec, Arc<Mutex<()>>>>,
    key: RootSpec,
}

impl Drop for CreateGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut map) = self.map.lock() {
            map.remove(&self.key);
        }
    }
}

#[derive(Default)]
pub struct Registry {
    backends: RwLock<HashMap<RootSpec, Arc<dyn Backend>>>,
    factories: RwLock<HashMap<&'static str, Factory>>,
    /// B9: one lock per new spec so two concurrent `get`s for the same spec do
    /// not run the factory twice, while different specs still connect in
    /// parallel.
    creating: Mutex<HashMap<RootSpec, Arc<Mutex<()>>>>,
}

impl Registry {
    pub fn new() -> Self {
        Registry::default()
    }

    /// Register a ready instance.  Replaces an existing instance for the same
    /// spec.
    pub fn register(&self, spec: RootSpec, backend: Arc<dyn Backend>) {
        self.backends.write().unwrap().insert(spec, backend);
    }

    /// Register a lazy factory for a scheme (`file`, `archive`, `smb`, ...).
    pub fn register_factory<F>(&self, scheme: &'static str, f: F)
    where
        F: Fn(&RootSpec) -> Option<Arc<dyn Backend>> + Send + Sync + 'static,
    {
        self.factories.write().unwrap().insert(scheme, Box::new(f));
    }

    /// Look up (and lazily create) the backend for one root.
    pub fn get(&self, spec: &RootSpec) -> Option<Arc<dyn Backend>> {
        if let Some(b) = self.backends.read().unwrap().get(spec) {
            return Some(Arc::clone(b));
        }
        let create_lock = {
            let mut map = self
                .creating
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            Arc::clone(
                map.entry(spec.clone())
                    .or_insert_with(|| Arc::new(Mutex::new(()))),
            )
        };
        // Remove the per-spec lock entry even when the factory returns None or
        // panics (a leak/poison would otherwise disable the spec forever).
        let _cleanup = CreateGuard {
            map: &self.creating,
            key: spec.clone(),
        };
        let _create = create_lock.lock().unwrap_or_else(|e| e.into_inner());
        // Another thread may have created it while we waited.
        if let Some(b) = self.backends.read().unwrap().get(spec) {
            return Some(Arc::clone(b));
        }
        let created = {
            let factories = self.factories.read().unwrap();
            let factory = factories.get(spec.scheme())?;
            factory(spec)?
        };
        self.backends
            .write()
            .unwrap()
            .insert(spec.clone(), Arc::clone(&created));
        Some(created)
    }

    pub fn require(&self, spec: &RootSpec) -> Result<Arc<dyn Backend>, FsError> {
        self.get(spec).ok_or_else(|| {
            FsError::with_message(
                FsErrorKind::NotFound,
                format!("no backend registered for scheme {:?}", spec.scheme()),
            )
        })
    }

    /// Backend + path for a location.
    pub fn resolve<'a>(
        &self,
        loc: &'a Location,
    ) -> Result<(Arc<dyn Backend>, &'a BPath), FsError> {
        Ok((self.require(&loc.root)?, &loc.path))
    }

    pub fn remove(&self, spec: &RootSpec) -> Option<Arc<dyn Backend>> {
        self.backends.write().unwrap().remove(spec)
    }

    pub fn len(&self) -> usize {
        self.backends.read().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn root_specs(&self) -> Vec<RootSpec> {
        self.backends.read().unwrap().keys().cloned().collect()
    }

    /// Drop instances whose backend reports it has been idle for `ttl`.
    /// Returns the specs removed.  The local backend has no `last_used` and is
    /// never evicted.
    pub fn evict_idle(&self, ttl: std::time::Duration) -> Vec<RootSpec> {
        let now = std::time::Instant::now();
        let mut jobs = self.backends.write().unwrap();
        let stale: Vec<RootSpec> = jobs
            .iter()
            .filter(|(_, b)| match b.last_used() {
                Some(t) => now.duration_since(t) >= ttl,
                None => false,
            })
            .map(|(s, _)| s.clone())
            .collect();
        for s in &stale {
            jobs.remove(s);
        }
        stale
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::testutil::MemBackend;

    #[test]
    fn registers_and_resolves() {
        let reg = Registry::new();
        let spec = RootSpec::Local;
        reg.register(spec.clone(), Arc::new(MemBackend::new()));
        assert_eq!(reg.len(), 1);
        assert!(reg.get(&spec).is_some());
        assert!(reg.get(&RootSpec::Host { tree: 1 }).is_none());

        let loc = Location::new(spec, BPath::parse(b"/x").unwrap());
        let (b, p) = reg.resolve(&loc).unwrap();
        assert_eq!(p.to_bytes(), b"/x");
        assert!(b.caps(p).contains(fs_types::Caps::POSIX_MODE));
    }

    #[test]
    fn lazy_factory_runs_once() {
        let reg = Registry::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let c = Arc::clone(&calls);
        reg.register_factory("host", move |_spec| {
            c.fetch_add(1, Ordering::SeqCst);
            Some(Arc::new(MemBackend::new()))
        });
        let spec = RootSpec::Host { tree: 3 };
        assert!(reg.get(&spec).is_some());
        assert!(reg.get(&spec).is_some());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(reg.require(&RootSpec::Sftp { host: "h".into(), port: 22, user: "u".into() }).is_err());
    }
}
