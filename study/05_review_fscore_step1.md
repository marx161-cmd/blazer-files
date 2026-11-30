# Review: fs-core step 1 (Rust workspace `blazer-documentsui/rust/`)

Date: 2026-11-27. Scope: crates fs-types, fs-backend, fs-local, fs-jobs, fs-query
(~12k lines). Read-only review against `01_materialfiles_plumbing.md` sections 4, 7 and 8.

**Proofs:** `/tmp/claude-1000/-home-comrade-homelab/44e67710-1d5a-4a55-97c6-d94844263b48/scratchpad/review-fscore/tests/proofs.rs`
(a scratch crate with path dependencies on the five crates). Each test asserts the **buggy**
behaviour, so a passing test means the finding was reproduced. Run it with
`CARGO_TARGET_DIR=$PWD/target nice -n 15 cargo test --test proofs -- --test-threads=1`. P3 and P11
abort the test process on purpose (stack overflow), so run them alone. The scratch directory
is in tmpfs and is lost on reboot. Copy the file somewhere else if you want to keep it.

Counts: **3 data loss, 3 crash, 6 wrong result, 7 robustness, 9 nits, 7 tests that do not test
what their name says.** 11 findings are proven by a program (P1 to P13), the rest come from
reading the code.

---

## Data loss

### D1. A failed copy's cleanup deletes a target file that the copy did not create. PROVEN (P1)
`fs-backend/src/transfer.rs:236-253, 282-284`, `fs-local/src/copy.rs:62-69`

- `copy_file` decides "target missing" from a `stat` (236). Later the data copy opens the target
  with `O_CREAT|O_EXCL` (copy.rs:66 / `stream_copy` 326).
- If anything creates the name in between, the exclusive open fails with `EEXIST`. The error path
  at 282-284 then runs `dst.remove(&write_to)`. In the non-replace case `write_to` is the
  final name, so it unlinks the **other party's file**.
- The design says two jobs into the same target directory are not serialized, so the race is
  realistic. Example: job A and job B both move a file named `x` into `D` (a double tap, or two
  sources with the same name; 2 workers).
  1. A and B both stat `D/x` and see it missing.
  2. A creates `D/x` and starts writing.
  3. B's exclusive open fails, and B's cleanup unlinks `D/x`.
  4. A keeps writing to an unlinked inode, fsyncs, runs `sync_dir`, and then `move_node` unlinks
     A's source (transfer.rs:506).
  5. Result: the file is gone everywhere, and A reports success.
- P1 reproduces step 3 with a backend that lets `stat` miss the file once: the pre-existing
  `dst` ("SOMEONE ELSE'S FILE") is deleted.
- Fix: remove only what this call created. `copy_file_fast` and `stream_copy` should report
  whether the create succeeded, and the generic layer should skip the cleanup for an `EEXIST`
  create. Better: always write to a temp name, then publish it with
  `renameat2(RENAME_NOREPLACE)`. A conflict then becomes a clean `Exists` and no target is
  ever half-visible.

### D2. Recursive delete can follow a directory that was swapped for a symlink. PROVEN (P5, simulated race)
`fs-jobs/src/engine.rs:1185-1290` with `fs-local/src/fsutil.rs:105-116`, `local.rs:124-132, 243-251`

- `delete_node` works on **paths**: it stats `path` (no follow), then calls `backend.list(path)`
  and `backend.remove(path/child)`. Every one of those calls re-resolves the full path from `/`
  with `openat`, which follows symlinks in every component (`open_dir_walk`). `O_NOFOLLOW`
  is never applied to directory components.
- Scenario: another process replaces `tree/sub` with a symlink to `/sdcard/DCIM` after
  `delete_node` has stat'ed `sub` as a directory and before it lists it. Any app with storage
  access can do this on shared storage.
  - `list` follows the link and returns the DCIM entries.
  - Each entry is unlinked through the link.
  - Only the final `rmdir` of the link fails.
- This is the CVE-2022-21658 (`remove_dir_all`) pattern. P5 injects the swap at that point, and
  `precious/photo.jpg` outside the tree is deleted.
- Fix: delete with directory fds.
  1. Open each child directory with `openat(parent_fd, name, O_DIRECTORY|O_NOFOLLOW)`.
  2. `fstat` it and compare (dev, ino) with the entry that was stat'ed.
  3. Read entries with `getdents` on that fd and `unlinkat(fd, name)`, recursing on fds, never on
     re-resolved paths.

  The same applies to the move's post-order source removal.

### D3. A failed cross-filesystem move with "Replace" destroys the old target. PROVEN (P9)
`fs-backend/src/transfer.rs:502-510`

- `move_node` (copy + unlink path):
  1. `copy_node` atomically renames the new copy over the old target.
  2. If `src.remove` then fails (read-only source directory, EACCES, EROFS, a source on a FUSE
     volume that refuses the unlink), the "undo" removes `dp`, which is now the **new** copy.
- The old target is already gone, so the user is left with the source only. The target the user
  only agreed to replace *if the move succeeded* is lost, while the job reports an error.
- The same undo also runs when `src.remove` returns `NotFound` (for example the source was
  removed concurrently). It then deletes the only remaining copy.
- P9: source directory mode 0555, target `x` = "OLD VERSION", answer Replace. Afterwards `d/x`
  does not exist.
- Fix: do not undo after an atomic replace (leave the new target and the untouched source, and
  report "source could not be removed"), and never undo on `NotFound`. Alternatively, rename the
  old target to a backup temp name and restore it on failure.

---

## Crash

### C1. Deep trees overflow the worker stack and abort the whole process. PROVEN (P11)
`fs-jobs/src/engine.rs:489` (`scan_node`), `626/678` (`transfer_node`/`transfer_dir`),
`1185` (`delete_node`), `451` (`scan_node_quiet`: no depth limit at all), `1284` (Retry recursion)

- Every walk recurses on the native stack. Workers are spawned with the default 2 MiB stack.
- Release build, plain directory chain: depth 400 copies, **depth 800 aborts** with
  "thread 'blazer-job-0' has overflowed its stack". The debug build dies at about 140 levels.
- `MAX_DEPTH = 2048` is never reached.
- Inside the Android system app a stack overflow kills the whole process, not one job. A depth
  of 800 is easy to reach through D4/P3, archive bombs, or a hostile app creating a deep tree on
  `/sdcard`.
- Fix: make the scan, transfer and delete walks iterative with a heap stack (they are already
  structured as pre/post-order, so an explicit `Vec<Frame>` fits). Until then, spawn the workers
  with an explicit large stack and set MAX_DEPTH from a measured frame size. `delete_node`'s
  Retry path should loop, not recurse.

### C2. "Into itself" through a symlink that points into the source is missed, and the copy feeds on itself. PROVEN (P3)
`fs-backend/src/transfer.rs:105-122`

- `self_target` walks the **lexical** ancestors of the target path (`cur.parent()`), stat'ing each
  one with follow.
- Scenario: copy `/a/src` into `/b/link`, where `link -> /a/src/sub`. The path ancestors are
  `/b/link/src`, `/b/link` (the key of `sub`, not of `src`), `/b`, `/`. None matches, so the
  copy runs.
- `transfer_dir` creates `src/sub/src`, lists `src/sub`, finds the new `src`, and descends into
  it again, without end.
- P3 shows no question was asked. The release build reached 319 `sub/src` pairs (638 levels) and
  then aborted with a stack overflow. The test `self_target_through_a_symlink_alias` only covers
  an alias *above* the source.
- Fix: walk the **real** ancestors from the opened target directory fd (`openat(fd, "..")` up to
  the root, comparing (dev, ino) at each step). As a second guard, record the keys of directories
  this job created and never descend into a source entry whose key is in that set.

### C3. A panic in a worker leaves the job running forever. PROVEN (P7)
`fs-jobs/src/engine.rs:204-245`

- There is no `catch_unwind` around `run_one`. A panic anywhere in a backend or the engine kills
  the worker thread, and the job stays in `STATE_SCANNING`/`RUNNING` forever.
- `forget()` refuses to remove the stuck job. The pool silently loses a worker, and after all
  workers have died every submit fails.
- If the panic happens while a `JobHandle` mutex is held, every later `lock().unwrap()` panics
  too, including `snapshot()` called from the JNI thread. A panic across JNI is an abort.
- Fix: wrap `run_one` in `catch_unwind` and finish the job with `FAILED/Internal`. Use
  `lock().unwrap_or_else(PoisonError::into_inner)` on the handle mutexes, and catch_unwind at
  every JNI entry point.

---

## Wrong result

### W1. A read-only source directory cannot be copied. PROVEN (P2)
`fs-backend/src/transfer.rs:168-169`

- The target directory is created with the source mode, and `copy_metadata` then applies that
  mode again **before** the children are copied. With a 0555 (or 0500) source, every child
  copy fails with EACCES.
- uid 1000 is not root, so DAC applies on the device.
- Fix: `mkdir` with 0700 (or `mode | 0o700`) and apply the real mode only in
  `refresh_dir_metadata` after the children are done.

### W2. The path walk needs READ permission on every ancestor, not just search. PROVEN (P6), Android trap
`fs-local/src/fsutil.rs:105-116` (`open_dir_walk`, used by every operation)

- Each component is opened with `O_RDONLY|O_DIRECTORY`. That requires `r` on every ancestor
  directory (plus SELinux `open`/`read` on the directory type); the kernel's own path walk only
  needs `x`/`search`.
- P6: under a mode-0111 directory, `std::fs::metadata` and `read_dir` work, while
  `LocalBackend::stat` and `list` return access-denied.
- On Android, many ancestors are search-only for uid 1000 or for `system_app` in SELinux
  (`/storage/emulated`, `/mnt/user/N`, `/data/user/N`, app data roots). Check the exact set on
  the device. Whole subtrees can turn unreachable on the device even though every host test
  passes.
- It also costs one `openat` per component per operation (O(depth) FUSE round trips per stat).
- Fix: use `O_PATH|O_DIRECTORY` for the components of the walk, and open `O_RDONLY` only for
  the directory being listed. Consider caching the parent fd per job or directory.

### W3. Read-only capability is looked up by lexical path, so `/sdcard/...` reads as read-only. PROVEN (P12, constructed mountinfo)
`fs-local/src/mounts.rs:91-97`, `local.rs:106-115`, `mounts.rs:134-139`

- `mount_for` does a prefix match on the path as given. `/sdcard` is a symlink to
  `/storage/self/primary`, so `/sdcard/Download` matches the `/` mount. On Android `/` is
  `ro`, so `caps()` reports `READ_ONLY` for the whole of `/sdcard`.
- The table is loaded once and only reloaded by an explicit `refresh()`, so SD card or USB
  mounts and remounts are not seen.
- `read_to_string` fails on a mountinfo line with non-UTF-8 bytes, which leaves an empty table:
  nothing is read-only.
- Fix: resolve the path first (open it and match the `st_dev` major:minor against mountinfo,
  which is exact even through bind mounts), read mountinfo as bytes, and reload when the
  fingerprint changes (poll `/proc/self/mountinfo` for `POLLPRI`).

### W4. Case-only rename fails on casefold storage. FROM READING, Android trap
`fs-jobs/src/engine.rs:1319`, `fs-local/src/local.rs:265-281`

- The Rename job always uses `no_replace`.
  - On a casefold f2fs/ext4 directory, the lookup of `A` finds the existing `a`, so
    `renameat2(RENAME_NOREPLACE)` returns `EEXIST`.
  - On FUSE (`EINVAL` from rename2), the fallback `statat("A")` also succeeds, so the result is
    `Exists` there too.
- Design item 5 asks for exactly this case. The test meant to cover it doesn't (T2).
- Fix: when source and target stat to the same (dev, ino) and the names differ, do a plain rename
  (or two steps through a temp name, which works everywhere). Test it on a loop-mounted
  `-O casefold` image.

### W5. Move forces `Preserve::All`, which copies `security.selinux` and ownership and floods warnings. FROM READING, Android trap
`fs-jobs/src/engine.rs:299`, `fs-backend/src/transfer.rs:385-415`, `fs-local/src/local.rs:322-341`

- A cross-filesystem move copies every xattr, including `security.selinux`, plus uid/gid.
  - Where relabel is allowed, the target keeps the source label (for example an
    `app_data_file` label under `/data/media`), and other apps or MediaProvider cannot open it.
  - Where relabel is denied, every file gets a warning.
  - `chown` without CAP_CHOWN fails with EPERM on every file.
- On FUSE `/storage/emulated`, `listxattr` returns `EOPNOTSUPP`, and that is counted as a
  warning for every copied file (transfer.rs:411-414).
- Result: every move from or to `/sdcard` reports N metadata warnings, and real failures are lost
  in the noise.
- Fix:
  - Never copy `security.*`. Let the target directory's label apply.
  - Treat `ENOTSUP`/`ENODATA` from listxattr/getxattr as "no xattrs".
  - Only attempt chown when the effective uid is 0 or ownership actually differs.
  - Consider `Preserve::Basic`+user xattrs as the default for Move.

### W6. "Paste into the same folder" through an alias path is silently skipped. FROM READING
`fs-jobs/src/engine.rs:360-375`, `transfer.rs:92-97`

- The duplicate-name path triggers only when the byte paths are equal. Copying
  `/sdcard/a.txt` into `/storage/emulated/0` reaches `self_target`, which returns `OverItself`
  (same inode). The job is skipped and reports Done with nothing copied.
- Fix: treat `OverItself` for a Copy job as the duplicate-name case (dev+ino of the target
  directory equals the source parent), not a skip.

---

## Robustness

### R1. `submit()` blocks the caller when 64 transfers are queued. PROVEN (P8)
`fs-jobs/src/engine.rs:46, 84`

- `tx.send` on a bounded(64) channel blocks. P8: with 1 worker parked on a question, the 65th
  submit never returns.
- Called from the UI or JNI thread, that is an ANR.
- Fix: use an unbounded queue (or a `VecDeque` + condvar) and limit concurrency with the worker
  count, or use `try_send` and mark the job failed or queued.

### R2. One failed re-list ends the watcher for good while the guard is still alive. PROVEN (P13)
`fs-local/src/watcher.rs:201-211`

- Any `list_entries` error (a transient EACCES, EIO, or FUSE hiccup) sends one `overflow` diff and
  `break`s. P13: after `chmod 000` and back, a new file is never reported, and the sink channel
  is disconnected.
- The consumer has no signal that the watch ended. It looks the same as an ordinary "reload".
- Fix: keep watching and retry the re-list on the next event or with backoff, or send an explicit
  "watch ended" flag in the diff.

### R3. Watcher diff is O(old × new). FROM READING
`fs-local/src/watcher.rs:121-125`

- `removed` scans `seen` linearly for each old entry. For a 10k-entry directory that is 10^8
  byte-vector compares per event batch.
- A download into the directory streams MODIFY events, which re-list (with statx of every entry)
  about once a second (MAX_DRAINS × QUIET), so this matters.
- Fix: use a `HashSet` for `seen`, and debounce MODIFY of a single entry with a stat of that
  entry instead of a full re-list.

### R4. FIFO/device swap between the check and the open hangs a worker forever. FROM READING
`fs-local/src/copy.rs:44-52`, `local.rs:194-203` (`check_openable`, fsutil.rs:152)

- `check_openable` stats the entry, then `openat(O_RDONLY)` runs without `O_NONBLOCK` or
  `O_NOFOLLOW`.
- If the entry is replaced by a FIFO (or a symlink to one) in between, `open` blocks until a
  writer appears. The cancel token cannot interrupt that.
- Fix: open with `O_NONBLOCK|O_NOFOLLOW` (plus `O_NOCTTY`), `fstat` the fd, refuse non-regular
  files, then clear `O_NONBLOCK` with `fcntl`.

### R5. Durability gaps before the source is unlinked in cross-filesystem moves. FROM READING
`fs-backend/src/transfer.rs:150-152, 168`, `engine.rs:678-905`

- File data and the file's directory entry are fsynced before the source unlink. That part is
  correct.
- But a **newly created target directory** is never fsynced in *its* parent before the source
  files inside it are unlinked.
- Moved symlinks get no directory fsync at all (the `copy_symlink` branch skips `sync_dir`).
- A power cut can therefore lose `target/newdir` while its source files are already gone. This is
  less likely on f2fs/ext4 with journaling, but not excluded.
- Fix: `sync_dir(parent)` after each `mkdir` in a move, and after each symlink create in a move.

### R6. Scan memory is unbounded. FROM READING
`fs-jobs/src/engine.rs:489-575`

- Each recursion level holds the full `Vec<DirEntry>` of its directory (Stat, name and link
  target: about 250 B per entry), and `dir_counts` keeps a full `BPath` clone (`Vec<Vec<u8>>`,
  every segment) for **every directory** of the tree.
- The transfer phase lists every directory again into a full `Vec`. A 1M-entry directory costs
  about 250 MB twice. A 500k-directory tree costs O(dirs × depth) path segments.
- Fix: stream children with an index (or key `dir_counts` by (dev, ino) → (u64, u64)) and process
  large directories in batches.

### R7. Sparse files are densified. PROVEN (P10)
`fs-local/src/copy.rs:113-136`

- The author's claim that "holes survive copy_file_range" is false on filesystems without reflink
  (tmpfs, ext4, f2fs, so all Android storage).
- P10: a 64 MiB sparse file with 8 source blocks gives a copy with 131080 blocks.
- Fix: before the data loop, walk the file with `lseek(SEEK_DATA/SEEK_HOLE)` and copy only data
  ranges, with `ftruncate` to the final size. Or accept the densifying and correct the design
  note.

---

## Nits

1. `transfer.rs:336-338`: `stream_copy` turns `EINTR` from `read` into a fatal `interrupted()`,
   which the engine treats as a cancel. Retry instead. `copy.rs` already does this correctly.
2. `handle.rs:422-450`: two answers racing for the same question both get `Ok`. The second is
   dropped later without notice (cleared by the next `ask`). Return an error once the slot is
   taken.
3. `handle.rs:506-511`: the changed-path batch silently stops at 10,000 entries. Set a
   "truncated, reload" flag.
4. `engine.rs:107-127` (`snapshot_all`): `current_name_off` assumes `out` was empty on entry.
   Offset by `out.len()` at start.
5. `watcher.rs:80-85`: dropping the guard from inside the sink callback joins the watcher thread
   from itself. std panics on the self-join. Detect it with a thread-id check.
6. `local.rs:327, 335-358, 416, 425, 453-501`: chown, xattrs, statvfs and `hard_link` take full
   path strings, so they fail on paths longer than PATH_MAX and re-resolve symlinks.
   Metadata-only, but inconsistent with the `*at` design. Use `/proc/self/fd/N` or the `f*`
   variants on an `O_PATH` fd.
7. `dupname.rs:61-95`: no NAME_MAX check, so a 255-byte name + " (1)" gets `ENAMETOOLONG`. The
   `(copy)`/`(max)` fallbacks can return a name that already exists. Truncate the stem.
8. `path.rs:41-43`: `BPath::parse` resolves `..` lexically (`/a/link/../b` → `/a/b`), unlike the
   kernel. Paths from the UI should never contain `..`, so reject them at JNI rather than
   normalise.
9. `wire.rs:551-591`: `ListingView::entry_by_order` rebuilds the whole order `Vec` per call
   (O(n²) when iterating). On a 32-bit target, `count * ENTRY_STRIDE` could overflow and pass
   the bounds checks; this does not apply to arm64.

---

## Tests that do not test what their name says

- T1 `fs-local/src/tests.rs:352` `cross_filesystem_move_fsyncs_before_unlink`: never observes
  fsync ordering. It only asserts that the source is gone. It returns *success* when
  `/dev/shm` is missing or on the same device. The same silent-skip pattern is in
  `fs-jobs/src/tests.rs:866` and `:1003`.
- T2 `fs-local/src/tests.rs:522` `case_only_rename_really_renames`: runs on a case-sensitive tmpfs
  with `RenameFlags::default()`. The Rename job uses `no_replace`, and no casefold directory is
  involved. The first assertion (`!a.exists() || A.exists()`) is always true.
- T3 `fs-local/src/tests.rs:418` `listing_survives_an_entry_that_disappears`: tests an
  unreadable directory, not a vanishing entry. The per-entry `ENTRY_ERR` path is never
  exercised. Inject it with a backend hook or by deleting from the sink callback.
- T4 `fs-local/src/tests.rs:313` `sparse_and_zero_length_files_copy`: compares content and size
  only, so the densifying (R7) passes unnoticed.
- T5 `fs-jobs/src/tests.rs:671` and `fs-backend/src/tests.rs:91` (atomic replace): the failure is
  injected only in the cross-backend *stream* path. The same-backend `copy_native` path (the
  one used for every local copy) and a failing final `rename` are never injected. Use an ENOSPC
  tmpfs or a hook.
- T6 `fs-jobs/src/tests.rs:583` `delete_tree_never_follows_symlinks`: only static symlinks. The
  swap race (D2) is not covered.
- T7 `fs-jobs/src/tests.rs:523` and `fs-local/src/tests.rs:497` (into-itself): plain path-prefix
  cases, where the inode check is not what decides the result. The symlink-into-source case
  (C2) and the alias case (W6) are not covered.

---

## Areas checked and clean (one line each)

- **Concurrency:** lock order is acyclic (answer_slot → question/progress in `ask`, no other
  nesting). Every condvar wait sits in a predicate loop with a timeout. Cancel wakes a parked
  question (and is tested). The single-mutex snapshot is internally consistent.
- **Byte paths:** no `String` round-trip anywhere in the data path. Lossy conversion is used for
  display only. Newlines, leading dash and invalid UTF-8 are safe (no shelling out).
- **Wire decode (64-bit):** every decoder is bounds-checked through `get`/`checked_add`/
  `WireReader`. No panic is reachable on a malformed buffer. Little-endian is used throughout.
  Encoders `as u32` only on values that cannot reach 4 GiB in practice.
- **unsafe:** there is no `unsafe` in non-test code. All fds are `OwnedFd`, with no leaks on error
  paths.
- **Copy loop:** EINTR, short write, `copy_file_range` returning 0, and EXDEV/EINVAL/ENOSYS/
  EOPNOTSUPP/ENOTTY fallbacks are all handled. The buffered loop after `copy_file_range` picks up
  at the current offset. Growing or shrinking files and files over 2 GiB are fine (16 MiB
  chunks, u64 totals).
- **Atomic replace (files and symlinks):** temp name in the target directory, metadata on the
  temp, rename over, temp removed on failure or cancel. This is correct, apart from D1 and D3.
  Directories are merged, never replaced (by design).
- **Watcher:** IN_Q_OVERFLOW gives a full re-list diff. DELETE_SELF, MOVE_SELF and IGNORED end
  the watch with a final diff. Stop takes ≤ 50 ms. Rename shows as remove + add (no cookie
  pairing, by design).
