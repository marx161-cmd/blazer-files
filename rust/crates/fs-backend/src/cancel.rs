//! Cancellation and per-operation context.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use fs_types::FsError;

/// A cooperative cancel flag shared by the caller (job engine, UI) and the
/// worker.  Cheap to clone; every clone sees the same flag.
#[derive(Debug, Clone, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        CancelToken(Arc::new(AtomicBool::new(false)))
    }

    /// Request cancellation.  Idempotent.
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    /// Clear the flag.  Only the owner of a token being reused should do this.
    pub fn reset(&self) {
        self.0.store(false, Ordering::SeqCst);
    }

    /// `Err(Interrupted)` if cancellation was requested.
    pub fn check(&self) -> Result<(), FsError> {
        if self.is_cancelled() {
            Err(FsError::interrupted())
        } else {
            Ok(())
        }
    }
}

/// Context passed to every backend call: the cancel flag and an optional
/// deadline.  Backends with blocking network I/O must poll the flag.
#[derive(Debug)]
pub struct OpCtx<'a> {
    pub cancel: &'a CancelToken,
    pub deadline: Option<Instant>,
}

impl<'a> OpCtx<'a> {
    pub fn new(cancel: &'a CancelToken) -> Self {
        OpCtx { cancel, deadline: None }
    }

    pub fn with_deadline(cancel: &'a CancelToken, deadline: Instant) -> Self {
        OpCtx { cancel, deadline: Some(deadline) }
    }

    /// Check both cancellation and the deadline.
    pub fn check(&self) -> Result<(), FsError> {
        self.cancel.check()?;
        if let Some(d) = self.deadline {
            if Instant::now() >= d {
                return Err(FsError::new(fs_types::FsErrorKind::Timeout));
            }
        }
        Ok(())
    }

    /// Check only the cancel flag (used by loops that already handle timeouts).
    pub fn check_cancel(&self) -> Result<(), FsError> {
        self.cancel.check()
    }
}

/// A path with its backend, used by the helpers below.
pub struct BackendRef<'a> {
    pub backend: &'a dyn super::Backend,
}

#[cfg(test)]
mod tests {
    use super::*;
    use fs_types::BPath;
    use std::time::Duration;

    #[test]
    fn token_cancels_all_clones() {
        let t = CancelToken::new();
        let t2 = t.clone();
        assert!(t.check().is_ok());
        t2.cancel();
        assert!(t.is_cancelled());
        assert!(t.check().unwrap_err().is_interrupted());
        t.reset();
        assert!(t.check().is_ok());
    }

    #[test]
    fn deadline_is_checked() {
        let t = CancelToken::new();
        let cx = OpCtx::with_deadline(&t, Instant::now() - Duration::from_millis(1));
        assert!(matches!(
            cx.check().unwrap_err().kind,
            fs_types::FsErrorKind::Timeout
        ));
    }

    #[test]
    fn path_error_attaches() {
        let p = BPath::parse(b"/a/b").unwrap();
        let e = FsError::not_found(p.clone());
        assert_eq!(e.path.as_ref(), Some(&p));
    }
}
