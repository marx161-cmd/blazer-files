# blazer-files Rust core

Host-only core for the blazer-files Android file manager.  Everything builds and
tests on Linux with `cargo test --workspace`; the only async code is inside
`fs-net` (SFTP), and its public API is blocking.  Paths are bytes end to end,
the job engine is synchronous, and every network or archive operation honours a
cancel token.

- **fs-types** — byte paths (`BPath`, strict about `..`), `Location`/`RootSpec`
  (Local, Archive, Smb, Sftp, Host), `Stat`/`FileKind`/`FileKey`, the error model
  and the little-endian wire records: the 32-byte listing header with 96-byte
  entries, the 128-byte job snapshot and the question buffer.  No dependencies
  beyond `std`.
- **fs-backend** — the blocking `Backend` trait and its handles/options, the
  `CancelToken`/`OpCtx`, a `Registry` (lazy factories, idle eviction) and the
  generic single-node `copy_node`/`move_node`: atomic temp-then-rename publish,
  `security.*` never copied, ownership only as root, fsync before a cross-device
  unlink, and recursive removal that never follows a symlink.
- **fs-local** — the local POSIX backend on `rustix`: `getdents64` plus
  `statx`/`fstatat` on a directory fd, per-component `O_PATH` walks (long paths,
  search-only ancestors), non-blocking opens that refuse FIFOs, sparse-aware
  copy (`FICLONE` → `SEEK_DATA`/`SEEK_HOLE` + `copy_file_range` → `sendfile` →
  buffered), fd-verified recursive delete, xattrs/times/mode through
  `/proc/self/fd`, and an inotify watcher that reports coalesced `WatchDiff`s
  and survives transient re-list failures.
- **fs-jobs** — the job engine: a bounded worker count, an unbounded-but-counted
  queue whose `submit` never blocks, iterative scan/transfer/delete, the
  conflict state machine with per-kind “apply to all”, parked questions,
  consistent progress snapshots, pause/cancel, duplicate naming, archive
  pack/extract jobs and the `RunPlan` job used by the sorter with a per-item
  source-unchanged re-check and a journal sink that sees an **intent** before
  the filesystem operation and a **done** after (plus every directory the run
  actually created, with its dev/ino).  Pack writes a temp sibling and
  publishes with NOREPLACE; extract asks Replace/Skip/KeepBoth and never
  truncates an existing file.  Both stream, honour pause/cancel per chunk and
  run in the transfer queue.
- **fs-query** — listing assembly into the flat binary buffer, natural sort keys
  behind a `Collator` trait, deterministic sorting, streaming name search,
  recursive directory size, BLAKE3/SHA-256 checksums and extension MIME types.
- **fs-net** — SMB (`smb` 0.12.1, blocking multi-threaded; the vendored
  `smb-transport` sets `TCP_NODELAY`, see `vendor/smb-transport/PATCH.md`; the
  vendored `smb` fails requests on a connection the server closed at once
  instead of after the receive timeout, see `vendor/smb/PATCH.md`; both are
  patched in here *and* in `android/rust-jni/Cargo.toml`, the APK's own
  workspace) and
  SFTP (`russh` + `russh-sftp` on a private tokio runtime).  Credentials come
  from a `CredentialProvider` (never a URI), SFTP host keys are mandatory
  (unknown → typed fingerprint question with `pending_host_key`/`accept_host_key`,
  a different algorithm is `HostKeyChanged`, revoked keys are refused),
  connect and per-operation timeouts are separate (the SMB request timeout is
  not the 5 s connect timeout), the backends reconnect after a drop, SMB handles
  are closed on every path, sizeable SMB I/O is split into 256 KiB requests,
  SFTP uses `posix-rename@openssh.com` when available and otherwise a
  backup-restore replace, upload completion propagates every pipelined-write
  error, and a fast TCP probe exists.
- **fs-fast** — the fast content path to a desktop (2026-12-25, same code on
  both ends): knock over Tailscale (`blazer-fastd` answers only on its
  Tailscale interface, port 1765), the sending side opens a one-connection door
  for 10 s, the receiver connects straight over the home network (Tailscale
  address if that fails), TLS 1.3 with both one-transfer certificates pinned
  from the knock plus a one-time secret, 1 MiB streamed writes, BLAKE3 + length
  checked, temp file + rename on the desktop.  Plumbing after KDE Connect's LAN
  backend (notices in `src/lib.rs`).  Used by `SftpBackend::fast_fetch` /
  `fast_store` through `fs_backend::copy_node`; listing, rename, delete, mkdir
  stay SFTP.  Binaries: `blazer-fastd` (systemd units in `systemd/`) and
  `blazer-fast` (the knocking side as a command, for phone tests).
- **fs-archive** — archives as read-only `RootSpec::Archive` roots: zip, tar,
  tar.gz, tar.zst, tar.xz, 7z and single `.gz`/`.xz`/`.zst`; zip/tar/tar.zst
  packing and traversal-safe extraction.  Reads are streaming (a 512 MiB entry
  costs a 64 KiB window, XZ included), extraction is one pass with
  `openat(O_NOFOLLOW)` per component, symlink entries are created last and a
  file below a symlink entry is refused, existing targets are only replaced
  after a question and via temp+rename, and pack streams to a temp sibling
  (AES-256 zip needs a seekable local destination).  Corrupt 7z is a typed
  `Protocol` error, never a panic, and header-declared sizes are never
  pre-allocated.  The index invalidates on the outer file’s size/mtime/inode,
  zip reads use the central directory, tar hardlinks resolve to their target,
  encrypted archives return `PasswordRequired`, and names stay bytes (CP437
  display for non-UTF-8 zip).
- **fs-sort** — the automatic sorter: serde rule model, pure matching (extensions,
  kinds, globs/regex, size, age, hidden, temp files), destination templates
  (`{year}`, `{ext}`, `{kind}`, `{source}`, `{rel_dir}`), a validated plan that
  is the dry run and reserves names case-insensitively (an in-plan collision
  never becomes an overwrite), one `RunPlan` job per run with an fsynced
  intent/done journal scoped by run id, undo that moves back with `move_node`,
  deletes a copy only on an exact metadata match, refuses DELETE and only
  removes directories the run created, DELETE rules that actually delete,
  symlinked directories that are never followed, and a production
  `watch_rule` wrapper on `fs-local`’s watcher (quiet period + two settled
  stats).
