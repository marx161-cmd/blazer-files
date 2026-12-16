# Vendored patch: smb 0.12.1

Wired in through `[patch.crates-io]` in `rust/Cargo.toml` and in
`android/rust-jni/Cargo.toml` (the APK's own workspace; a `[patch]` only
applies from the workspace being built). Lines are marked
`PATCH (blazer-files)`.

Why (2026-12-16 phone regression): in `multi_threaded` mode, when the server
closed or reset the TCP connection, the receive loop ended and failed the
requests waiting at that moment, but the worker was never marked stopped.
Every later request was still queued on the dead connection and waited the
whole receive timeout, `OperationTimeout(ReceiveNextMessage)`, forever.

1. `connection/worker/parallel/base.rs`: `ParallelWorker::mark_stopped`.
2. `connection/worker/parallel/threading_backend.rs`: the receive loop marks
   the worker stopped (under the state lock, before draining the waiters),
   so later requests fail at once with `ConnectionStopped`; `stop()` no
   longer panics when the send loop already ended.
3. `connection.rs`: `Connection::is_alive()`, so fs-net can drop a cached
   client whose connection is gone *before* sending a request on it.
