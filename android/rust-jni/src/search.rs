//! Streaming, cancellable name search: a background walk the UI polls.

use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use fs_backend::{CancelToken, OpCtx};
use fs_types::{BPath, FsError, FsErrorKind, Location};

use crate::ctx::Ctx;
use crate::wireext::search_hits_to_listing;

pub struct SearchSession {
    cancel: CancelToken,
    hits: Arc<Mutex<Vec<fs_query::SearchHit>>>,
    done: AtomicBool,
    error: Mutex<Option<FsError>>,
    root: BPath,
}

impl SearchSession {
    /// Drain new hits into one listing-format buffer (empty when none).
    pub fn poll(&self, ctx: &Ctx) -> Vec<u8> {
        let hits: Vec<fs_query::SearchHit> = {
            let mut guard = self.hits.lock().unwrap_or_else(|e| e.into_inner());
            if guard.is_empty() {
                return Vec::new();
            }
            std::mem::take(&mut *guard)
        };
        search_hits_to_listing(&ctx.mime, &self.root, &hits)
    }

    pub fn is_done(&self) -> bool {
        self.done.load(Ordering::SeqCst)
    }

    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    pub fn error_text(&self) -> Option<String> {
        self.error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|e| e.to_string())
    }
}

pub fn start(
    ctx: &Ctx,
    loc: &Location,
    query: &[u8],
    max_results: usize,
) -> Result<Arc<SearchSession>, FsError> {
    let (backend, path) = ctx.registry.resolve(loc)?;
    let root = path.clone();
    let hits: Arc<Mutex<Vec<fs_query::SearchHit>>> = Arc::new(Mutex::new(Vec::new()));
    let session = Arc::new(SearchSession {
        cancel: CancelToken::new(),
        hits: Arc::clone(&hits),
        done: AtomicBool::new(false),
        error: Mutex::new(None),
        root: root.clone(),
    });

    let s2 = Arc::clone(&session);
    let query = query.to_vec();
    let opts = fs_query::SearchOpts {
        max_results: max_results.clamp(1, 200_000),
        ..Default::default()
    };
    std::thread::Builder::new()
        .name("blazer-search".into())
        .spawn(move || {
            let cx = OpCtx::new(&s2.cancel);
            let result = fs_query::search(&*backend, &root, &query, &opts, &cx, &mut |hit| {
                if s2.cancel.is_cancelled() {
                    return ControlFlow::Break(());
                }
                hits.lock().unwrap_or_else(|e| e.into_inner()).push(hit);
                ControlFlow::Continue(())
            });
            if let Err(e) = result {
                *s2.error.lock().unwrap_or_else(|x| x.into_inner()) = Some(e);
            }
            s2.done.store(true, Ordering::SeqCst);
        })
        .map_err(|e| FsError::with_message(FsErrorKind::Internal, e.to_string()))?;
    Ok(session)
}
