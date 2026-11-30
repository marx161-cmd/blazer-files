# Review 07: fs-core step 2, after the fix round

Date: 2026-11-27. Scope: `rust/crates/{fs-net,fs-archive,fs-sort}`, `JobSpec::{Pack,Extract,RunPlan}` in
`fs-jobs`, `Backend::write_beneath` (fs-local), `Registry`. This checks the 53 findings of
`06_review_fscore_step2.md` and looks for defects that the fix round introduced. Nothing under `rust/` or
`android/` was changed.

**Proofs:** `/home/comrade/builds/android/blazer-documentsui/study/07_review_proofs/` is a standalone crate
with path dependencies on the workspace.
- `tests/regress.rs`: re-runs the dangerous review-06 proofs. Every test asserts the **fixed** behaviour, so
  a pass means the fix is verified. Result: 14/14 pass.
- `tests/new.rs`: the new findings. Every test asserts the **buggy** behaviour, so a pass means the defect
  was reproduced. Result: 14/14 pass.
- `tests/live.rs`: SFTP against the phone. It runs only with `BLAZER_NET_TESTS=1`. Result: 2/2 pass, both
  bugs reproduced.
- `src/bin/mem07`: peak RSS for whole operations. Run `mem07 gen <dir> 512`, then
  `mem07 run <op> <dir>`.
- `crafted/`: copies of the review-06 crafted inputs.
- `tests/common/mod.rs`: contains `Remoteish`. This is LocalBackend without `write_beneath`, with fault
  injection added. It drives fs-archive's **remote** extraction path (the SMB/SFTP code path)
  deterministically.

To run: `cd study/07_review_proofs && CARGO_TARGET_DIR=$PWD/target nice -n 15 cargo test --release --test regress --test new -- --test-threads=1`.
For the live tests, add `BLAZER_NET_TESTS=1 ... --test live`.

Cleanup:
- No `tmp_blazer_nettest` directory remains on comrade or on the phone. I checked both with `ls`
  afterwards.
- The in-tree test run left an **empty** `/home/comrade/tmp_blazer_nettest`. I removed it (see T1).
- My first L2 run left a 1 MiB `.blazer-tmp-*` partial on the phone. I removed it by its literal path.

**Counts.** Of the 53 original findings: **39 verified fixed, 13 partly fixed, 1 not fixed.**
New findings: **3 High, 7 Medium, 14 Low/nit.**

---

## 1. The 53 original findings

Status words: FIXED (verified by a proof or by reading), PARTLY, NOT FIXED. "proof" names a test in
`07_review_proofs`.

### Data loss / wrong file
- **D1** FIXED. An in-plan collision never becomes Overwrite, and names are case-folded
  (`fs-sort/src/lib.rs:554-596`). Proof: `regress::d1_in_plan_collision_never_overwrites` (3 files survive).
  An overwritten pre-existing target is still unrecoverable; that is what the policy means.
- **D2** FIXED. A copy is deleted only on an exact (size, mtime, dev/ino) match, and `Undone` lines make
  undo idempotent (`lib.rs:1271-1305`). Proof: `regress::d2_undo_copy_refuses_an_edited_copy`.
- **D3** PARTLY.
  - Local extraction is fixed. It uses `O_EXCL` or temp+rename, asks a question, and never deletes
    (`fs-local/src/local.rs:334-480`). Proof: `regress::d3_*`. A local Replace that fails keeps the
    original and leaves no `.blazer-*` file.
  - The remote path still truncates in place and leaves partials: see **N8b** and **N8d**
    (`fs-archive/src/lib.rs:1574-1606`).
- **D4** FIXED. `SftpWrite::finish` propagates `sync_all` and `shutdown` (`sftp.rs:1143-1163`), and
  russh-sftp's `poll_shutdown` drains every write ack (`russh-sftp-2.4.0/src/client/fs/file.rs:338-367`).
  Checked by reading; no live test injects a write failure.
- **D5** PARTLY.
  - `posix-rename@openssh.com` is used when the server advertises it (`sftp.rs:531-554`). This is the
    path the phone takes.
  - The fallback renames the target to a backup, then publishes, then restores on failure
    (`sftp.rs:578-600`). If the connection is what failed, the restore cannot run, and the user's file
    stays under a hidden `.blazer-bak-*` name that nothing ever recovers.
  - There is no test of the fallback (`sftp_posix_rename: Some(false)` is never used in a test).
- **D6** FIXED. The walk recurses on the lstat kind and tracks (dev, ino) as visited
  (`lib.rs:1551-1562`). Proof: `regress::d6_symlinked_dirs_are_not_followed`.
- **D7** FIXED. Pack writes a temp sibling, publishes with NOREPLACE and asks on conflict
  (`engine.rs:1256-1400`). Proof: `regress::d7_x2_x4_*` (KeepBoth gives `out (1).zip`, the original is
  untouched).

### Security
- **X1** PARTLY.
  - Local is fixed. `write_beneath` opens every component with `O_NOFOLLOW`, symlinks are created last,
    files below a symlink entry are refused, and a hardlink to `/etc/passwd` is skipped. Proof:
    `regress::x1_*` covers the tar and zip chains, a pre-existing link in the target, a final-component
    link with Replace, and the hardlink.
  - Remote extraction relies on a stat check (`lib.rs:1514-1533`). It is racy by nature, and it is
    skipped for directories (**N8c**).
  - The link-target check is still lexical (**N7**).
- **X2** FIXED. AES-256 zip encryption works when the destination is local; otherwise the job returns a
  typed `NotSupported` (`engine.rs:1256-1266`). Proof: the entry is encrypted and the plaintext is absent.
- **X3** FIXED. The custom `known_hosts.rs` reports any key mismatch as `Changed`, handles tabs,
  `@revoked`, hashed entries and `[host]:port`, and compares host names case-insensitively. Live: a wrong
  ed25519 line gives `HostKeyChanged` (`live::l1`). The accept path that follows is a new bug: **H3**.
- **X4** FIXED. Debug output shows `<redacted>` (`spec.rs:153-165`). Proof in `regress::d7_x2_x4_*`.
  No password or key appears in the error text I saw; see section 3.

### Crash / hang
- **C1** FIXED for archives. Cancel returns `Other("blazer-cancelled")`.
  - A 2 GiB extract job ends 66 ms after cancel and leaves the target empty.
  - Pause holds the byte count exactly.
  - `read_to_end` on a cancelled entry stream returns in 30 µs.
  - Proofs: `regress::c1_*`.
  - The same bug class is **still present in SFTP**: see **H1**.
- **C2** FIXED. `declared.zip` lists as 1 TiB and reads 4 bytes; there is no abort (`regress::c2_c3_*`).
  The listing still shows the lied size (nit).
- **C3** FIXED. The 15 crafted 7z files and a 1600-case mutation scan (zip, tar.gz, tar.zst, 7z) produce
  0 escaped panics, including the browse path (`list` / `open_read`). The panics still happen inside
  `blazer-archive-read` and are caught there. That only works with `panic = "unwind"`, which the
  `android/rust-jni` profile currently uses.

### Resource
Measured with `mem07` (512 MiB of incompressible data, fresh process per operation, baseline 3 MiB):

| operation | peak RSS |
|---|---|
| extract zip / tar / tar.xz | 4 / 4 / 5 MiB |
| copy-out from zip / tar.xz via `copy_node` | 4 / 5 MiB |
| pack tar.zst / zip | 7 / 4 MiB |
| list bomb.zip | 4 MiB |
| extract a 4 GiB-zeros `.gz` | 4 MiB |

- **R1** FIXED (streaming producer, 64 KiB window).
- **R2** FIXED (xz2 stream decoder with a 64 MiB memlimit).
- **R3** FIXED. Reads are capped at 4096 bytes. A longer link target is silently *truncated* instead of
  rejected (nit, `lib.rs:294-298`).
- **R4** FIXED (streaming pack).
- **R5** FIXED: 500 entries take 23 ms and 2000 take 75 ms on tmpfs. On btrfs `/home` the same run takes
  2.1 s and 7.9 s, because every entry is fsynced (see L-perf).
- **R6** FIXED by reading: one `for_each_entries` pass (`lib.rs:1140-1205`).
- **R7** PARTLY.
  - Data is streamed now.
  - The size shown is the gzip ISIZE mod 2³², so the 4 GiB file shows 0.
  - Multi-member gzip is silently truncated (**N5**).
  - There is no guard against a bomb: 4 MiB on disk became 4 GiB written.
- Notes from review 06:
  - Zip >4 GiB is FIXED: `large_file(true)` is always set.
  - SFTP u32 times: unchanged (nit).

### Wrong result
- **W1** FIXED. A Delete rule deletes, and undo refuses it (`regress::w1_*`).
  - The delete is **permanent** (`remove` / `remove_tree`, `engine.rs:1462-1468`). That matches FilePipe
    (`File.delete()`), but there is no trash.
  - A planned Delete item that has become a directory is removed recursively (guarded by the key re-check).
- **W2** PARTLY.
  - The intent line is fsynced before the operation, and a journal write error fails the run
    (`lib.rs:1047-1058`).
  - The intent records the *planned* destination, while undo trusts it over the done line's *actual*
    destination. Result: **H2**.
- **W3** FIXED. `undo(.., run_id)` filters by run. It breaks when two runs share a journal (**N3**).
- **W4** FIXED. `CreatedDir` is emitted only after a successful mkdir, with its key, and removal goes
  through `remove_dir_checked` (`engine.rs:1570-1590`).
- **W5** FIXED. Paths are normalised (including the `/sdcard` and `/storage/self/primary` aliases), and
  `plan` and `execute` both validate. The comparison is string-based with no realpath, and
  `contains("..")` also rejects names such as `my..dir` (nit).
- **W6** FIXED. Hidden is decided per path component (`lib.rs:1566`), and `include_hidden` reaches the
  matcher.
- **W7** FIXED. Undo goes through `move_node` (`lib.rs:1327`).
- **W8** FIXED. `pending_host_key` / `accept_host_key` work live. They also accept *changed* keys: **H3**.
- **W9** FIXED. Directories are opened with list_directory + read_attributes (`smb.rs:512-515`).
- **W10** FIXED. `DELETE_PENDING` is treated as present and returns Busy after the timeout
  (`smb.rs:452-468`). A different bug sits next to it in `probe_gone` (L-smb1).
- **W11** PARTLY.
  - `{source}` is FIXED.
  - SkipIfIdentical now acts, but wrongly (**N2**).
  - The SMB listing key is still `file_index` (`smb.rs:664`), while `stat` uses `index_number`, so the two
    keys never agree. Not fixed.

### Robustness
- **B1** PARTLY.
  - Both backends drop their session on a transport error and retry idempotent calls once.
  - SFTP has a 15 s keepalive and no inactivity timer.
  - `last_used` moves only on success.
  - `Registry::evict_idle` still has no caller.
  - Reconnect is untested live.
  - The SMB retry repeats a non-idempotent `sink` (**M7**).
- **B2** FIXED. FileGuard and DirGuard wrap every `create_file`. One leak remains: in `open_read`, a
  failing `get_len` drops the raw `File` unclosed (`smb.rs:699-704`). This is a nit, because that error
  is a transport error and the session is dropped anyway.
- **B3** FIXED. The request timeout is `op_timeout`, `probe_tcp` bounds the connect, and requests are
  256 KiB chunks. The live SMB tests pass at 244/178 MiB/s.
- **B4** PARTLY.
  - Connect now happens outside the lock.
  - Every SFTP metadata call still runs *inside* `session.lock()` (`sftp.rs:460-469`), so calls are
    serialised.
  - Chunk I/O is cancellable, but cancel spins (**H1**).
- **B5** FIXED. Pack and Extract run in the transfer queue (`spec.rs:191-203`), pause works per chunk
  (proof), and questions are asked.
- **B6** PARTLY.
  - Bad names get a Skip question and are counted.
  - Any other per-entry error (ENAMETOOLONG, EACCES, a symlinked component) still aborts the whole
    extract.
  - "Skip all" is ignored (**N11**).
- **B7** FIXED. `local_location` returns an error; it fails the whole `execute`, which is the safe
  direction.
- **B8** PARTLY.
  - Stream handles pin the stamp (`lib.rs:514-518, 649`).
  - `extract()` does not re-check the stamp after it opens the archive.
  - The tar extract takes each entry's *name* from the cached index and its *data* from the live stream
    (`lib.rs:1104-1111`).
- **B9** FIXED. The Registry has a per-spec create lock (`registry.rs:46-73`). Minor issues: a factory
  returning `None` leaks the lock entry, and a factory panic poisons that spec forever.
- **B10** FIXED. A same-named entry asks the question, and Replace is temp+rename. Reading continues from
  the old inode.

### Nits
- Mode is masked to `0o777`: FIXED.
- RunPlan totals are summed up front: FIXED.
- Extract progress is reported per chunk: FIXED.
- `_channel_msg` is gone: FIXED.
- **`stat_of` hidden flag is still a no-op**, `flags.insert(StatFlags::empty())` (`smb.rs:536`):
  NOT FIXED.

### Test findings
- **T1** PARTLY. Per-test `Scratch` dirs clean up, but `SCRATCH_ROOT` itself is never removed. After
  `BLAZER_NET_TESTS=1 cargo test -p fs-net` an empty `/home/comrade/tmp_blazer_nettest` remained; I
  removed it.
- **T2** PARTLY.
  - `skip()` panics when `BLAZER_NET_TESTS=1`, which is fixed.
  - `sftp_phone.rs` uses `skip_soft`, so an unreachable phone still shows `ok`.
  - Note: `sftp_real::copy_and_cancel_through_the_backend` **fails** on comrade with "no usable SFTP
    credentials (AuthFailed)". The failure is now loud, but the test cannot pass on this machine as
    configured.
- **T3** FIXED. The SMB test now cancels.
- **T4** FIXED. There are engine-level Pack/Extract tests (`fs-jobs/tests/review_step2.rs`).
- **T5** FIXED. The chain, conflict, bomb and 7z tests are in `fs-archive/tests/review_step2.rs`.
- **T6** PARTLY. There is still no sorter test with an existing destination file at run time, with
  `DiskDestView`, or with `SkipIfIdentical`. That is exactly where **H2** and **N2** live. Also missing:
  any test of reconnect, the SFTP backup-restore replace, a stalled-link cancel, or remote extraction.

---

## 2. New findings, by severity

### HIGH

**H1. Cancelling an SFTP upload on a silent or dead link spins a core forever, and the job never ends.**
PROVEN live (`live::l2_cancel_of_a_stalled_sftp_upload_spins`).
`fs-net/src/sftp.rs:1037-1040` (cancel maps to `ErrorKind::Interrupted`), `fs-backend/src/transfer.rs`
`stream_copy` (`output.write_all`).
- `run_chunk` returns `Interrupted` as soon as the token is cancelled, while `file.write` is pending
  because all pipelined acks are outstanding.
- std `write_all` retries `Interrupted`. Each retry builds a new deadline, and the cancel branch wins
  again immediately.
- The pending ack `oneshot`s are never resolved, even after the TCP connection closes, so the loop never
  ends. The 30 s `op_timeout` never fires either, because every retry builds a new deadline.
- Output:
  ```
  link silent after 2048 KiB queued
  10 s after cancel: copy finished = false, CPU seconds burnt = 9.9
  60 s after the TCP connection was closed: copy finished = false, CPU seconds burnt = 59.2
  left on the phone and removed: [".blazer-tmp-411088-0-954667989"]
  ```
  An earlier run spun for 3 min 40 s until I killed it.
- The `.blazer-tmp-*` partial stays on the server, because cleanup never runs.
- Every `write_all` onto an `SftpWrite` has the same bug: Extract to SFTP (`write_data_remote`) and Pack
  to SFTP (tar/zip writers).
- Scenario: the user uploads a video over Wi-Fi, walks out of range, and presses Cancel. The phone burns
  a core and drains the battery until the app is killed, and the job stays "cancelling".
- Fix: never return `Interrupted` from a handle. Return `Other` with a cancel marker, as fs-archive now
  does, and map it back in `io_to_fs`. Also fail pending acks when the channel closes.

**H2. Sorter undo moves the WRONG file: the user's pre-existing destination file goes into the source
folder.** PROVEN (`new::n1_*`, `new::n1b_*`).
`fs-sort/src/lib.rs:983-1000` (the intent records `item.dst`, the planned name), `lib.rs:1224-1256, 1327`
(undo uses `it.dst` and ignores the done line's `dst` and key).
- At run time the engine changes the target to `IMG (1).jpg` (`engine.rs:1515-1545`). This happens on
  every SkipIfIdentical collision, and for any policy when the DestView is stale or empty (the default in
  every test).
- Undo then moves whatever is at the *planned* name.
- The Move undo does not compare the key that the done line recorded.
- Output (SkipIfIdentical, production `DiskDestView`):
  ```
  after run, Pictures = ["IMG.jpg", "IMG (1).jpg"]
  Intent ... "dst": ".../Pictures/IMG.jpg"   Done ... "dst": ".../Pictures/IMG (1).jpg" "key":[39,104272462]
  undo report: restored: 1
  Download/IMG.jpg after undo = "user's OLD photo, already in Pictures"
  ```
- Nothing is deleted, but the user's own photo silently leaves Pictures, and the sorted file stays. The
  intent-only (crash) branch makes the same mistake.
- Fix: undo must use the Done line's actual `dst`. For a Move, it must require the recorded key to match
  before moving anything. If the run crashed, write a second intent carrying the resolved target before
  the operation.

**H3. `accept_host_key` also accepts a CHANGED host key, which trusts a MITM permanently.** PROVEN live
(`live::l1_accept_host_key_trusts_a_changed_key`).
`sftp.rs:204-210` (`pending_host_key` filters only `!accepted` and ignores `changed`), `sftp.rs:215-250`
(no `changed` check), `known_hosts.rs:96-110` (any matching line wins).
- Output:
  ```
  first connect: host-key-changed
  pending_host_key() after a CHANGED key: Some(("SHA256:nPao…", "ssh-ed25519"))
  accept_host_key(changed) -> Ok(())
  reconnect after accepting the changed key: Ok(Dir)
  ```
- Scenario: the UI does the natural thing, "if `pending_host_key()` is `Some`, show the accept dialog".
  An attacker on the café Wi-Fi gets their key accepted with one tap, and every later session is trusted.
  The old line stays in the file but no longer matters.
- Fix: refuse `accept_host_key` when `changed` is set, and return the state from `pending_host_key`. A
  changed key needs an explicit "replace key" flow that removes the old line.

### MEDIUM

**M1 (N8b). Remote extract with Replace truncates the user's file in place, so a dropped connection
destroys it.** PROVEN (`new::n8b_*`). `fs-archive/src/lib.rs:1574-1580` uses `Create::IfMissing` with
`truncate` and no temp.
- Output: `result Err(... injected: connection dropped), asked 1, thesis.docx now 65536 bytes, original
  intact: false`.
- The local path keeps the original (`regress::d3_*`).
- Fix: write a temp sibling and publish with `rename(replace)`, as `copy_file` does.

**M2 (N4). A tar pack of a file that grows or shrinks during the pack silently corrupts every later
entry.** PROVEN (`new::n4_*`). `fs-archive/src/lib.rs:2001-2017`: the header size comes from `stat`,
while tar-rs `append` copies the data to EOF (`tar-0.4.46/src/builder.rs:669-674`).
- Output: `pack_to result: Ok(())`; then reading back gives `["album/", "album/a_recording.m4a"]` and
  `numeric field was not a number ... cksum`. `c_notes.txt` is gone.
- Scenario: the user packs a folder while a recording or download is still writing into it, gets
  "success", and deletes the originals.
- Fix: copy exactly `st.size` bytes with `take(size)` and fail or warn if EOF comes early. Re-stat
  afterwards and report "changed while packing".

**M3 (N3). Two runs sharing one journal interleave lines, and undo silently drops items.** PROVEN
(`new::n3_*`).
- `serde_json::to_writer` writes to an unbuffered `File` with many small `write()` calls
  (`lib.rs:1053`). Each `execute` has its own mutex, and RunPlan jobs run concurrently (each immediate
  job gets its own thread).
- Output: `journal lines 1604, unparsable 2`; undo of a 400-file run restored **399**.
- The natural trigger is a manual run plus `watch_rule` of the same rule, which uses the same journal.
- Fix: serialise each line into a `Vec` and write it with a single `write_all` under one process-wide
  lock per journal path. Also make undo report unparsable lines instead of skipping them.

**M4 (N2). SkipIfIdentical never skips a real duplicate on local storage.** PROVEN (`new::n2_*`).
- `engine.rs:1535-1537` requires `st.key == dst_st.key`, which means the *same inode*. A byte-identical
  copy with the same mtime gets `IMG (1).jpg`.
- Design 03 says "SkipIfIdentical by size+hash". With a protocol backend (key `None`) it skips on
  size+mtime alone.
- Fix: compare size, then a hash (or a byte compare), and never the inode.

**M5 (N5). A multi-member `.gz` extracts only its first member, and the job reports success.** PROVEN
(`new::n5_*`).
- `flate2::read::GzDecoder` is used at `lib.rs:836` and `861`; `MultiGzDecoder` is needed. bgzip
  (`.vcf.gz`, `.bam`), `pigz --independent` and `cat a.gz b.gz` all produce multi-member files.
- Output: `Ok(written: 1, bytes: 14)`; only "first member" was extracted.
- `xz_decoder` without `LZMA_CONCATENATED` (`lib.rs:849`) has the same gap for concatenated xz streams
  (reading only).

**M6 (N9). `watch_rule` never sorts the same name twice.** PROVEN (`new::n9_*`).
- `tracker.suppress(&path)` is permanent (`lib.rs:1703`), and `clear_suppressed` is never called.
- Scenario: the second download of `report.pdf` (or `IMG_0001.jpg` after a camera counter reset) stays
  in Download forever.
- Fix: suppress only until the sorter's own move event has passed, or key the suppression on
  (path, ino).

**M7. SMB idempotent retry replays the listing `sink`.** Reading.
- `SmbBackend::call` retries `list` after a transport error (`smb.rs:351-376, 639-675`), but the first
  attempt may already have pushed part of the directory into `sink`.
- Effects: the listing shows duplicate rows; a scan counts files twice; the sorter plans a file twice
  (the second copy fails).
- SFTP is not affected: it collects `read_dir` first and only then calls `sink`.
- Fix: buffer the entries and call `sink` only after the query completes, or do not retry once `sink`
  has been called.

### LOW / NIT
- **N7. Two archive symlinks chain to outside the target.** PROVEN (`new::n7_*`).
  - `sub/b -> ..` and `a -> sub/b/..` each pass the lexical `safe_link_target` (`lib.rs:1692`), but
    `out/a` resolves to the target's parent.
  - Nothing in the extraction writes through it.
  - Fix: reject a link target that passes through another symlink entry, or resolve against the set of
    symlink entries.
- **N8a. Remote extract never creates parent directories for file entries.** PROVEN.
  - A zip with only `photos/2024/a.jpg` (no directory entries, which is common) fails `NotFound` on
    SMB/SFTP. The same archive extracts locally.
- **N8c. Remote mkdir follows a pre-existing server symlink.** PROVEN.
  - `create_dir_entry` and `ensure_parent` do a plain `mkdir` with no ancestor check (`lib.rs:1387-1393,
    1423-1435`), so `x/evil/deeper/` lands in `outside/`.
  - Only directories are affected; files are stopped by `no_symlink_ancestors`.
  - SMB `stat` never reports Symlink, so on SMB the ancestor check is blind anyway.
- **N8d. Remote extract leaves a partial file on a read error or cancel.** PROVEN. The `?` at
  `lib.rs:1585-1588` returns without removing the file; a 300000-byte `big.bin` was left after a CRC
  error. The local path leaves nothing.
- **N10. The extract "Rename" answer ignores the typed name.** PROVEN.
  - `Rename { "mine.jpg" }` produces `photo (1).jpg` (`engine.rs:2210-2215`).
  - The conflict question carries `dst: None`, so the UI cannot show the existing file's size or date.
  - The Pack conflict question shows the temp name `.blazer-pack-…` as the source name.
- **N11. "Skip all" on an unsafe-name question is ignored.** PROVEN: 3 questions for 3 bad entries
  (`engine.rs:2134-2159` sets `skip_all_errors` but never reads it).
- **D5-orphan (reading).** With the SFTP fallback replace, a connection lost between the two renames
  leaves the old file only as `.blazer-bak-*` (see D5).
- **L-smb1 (reading).** `probe_gone` treats a *successful* open as "gone" (`smb.rs:481-485`). If the
  delete did not take effect, `remove` still reports success.
- **L-perf (measured).** `write_beneath` fsyncs every extracted file. Each entry costs about 4 ms on
  comrade's btrfs (500 entries: 2.1 s against 23 ms on tmpfs), so a 20k-photo tar costs minutes of fsync
  alone. Fix: one fsync per directory at the end.
- **L-perf2 (reading).** Every archive `stat`, `list` and `open_read` clones the whole entry index
  (`entries()`, `lib.rs:407-421`), which makes browsing a 50k-entry archive O(N) per call.
- **L-bomb (measured).** There is no ratio or size guard: a 4 MiB `.gz` wrote 4 GiB, and its progress
  total was 0 (ISIZE mod 2³²). The disk fills until ENOSPC. The partial file is removed afterwards.
- **L-sftp-lock (reading).** All SFTP metadata calls are serialised under the session mutex (B4).
- **Nit.** `Extract` fails `NotFound` when the target directory does not exist yet. The old code
  created it.
- **Nit.** The plan names conflicts `a(1).jpg` (`lib.rs:585`), while the engine's runtime rename gives
  `a (1).jpg`. The dry run and the real run disagree.
- **Nit.** A zip symlink target longer than 4096 bytes is truncated, not rejected.
- **Nit.** The Registry leaks a lock entry when a factory returns `None`, and a factory panic poisons
  that spec forever.

---

## 3. What I did not check
- Case-insensitive targets (the casefolded `/storage/emulated/0`). Collision handling relies on `O_EXCL`
  returning EEXIST, which it should do on casefold, but I could not run it on comrade's btrfs. Untested.
- SMB live faults: reconnect after a drop, DELETE_PENDING with a foreign handle open, and the M7
  duplicate. I only re-ran the 3 in-tree SMB tests; they pass, and no leftovers remain.
- The SFTP backup-restore fallback live (it needs a server without posix-rename), and SFTP pipelined-write
  error propagation with a real full disk (D4 was checked by reading).
- SFTP download cancel on a stalled link. By reading, `stream_copy` handles `Interrupted` on reads and
  then checks cancel, so it should not spin. Not run.
- Any run on the Pixel itself, or under Android's FUSE/SELinux.
- The JNI layer: `android/rust-jni` does not wire fs-net, fs-archive or fs-sort yet.
- Credential leaks in logs at runtime. I grepped the code paths only: errors carry SSPI/SSH texts, and
  `Secret` is redacted. I captured no runtime trace output.
- Hardlink extraction to remote destinations, 7z with symlinks or anti-items, and zip entries with
  encrypted names.
- `sftp_real.rs` cannot pass on comrade: the local sshd rejects the test key (AuthFailed).
