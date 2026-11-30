# Task 2a fix round 2 brief — I1, I2, minors (after review of the original diff)

Read first: `.superpowers/sdd/documents-provider/task-2a-review.md` (B1 is already being
fixed in your round 2 and is not repeated here) and your own `task-2a-report.md`.

Scope: the three findings below in the files named. No `rust/` library changes. No picker
work. No writes. Nothing installed.

## I1 (important) — `apps` labels: one sweep, not one query per package

`BlazerDocumentsProvider.kt:314-327` resolves each package's label with
`getApplicationInfo` while building the listing, which the brief forbids ("Do not query
`PackageManager` per child — resolve labels lazily and cache them").

Fix: on the first `apps` listing (and after `invalidate`/package-change if you already
have a hook), do **one** `getInstalledApplications(0)` sweep into a
`Map<pkg, label>` cached in the provider, then use only the map while listing. Unknown
entries fall back to the entry name as today. Keep the cache hit-only semantics for
packages installed later, or refresh the map on each `queryRoots` — your call, say which
in the report.

## I2 (important) — a document handle must survive the daemon's idle reaper

`rust-jni/src/doc.rs:23` says a handle "cannot be evicted". That is false: the root
client has a 600 s idle shutdown, so an fd opened by a media player, paused for 11
minutes, then seeking, gets `session_changed`/`EIO` forever.

Fix in `android/rust-jni/src/doc.rs` (`blazer_doc_read`), not in the core:

- `DocHandle` keeps the `location` bytes and the backend `Arc` it was opened with.
- If `read_at` fails with a session/daemon-loss error (the kind `RootBackend` uses for
  `session_changed`), reopen once through the same backend at the same path and retry
  the read at the same offset. Do this **only** for that error class; a real
  `NotFound`/`AccessDenied`/`Io` must surface unchanged.
- If the reopen or the retry fails, return the original error (never mask it).
- Fix the comment to describe this behaviour.
- If you can build a host test cheaply (short idle timeout or a killed daemon), add it;
  if not, say so explicitly instead of claiming coverage.

## Minors (fix if cheap, otherwise say why not)

- `ProviderIo.error` is a shared field: two concurrent provider calls can read each
  other's message. Return the error together with the result (or key it per call).
- `RootSupport.isConfigured()` is process-global while `configure` is per-context; the
  provider gate must reflect **its own** context. Track that in `ProviderIo`.
- One callback HandlerThread for every open document: acceptable, but make sure a
  callback cannot block on something the pane holds. If it already cannot, say so.

## Verify

```
cd /home/comrade/builds/android/blazer-documentsui/android/rust-jni && nice -n 15 cargo test
cd /home/comrade/builds/android/blazer-documentsui/rust && nice -n 15 cargo test
cd /home/comrade/builds/android/blazer-documentsui/android && nice -n 15 ./gradlew test --rerun-tasks
cd /home/comrade/builds/android/blazer-documentsui/android && nice -n 15 ./gradlew assembleSystem
```

Quote the result lines. Report to `.superpowers/sdd/documents-provider/task-2a-fix2-report.md`:
per finding what changed and how it is proven, quoted commands, and anything the reviewer
should attack (especially the reopen path: can it loop, can it mask an error, what
happens to `size` after a reopen).
