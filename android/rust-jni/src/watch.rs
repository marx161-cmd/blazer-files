//! Live refresh: one inotify watch per expanded directory, polled for diffs.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use fs_backend::{WatchDiff, WatchGuard, WatchSink};
use fs_types::{BPath, FsError, Location};

use crate::ctx::Ctx;
use crate::wireext::encode_diff_batch;

pub struct WatchSession {
    guard: Mutex<Option<Box<dyn WatchGuard>>>,
    diffs: Arc<Mutex<Vec<WatchDiff>>>,
    ended: Arc<AtomicBool>,
}

impl WatchSession {
    /// Drain coalesced diffs into one `BLD1` batch (empty when nothing changed).
    pub fn poll(&self) -> Vec<u8> {
        let diffs: Vec<WatchDiff> = {
            let mut guard = self.diffs.lock().unwrap_or_else(|e| e.into_inner());
            if guard.is_empty() {
                return Vec::new();
            }
            std::mem::take(&mut *guard)
        };
        encode_diff_batch(&diffs)
    }

    pub fn has_ended(&self) -> bool {
        self.ended.load(Ordering::SeqCst)
    }

    pub fn stop(&self) {
        if let Some(mut guard) = self.guard.lock().unwrap_or_else(|e| e.into_inner()).take() {
            guard.stop();
        }
    }
}

pub fn start(ctx: &Ctx, loc: &Location) -> Result<Arc<WatchSession>, FsError> {
    let (backend, path) = ctx.registry.resolve(loc)?;
    let diffs: Arc<Mutex<Vec<WatchDiff>>> = Arc::new(Mutex::new(Vec::new()));
    let ended = Arc::new(AtomicBool::new(false));

    let d2 = Arc::clone(&diffs);
    let e2 = Arc::clone(&ended);
    let sink: WatchSink = Box::new(move |diff: WatchDiff| {
        if diff.ended {
            e2.store(true, Ordering::SeqCst);
        }
        let mut guard = d2.lock().unwrap_or_else(|e| e.into_inner());
        // Keep the batch bounded: a storm of events must not grow without limit
        // while the UI is in the background.  Mark overflow and let the pane
        // re-list instead.
        if guard.len() >= 64 {
            if let Some(last) = guard.last_mut() {
                last.overflow = true;
            }
            return;
        }
        guard.push(diff);
    });

    let guard = backend.watch(path, sink)?;
    Ok(Arc::new(WatchSession {
        guard: Mutex::new(Some(guard)),
        diffs,
        ended,
    }))
}

/// Convenience for tests: watch one local path and wait for the next diff.
#[allow(dead_code)]
pub fn wait_for_diff(session: &WatchSession, timeout: std::time::Duration) -> Option<Vec<u8>> {
    let start = std::time::Instant::now();
    while start.elapsed() < timeout {
        let batch = session.poll();
        if !batch.is_empty() {
            return Some(batch);
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    None
}

#[allow(dead_code)]
pub fn root_of(loc: &Location) -> BPath {
    loc.path.clone()
}
