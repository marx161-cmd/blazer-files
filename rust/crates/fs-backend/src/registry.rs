//! Backend registry: one backend instance per [`RootSpec`].
//!
//! Instances are created lazily through registered factories, or registered
//! directly (tests, the local backend).  The map keeps every instance alive;
//! what expires is a network backend's *session* (round-3 item 4): see
//! [`Registry::close_idle_sessions`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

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

/// A network session that served nothing for this long is closed.
pub const IDLE_SESSION_TTL: Duration = Duration::from_secs(10 * 60);
/// [`Registry::get`] looks for idle sessions at most this often.
pub const IDLE_SWEEP_EVERY: Duration = Duration::from_secs(60);

#[derive(Default)]
pub struct Registry {
    backends: RwLock<HashMap<RootSpec, Arc<dyn Backend>>>,
    factories: RwLock<HashMap<&'static str, Factory>>,
    /// B9: one lock per new spec so two concurrent `get`s for the same spec do
    /// not run the factory twice, while different specs still connect in
    /// parallel.
    creating: Mutex<HashMap<RootSpec, Arc<Mutex<()>>>>,
    /// When `get` last swept for idle sessions (`None` = never).
    last_sweep: Mutex<Option<Instant>>,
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
    ///
    /// Also the opportunistic point where idle network sessions are closed
    /// (at most every [`IDLE_SWEEP_EVERY`], never the one being asked for):
    /// no timer or thread of its own keeps the phone awake for it.
    pub fn get(&self, spec: &RootSpec) -> Option<Arc<dyn Backend>> {
        self.sweep_idle_sessions(spec, Instant::now());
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

    /// Close the network session of every backend (except `except`) that
    /// served nothing for `ttl` and is not in use; see
    /// [`Backend::close_idle_session`].  Returns the specs whose session was
    /// closed.  The instances stay registered: a pending host-key offer, a
    /// place's Weak handles and an in-flight job's `Arc` all stay valid, and
    /// the next call reconnects.
    ///
    /// (Replaces `evict_idle`, which had no caller and would have dropped
    /// whole instances: a second instance for the same place while a job still
    /// held the first, a lost host-key offer, and the root daemon's backend,
    /// which has its own idle stop, evicted too.)
    pub fn close_idle_sessions(&self, ttl: Duration, except: Option<&RootSpec>) -> Vec<RootSpec> {
        // Snapshot, then call without the map lock.  Each backend's close
        // must not block (see the trait): this runs on the thread of whatever
        // call reached `get`, possibly the provider thread.
        let all: Vec<(RootSpec, Arc<dyn Backend>)> = self
            .backends
            .read()
            .unwrap()
            .iter()
            .filter(|(s, _)| Some(*s) != except)
            .map(|(s, b)| (s.clone(), Arc::clone(b)))
            .collect();
        all.into_iter()
            .filter(|(_, b)| b.close_idle_session(ttl))
            .map(|(s, _)| s)
            .collect()
    }

    /// The throttled sweep `get` runs.
    fn sweep_idle_sessions(&self, asked: &RootSpec, now: Instant) {
        {
            let mut last = self.last_sweep.lock().unwrap_or_else(|e| e.into_inner());
            match *last {
                Some(t) if now.saturating_duration_since(t) < IDLE_SWEEP_EVERY => return,
                _ => *last = Some(now),
            }
        }
        self.close_idle_sessions(IDLE_SESSION_TTL, Some(asked));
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

    #[test]
    fn get_sweeps_idle_sessions_throttled_and_never_the_one_asked_for() {
        // Round-3 item 4: idle sessions were never closed (`evict_idle` had no
        // caller).  `get` is the opportunistic sweep point.
        let reg = Registry::new();
        let a = Arc::new(MemBackend::new());
        let b = Arc::new(MemBackend::new());
        let sa = RootSpec::Host { tree: 1 };
        let sb = RootSpec::Host { tree: 2 };
        reg.register(sa.clone(), a.clone());
        reg.register(sb.clone(), b.clone());
        // The first get sweeps every *other* backend.
        assert!(reg.get(&sa).is_some());
        assert_eq!(a.idle_closes.load(Ordering::SeqCst), 0, "the backend asked for is about to be used");
        assert_eq!(b.idle_closes.load(Ordering::SeqCst), 1);
        // Within the throttle window: no second sweep.
        assert!(reg.get(&sb).is_some());
        assert_eq!(a.idle_closes.load(Ordering::SeqCst), 0);
        assert_eq!(b.idle_closes.load(Ordering::SeqCst), 1);
        // A minute later it sweeps again.
        let later = Instant::now() + IDLE_SWEEP_EVERY + Duration::from_secs(1);
        reg.sweep_idle_sessions(&sb, later);
        assert_eq!(a.idle_closes.load(Ordering::SeqCst), 1);
        assert_eq!(b.idle_closes.load(Ordering::SeqCst), 1);
        // The instances stay registered: a session closes, not the backend.
        assert_eq!(reg.len(), 2);
        assert!(std::ptr::addr_eq(Arc::as_ptr(&reg.get(&sa).unwrap()), Arc::as_ptr(&a)));
        let closed = reg.close_idle_sessions(IDLE_SESSION_TTL, None);
        assert_eq!(closed.len(), 2);
    }
}
