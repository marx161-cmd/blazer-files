# Review: fs-core step 2 (fs-net, fs-archive, fs-sort, new fs-jobs specs)

Date: 2026-11-27. Scope: `rust/crates/fs-net`, `fs-archive`, `fs-sort`, and `JobSpec::{Pack, Extract,
RunPlan}` in `fs-jobs` (~8k lines). Read-only review against `01_materialfiles_plumbing.md` sections 2, 7
and 8, and `03_filepipe_rule_engine.md` section 7.

**Proofs:** `/home/comrade/builds/android/blazer-documentsui/study/06_review_proofs/`. This is a scratch
crate with path dependencies on the workspace crates. Every test asserts the **buggy** behaviour, so a
passing test means the finding was reproduced.
- `tests/proofs.rs`: sorter (S1-S9) and archive (A1-A6) proofs.
- `tests/net.rs`: SMB proofs N1 and N2. They run against the live Samba share and use
  `/home/comrade/tmp_blazer_nettest`, which you must remove afterwards.
- `src/bin/mem.rs`: peak-RSS measurements. Run `mem gen <kind> <dir> <MiB>`, then `mem run <kind> <dir>`.
  The kinds are `zip`, `tar`, `txz`, `symbomb`, `declared` and `packsrc`.
- `crafted/`: `declared.zip` (152 bytes, aborts the process), `bomb.zip` (1 MB, 2 GiB RSS when listed)
  and `7z_panics/` (15 corrupt 7z files that panic).

Run with `CARGO_TARGET_DIR=$PWD/target TMPDIR=<scratch> nice -n 15 cargo test --release --test proofs --
--test-threads=1`. A6 takes 30 s and leaves a spinning worker thread until the process exits.

Counts: **7 data loss / wrong file, 4 security, 3 crash/hang, 7 resource, 11 wrong result,
10 robustness, 5 nits, 6 test findings.** 25 findings are proven by a program or a crafted input. The
rest come from reading the code (library source lines are cited where the behaviour lives there).

---

## Data loss / wrong file

### D1. Overwrite policy: the second same-named file destroys the first one moved by the same run. PROVEN (S1)
`fs-sort/src/lib.rs:711-719`, `fs-jobs/src/engine.rs:1351-1365`
- The plan reserves the name for `src/a/IMG_0001.jpg`. For `src/b/IMG_0001.jpg` the name is "taken"
  (by the reservation), so the outcome is `Overwrite`. A recursive source with a flat template is a
  normal photo-sorting rule.
- At execution the first file is moved, then the second replaces it with `replace = true`. The trip A
  photo is gone, and undo cannot bring it back: it restores B and that is all.
- On case-insensitive shared storage (`/storage/emulated/0` is casefolded FUSE) the same happens for
  `IMG.JPG` / `img.jpg`, because the reservation compares exact `PathBuf`s.
- The journal never records that a replace happened, so a pre-existing destination file overwritten
  by design is also unrecoverable and undo does not report it.
- Fix: a reservation hit must never become `Overwrite`. Fall back to RenameSuffix or Skip for
  in-plan collisions and compare names case-folded. Record "replaced: yes" in the journal, or better,
  move the old target to the trash first.

### D2. Undo of a COPY deletes whatever is at the destination name now. PROVEN (S3)
`fs-sort/src/lib.rs:981-992`
- The doc comment says "delete unchanged copies", but the code calls `remove(dst)` without comparing
  size, mtime or key with the copy.
- Scenario: the user edits the copied file (editors replace the file) and then presses undo. The edited
  version is deleted.
- A second undo of the same journal deletes a new, unrelated file created under that name, because
  undo writes nothing back to the journal.
- Fix: journal the copy's (size, mtime_ns, dev/ino) and delete only on an exact match. Append an
  "undone" line so a repeated undo is a no-op.

### D3. Extract overwrites and deletes existing files in the target folder without a question. PROVEN (A2, A2b)
`fs-archive/src/lib.rs:803-806, 827, 836-843`
- Regular entries are opened with `IfMissing + truncate`. Extracting into Download overwrites
  `photo.jpg` in place, and no conflict question is ever raised (`run_extract`,
  `engine.rs:1446-1478`).
- A symlink entry first runs `let _ = dest_backend.remove(&target)`. An archive with a symlink named
  `thesis.docx` unlinks the user's thesis.
- If writing fails (ENOSPC, I/O), the old file is already truncated and the partial one stays. There
  is no temp-plus-rename and no `remove_partial`. That breaks the step-1 rule that a partial target is
  removed.
- Fix: write every entry through the step-1 `copy_file` path: temp name, then
  `renameat2(NOREPLACE)`, with the normal conflict question protocol (Replace / Skip / KeepBoth / all).
  Never `remove` an existing node for a symlink entry. Alternatively, extract into a fresh
  `<archive name>/` folder by default.

### D4. SFTP upload reports success while the last pipelined writes failed. Reading.
`fs-net/src/sftp.rs:716-718, 722-731`; `russh-sftp-2.4.0/src/client/fs/file.rs:272-302, 338-360`
- `File::poll_write` returns `Ready(Ok)` as soon as a write is queued (up to 8 in flight). Errors are
  seen only in `poll_flush` or `poll_shutdown`, which is `close()`.
- `SftpWrite::flush` is a no-op, and `finish()` does `let _ = timeout(sync_all)` and
  `let _ = timeout(close)`. The close error and its timeout are discarded.
- Scenario: you move a 3 GB video to an SFTP server whose disk or quota fills near the end. The
  server answers the last writes with `SSH_FX_FAILURE`, `finish()` returns `Ok`, and `move_node`
  deletes the local source. The remote copy is short, so the video is lost.
- Fix: in `finish()` call `file.shutdown()` (or `close()`) and propagate its error and its timeout.
  Make `flush()` call `file.flush()`, and treat `sync_all` errors as errors.

### D5. SFTP "replace" deletes the target and then renames, and it does so on any FX_FAILURE. Reading.
`fs-net/src/sftp.rs:540-556`
- With OpenSSH, a v3 rename onto an existing name always returns `SSH_FX_FAILURE`, which maps to
  `Protocol`. Every replace therefore runs `remove_file(b)` followed by `rename(a, b)`.
- The atomic-replace path of `copy_file` (`transfer.rs`, after a conflict "Replace" answer) then has a
  window where the user's old file is gone and only the hidden temp exists.
- The second rename can fail (connection drop, permissions, a different FAILURE cause such as the
  source vanishing). The old target is then lost and the temp is orphaned. Because there is no
  reconnect (B1), `remove_partial` cannot run either.
- A FAILURE that has nothing to do with "exists" (for example a read-only target directory) also
  deletes the target before the retry.
- Fix: use `posix-rename@openssh.com` when the server advertises it. Otherwise rename the old target
  to a backup name, rename temp to target, and only then delete the backup (restore it on failure).
  Delete only after confirming the error was "target exists" (stat).

### D6. Sorter recursion follows symlinked directories, so it moves files that are not under the source. PROVEN (S4, S4b)
`fs-sort/src/lib.rs:1220-1223`
- `effective_kind()` resolves links, so a symlink `Download/shortcut -> /sdcard/DCIM` is descended into.
  A Download rule moves the camera roll.
- `loop -> .` multiplies the listing up to `max_depth` (32 by default). Every level lists the same
  files again, the listing grows exponentially with two such links, and each copy is planned.
- Fix: recurse only into `e.stat.kind == Dir` (no follow). Skip symlinked files too, or plan them
  explicitly as "link" items. Track visited (dev, ino).

### D7. Pack silently replaces an existing output file, non-atomically. PROVEN (A3)
`fs-jobs/src/engine.rs:1250-1256`
- The output is opened with `IfMissing + truncate` and no question. A failure while writing leaves a
  truncated file where the user's previous `photos.zip` was, and the partial is not removed.
- Fix: write to a temp name, publish with NOREPLACE, and ask on conflict (or pick a free name).

---

## Security

### X1. Archive extraction can write outside the target through a symlink chain. PROVEN (A1, tar and zip)
`fs-archive/src/lib.rs:786-800, 815-829, 1068-1090`; `fs-local/src/fsutil.rs:155-163` (intermediate
components follow links)
- Entries: `l1 -> .`, `l1/l2 -> ..`, `l1/l2/PWNED.txt`.
- `safe_link_target` judges `l1/l2` as living one level down. It really lives in the target root
  (because `l1` is the root), so it points at the target's parent.
- The file entry is then created through both links: `mkdir` returns EEXIST, and `open_write` follows
  intermediate components. `PWNED.txt` lands in the target's parent. Repeating `..` links climbs
  anywhere the app can write.
- The app will be platform-signed and may run with a system UID, so "anywhere the app can write" can
  include `/data/system`-class locations. This is the classic CVE-2001-1267 / tar-slip-via-symlink
  pattern.
- Fix: never traverse a symlink during extraction. Open each parent component with
  `openat2(RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS)` (kernel 5.6+, available on the Pixel). Failing that,
  use `O_NOFOLLOW` per component from a dirfd of the target. Also create all symlink entries last, as
  GNU tar does with delayed links, and refuse file entries whose parent path is a link entry.

### X2. Pack with a password produces an unencrypted archive, silently. PROVEN (A3)
`fs-jobs/src/engine.rs:1243, 1260`; `fs-archive/src/lib.rs:865-893`
- `password` is filtered and then dropped (`let _ = password`). The user asks for "encrypted zip" and
  gets plaintext.
- Fix: implement AES-256 for zip (the `aes-crypto` feature is already enabled:
  `SimpleFileOptions::with_aes_encryption`), or return `NotSupported` when a password is set.

### X3. SFTP: a host key of a different algorithm is reported as "unknown", not "changed". Reading.
`fs-net/src/sftp.rs:92-103`; `russh-0.52.1/src/keys/known_hosts.rs:30-38`
- The russh check returns `KeyChanged` only when the algorithm matches. Suppose known_hosts holds the
  host's `ssh-ed25519` key and a MITM offers an `rsa-sha2-512` key. The result is `Ok(false)`, which
  becomes `HostKeyUnknown` and invites "accept this new host?".
- Other parser behaviour from the same file:
  - Hashed (`|1|`) entries and `[host]:port` entries work.
  - Tab-separated lines are ignored (`split(' ')`).
  - `@revoked` / `@cert-authority` markers are ignored.
  - Host names are compared case-sensitively.
  - A stale same-algorithm line before the current one yields a false `KeyChanged`. This fails in
    the safe direction.
- Fix: if any entry matches the host and none matches the key, return `HostKeyChanged` whatever the
  algorithm. Parse whitespace properly and honour `@revoked`.

### X4. `JobSpec` Debug prints archive passwords. PROVEN (A3)
`fs-jobs/src/spec.rs:66, 94, 99`
- `#[derive(Debug)]` on `Pack` / `Extract` includes `password: Option<String>`. The `Secret` type in
  fs-net redacts its Debug output, and this should too.
- Fix: wrap the password in a redacting newtype.

Credential handling otherwise looks clean:
- `Secret` and `Credentials` Debug is redacted.
- Error strings carry SSPI/SSH texts, not passwords.
- `RootSpec` carries no secret.
- The smb and russh crates do not log passwords (grep of their sources).

---

## Crash / hang

### C1. Cancelling during an archive read makes the worker spin at 100% CPU forever. PROVEN (A6)
`fs-archive/src/lib.rs:1103-1107`
- After cancel, `BackendReader::read` returns `ErrorKind::Interrupted` on every call. `read_to_end`,
  `read_exact` and the decompressors retry `Interrupted` by contract.
- Measured: the Extract job was still RUNNING 30 s after cancel and burnt 30 CPU-seconds in those
  30 s. The worker is lost until the process dies.
- This hits extract, archive browsing (`entries()` is cancelled the same way) and `open_read`. The
  author's note that extract "finishes the current file on cancel" is wrong: it never finishes.
- Fix: return a non-retryable kind such as `ErrorKind::Other` wrapping a typed cancel marker, and map
  it back to `FsErrorKind::Interrupted`.

### C2. A 152-byte zip aborts the process. PROVEN (crafted/declared.zip)
`fs-archive/src/lib.rs:455`
- `Vec::with_capacity(entry.size as usize)` uses the declared zip64 size (1 TiB here). The result is
  "memory allocation of 1099511627776 bytes failed", then `abort()`. Allocation failure is not a
  panic, so `catch_unwind` in the engine cannot contain it, and the whole app dies.
- Opening such a file from the browser is enough.
- Fix: never pre-size from header values. Cap with `min(size, 1 MiB)`, or better, stream (see R1).

### C3. Corrupt 7z archives panic. PROVEN (A4; 15 files in crafted/7z_panics)
`lzma-rust-0.1.7/src/range_dec.rs:180` (index out of bounds), reached from
`fs-archive/src/lib.rs:291-330, 490-515`
- 3000 random mutations of a small 7z gave 15 panics. zip, tar, tar.gz and tar.zst gave none in 600
  mutations each, so those paths are clean for this kind of corruption.
- Jobs contain the panic with `catch_unwind`. The browse path (`ArchiveBackend::list` / `open_read`
  called from a listing or JNI thread) does not. A panic crossing JNI aborts the app.
- Fix: wrap every `sevenz_rust` call in `catch_unwind` and map a panic to `Protocol("corrupt 7z")`.
  Make sure the JNI layer catches panics at every entry point.

---

## Resource (memory and size)

### R1. Every entry read buffers the whole entry; tar needs twice the entry size. PROVEN (mem zip/tar)
`fs-archive/src/lib.rs:441-522, 545-551, 711-712`
- Measured peak RSS when opening an entry and reading 4 bytes:
  - 512 MiB zip entry: **516 MiB**.
  - 512 MiB tar entry: **1028 MiB** (Vec doubling while `read_to_end`).
- A 4 GiB video inside a zip or tar needs 4-8 GiB. Viewing it, copying it out or extracting it gets
  the app killed by lmkd on the Pixel.
- Extract, copy-out and open (stream to a viewer) all use this path.
- Fix: return a streaming `ReadHandle`. For zip, keep a `ZipArchive<BackendReader>` per open handle and
  read from `by_index`. For tar, position the decoder at the entry and hand out an `Entry` reader. Only
  `read_at` backwards needs re-open plus skip.

### R2. tar.xz and .xz: the whole archive is decompressed into memory for listing and for every entry read. PROVEN (mem txz)
`fs-archive/src/lib.rs:372, 538, 569, 1155-1161`
- For a 256 MiB tar: `entries()` peaks at **516 MiB**, and reading the 2-byte `tiny.txt` peaks at
  **772 MiB**. Extracting N entries decompresses the archive N times.
- Fix: use a streaming xz decoder (`xz2`/liblzma, or `lzma-rs` stream API `lzma_rs::decompress::Stream`)
  in place of `xz_all`.

### R3. Listing a zip reads every "symlink" entry fully into memory. PROVEN (crafted/bomb.zip)
`fs-archive/src/lib.rs:240-246`
- A **1 MB** zip whose single entry is marked S_IFLNK decompresses to 1 GiB, and `entries()` peaks at
  **2067 MiB**. Just browsing into the zip is enough.
- Fix: read link targets with `take(PATH_MAX = 4096)` and reject longer ones.

### R4. Pack buffers all inputs, then the archive, then a compressed copy. PROVEN (mem packsrc)
`fs-archive/src/lib.rs:940-947, 958-982, 991-1043`; `fs-jobs/src/engine.rs:1244-1255`
- Packing one 512 MiB file to tar.zst peaks at **1542 MiB** (3x). Packing 4 GiB of videos needs about
  12 GiB.
- There is no output until everything is done, so cancel, pause and progress are meaningless during
  the compress and write phases (`progress(0)`).
- Fix: stream. Open the output (temp name) first and use `tar::Builder<zstd::Encoder<WriteHandle>>` /
  `ZipWriter<WriteHandle>` (zip needs `Seek`; use `ZipWriter::new_stream` for non-seekable outputs).
  Copy each file through a 1 MiB buffer with `cx.check()` per chunk.

### R5. Extracting a tar is O(N²). PROVEN (A5)
`fs-archive/src/lib.rs:476-486, 524-557`
- `read_entry` re-opens the archive and reads (and decompresses) every preceding entry into a
  throwaway `Vec`.
- tar.gz with 500 entries: 0.30 s. With 2000 entries: 4.07 s. That is 4x the entries for 14x the
  time. A 20k-photo backup tar would take hours on the phone.
- Fix: extract in a single streaming pass over `archive.entries()`. For random access, cache
  (ordinal to byte offset) for plain tar and seek.

### R6. 7z: indexing and every read decompress from the start of the solid stream. Reading.
`fs-archive/src/lib.rs:302-329, 501-512`
- This is the same quadratic extraction as R5, plus a full CPU pass of decompression just to list.
  Memory is bounded by the largest wanted entry (R1).
- Fix: extract with one `for_each_entries` pass that writes each entry as it streams.

### R7. Single .gz / .zst files are decoded fully into memory and listed with size 0. Reading.
`fs-archive/src/lib.rs:339-349, 560-580`
- A 3 GB `video.mkv.gz` needs 3 GB of RAM, and a gzip bomb (10 MB to 10 GB) kills the app. Progress
  totals are 0 while bytes still grow.
- Fix: stream (see R1). Show the size as unknown, or use the gzip ISIZE trailer as a hint mod 2³².

Integer and size checks:
- Offsets are u64 throughout (BackendReader, SMB `read_at`/`write_at`, SFTP seek). zip64 reading is
  handled by the zip crate. tar sizes use the tar crate's base-256 handling.
- **Pack to zip of a file over 4 GiB fails**: `start_file` without `.large_file(true)` at
  `fs-archive/src/lib.rs:959-961`. Set it when `st.size >= 0xFFFF_FFFF`.
- SFTP `set_attrs` truncates times to u32 (`sftp.rs:581-584`). That is a nit (year 2106; negative
  times are clamped to 0).

---

## Wrong result

### W1. A Delete rule deletes nothing and reports Done. PROVEN (S2)
`fs-sort/src/lib.rs:684-693, 856-858`
- Delete items are planned as `ConflictOutcome::Skip(..)`, and `execute` drops every Skip item. The
  RunPlan delete branch (`engine.rs:1309-1345`) is unreachable from the sorter.
- When this is fixed, the delete must be a move to trash (undo of DELETE is refused).

### W2. The journal line is written after each move, so an interrupted run is not fully undoable. PROVEN (S6, ordering)
`fs-jobs/src/engine.rs:1404-1427`; `fs-sort/src/lib.rs:893-910`
- The sink runs after `move_node` returns, and S6 shows the file is already at its destination when
  the hook fires. A kill -9 or lmkd kill between the two leaves a moved file with no record.
- A cancel that lands after the rename but before the final `cx.check()` in `copy_node` returns
  `Interrupted` with a complete target that is never journalled (`engine.rs:1429`).
- Journal write errors are ignored (`let _ = writeln!`, `lib.rs:843-848, 907-909`), and the journal is
  never fsynced.
- Fix: write an "intent" line (src, planned dst) and fsync it before each operation. Write a "done"
  line after. Undo treats intent-only lines by checking where the file actually is (stat src and dst
  with key match). Fail the run if the journal cannot be written.

### W3. Undo ignores `run_id` and undoes every run in the file. PROVEN (S7)
`fs-sort/src/lib.rs:956-968`
- `execute` appends to `journal`. If the caller keeps one journal per rule (the natural choice),
  "undo last run" undoes all earlier runs, and only the last header's directories are swept.
- Fix: filter items by the requested `run_id`, or make `execute` refuse a non-empty journal file.

### W4. Undo removes empty folders that existed before the run. PROVEN (S8)
`fs-sort/src/lib.rs:702-709, 1017-1031`
- `created_dirs` comes from the plan's `DestView`. The only implementation, `FsDestView`, is a set
  the caller fills, and every test passes an empty one. So every template directory counts as
  "created", and undo removes a user's own empty `dest/txt/`.
- There is also a window between plan and execute where another app creates the folder.
- Fix: have `run_plan` report the directories it actually created (the `mkdir` loop at
  `engine.rs:1380-1394`) through the sink, record their (dev, ino), and pass that key to
  `remove_dir_checked` (it already supports `expected`).

### W5. Rule validation is string-prefix based and is not enforced by `plan`/`execute`. PROVEN (S5)
`fs-sort/src/lib.rs:747-787`
- `"/sdcard/Download/"` with destination `"/sdcard/Download/Sorted"` passes. So do
  `"/sdcard/./Download/Sorted"` and the `/storage/emulated/0` vs `/sdcard` alias.
- With a recursive source, a re-run (or sort-on-arrival) re-sorts its own output into ever deeper
  `{year}/{year}/...` paths.
- `plan()` and `execute()` never call `validate`.
- Fix: normalise both sides (`BPath::parse_normalizing`, then realpath when local) and compare
  segment-wise. Call `validate` from `plan` and refuse to run on errors.

### W6. Hidden directories are recursed, `include_hidden` is dead, and Android/data is allowed as a source. PROVEN (S9)
`fs-sort/src/lib.rs:661-664, 1220-1236`
- Only the file name's leading dot counts as hidden. Files in `.thumbnails/`, `.trashed` folders or
  `Android/data/<pkg>/` under a recursive `/sdcard` source are sorted, which breaks apps such as
  WhatsApp media.
- `plan()` rejects `f.hidden` before the matcher, so `include_hidden = true` has no effect.
- Fix: mark a file hidden if any path component below the source starts with `.`, let the matcher
  decide, and refuse `Android/data` and `Android/obb` in sources as well as destinations.

### W7. Undo cannot restore a move across volumes. Reading.
`fs-sort/src/lib.rs:1002`
- Undo uses `rename` only. Sorting from internal storage to the SD card (EXDEV) is a typical rule, and
  its undo fails every item.
- Fix: undo through `move_node` with `replace = false`.

### W8. SFTP has no way to accept an unknown host key. Reading.
`fs-net/src/sftp.rs:86-104`
- `HostKeyUnknown` carries only the fingerprint. The key itself is not kept, and nothing ever calls
  `learn_known_hosts_path`. On a phone with an empty known_hosts no SFTP server can ever be connected.
  This makes SFTP unusable, not merely unsafe.
- Fix: keep the last offered `PublicKey` in the backend and add `accept_host_key(fingerprint)`, which
  appends it with `learn_known_hosts_path` after the UI confirms.

### W9. SMB listing opens directories with GENERIC_WRITE. Reading.
`fs-net/src/smb.rs:213-220`
- On a read-only share, or a directory without write ACL, `create_file` is denied, so the listing
  fails although reading is allowed.
- Fix: `generic_read` + `file_list_directory` only.

### W10. SMB `remove()` returns Ok while the object is only delete-pending. PROVEN (N1, N2)
`fs-net/src/smb.rs:449-455, 472-476, 191-200`
- If any handle is open (another client, a leaked handle from B2, an open viewer), the name stays on
  disk. `wait_gone` treats the DELETE_PENDING stat error as "gone".
- Effects:
  - The parent directory cannot be removed.
  - A new file with the name gets `OBJECT_NAME_COLLISION`.
  - Callers that count "partial target removed" are told it is.
- Fix: in `wait_gone`, treat `STATUS_DELETE_PENDING` as still present. After the timeout return a
  typed `Busy` error, and let the job mark the item as "pending removal".

### W11. Smaller wrong results. Reading.
- `ConflictPolicy::SkipIfIdentical` behaves as Skip (`lib.rs:562`, `880-884`). This is safe, but the
  UI must not offer it as different.
- `{source}` uses the first source's name for every file of a multi-source rule (`lib.rs:652`).
- The SMB listing key is `file_index`, which servers usually leave at 0 (`smb.rs:334`). `stat` uses
  `internal.index_number`, so listing and stat keys never agree. Do not use SMB listing keys for
  "unchanged" checks.

---

## Robustness

### B1. Neither network backend ever reconnects, and SFTP drops itself after 30 s idle. Reading.
`fs-net/src/sftp.rs:151-156, 167-170, 312-325`; `fs-net/src/smb.rs:149-189`; `russh-0.52.1/src/client/mod.rs:1178-1184`
- `inactivity_timeout = op_timeout` (30 s), with no keepalive, makes russh close the connection after
  30 s without traffic. That happens whenever the user pauses while browsing.
- `session` stays `Some` forever, so every later call fails with Disconnected or Timeout. SMB has the
  same failure after Wi-Fi roaming: the `Client` and the `shares` set are cached forever.
- The Registry keeps the instance forever, and `evict_idle` has no caller. `last_used` is refreshed by
  failing calls too, so eviction would never trigger anyway.
- The result is a backend that is dead until the app restarts. A job that hits a drop mid-transfer
  cannot run its partial-target cleanup either.
- Fix:
  - On `Disconnected`, `Timeout` or channel-closed errors, drop the cached session/client (and the
    `shares` set) so the next call reconnects. Retry idempotent calls (stat/list/open_read) once.
  - Set `keepalive_interval` (15 s) and `inactivity_timeout = None` (or the idle TTL).
  - Have the Registry evict on Disconnected.

### B2. SMB handles leak on every early return after `create_file`. PROVEN (N1, N2)
`fs-net/src/smb.rs:265-276, 311-345, 458-471, 501-517, 552-574, 590-603`
- In sync mode smb-rs only logs a warning when a handle is dropped unclosed
  (`smb-0.12.1/src/resource.rs:903-915`).
- N1: cancelling a listing (`cx.check()?` at 316) leaks the directory handle. The later rmdir
  "succeeds", the folder stays, and `mkdir` of the same name fails.
- N2: a refused no-replace rename (`set_info(..)?` at 509) leaks the source handle. Deleting the source
  then leaves it on disk, and re-creating the name fails.
- The leaked handles stay until the session ends, and with B1 the session never ends.
- Fix: a small RAII guard that calls `close()` on drop for every `Resource`, which is the same fix the
  author applied to SmbRead/SmbWrite. Never use `?` while an unguarded handle is alive.

### B3. SMB's real per-request timeout is the 5 s connect timeout. Reading.
`fs-net/src/smb.rs:152-156`; `smb-0.12.1/src/connection/worker/parallel/base.rs:305-308`
- `ConnectionConfig.timeout` is also the receive timeout of every request. A 1 MiB write over a link
  below about 200 KiB/s (Tailscale over LTE upload, weak Wi-Fi, or a NAS spinning up its disk) fails.
  The author's note "no per-call timeout" is inaccurate in the dangerous direction.
- Fix: pass `op_timeout` as the connection timeout, use `connect_timeout` only around the TCP connect
  (`probe_tcp` first), and size SMB chunks to about 256 KiB.

### B4. One SFTP mutex covers connecting and every metadata call, and SFTP chunk I/O ignores cancel. Reading.
`fs-net/src/sftp.rs:151-291, 312-325, 655-671, 702-714`
- `ensure()` holds `session` for connect plus 4 timeouts (up to 5 + 4×30 s). Every listing on that
  server waits on a std `Mutex` that cannot be cancelled.
- `SftpRead`/`SftpWrite` use plain `block_on(timeout(30 s))` without `cancel_watch`. On a stalled link,
  cancel takes up to 30 s per chunk.
- Fix: connect outside the lock (double-checked), and use `run()` (deadline + cancel) for chunk I/O as
  well.

### B5. Pack and Extract ignore pause and the question protocol, and run as "immediate" jobs. Reading.
`fs-jobs/src/spec.rs:122-134`; `engine.rs:1198-1264, 1446-1478`
- Pause has no effect: only `cx.check()` (cancel) is consulted, plus one `check_control` after Pack's
  buffering.
- No conflict or error questions are ever asked (D3, D7).
- `is_immediate()` puts multi-GB Pack/Extract next to delete/rename instead of the transfer queue, so
  any number run at once (multiplying R1/R4).
- RunPlan honours cancel and pause between items, and panics in all three are contained by
  `catch_unwind` (`engine.rs:251-290`), except for aborts (C2).

### B6. Extract stops at the first bad entry and leaves the earlier ones behind. Reading.
`fs-archive/src/lib.rs:781-784`
- One `..` entry (or an over-long name, ENAMETOOLONG) aborts the job after partial extraction, with
  no list of what was written.
- Bad names are already dropped silently at index time (`path_is_bad`, `lib.rs:234, 400`), so
  extraction succeeds with missing files and no warning.
- Fix: skip and report each bad entry (an error question with Skip / Skip all), and count the skipped
  entries in the result.

### B7. `local_location` falls back to "/" on a parse error. Reading.
`fs-sort/src/lib.rs:918-921`; same pattern in undo `lib.rs:970, 976, 1021`
- A relative destination root (for example `"sdcard/Sorted"` from a bad import) becomes `dst = "/"`. The
  undo side checks `is_root()`, but `execute` does not.
- Fix: return the error and skip the item with a warning.

### B8. The archive index is reused while the outer file is being replaced. Reading.
`fs-archive/src/lib.rs:179-193, 444-458`
- The stamp is checked once per call, but `read_entry` re-opens the outer file and addresses entries
  by ordinal. If a download rewrites the zip mid-extract, entry *i* of the new file is written under
  the old entry's name.
- Fix: keep one open handle for the whole operation, and re-check the stamp (fstat) after open.

### B9. Concurrency in the Registry and sorter. Reading.
- Two concurrent `Registry::get` calls for a new spec both run the factory, giving two connections
  (`registry.rs:42-55`).
- Two RunPlan runs of the same rule (arrival trigger plus manual run) both act. The second fails per
  item, which is safe.

### B10. Extract into a folder that contains the archive itself can truncate the archive mid-read. Reading.
- An entry named like the archive overwrites it (D3 path). This disappears with the D3 fix.

---

## Nits
- `copy` mode bits: `e.mode` from the archive (incl. setuid/setgid/sticky) is passed to `open_write`
  (`fs-archive/src/lib.rs:805, 838`). Mask it with `0o777`. A file entry with mode 000 becomes
  unreadable to the user.
- RunPlan adds totals per item as it goes (`engine.rs:1291`), so the percentage is meaningless until
  the end. Sum the totals up front from `ExpectedFile.size`.
- Extract progress counts a file only after it is fully written. With R1 that is the whole entry, so a
  4 GB entry shows 0% and then 100%.
- `stat_of` inserts `StatFlags::empty()` for hidden SMB files, which is a no-op (`smb.rs:234-236`).
- `#[allow(dead_code)] fn _channel_msg` refers to a "test server module" that does not exist
  (`sftp.rs:745-747`).

---

## Tests that do not test what they say, or leave files behind

1. **Leftovers reproduced.** I ran `cargo test -p fs-net --release` once, and it left
   `/home/comrade/tmp_blazer_nettest/` with:
   - `known_hosts_empty` and `known_hosts_try`: created by `sftp_real.rs:29-34`, never removed by any
     test.
   - `conflict<pid>-<ns>/`: in `smb_real.rs:268-281` the read handle `r` is still open when `x.txt` is
     removed. The file becomes delete-pending (W10), the `rmdir` fails `NotEmpty`, and `.ok()` hides
     it.

   I removed the directory afterwards by its literal path, and it is gone now. Nothing ever removes
   `SCRATCH` itself. Fix: drop `r` before removing, use a per-test guard that removes its own paths,
   and assert removal.
2. **Silent passes.**
   - Both SFTP tests "pass" (`ok`) when they skip (no key, unknown host key, any connect error:
     `sftp_real.rs:38-45, 97-110`). In this run both were skips reported as `ok`. The SKIPPED line goes
     to captured stderr and is never shown.
   - All four SMB tests also return `ok` when Samba is unreachable or `smb.env` is missing
     (`smb_real.rs:49-71`).

   Fix: mark them `#[ignore]` and run them explicitly, or fail when `BLAZER_NET_TESTS=1` is set and
   the server is missing.
3. `smb_cancel_and_conflict_through_the_engine` (`smb_real.rs:213`) has no cancel in it. It only tests
   the conflict Replace path.
4. **`JobSpec::Pack` and `JobSpec::Extract` have no engine-level test at all.** The only callers are the
   archive crate's direct `pack()` / `extract()` tests. RunPlan is exercised only through fs-sort.
   Cancel, pause and the questions are untested for all three.
5. `extraction_refuses_traversal_and_escaping_symlinks` (`fs-archive/tests/archive.rs:206`) covers only
   single-hop cases. The `..\outside.txt` entry never reaches extraction, because it is filtered at
   index time, so it tests the index, not the extractor. Add the A1 chain, duplicate names, a case
   collision, and a pre-existing target file.
6. Every sorter test passes an empty `FsDestView`. So "conflict with an existing destination file",
   "directory already existed" (W4) and the Overwrite path (D1) are untested.
   `real_watcher_reports_a_settled_file` tests `watch_one_for_test`, a test-only helper. No production
   arrival wrapper exists.

---

## Clean areas (one line each)
- Plain `..` / absolute / backslash / NUL names in archives are refused or dropped.
  Hardlinks resolve to archive content only (a missing target is a typed NotFound). FIFO and device
  entries are skipped.
- zip, tar, tar.gz and tar.zst corruption (600 mutations each: truncation and byte flips)
  produced only typed errors and no panics.
- The RunPlan per-item re-check (size, mtime_ns, key) works. A file still growing between plan and run
  is skipped (the existing test plus reading). The arrival tracker's quiet and settle logic is sound.
- Undo of a move never overwrites an occupied original slot (`no_replace`), and directory removal is
  `rmdir`-only, so it never removes a non-empty directory.
- SMB rename with replace is server-side atomic (`FileRenameInformation.replace_if_exists`), and SMB
  no-replace returns a typed `Exists`.
- The SFTP blocking bridge: `block_on` is only ever called from non-runtime threads. `File` drop uses
  `close_nowait` (it needs no runtime context). Each runtime is owned through an `Arc` held by the
  handles, so I found no drop-inside-runtime panic.
- Credentials are never put into URIs, `RootSpec`, error text or Debug output, apart from X4.

---

## The author's admitted gaps: which block a first on-device build

**Blockers**
- "Entry reads are buffered in memory", "XZ fully buffered" and "pack buffers the archive in memory".
  Multi-GB videos make these OOM kills (R1, R2, R4), and the same code holds C2 (abort) and R3 (bomb on
  browse). At minimum, stream extract and copy-out for zip and tar and stream pack. Until then, refuse
  entries above a cap (say 256 MiB) with a typed error.
- "Extract finishes the current file on cancel". It is actually an infinite spin (C1).
- The extraction safety issues the author did not list: X1 (symlink chain) and D3 (silent overwrite
  and delete).
- "SFTP never tested with real authentication". The untested parts hide D4 (silent short upload, then
  source deleted), D5, B1 (dead after 30 s idle) and W8 (no host-key accept). Either ship without SFTP
  or fix these and add an in-process russh server test (russh plus russh-sftp both have server sides).
- "SMB deadlines only checked between chunks, no per-call timeout" and "handles closed on drop".
  Between-chunk deadlines are fine, but the real 5 s per-request timeout (B3), the handle leaks on
  error and cancel paths (B2) and no reconnect (B1) must be fixed before roaming Wi-Fi use.
- The sorter, if it ships in the first build: D1, D2, D6, W1 and W2 must be fixed first.

**Can wait**
- "tar/7z re-scan to the entry": acceptable for browsing small archives. Extraction must become
  single-pass (R5, R6), but that can ride with the streaming rewrite.
- "Tar hardlinks extracted as copies": fine (correct content, only more space).
- "No production watch_rule wrapper": a missing feature, not a hazard. "SkipIfIdentical behaves as
  Skip": safe. "Undo of DELETE refused": correct while delete is not trash-backed (and Delete is
  currently a no-op anyway, W1).
